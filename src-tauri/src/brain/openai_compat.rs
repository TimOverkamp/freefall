//! HTTP client for Ollama, llama-server, or any OpenAI-compatible `/v1/chat/completions`,
//! with thin prompt/parser adapters per model family.

use super::{BrainProvider, CoordSpace, StepContext, StepOutput};
use crate::config::{Adapter, Profile};
use crate::control::tools::{Action, Button, Rect, Shape, canonical_key};
use anyhow::{Context, Result, bail};
use base64::Engine;
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::time::Instant;

/// Wheel notches for direction-only scrolls (UI-TARS) and per 120 px (Fara).
const SCROLL_NOTCHES: i32 = 5;

pub struct OpenAiCompat {
    http: reqwest::Client,
    pub profile: Profile,
}

impl OpenAiCompat {
    pub fn new(profile: Profile) -> Self {
        Self { http: reqwest::Client::new(), profile }
    }

    fn request_body(&self, ctx: &StepContext) -> Value {
        let b64 = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
        let mut text = format!("Task: {}", ctx.instruction);
        if ctx.guide_only {
            text.push_str("\nGuide-only mode: do not act for the user; point at where they should click.");
        }
        if !ctx.history.is_empty() {
            text.push_str("\nActions already taken:\n");
            text.push_str(&ctx.history.iter().map(|h| format!("- {h}")).collect::<Vec<_>>().join("\n"));
        }
        if let Some(tree) = &ctx.uia {
            text.push_str(if self.box_2d() {
                "\nForeground window UI elements with their box_2d [ymin, xmin, ymax, xmax] (0-1000); copy a box_2d to target that element:\n"
            } else {
                "\nForeground window UI elements as [x, y, width, height], in the same coordinates you answer in:\n"
            });
            text.push_str(tree);
        }
        if let Some(f) = &ctx.frame
            && self.coord_space() == CoordSpace::ImagePixels
        {
            text.push_str(&format!("\nThe screenshot is {}x{} pixels.", f.width, f.height));
        }
        let mut content = vec![json!({ "type": "text", "text": text })];
        if let Some(f) = &ctx.frame {
            let image = json!({ "type": "image_url", "image_url": { "url": format!("data:image/jpeg;base64,{}", b64(&f.jpeg)) } });
            // Fara and Gemma were trained / documented with the screenshot before the task text.
            let at = if self.profile.adapter == Adapter::UiTars { content.len() } else { 0 };
            content.insert(at, image);
        }
        if let Some(wav) = &ctx.audio_wav {
            content.push(json!({ "type": "input_audio", "input_audio": { "data": b64(wav), "format": "wav" } }));
        }
        json!({
            "model": self.profile.model,
            "stream": true,
            "temperature": 0.0,
            "messages": [
                { "role": "system", "content": system_prompt(self.profile.adapter) },
                { "role": "user", "content": content },
            ],
        })
    }
}

impl BrainProvider for OpenAiCompat {
    fn box_2d(&self) -> bool {
        self.profile.adapter == Adapter::Gemma
    }

    fn coord_space(&self) -> CoordSpace {
        match self.profile.adapter {
            // Fara1.5 answers in a 0-1000 "display" (microsoft/fara: FARA_DISPLAY_SIZE = 1000).
            Adapter::UiTars => CoordSpace::ImagePixels,
            Adapter::Fara | Adapter::Gemma => CoordSpace::Normalized1000,
        }
    }

    async fn step(&self, ctx: &StepContext, on_delta: &mut (dyn FnMut(String) + Send)) -> Result<StepOutput> {
        let url = format!("{}/chat/completions", self.profile.endpoint.trim_end_matches('/'));
        let start = Instant::now();
        let resp = self
            .http
            .post(&url)
            .bearer_auth(&self.profile.api_key)
            .json(&self.request_body(ctx))
            .send()
            .await
            .map_err(|e| {
                let hint = if e.is_connect() {
                    format!(
                        "No model server is running at {} (model `{}`). Start it, or point this profile's endpoint at the server you use (Ollama: http://127.0.0.1:11434/v1).",
                        self.profile.endpoint, self.profile.model
                    )
                } else {
                    format!("POST {url}")
                };
                anyhow::Error::new(e).context(hint)
            })?;
        if !resp.status().is_success() {
            let status = resp.status();
            bail!("{url} returned {status}: {}", resp.text().await.unwrap_or_default());
        }

        let (mut reasoning, mut content) = (String::new(), String::new());
        // Bytes, not text: a multi-byte UTF-8 char may straddle two network chunks.
        let mut buf: Vec<u8> = Vec::new();
        let mut ttft = None;
        let mut body = resp.bytes_stream();
        'stream: while let Some(chunk) = body.next().await {
            buf.extend_from_slice(&chunk?);
            while let Some(nl) = buf.iter().position(|b| *b == b'\n') {
                let line = String::from_utf8_lossy(&buf.drain(..=nl).collect::<Vec<_>>()).into_owned();
                let Some(data) = line.trim().strip_prefix("data:").map(str::trim) else { continue };
                if data == "[DONE]" {
                    break 'stream;
                }
                let v: Value = serde_json::from_str(data).with_context(|| format!("bad SSE chunk: {data}"))?;
                if let Some(err) = v.get("error") {
                    bail!("model error: {err}");
                }
                let d = &v["choices"][0]["delta"];
                // Servers name the thinking stream `reasoning_content` (llama-server) or `reasoning` (Ollama).
                for key in ["reasoning_content", "reasoning", "content"] {
                    if let Some(s) = d[key].as_str().filter(|s| !s.is_empty()) {
                        ttft.get_or_insert_with(|| start.elapsed().as_millis() as u64);
                        if key == "content" { &mut content } else { &mut reasoning }.push_str(s);
                        on_delta(s.to_string());
                    }
                }
            }
        }
        let ttft_ms = ttft.unwrap_or_else(|| start.elapsed().as_millis() as u64);
        let decode_ms = (start.elapsed().as_millis() as u64).saturating_sub(ttft_ms);

        let img = match self.coord_space() {
            CoordSpace::Normalized1000 => (1000, 1000),
            CoordSpace::ImagePixels => ctx.frame.as_ref().map_or((1000, 1000), |f| (f.width, f.height)),
        };
        let parsed =
            parse(self.profile.adapter, &content, img).with_context(|| format!("parsing model output: {content}"))?;
        let reasoning = [reasoning.trim(), parsed.thought.trim()]
            .iter()
            .filter(|s| !s.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join("\n");
        Ok(StepOutput {
            reasoning,
            text: parsed.say,
            heard: parsed.heard,
            raw: content,
            actions: parsed.actions,
            ttft_ms,
            decode_ms,
        })
    }
}

fn system_prompt(adapter: Adapter) -> &'static str {
    match adapter {
        Adapter::Fara => FARA_PROMPT,
        Adapter::UiTars => UI_TARS_PROMPT,
        Adapter::Gemma => GEMMA_PROMPT,
    }
}

/// Microsoft's Fara1.5 system prompt (identity, critical points, `computer_use` schema) for a
/// 1000x1000 display, generated from microsoft/fara `src/fara/agents/fara/_prompts.py`.
const FARA_PROMPT: &str = include_str!("fara_system.txt");

const UI_TARS_PROMPT: &str = r#"You are a GUI agent. You are given a task and your action history, with screenshots. You need to perform the next action to complete the task.

## Output Format
```
Thought: ...
Action: ...
```

## Action Space
click(start_box='<|box_start|>(x1,y1)<|box_end|>')
left_double(start_box='<|box_start|>(x1,y1)<|box_end|>')
right_single(start_box='<|box_start|>(x1,y1)<|box_end|>')
hotkey(key='')
type(content='') #If you want to submit your input, use "\n" at the end of `content`.
scroll(start_box='<|box_start|>(x1,y1)<|box_end|>', direction='down or up or right or left')
wait() #Sleep for 5s and take a screenshot to check for any changes.
finished(content='xxx') # Use escape characters \', \", and \n in content part to ensure we can parse the content in normal python string format.

## Note
- Use English in `Thought` part.
- Write a small plan and finally summarize your next action (with its target element) in one sentence in `Thought` part."#;

const GEMMA_PROMPT: &str = r#"You are Freefall, a calm desktop companion that can see the user's Windows screen and act on it.
Reply with ONE JSON object and nothing else:
{"heard": "the user's words, only when their request is attached as audio", "thought": "brief reasoning", "say": "one short sentence for the user", "actions": [ ... ]}
Each action is one of:
{"tool": "annotate", "shape": "ring" | "box" | "arrow" | "crosshair", "box_2d": [ymin, xmin, ymax, xmax], "label": "short label"}
{"tool": "click", "box_2d": [ymin, xmin, ymax, xmax], "button": "left" | "right" | "middle", "count": 1 | 2}   (clicks the box center)
{"tool": "type_text", "text": "..."}
{"tool": "scroll", "box_2d": [ymin, xmin, ymax, xmax], "dx": int, "dy": int}   (wheel notches, dy > 0 scrolls down)
{"tool": "hotkey", "keys": ["ctrl", "s"]}
{"tool": "wait", "ms": int}
{"tool": "ask_confirm", "reason": "...", "pending_action": <action>}
{"tool": "done", "summary": "..."}
box_2d is the target element's bounding box as [ymin, xmin, ymax, xmax], normalized to 0-1000 (0,0 = top-left), the same format you use for object detection. The vertical value comes first: a Start button in the bottom-left corner is [960, 0, 1000, 30]; a close button in the top-right corner is [0, 970, 30, 1000].
Use annotate to point things out, and done when the task is complete or the user only asked a question."#;

#[derive(Debug, Default, PartialEq)]
pub struct Parsed {
    pub thought: String,
    pub say: String,
    /// What a native-audio model heard in the attached utterance.
    pub heard: String,
    pub actions: Vec<Action>,
}

/// Parses raw model text into actions in the adapter's coordinate space. `img` = sent image size.
pub fn parse(adapter: Adapter, raw: &str, img: (u32, u32)) -> Result<Parsed> {
    let raw = strip_think(raw);
    match adapter {
        Adapter::Fara => parse_fara(raw, img),
        Adapter::UiTars => parse_ui_tars(raw, img),
        Adapter::Gemma => parse_gemma(raw),
    }
}

/// Drops a leading `<think>…</think>` block some servers inline into `content`.
fn strip_think(raw: &str) -> &str {
    raw.find("</think>").map_or(raw, |i| &raw[i + "</think>".len()..]).trim()
}

fn center(img: (u32, u32)) -> (i32, i32) {
    (img.0 as i32 / 2, img.1 as i32 / 2)
}

fn click(x: i32, y: i32, button: Button, count: u8) -> Action {
    Action::Click { x, y, button, count }
}

fn hotkey(keys: &[&str]) -> Action {
    Action::Hotkey { keys: keys.iter().map(|k| canonical_key(k)).collect() }
}

fn parse_fara(raw: &str, img: (u32, u32)) -> Result<Parsed> {
    let (thought, calls) = match raw.find("<tool_call>") {
        Some(i) => (raw[..i].trim(), &raw[i..]),
        None => ("", raw), // bare JSON
    };
    let mut actions = Vec::new();
    let mut say = thought.lines().last().unwrap_or("").to_string();
    for block in calls.split("<tool_call>").map(|b| b.split("</tool_call>").next().unwrap_or("").trim()) {
        let Some(json) = block.find('{').map(|i| &block[i..=block.rfind('}').unwrap_or(block.len() - 1)]) else {
            continue;
        };
        let v: Value = serde_json::from_str(json).with_context(|| format!("bad tool_call JSON: {json}"))?;
        let a = &v["arguments"];
        let pt = || -> Option<(i32, i32)> {
            let c = a["coordinate"].as_array()?;
            Some((c.first()?.as_f64()? as i32, c.get(1)?.as_f64()? as i32))
        };
        let need_pt = || pt().context("action needs a coordinate");
        let act = a["action"].as_str().context("tool_call without arguments.action")?;
        match act {
            "left_click" | "click" => {
                let (x, y) = need_pt()?;
                actions.push(click(x, y, Button::Left, 1));
            }
            "right_click" => {
                let (x, y) = need_pt()?;
                actions.push(click(x, y, Button::Right, 1));
            }
            "middle_click" => {
                let (x, y) = need_pt()?;
                actions.push(click(x, y, Button::Middle, 1));
            }
            "double_click" => {
                let (x, y) = need_pt()?;
                actions.push(click(x, y, Button::Left, 2));
            }
            "triple_click" => {
                let (x, y) = need_pt()?;
                actions.push(click(x, y, Button::Left, 3));
            }
            "mouse_move" => {
                let (x, y) = need_pt()?;
                let bounds = Rect { x: x - 12, y: y - 12, w: 24, h: 24 };
                actions.push(Action::Annotate { shape: Shape::Crosshair, bounds, label: String::new() });
            }
            "type" => {
                if let Some((x, y)) = pt() {
                    actions.push(click(x, y, Button::Left, 1));
                }
                actions.push(Action::TypeText { text: a["text"].as_str().unwrap_or_default().to_string() });
                if a["press_enter"].as_bool() == Some(true) {
                    actions.push(hotkey(&["enter"]));
                }
            }
            "key" | "hotkey" => {
                let keys: Vec<&str> = match &a["keys"] {
                    Value::Array(ks) => ks.iter().filter_map(Value::as_str).collect(),
                    Value::String(s) => s.split(['+', ' ']).filter(|k| !k.is_empty()).collect(),
                    _ => bail!("key action without keys"),
                };
                actions.push(hotkey(&keys));
            }
            "scroll" | "hscroll" => {
                let (x, y) = pt().unwrap_or(center(img));
                let px = a["pixels"].as_f64().unwrap_or(0.0);
                let notches = ((px / 120.0).round() as i32).clamp(-SCROLL_NOTCHES * 4, SCROLL_NOTCHES * 4);
                let n = if notches == 0 { -px.signum() as i32 } else { -notches };
                let (dx, dy) = if act == "hscroll" { (n, 0) } else { (0, n) };
                actions.push(Action::Scroll { x, y, dx, dy });
            }
            "visit_url" | "web_search" => {
                let target = a["url"].as_str().or(a["query"].as_str()).unwrap_or_default();
                actions.extend([
                    hotkey(&["ctrl", "l"]),
                    Action::TypeText { text: target.to_string() },
                    hotkey(&["enter"]),
                ]);
            }
            "history_back" => actions.push(hotkey(&["alt", "left"])),
            "wait" => actions.push(Action::Wait { ms: (a["time"].as_f64().unwrap_or(1.0) * 1000.0) as u64 }),
            "terminate" => {
                let answer = a["answer"].as_str().or(a["status"].as_str()).unwrap_or("done").to_string();
                say = answer.clone();
                actions.push(Action::Done { summary: answer });
            }
            // Questions back to the user end the step; the user answers with a new command.
            "ask_user_question" | "read_page_answer_question" => {
                say = a["question"].as_str().unwrap_or_default().to_string();
                actions.push(Action::Done { summary: say.clone() });
            }
            "left_click_drag" => bail!("drag actions are not supported yet"),
            "pause_and_memorize_fact" => {}
            other => bail!("unsupported Fara action `{other}`"),
        }
    }
    if actions.is_empty() {
        bail!("no tool_call found");
    }
    Ok(Parsed { thought: thought.to_string(), say, actions, ..Default::default() })
}

/// Reads UI-TARS `name(key='value', ...)` calls; values may use \' \" \n escapes.
fn parse_call(s: &str) -> Option<(&str, Vec<(String, String)>)> {
    let open = s.find('(')?;
    let name = s[..open].trim();
    let mut args = Vec::new();
    let mut rest = s[open + 1..].chars().peekable();
    loop {
        while rest.peek().is_some_and(|c| *c == ',' || c.is_whitespace()) {
            rest.next();
        }
        let key: String = rest.by_ref().take_while(|c| *c != '=' && *c != ')').collect();
        if key.trim().is_empty() {
            break;
        }
        let quote = rest.next()?;
        let mut val = String::new();
        while let Some(c) = rest.next() {
            match c {
                '\\' => match rest.next()? {
                    'n' => val.push('\n'),
                    e => val.push(e),
                },
                c if c == quote => break,
                c => val.push(c),
            }
        }
        args.push((key.trim().to_string(), val));
    }
    Some((name, args))
}

/// `(x,y)`, `(x1,y1,x2,y2)` (→ center), `<point>x y</point>` or `[x1, y1, x2, y2]`.
fn box_point(s: &str) -> Option<(i32, i32)> {
    let nums: Vec<f64> =
        s.split(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-')).filter_map(|t| t.parse().ok()).collect();
    match nums[..] {
        [x, y] => Some((x as i32, y as i32)),
        [x1, y1, x2, y2] => Some((((x1 + x2) / 2.0) as i32, ((y1 + y2) / 2.0) as i32)),
        _ => None,
    }
}

fn parse_ui_tars(raw: &str, img: (u32, u32)) -> Result<Parsed> {
    let (head, action) = raw.rsplit_once("Action:").context("no `Action:` line")?;
    let thought = head.trim().trim_start_matches("Thought:").trim().to_string();
    let mut actions = Vec::new();
    for line in action.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with("```")) {
        let (name, args) = parse_call(line).with_context(|| format!("unparseable action `{line}`"))?;
        let arg = |k: &str| args.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str());
        let pt =
            || arg("start_box").or(arg("point")).and_then(box_point).with_context(|| format!("no point in `{line}`"));
        match name {
            "click" | "left_single" => {
                let (x, y) = pt()?;
                actions.push(click(x, y, Button::Left, 1));
            }
            "left_double" => {
                let (x, y) = pt()?;
                actions.push(click(x, y, Button::Left, 2));
            }
            "right_single" => {
                let (x, y) = pt()?;
                actions.push(click(x, y, Button::Right, 1));
            }
            "type" => actions.push(Action::TypeText { text: arg("content").unwrap_or_default().to_string() }),
            "hotkey" => {
                let keys: Vec<&str> =
                    arg("key").unwrap_or_default().split([' ', '+']).filter(|k| !k.is_empty()).collect();
                actions.push(hotkey(&keys));
            }
            "scroll" => {
                let (x, y) = pt().unwrap_or(center(img));
                let (dx, dy) = match arg("direction").unwrap_or("down") {
                    "up" => (0, -SCROLL_NOTCHES),
                    "left" => (-SCROLL_NOTCHES, 0),
                    "right" => (SCROLL_NOTCHES, 0),
                    _ => (0, SCROLL_NOTCHES),
                };
                actions.push(Action::Scroll { x, y, dx, dy });
            }
            "wait" => actions.push(Action::Wait { ms: 5000 }),
            "finished" | "call_user" => {
                actions.push(Action::Done { summary: arg("content").unwrap_or(name).to_string() });
            }
            other => bail!("unsupported UI-TARS action `{other}`"),
        }
    }
    if actions.is_empty() {
        bail!("empty `Action:`");
    }
    let say = thought.lines().last().unwrap_or("").to_string();
    Ok(Parsed { thought, say, actions, ..Default::default() })
}

/// Gemma 4 grounds with `box_2d: [ymin, xmin, ymax, xmax]` (0-1000, y first): turn that into
/// our `x`/`y` (box center) or annotate `bounds`. Plain `x`/`y` still pass through.
fn gemma_action(mut v: Value) -> Value {
    let nums = |k: &str| -> Option<Vec<i64>> {
        let a = v.get(k)?.as_array()?;
        a.iter().map(|n| n.as_f64().map(|f| f.round() as i64)).collect()
    };
    if let Some(b) = nums("box_2d").filter(|b| b.len() == 4) {
        let (y1, x1, y2, x2) = (b[0].min(b[2]), b[1].min(b[3]), b[0].max(b[2]), b[1].max(b[3]));
        if v["tool"] == "annotate" {
            v["bounds"] = json!({ "x": x1, "y": y1, "w": x2 - x1, "h": y2 - y1 });
        } else {
            v["x"] = json!((x1 + x2) / 2);
            v["y"] = json!((y1 + y2) / 2);
        }
    } else if let Some(p) = nums("point_2d").filter(|p| p.len() == 2) {
        (v["x"], v["y"]) = (json!(p[1]), json!(p[0]));
    }
    if let Some(inner) = v.get_mut("pending_action") {
        *inner = gemma_action(inner.take());
    }
    v
}

fn parse_gemma(raw: &str) -> Result<Parsed> {
    let (Some(a), Some(b)) = (raw.find('{'), raw.rfind('}')) else { bail!("no JSON object in reply") };
    let v: Value = serde_json::from_str(&raw[a..=b])?;
    let actions = match v.get("actions").and_then(Value::as_array) {
        Some(list) => {
            let list: Vec<Value> = list.iter().cloned().map(gemma_action).collect();
            serde_json::from_value(Value::Array(list)).context("invalid actions")?
        }
        None => vec![],
    };
    let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
    let mut actions: Vec<Action> = actions;
    if actions.is_empty() {
        // A pure answer is a finished task.
        actions.push(Action::Done { summary: s("say") });
    }
    Ok(Parsed { thought: s("thought"), say: s("say"), heard: s("heard"), actions })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::dxgi::Encoded;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const IMG: (u32, u32) = (1288, 728);

    #[test]
    fn fara_tool_calls() {
        let raw = "The Start button is bottom-left.\n<tool_call>\n{\"name\": \"computer_use\", \"arguments\": {\"action\": \"left_click\", \"coordinate\": [24, 710]}}\n</tool_call>";
        let p = parse(Adapter::Fara, raw, IMG).unwrap();
        assert_eq!(p.actions, vec![click(24, 710, Button::Left, 1)]);
        assert_eq!(p.thought, "The Start button is bottom-left.");

        let raw = r#"<tool_call>{"name":"computer_use","arguments":{"action":"type","text":"notepad","coordinate":[100,200],"press_enter":true}}</tool_call>"#;
        let p = parse(Adapter::Fara, raw, IMG).unwrap();
        assert_eq!(
            p.actions,
            vec![click(100, 200, Button::Left, 1), Action::TypeText { text: "notepad".into() }, hotkey(&["enter"])]
        );
        let raw = r#"<think>hmm</think>{"name":"computer_use","arguments":{"action":"key","keys":["Control","S"]}}"#;
        assert_eq!(parse(Adapter::Fara, raw, IMG).unwrap().actions, vec![hotkey(&["ctrl", "s"])]);
        let raw = r#"<tool_call>{"name":"computer_use","arguments":{"action":"scroll","pixels":-360}}</tool_call>"#;
        assert_eq!(
            parse(Adapter::Fara, raw, IMG).unwrap().actions,
            vec![Action::Scroll { x: 644, y: 364, dx: 0, dy: 3 }]
        );
        let raw =
            r#"<tool_call>{"name":"computer_use","arguments":{"action":"terminate","status":"success"}}</tool_call>"#;
        assert_eq!(parse(Adapter::Fara, raw, IMG).unwrap().actions, vec![Action::Done { summary: "success".into() }]);
        assert!(parse(Adapter::Fara, "I am not sure.", IMG).is_err());
        assert!(parse(Adapter::Fara, r#"{"arguments":{"action":"left_click"}}"#, IMG).is_err());
    }

    #[test]
    fn ui_tars_actions_and_box_formats() {
        let raw = "Thought: I need to open the File menu.\nAction: click(start_box='<|box_start|>(30,12)<|box_end|>')";
        let p = parse(Adapter::UiTars, raw, IMG).unwrap();
        assert_eq!(p.actions, vec![click(30, 12, Button::Left, 1)]);
        assert_eq!(p.say, "I need to open the File menu.");
        let cases = [
            ("left_double(start_box='(10,20,30,40)')", click(20, 30, Button::Left, 2)),
            ("right_single(start_box='<point>5 6</point>')", click(5, 6, Button::Right, 1)),
            ("click(point='[100, 200, 110, 210]')", click(105, 205, Button::Left, 1)),
            ("hotkey(key='ctrl c')", hotkey(&["ctrl", "c"])),
            ("type(content='it\\'s done\\n')", Action::TypeText { text: "it's done\n".into() }),
            ("scroll(start_box='(1,2)', direction='up')", Action::Scroll { x: 1, y: 2, dx: 0, dy: -SCROLL_NOTCHES }),
            ("scroll(direction='right')", Action::Scroll { x: 644, y: 364, dx: SCROLL_NOTCHES, dy: 0 }),
            ("wait()", Action::Wait { ms: 5000 }),
            ("finished(content='All set')", Action::Done { summary: "All set".into() }),
        ];
        for (line, want) in cases {
            let p = parse(Adapter::UiTars, &format!("Thought: x\nAction: {line}"), IMG).unwrap();
            assert_eq!(p.actions, vec![want], "{line}");
        }
        assert!(parse(Adapter::UiTars, "Thought: x\nAction: drag(start_box='(1,2)')", IMG).is_err());
        assert!(parse(Adapter::UiTars, "no action here", IMG).is_err());
    }

    #[test]
    fn gemma_json_protocol() {
        let raw = "```json\n{\"thought\":\"save\",\"say\":\"Saving now.\",\"actions\":[{\"tool\":\"hotkey\",\"keys\":[\"ctrl\",\"s\"]},{\"tool\":\"annotate\",\"shape\":\"ring\",\"bounds\":{\"x\":10,\"y\":10,\"w\":50,\"h\":20},\"label\":\"Save\"}]}\n```";
        let p = parse(Adapter::Gemma, raw, IMG).unwrap();
        assert_eq!(p.say, "Saving now.");
        assert_eq!(p.actions.len(), 2);
        let p =
            parse(Adapter::Gemma, r#"{"heard":"what time is it","thought":"","say":"It is 3 pm.","actions":[]}"#, IMG)
                .unwrap();
        assert_eq!(p.heard, "what time is it");
        assert_eq!(p.actions, vec![Action::Done { summary: "It is 3 pm.".into() }]);
        assert!(parse(Adapter::Gemma, r#"{"actions":[{"tool":"fly"}]}"#, IMG).is_err());
    }

    #[test]
    fn gemma_native_box_2d() {
        // Native box_2d is [ymin, xmin, ymax, xmax]: click the center, annotate the box.
        let raw = r#"{"say":"","actions":[{"tool":"click","box_2d":[900,10,940,50]},{"tool":"annotate","shape":"box","box_2d":[100,200,300,600],"label":"x"},{"tool":"ask_confirm","reason":"r","pending_action":{"tool":"click","box_2d":[0,0,20,40]}}]}"#;
        let p = parse(Adapter::Gemma, raw, IMG).unwrap();
        assert_eq!(p.actions[0], click(30, 920, Button::Left, 1));
        assert_eq!(
            p.actions[1],
            Action::Annotate { shape: Shape::Box, bounds: Rect { x: 200, y: 100, w: 400, h: 200 }, label: "x".into() }
        );
        assert_eq!(
            p.actions[2],
            Action::AskConfirm { reason: "r".into(), pending_action: Box::new(click(20, 10, Button::Left, 1)) }
        );
    }

    #[test]
    fn fara_1_5_actions() {
        let call = |args: &str| format!("<tool_call>{{\"name\":\"computer_use\",\"arguments\":{args}}}</tool_call>");
        let p = parse(Adapter::Fara, &call(r#"{"action":"triple_click","coordinate":[10,20]}"#), IMG).unwrap();
        assert_eq!(p.actions, vec![click(10, 20, Button::Left, 3)]);
        let p = parse(Adapter::Fara, &call(r#"{"action":"hscroll","pixels":-240,"coordinate":[5,5]}"#), IMG).unwrap();
        assert_eq!(p.actions, vec![Action::Scroll { x: 5, y: 5, dx: 2, dy: 0 }]);
        let p = parse(Adapter::Fara, &call(r#"{"action":"terminate","answer":"It is 21 C."}"#), IMG).unwrap();
        assert_eq!((p.say.as_str(), p.actions), ("It is 21 C.", vec![Action::Done { summary: "It is 21 C.".into() }]));
        let p = parse(Adapter::Fara, &call(r#"{"action":"ask_user_question","question":"Which file?"}"#), IMG).unwrap();
        assert_eq!(p.say, "Which file?");
    }

    #[test]
    fn fara_answers_in_a_0_to_1000_display() {
        let fara = OpenAiCompat::new(profile("http://x".into(), Adapter::Fara));
        assert_eq!(fara.coord_space(), CoordSpace::Normalized1000);
        assert!(FARA_PROMPT.contains("1000x1000"));
        let ui_tars = OpenAiCompat::new(profile("http://x".into(), Adapter::UiTars));
        assert_eq!(ui_tars.coord_space(), CoordSpace::ImagePixels);
    }

    fn profile(endpoint: String, adapter: Adapter) -> Profile {
        Profile { endpoint, model: "m".into(), api_key: "local".into(), role: "cua".into(), adapter }
    }

    /// One-shot HTTP server replying with `sse`; returns the request it saw.
    async fn mock(sse: &'static str) -> (String, tokio::task::JoinHandle<String>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut req = Vec::new();
            let mut buf = [0u8; 65536];
            loop {
                let n = s.read(&mut buf).await.unwrap();
                req.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&req);
                if let Some(h) = text.find("\r\n\r\n") {
                    let len: usize = text[..h]
                        .lines()
                        .find_map(|l| {
                            l.to_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap())
                        })
                        .unwrap_or(0);
                    if req.len() >= h + 4 + len {
                        break;
                    }
                }
            }
            let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";
            s.write_all(head.as_bytes()).await.unwrap();
            // Split inside the first multi-byte char so the client sees it across two chunks.
            let cut = sse.char_indices().find(|(_, c)| c.len_utf8() > 1).map_or(0, |(i, _)| i + 1);
            s.write_all(&sse.as_bytes()[..cut]).await.unwrap();
            s.flush().await.unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            s.write_all(&sse.as_bytes()[cut..]).await.unwrap();
            s.shutdown().await.unwrap();
            String::from_utf8(req).unwrap()
        });
        (url, task)
    }

    #[tokio::test]
    async fn streams_sse_and_parses_against_mock_server() {
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"look \"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"Thought: open it\\nAction: \"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"type(content='Grüße')\\n\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"click(start_box='(100,50)')\"}}]}\n\n",
            "data: [DONE]\n\n",
        );
        let (url, server) = mock(sse).await;
        let brain = OpenAiCompat::new(profile(url, Adapter::UiTars));
        let frame = Encoded {
            jpeg: vec![0xFF, 0xD8],
            width: 1288,
            height: 728,
            screen_w: 2576,
            screen_h: 1456,
            origin: (0, 0),
        };
        let ctx = StepContext {
            instruction: "open it".into(),
            frame: Some(frame),
            history: vec!["press win".into()],
            ..Default::default()
        };
        let mut deltas = Vec::new();
        let out = brain.step(&ctx, &mut |d| deltas.push(d)).await.unwrap();
        assert_eq!(deltas.concat(), format!("look {}", out.raw));
        assert_eq!(out.actions[1], click(100, 50, Button::Left, 1));
        assert_eq!(out.actions[0], Action::TypeText { text: "Grüße".into() }); // UTF-8 intact across chunks
        assert_eq!(out.reasoning, "look\nopen it");
        assert_eq!(brain.coord_space(), CoordSpace::ImagePixels);

        let req = server.await.unwrap();
        assert!(req.starts_with("POST /v1/chat/completions"));
        assert!(req.contains("authorization: Bearer local") || req.contains("Authorization: Bearer local"));
        let body: Value = serde_json::from_str(&req[req.find("\r\n\r\n").unwrap() + 4..]).unwrap();
        assert_eq!(body["stream"], true);
        let user = &body["messages"][1]["content"];
        assert!(user[0]["text"].as_str().unwrap().contains("- press win"));
        assert_eq!(user[1]["image_url"]["url"], "data:image/jpeg;base64,/9g=");
    }

    #[tokio::test]
    async fn surfaces_stream_errors_and_sends_audio() {
        let (url, server) = mock("data: {\"error\":{\"message\":\"model not found\"}}\n\n").await;
        let brain = OpenAiCompat::new(profile(url, Adapter::Gemma));
        let ctx = StepContext { instruction: "hi".into(), audio_wav: Some(b"RIFF".to_vec()), ..Default::default() };
        let err = brain.step(&ctx, &mut |_| {}).await.unwrap_err().to_string();
        assert!(err.contains("model not found"), "{err}");
        let req = server.await.unwrap();
        assert!(req.contains(r#""input_audio":{"data":"UklGRg==","format":"wav"}"#));
    }
}

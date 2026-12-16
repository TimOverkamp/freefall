//! BrainProvider trait + step loop + action normalizer.

pub mod acp;
pub mod openai_compat;

use crate::capture::dxgi::Encoded;
use crate::capture::uia::{self, Node};
use crate::config::Safety;
use crate::control::safety::confirm_reason;
use crate::control::tools::{Action, Rect, ToolExecutor};
use crate::events::{AgentState, Bus, Event};
use anyhow::{Result, bail};
use std::future::Future;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

/// Everything one model step sees.
#[derive(Default, Clone)]
pub struct StepContext {
    pub instruction: String,
    /// Utterance audio for native-audio profiles (`stt.provider = "direct_audio"`).
    pub audio_wav: Option<Vec<u8>>,
    pub frame: Option<Encoded>,
    pub uia: Option<String>,
    /// Descriptions of actions already taken in this task, oldest first.
    pub history: Vec<String>,
    pub guide_only: bool,
}

/// How a model expresses coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoordSpace {
    /// Pixels of the image we sent (Qwen-VL family: Fara, UI-TARS-1.5).
    ImagePixels,
    /// 0..=1000 relative to the image (our JSON protocol for Gemma).
    Normalized1000,
}

#[derive(Debug, Clone, Default)]
pub struct StepOutput {
    pub reasoning: String,
    /// Short reply for the Live Pill.
    pub text: String,
    /// Transcript of an attached audio request, when the model reports one.
    pub heard: String,
    pub raw: String,
    /// Still in the model's coordinate space; see [`normalize`].
    pub actions: Vec<Action>,
    pub ttft_ms: u64,
    pub decode_ms: u64,
}

/// A reasoning backend. Streams raw model text (reasoning and content) through `on_delta`
/// for the Dev trace and returns the parsed step.
pub trait BrainProvider: Send + Sync {
    fn coord_space(&self) -> CoordSpace;
    /// Whether UIA hints should use the `box_2d` `[ymin,xmin,ymax,xmax]` order (Gemma).
    fn box_2d(&self) -> bool {
        false
    }
    fn step(
        &self,
        ctx: &StepContext,
        on_delta: &mut (dyn FnMut(String) + Send),
    ) -> impl Future<Output = Result<StepOutput>> + Send;
}

/// Desktop px → the model's coordinate space for `f`, so hints like UIA bounds match the screenshot.
fn to_model(f: &Encoded, space: CoordSpace, x: i32, y: i32) -> (i32, i32) {
    let (ix, iy) = f.to_image(x, y);
    match space {
        CoordSpace::ImagePixels => (ix.round() as i32, iy.round() as i32),
        CoordSpace::Normalized1000 => {
            ((ix * 1000.0 / f.width as f64).round() as i32, (iy * 1000.0 / f.height as f64).round() as i32)
        }
    }
}

/// Maps model-space coordinates onto desktop pixels using the frame the model saw.
pub fn normalize(actions: Vec<Action>, space: CoordSpace, frame: Option<&Encoded>) -> Result<Vec<Action>> {
    let needs_frame = |a: &Action| matches!(a, Action::Click { .. } | Action::Scroll { .. } | Action::Annotate { .. });
    let Some(f) = frame else {
        if actions.iter().any(needs_frame) {
            bail!("model returned coordinates but no frame was captured");
        }
        return Ok(actions);
    };
    let pt = |x: i32, y: i32| -> (i32, i32) {
        match space {
            CoordSpace::ImagePixels => f.to_screen(x as f64, y as f64),
            CoordSpace::Normalized1000 => {
                f.to_screen(x as f64 * f.width as f64 / 1000.0, y as f64 * f.height as f64 / 1000.0)
            }
        }
    };
    let map = |a: Action| -> Action {
        match a {
            Action::Click { x, y, button, count } => {
                let (x, y) = pt(x, y);
                Action::Click { x, y, button, count }
            }
            Action::Scroll { x, y, dx, dy } => {
                let (x, y) = pt(x, y);
                Action::Scroll { x, y, dx, dy }
            }
            Action::Annotate { shape, bounds, label } => {
                let (x0, y0) = pt(bounds.x, bounds.y);
                let (x1, y1) = pt(bounds.x + bounds.w, bounds.y + bounds.h);
                Action::Annotate { shape, bounds: Rect { x: x0, y: y0, w: x1 - x0, h: y1 - y0 }, label }
            }
            other => other,
        }
    };
    Ok(actions
        .into_iter()
        .map(|a| match a {
            Action::AskConfirm { reason, pending_action } => {
                Action::AskConfirm { reason, pending_action: Box::new(map(*pending_action)) }
            }
            a => map(a),
        })
        .collect())
}

/// Holds the pending Confirm/Cancel decision for the Live Pill.
#[derive(Default)]
pub struct ConfirmSlot(Mutex<Option<oneshot::Sender<bool>>>);

impl ConfirmSlot {
    async fn ask(&self) -> bool {
        let (tx, rx) = oneshot::channel();
        *self.0.lock().unwrap() = Some(tx);
        rx.await.unwrap_or(false)
    }

    /// Resolves the pending gate; returns false when nothing was waiting.
    pub fn answer(&self, approved: bool) -> bool {
        self.0.lock().unwrap().take().is_some_and(|tx| tx.send(approved).is_ok())
    }
}

/// What the step loop needs from the app; closures keep it testable without Win32.
pub struct Ports<'a> {
    pub bus: &'a Bus,
    pub exec: &'a Mutex<ToolExecutor>,
    /// Latest frame for the model. `force = false` returns `None` when the diff gate says unchanged.
    pub grab: &'a (dyn Fn(bool) -> Option<Encoded> + Send + Sync),
    /// UI Automation elements of the target app window (desktop px).
    pub uia: &'a (dyn Fn() -> Option<Vec<Node>> + Send + Sync),
    /// Sharp crop of the latest frame around a desktop point, for the zoom-in second look.
    pub zoom: &'a (dyn Fn(i32, i32) -> Option<Encoded> + Send + Sync),
    pub confirm: &'a ConfirmSlot,
    pub safety: Safety,
    pub settle: Duration,
    pub max_steps: u32,
    /// Arms physical-mouse takeover; dropped while waiting for Confirm so the user can reach the pill.
    pub active: &'a AtomicBool,
}

fn ms(since: Instant) -> u64 {
    since.elapsed().as_millis() as u64
}

/// Runs one task to completion: capture → think → gate → act → settle, until `done`,
/// a step that changes nothing, a declined confirm, or `max_steps`.
/// Cancellation (barge-in, takeover) is done by dropping/aborting this future.
pub async fn run_task<B: BrainProvider>(
    brain: &B,
    ports: &Ports<'_>,
    instruction: String,
    audio_wav: Option<Vec<u8>>,
    mut stages: Vec<(String, u64)>,
) -> Result<()> {
    let bus = ports.bus;
    let mut history = Vec::new();
    for step in 1..=ports.max_steps {
        let t = Instant::now();
        let frame = (ports.grab)(true);
        let space = brain.coord_space();
        let nodes = (ports.uia)();
        let uia = nodes.as_deref().map(|n| {
            uia::outline(n, &|x, y| frame.as_ref().map_or((x, y), |f| to_model(f, space, x, y)), brain.box_2d())
        });
        if let Some(tree) = &uia {
            bus.emit(Event::Uia { tree: tree.clone() });
        }
        stages.push(("Capture".into(), ms(t)));

        bus.state(AgentState::Thinking);
        let guide_only = ports.exec.lock().unwrap().guide_only;
        let ctx = StepContext {
            instruction: instruction.clone(),
            audio_wav: audio_wav.clone(),
            frame: frame.clone(),
            uia,
            history: history.clone(),
            guide_only,
        };
        let mut out = brain.step(&ctx, &mut |delta| bus.emit(Event::Reasoning { delta })).await?;
        stages.push(("TTFT".into(), out.ttft_ms));
        stages.push(("Decode".into(), out.decode_ms));
        bus.emit(Event::RawOutput { text: out.raw.clone() });
        if !out.heard.is_empty() {
            bus.emit(Event::Transcript { text: out.heard.clone(), is_final: true, language: None, latency_ms: None });
        }
        if !out.text.is_empty() {
            bus.emit(Event::AgentText { delta: out.text.clone() });
        }
        let mut actions = normalize(std::mem::take(&mut out.actions), brain.coord_space(), frame.as_ref())?;
        // Second look at native resolution around the first pointed action: servers shrink full
        // frames hard (llama.cpp gives Gemma 4 280 image tokens), so the first point is approximate.
        let t = Instant::now();
        let first_point = actions.iter().enumerate().find_map(|(i, a)| match a {
            Action::Click { x, y, .. } | Action::Scroll { x, y, .. } => Some((i, *x, *y)),
            _ => None,
        });
        if let Some((i, x, y)) = first_point
            && let Some((rx, ry)) = refine(brain, ports, &ctx, &out, x, y).await
        {
            if let Action::Click { x, y, .. } | Action::Scroll { x, y, .. } = &mut actions[i] {
                (*x, *y) = (rx, ry);
            }
            stages.push(("Refine".into(), ms(t)));
        }
        // Near misses next to a real control land on it (UIA bounds are exact, model points are not).
        let actions: Vec<Action> = actions
            .into_iter()
            .map(|a| match (a, nodes.as_deref()) {
                (Action::Click { x, y, button, count }, Some(n)) => {
                    let (x, y) = uia::snap(n, x, y).unwrap_or((x, y));
                    Action::Click { x, y, button, count }
                }
                (a, _) => a,
            })
            .collect();

        let t = Instant::now();
        let mut progressed = false;
        for action in actions {
            let action = match action {
                Action::Done { summary } => {
                    bus.emit(Event::ToolResult { ok: true, message: summary });
                    stages.push(("Act".into(), ms(t)));
                    bus.emit(Event::Timing { step, stages });
                    return Ok(());
                }
                Action::Wait { ms: wait } => {
                    bus.emit(Event::Action { action: Action::Wait { ms: wait }, executed: false, note: String::new() });
                    wait_for_change(ports, Duration::from_millis(wait)).await;
                    progressed = true;
                    continue;
                }
                a => a,
            };
            if let Some(reason) = confirm_reason(&action, &out.reasoning, &ports.safety) {
                bus.state(AgentState::Confirm);
                bus.emit(Event::Confirm { reason: reason.clone(), action: action.clone() });
                ports.active.store(false, Ordering::SeqCst);
                let approved = ports.confirm.ask().await;
                ports.active.store(true, Ordering::SeqCst);
                if !approved {
                    bus.emit(Event::ToolResult { ok: false, message: format!("Cancelled: {reason}") });
                    return Ok(());
                }
            }
            let action = match action {
                Action::AskConfirm { pending_action, .. } => *pending_action,
                a => a,
            };
            bus.state(AgentState::Acting);
            let executed = ports.exec.lock().unwrap().execute(&action)?;
            let note =
                if executed || !action.is_input() { String::new() } else { "dry-run / guide-only: not sent".into() };
            bus.emit(Event::Action { action: action.clone(), executed, note });
            history.push(action.describe());
            progressed |= executed;
        }
        stages.push(("Act".into(), ms(t)));

        if !progressed {
            // Nothing touched the screen, so another step would see the same frame.
            bus.emit(Event::Timing { step, stages });
            return Ok(());
        }
        let t = Instant::now();
        tokio::time::sleep(ports.settle).await;
        stages.push(("Settle".into(), ms(t)));
        bus.emit(Event::Timing { step, stages: std::mem::take(&mut stages) });
    }
    bail!("stopped after {} steps without `done`", ports.max_steps)
}

/// Re-asks the model on a sharp crop around its first guess `(x, y)` and returns the refined
/// desktop point, or `None` (keep the first guess) when zoom is off or the model gives no point.
async fn refine(
    brain: &impl BrainProvider,
    ports: &Ports<'_>,
    ctx: &StepContext,
    out: &StepOutput,
    x: i32,
    y: i32,
) -> Option<(i32, i32)> {
    let crop = (ports.zoom)(x, y)?;
    let plan = [out.text.as_str(), tail(&out.reasoning, 400)].join(" ");
    // A native-audio model already told us what it heard; send the words, not the audio again.
    let (request, audio_wav) =
        if out.heard.is_empty() { (ctx.instruction.clone(), ctx.audio_wav.clone()) } else { (out.heard.clone(), None) };
    let zoomed = StepContext {
        instruction: format!(
            "{request}\n\nThis image is a zoomed-in crop of the screen around the element you chose. Your plan: {}\nRepeat that same action, pointing precisely at that element in this crop.",
            plan.trim()
        ),
        audio_wav,
        frame: Some(crop.clone()),
        uia: None,
        history: ctx.history.clone(),
        guide_only: ctx.guide_only,
    };
    let refined = brain.step(&zoomed, &mut |_| {}).await.ok()?;
    let actions = normalize(refined.actions, brain.coord_space(), Some(&crop)).ok()?;
    actions.into_iter().find_map(|a| match a {
        Action::Click { x, y, .. } | Action::Scroll { x, y, .. } => Some((x, y)),
        _ => None,
    })
}

fn tail(s: &str, max: usize) -> &str {
    let start = s.len().saturating_sub(max);
    &s[s.ceil_char_boundary(start)..]
}

/// Sleeps up to `max`, returning early once the diff gate sees a meaningful screen change.
async fn wait_for_change(ports: &Ports<'_>, max: Duration) {
    let end = Instant::now() + max;
    while Instant::now() < end {
        tokio::time::sleep(Duration::from_millis(100).min(end - Instant::now())).await;
        if (ports.grab)(false).is_some() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, EXAMPLE};
    use crate::control::tools::tests::Recorder;
    use crate::control::tools::{Button, Shape};
    use std::sync::Arc;

    fn frame() -> Encoded {
        Encoded { jpeg: vec![], width: 1000, height: 500, screen_w: 2000, screen_h: 1000, origin: (0, 0) }
    }

    #[test]
    fn normalizes_both_coordinate_spaces() {
        let click = |x, y| Action::Click { x, y, button: Button::Left, count: 1 };
        let out = normalize(vec![click(100, 50)], CoordSpace::ImagePixels, Some(&frame())).unwrap();
        assert_eq!(out, vec![click(200, 100)]);
        let out = normalize(vec![click(500, 500)], CoordSpace::Normalized1000, Some(&frame())).unwrap();
        assert_eq!(out, vec![click(1000, 500)]);
        let ann =
            Action::Annotate { shape: Shape::Box, bounds: Rect { x: 0, y: 0, w: 100, h: 100 }, label: "x".into() };
        let Action::Annotate { bounds, .. } =
            &normalize(vec![ann], CoordSpace::ImagePixels, Some(&frame())).unwrap()[0]
        else {
            panic!()
        };
        assert_eq!(*bounds, Rect { x: 0, y: 0, w: 200, h: 200 });
        let ask = Action::AskConfirm { reason: "r".into(), pending_action: Box::new(click(10, 10)) };
        let out = normalize(vec![ask], CoordSpace::ImagePixels, Some(&frame())).unwrap();
        assert_eq!(out, vec![Action::AskConfirm { reason: "r".into(), pending_action: Box::new(click(20, 20)) }]);
        assert!(normalize(vec![click(1, 1)], CoordSpace::ImagePixels, None).is_err());
        assert!(normalize(vec![Action::TypeText { text: "a".into() }], CoordSpace::ImagePixels, None).is_ok());
    }

    /// Replays scripted steps.
    struct Scripted(Mutex<Vec<StepOutput>>);

    impl BrainProvider for Scripted {
        fn coord_space(&self) -> CoordSpace {
            CoordSpace::ImagePixels
        }
        async fn step(&self, _: &StepContext, on_delta: &mut (dyn FnMut(String) + Send)) -> Result<StepOutput> {
            on_delta("thinking".into());
            let mut steps = self.0.lock().unwrap();
            if steps.is_empty() { bail!("no more steps") } else { Ok(steps.remove(0)) }
        }
    }

    fn out(reasoning: &str, actions: Vec<Action>) -> StepOutput {
        StepOutput { reasoning: reasoning.into(), actions, ..Default::default() }
    }

    struct Harness {
        bus: Bus,
        rec: Recorder,
        exec: Mutex<ToolExecutor>,
        confirm: Arc<ConfirmSlot>,
        safety: Safety,
        active: Arc<AtomicBool>,
    }

    impl Harness {
        fn new() -> Self {
            let rec = Recorder::default();
            let exec = Mutex::new(ToolExecutor::new(Box::new(rec.clone()), Arc::new(AtomicBool::new(false))));
            let safety = Config::parse(EXAMPLE).unwrap().safety;
            let active = Arc::new(AtomicBool::new(true));
            Self { bus: Bus::new(), rec, exec, confirm: Arc::new(ConfirmSlot::default()), safety, active }
        }

        async fn run(&self, steps: Vec<StepOutput>) -> (Result<()>, Vec<String>) {
            self.run_zoomed(steps, None).await
        }

        async fn run_zoomed(&self, steps: Vec<StepOutput>, crop: Option<Encoded>) -> (Result<()>, Vec<String>) {
            let grab = |_: bool| Some(frame());
            let uia = || None;
            let zoom = |_: i32, _: i32| crop.clone();
            let ports = Ports {
                bus: &self.bus,
                exec: &self.exec,
                grab: &grab,
                uia: &uia,
                zoom: &zoom,
                confirm: &self.confirm,
                safety: self.safety.clone(),
                settle: Duration::from_millis(1),
                max_steps: 3,
                active: &self.active,
            };
            let res = run_task(&Scripted(Mutex::new(steps)), &ports, "do it".into(), None, vec![]).await;
            (res, self.rec.0.lock().unwrap().clone())
        }
    }

    fn click(x: i32) -> Action {
        Action::Click { x, y: 10, button: Button::Left, count: 1 }
    }

    #[tokio::test]
    async fn runs_multi_step_until_done_with_waterfall() {
        let h = Harness::new();
        let mut rx = h.bus.subscribe();
        let (res, sent) =
            h.run(vec![out("open menu", vec![click(5)]), out("", vec![Action::Done { summary: "ok".into() }])]).await;
        res.unwrap();
        assert_eq!(sent, vec!["click 10 20 Left 1"]); // image px ×2 → desktop px
        let mut timings = vec![];
        while let Ok(e) = rx.try_recv() {
            if let Event::Timing { stages, .. } = e {
                timings.push(stages.into_iter().map(|s| s.0).collect::<Vec<_>>().join(">"));
            }
        }
        assert_eq!(timings, ["Capture>TTFT>Decode>Act>Settle", "Capture>TTFT>Decode>Act"]);
    }

    #[tokio::test]
    async fn zoom_refines_the_first_click_on_a_sharp_crop() {
        let h = Harness::new();
        let crop = Encoded { jpeg: vec![], width: 100, height: 100, screen_w: 200, screen_h: 200, origin: (900, 400) };
        let steps = vec![
            out("aim", vec![click(5)]), // first guess on the full frame
            out("", vec![click(50)]),   // second look, crop px
            out("", vec![Action::Done { summary: "ok".into() }]),
        ];
        let (res, sent) = h.run_zoomed(steps, Some(crop)).await;
        res.unwrap();
        assert_eq!(sent, vec!["click 1000 420 Left 1"]); // crop origin + crop px ×2
    }

    #[tokio::test]
    async fn dry_run_draws_once_and_stops() {
        let h = Harness::new();
        h.exec.lock().unwrap().dry_run = true;
        let (res, sent) = h.run(vec![out("", vec![click(5)]), out("", vec![click(6)])]).await;
        res.unwrap();
        assert!(sent.is_empty());
    }

    #[tokio::test]
    async fn risky_action_waits_for_confirm_and_cancel_stops() {
        let h = Harness::new();
        let (confirm, active) = (h.confirm.clone(), h.active.clone());
        let mut rx = h.bus.subscribe();
        let answer = tokio::spawn(async move {
            while let Ok(e) = rx.recv().await {
                if let Event::Confirm { reason, .. } = e {
                    assert!(reason.contains("delete"));
                    // The user must be able to reach the pill without triggering mouse takeover.
                    assert!(!active.load(Ordering::SeqCst));
                    assert!(confirm.answer(false));
                    return;
                }
            }
        });
        let (res, sent) = h.run(vec![out("click Delete to remove the file", vec![click(5)])]).await;
        res.unwrap();
        answer.await.unwrap();
        assert!(sent.is_empty());
    }

    #[tokio::test]
    async fn approved_confirm_executes_and_max_steps_bails() {
        let mut h = Harness::new();
        h.safety.confirm_all_clicks = true;
        let confirm = h.confirm.clone();
        let mut rx = h.bus.subscribe();
        tokio::spawn(async move {
            while let Ok(e) = rx.recv().await {
                if matches!(e, Event::Confirm { .. }) {
                    confirm.answer(true);
                }
            }
        });
        let (res, sent) = h.run(vec![out("", vec![click(1)]), out("", vec![click(2)]), out("", vec![click(3)])]).await;
        assert!(res.unwrap_err().to_string().contains("3 steps"));
        assert_eq!(sent.len(), 3);
    }
}

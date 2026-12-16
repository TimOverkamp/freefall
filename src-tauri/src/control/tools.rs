//! Shared tool vocabulary and executor (the future MCP server target).

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Shape {
    Ring,
    Box,
    Arrow,
    Crosshair,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Button {
    #[default]
    Left,
    Right,
    Middle,
}

/// One normalized desktop action. All coordinates are physical desktop pixels.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "tool", rename_all = "snake_case")]
pub enum Action {
    Annotate {
        shape: Shape,
        bounds: Rect,
        label: String,
    },
    /// Small models often omit `button` / `count`; they default to a single left click.
    Click {
        x: i32,
        y: i32,
        #[serde(default)]
        button: Button,
        #[serde(default = "one")]
        count: u8,
    },
    TypeText {
        text: String,
    },
    /// `dy > 0` scrolls down, `dx > 0` scrolls right, in wheel notches.
    Scroll {
        x: i32,
        y: i32,
        dx: i32,
        dy: i32,
    },
    /// Canonical key names, see [`canonical_key`].
    Hotkey {
        keys: Vec<String>,
    },
    Wait {
        ms: u64,
    },
    AskConfirm {
        reason: String,
        pending_action: Box<Action>,
    },
    Done {
        summary: String,
    },
}

fn one() -> u8 {
    1
}

impl Action {
    /// True for actions that would move the cursor or send keystrokes.
    pub fn is_input(&self) -> bool {
        matches!(self, Action::Click { .. } | Action::TypeText { .. } | Action::Scroll { .. } | Action::Hotkey { .. })
    }

    /// Short human-readable form, used in the pill, traces and keyword gating.
    pub fn describe(&self) -> String {
        match self {
            Action::Annotate { label, .. } => format!("annotate \"{label}\""),
            Action::Click { x, y, button, count } => format!("{button:?} click x{count} at ({x}, {y})").to_lowercase(),
            Action::TypeText { text } => format!("type \"{text}\""),
            Action::Scroll { x, y, dx, dy } => format!("scroll ({dx}, {dy}) at ({x}, {y})"),
            Action::Hotkey { keys } => format!("press {}", keys.join("+")),
            Action::Wait { ms } => format!("wait {ms} ms"),
            Action::AskConfirm { reason, pending_action } => {
                format!("confirm: {reason} ({})", pending_action.describe())
            }
            Action::Done { summary } => format!("done: {summary}"),
        }
    }
}

/// Maps the many spellings models use onto one key vocabulary:
/// modifiers `ctrl alt shift win`, named keys (`enter escape tab backspace delete space
/// up down left right home end pageup pagedown insert f1..f24`) or a single character.
pub fn canonical_key(raw: &str) -> String {
    let k = raw.trim().to_lowercase();
    match k.as_str() {
        "control" | "ctl" | "lctrl" | "rctrl" => "ctrl",
        "option" | "menu" | "lalt" | "ralt" => "alt",
        "cmd" | "command" | "meta" | "super" | "windows" | "lwin" | "rwin" => "win",
        "return" | "ret" => "enter",
        "esc" => "escape",
        "del" => "delete",
        "back" | "bksp" => "backspace",
        "spacebar" | " " => "space",
        "pgup" | "page_up" | "prior" => "pageup",
        "pgdn" | "page_down" | "next" => "pagedown",
        "ins" => "insert",
        "arrowup" | "arrow_up" => "up",
        "arrowdown" | "arrow_down" => "down",
        "arrowleft" | "arrow_left" => "left",
        "arrowright" | "arrow_right" => "right",
        _ => return k,
    }
    .to_string()
}

/// Injects input. Windows uses `SendInput`; elsewhere injection is unavailable.
pub trait InputBackend: Send {
    fn click(&mut self, x: i32, y: i32, button: Button, count: u8) -> Result<()>;
    fn type_text(&mut self, text: &str) -> Result<()>;
    fn scroll(&mut self, x: i32, y: i32, dx: i32, dy: i32) -> Result<()>;
    fn hotkey(&mut self, keys: &[String]) -> Result<()>;
}

/// Runs input actions, honoring dry-run / guide-only and the shared abort flag.
pub struct ToolExecutor {
    input: Box<dyn InputBackend>,
    pub dry_run: bool,
    pub guide_only: bool,
    abort: Arc<AtomicBool>,
}

impl ToolExecutor {
    pub fn new(input: Box<dyn InputBackend>, abort: Arc<AtomicBool>) -> Self {
        Self { input, dry_run: false, guide_only: false, abort }
    }

    /// Whether `a` would actually touch the mouse/keyboard right now.
    pub fn will_inject(&self, a: &Action) -> bool {
        a.is_input() && !self.dry_run && !self.guide_only
    }

    /// Injects `a` if allowed. Returns whether input was sent; non-input actions are no-ops
    /// here (the overlay draws annotations, the step loop handles wait/confirm/done).
    pub fn execute(&mut self, a: &Action) -> Result<bool> {
        if !self.will_inject(a) {
            return Ok(false);
        }
        if self.abort.load(Ordering::SeqCst) {
            bail!("aborted by user");
        }
        match a {
            Action::Click { x, y, button, count } => self.input.click(*x, *y, *button, *count)?,
            Action::TypeText { text } => self.input.type_text(text)?,
            Action::Scroll { x, y, dx, dy } => self.input.scroll(*x, *y, *dx, *dy)?,
            Action::Hotkey { keys } => self.input.hotkey(keys)?,
            _ => unreachable!("is_input covers only these"),
        }
        Ok(true)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Records injected calls for assertions.
    #[derive(Clone, Default)]
    pub struct Recorder(pub Arc<Mutex<Vec<String>>>);

    impl InputBackend for Recorder {
        fn click(&mut self, x: i32, y: i32, button: Button, count: u8) -> Result<()> {
            self.0.lock().unwrap().push(format!("click {x} {y} {button:?} {count}"));
            Ok(())
        }
        fn type_text(&mut self, text: &str) -> Result<()> {
            self.0.lock().unwrap().push(format!("type {text}"));
            Ok(())
        }
        fn scroll(&mut self, x: i32, y: i32, dx: i32, dy: i32) -> Result<()> {
            self.0.lock().unwrap().push(format!("scroll {x} {y} {dx} {dy}"));
            Ok(())
        }
        fn hotkey(&mut self, keys: &[String]) -> Result<()> {
            self.0.lock().unwrap().push(format!("hotkey {}", keys.join("+")));
            Ok(())
        }
    }

    fn click() -> Action {
        Action::Click { x: 10, y: 20, button: Button::Left, count: 1 }
    }

    #[test]
    fn executes_injects_and_respects_modes_and_abort() {
        let rec = Recorder::default();
        let abort = Arc::new(AtomicBool::new(false));
        let mut ex = ToolExecutor::new(Box::new(rec.clone()), abort.clone());
        assert!(ex.execute(&click()).unwrap());
        assert!(!ex.execute(&Action::Wait { ms: 5 }).unwrap());

        ex.dry_run = true;
        assert!(!ex.execute(&click()).unwrap());
        ex.dry_run = false;
        ex.guide_only = true;
        assert!(!ex.execute(&Action::TypeText { text: "x".into() }).unwrap());
        ex.guide_only = false;

        abort.store(true, Ordering::SeqCst);
        assert!(ex.execute(&click()).is_err());
        assert_eq!(*rec.0.lock().unwrap(), vec!["click 10 20 Left 1"]);
    }

    #[test]
    fn canonical_keys_and_serde_shape() {
        let keys: Vec<_> = ["Control", "RETURN", "Esc", "cmd", "PgDn", "c"].iter().map(|k| canonical_key(k)).collect();
        assert_eq!(keys, ["ctrl", "enter", "escape", "win", "pagedown", "c"]);
        let json = serde_json::to_string(&click()).unwrap();
        assert_eq!(json, r#"{"tool":"click","x":10,"y":20,"button":"left","count":1}"#);
        assert_eq!(serde_json::from_str::<Action>(r#"{"tool":"click","x":10,"y":20}"#).unwrap(), click());
    }
}

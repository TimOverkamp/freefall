use crate::config::SttKind;
use crate::control::tools::Action;
use serde::Serialize;
use tokio::sync::broadcast;

/// Agent state shown by the Live Pill dot and the Dev header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentState {
    Idle,
    Listening,
    Thinking,
    Acting,
    Paused,
    Confirm,
}

/// Everything the Live and Dev views render. Emitted to the webview as the `ff` event.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    State {
        state: AgentState,
    },
    MicLevel {
        rms: f32,
    },
    Vad {
        speaking: bool,
    },
    Transcript {
        text: String,
        is_final: bool,
        language: Option<String>,
        latency_ms: Option<u64>,
    },
    /// `jpeg` (base64) is only attached to frames actually sent to the model; `width`/`height`
    /// are its pixel size and `screen` = `[x, y, w, h]` of the captured monitor in desktop pixels.
    Frame {
        width: u32,
        height: u32,
        screen: (i32, i32, u32, u32),
        diff: f32,
        sent: bool,
        sent_count: u64,
        skipped_count: u64,
        jpeg: Option<String>,
    },
    Uia {
        tree: String,
    },
    Reasoning {
        delta: String,
    },
    AgentText {
        delta: String,
    },
    RawOutput {
        text: String,
    },
    /// Action coordinates are physical desktop pixels. `executed` is false for dry-run / guide-only.
    Action {
        action: Action,
        executed: bool,
        note: String,
    },
    Confirm {
        reason: String,
        action: Action,
    },
    ToolResult {
        ok: bool,
        message: String,
    },
    /// Per-step latency waterfall: `(stage, ms)` in order, e.g. VAD → STT → Capture → TTFT → Decode → Act → Settle.
    Timing {
        step: u32,
        stages: Vec<(String, u64)>,
    },
    Settings(Settings),
    Error {
        message: String,
    },
}

/// Live controls snapshot (also returned by the `get_settings` command).
#[derive(Debug, Clone, Serialize)]
pub struct Settings {
    pub stt: SttKind,
    pub profile: String,
    pub profiles: Vec<String>,
    pub dry_run: bool,
    pub guide_only: bool,
    pub listening: bool,
}

/// Typed event bus feeding the webviews and the JSONL trace recorder.
#[derive(Clone)]
pub struct Bus(broadcast::Sender<Event>);

impl Bus {
    pub fn new() -> Self {
        Self(broadcast::channel(1024).0)
    }

    /// Fire-and-forget; no subscribers is fine.
    pub fn emit(&self, e: Event) {
        let _ = self.0.send(e);
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.0.subscribe()
    }

    pub fn state(&self, state: AgentState) {
        self.emit(Event::State { state });
    }

    pub fn error(&self, message: impl ToString) {
        self.emit(Event::Error { message: message.to_string() });
    }
}

impl Default for Bus {
    fn default() -> Self {
        Self::new()
    }
}

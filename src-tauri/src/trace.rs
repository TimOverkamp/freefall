//! Session trace: every bus event with a timestamp, exportable as JSONL.

use crate::events::{Bus, Event};
use anyhow::Result;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub struct Trace {
    start: Instant,
    lines: Mutex<Vec<Value>>,
}

impl Trace {
    pub fn new() -> Self {
        Self { start: Instant::now(), lines: Mutex::new(Vec::new()) }
    }

    /// Mic levels and token deltas are dropped (raw_output keeps the full text); frame JPEGs
    /// are dropped to keep traces small.
    pub fn record(&self, e: &Event) {
        if matches!(e, Event::MicLevel { .. } | Event::Reasoning { .. }) {
            return;
        }
        let mut v = serde_json::to_value(e).unwrap_or(Value::Null);
        if let Some(jpeg) = v.get_mut("jpeg") {
            *jpeg = Value::Null;
        }
        let line = json!({ "t_ms": self.start.elapsed().as_millis() as u64, "event": v });
        self.lines.lock().unwrap().push(line);
    }

    /// Writes `dir/session-<unix seconds>.jsonl` and returns its path.
    pub fn export(&self, dir: &Path) -> Result<PathBuf> {
        std::fs::create_dir_all(dir)?;
        let secs = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let path = dir.join(format!("session-{secs}.jsonl"));
        let body: String = self.lines.lock().unwrap().iter().map(|l| format!("{l}\n")).collect();
        std::fs::write(&path, body)?;
        Ok(path)
    }

    /// Records everything published on `bus` until the bus is dropped.
    pub fn attach(self: &Arc<Self>, bus: &Bus) {
        let (me, mut rx) = (self.clone(), bus.subscribe());
        tauri::async_runtime::spawn(async move {
            use tokio::sync::broadcast::error::RecvError;
            loop {
                match rx.recv().await {
                    Ok(e) => me.record(&e),
                    Err(RecvError::Lagged(_)) => continue,
                    Err(RecvError::Closed) => break,
                }
            }
        });
    }
}

impl Default for Trace {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::AgentState;

    #[test]
    fn exports_jsonl_without_noise_or_images() {
        let t = Trace::new();
        t.record(&Event::State { state: AgentState::Thinking });
        t.record(&Event::MicLevel { rms: 0.2 });
        t.record(&Event::Reasoning { delta: "tok".into() });
        t.record(&Event::Frame {
            width: 2,
            height: 2,
            screen: (0, 0, 4, 4),
            diff: 0.5,
            sent: true,
            sent_count: 1,
            skipped_count: 0,
            jpeg: Some("AAAA".into()),
        });
        let dir = std::env::temp_dir().join(format!("freefall-trace-{}", std::process::id()));
        let path = t.export(&dir).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["event"]["type"], "state");
        assert_eq!(lines[0]["event"]["state"], "thinking");
        assert_eq!(lines[1]["event"]["jpeg"], Value::Null);
        assert_eq!(lines[1]["event"]["screen"], json!([0, 0, 4, 4]));
        assert!(path.extension().unwrap() == "jsonl");
        std::fs::remove_dir_all(dir).unwrap();
    }
}

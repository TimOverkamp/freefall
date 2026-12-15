//! TtsProvider trait. The MVP stays text-only (`noop`); Piper / Kokoro slot in here in v2.

use anyhow::Result;

pub trait TtsProvider: Send + Sync {
    /// Speaks `text`; implementations must stop promptly when barge-in calls [`TtsProvider::stop`].
    fn speak(&self, text: &str) -> Result<()>;
    fn stop(&self);
}

/// Keeps the Live Pill text-only.
pub struct Noop;

impl TtsProvider for Noop {
    fn speak(&self, _: &str) -> Result<()> {
        Ok(())
    }
    fn stop(&self) {}
}

/// `tts.provider`: only "none"/"noop" exist in the MVP.
pub fn create(provider: &str) -> Result<Box<dyn TtsProvider>> {
    match provider {
        "none" | "noop" => Ok(Box::new(Noop)),
        other => anyhow::bail!("tts.provider `{other}` is reserved for v2; use \"none\""),
    }
}

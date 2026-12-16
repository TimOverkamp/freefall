use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

/// The shipped example doubles as the built-in defaults, so the two can never drift.
pub const EXAMPLE: &str = include_str!("../../config.example.toml");

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Config {
    pub app: App,
    pub capture: Capture,
    pub audio: Audio,
    pub stt: Stt,
    pub brain: Brain,
    pub tts: Tts,
    pub safety: Safety,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct App {
    pub default_mode: Mode,
    pub toggle_mode_hotkey: String,
    pub listen_hotkey: String,
    pub pause_hotkey: String,
    pub physical_mouse_abort_px: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Minimal Live overlay (named "prod" in config for compatibility with the docs).
    Prod,
    Dev,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Capture {
    pub monitor: String,
    pub ring_buffer_fps: u32,
    pub diff_threshold: f32,
    pub max_width: u32,
    pub settle_delay_ms: u64,
    pub use_uia_tree: bool,
    /// Re-ask the model on a native-resolution crop around each click it proposes.
    #[serde(default = "yes")]
    pub zoom_refine: bool,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Audio {
    pub vad_model: String,
    pub vad_threshold: f32,
    pub min_silence_ms: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SttKind {
    SherpaOnnx,
    OpenaiWs,
    DirectAudio,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Stt {
    pub provider: SttKind,
    pub language: String,
    pub sherpa_onnx: SherpaOnnx,
    pub openai_ws: OpenaiWs,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SherpaOnnx {
    pub model_dir: String,
    pub num_threads: i32,
    pub chunk_ms: u32,
    /// Offline transducer (Parakeet) for final text, and for partials when `model_dir` is empty.
    #[serde(default, alias = "final_model_dir")]
    pub offline_model_dir: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct OpenaiWs {
    pub endpoint: String,
    pub model: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BrainKind {
    OpenaiCompat,
    Acp,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Brain {
    pub provider: BrainKind,
    pub active_profile: String,
    pub max_steps: u32,
    pub profiles: BTreeMap<String, Profile>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Adapter {
    Fara,
    UiTars,
    Gemma,
}

impl Adapter {
    /// Pixel grid the model's image processor resizes to (`patch_size * merge_size`).
    /// Fara1.5 is Qwen3.5 (16 * 2); UI-TARS-1.5 is Qwen2.5-VL (14 * 2); Gemma uses 0-1000 coordinates.
    pub fn patch(self) -> u32 {
        match self {
            Adapter::UiTars => 28,
            Adapter::Fara | Adapter::Gemma => 32,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Profile {
    pub endpoint: String,
    pub model: String,
    pub api_key: String,
    pub role: String,
    pub adapter: Adapter,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Tts {
    pub provider: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Safety {
    pub dry_run: bool,
    pub guide_only: bool,
    pub confirm_all_clicks: bool,
    pub confirm_risky_actions: bool,
    pub risky_keywords: Vec<String>,
}

impl Config {
    pub fn parse(text: &str) -> Result<Self> {
        let cfg: Config = toml::from_str(text).context("invalid config TOML")?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Loads `path` when it exists, otherwise the built-in example defaults.
    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::parse(&text).with_context(|| format!("loading {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::parse(EXAMPLE),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    fn validate(&self) -> Result<()> {
        if !self.brain.profiles.contains_key(&self.brain.active_profile) {
            bail!("brain.active_profile `{}` has no [brain.profiles.*] entry", self.brain.active_profile);
        }
        if !(0.0..=1.0).contains(&self.capture.diff_threshold) {
            bail!("capture.diff_threshold must be within 0..=1");
        }
        if self.capture.max_width < 64 || self.capture.ring_buffer_fps == 0 {
            bail!("capture.max_width must be >= 64 and ring_buffer_fps > 0");
        }
        Ok(())
    }

    pub fn active_profile(&self) -> &Profile {
        &self.brain.profiles[&self.brain.active_profile]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_parses_with_expected_defaults() {
        let c = Config::parse(EXAMPLE).unwrap();
        assert_eq!(c.app.default_mode, Mode::Dev);
        assert_eq!(c.app.physical_mouse_abort_px, 0);
        assert_eq!(c.stt.provider, SttKind::SherpaOnnx);
        assert_eq!(c.brain.active_profile, "fara");
        assert_eq!(c.brain.profiles.len(), 3);
        assert_eq!(c.brain.profiles["ui_tars"].adapter, Adapter::UiTars);
        assert!(c.safety.confirm_risky_actions && !c.safety.dry_run);
        assert!(c.safety.risky_keywords.iter().any(|k| k == "rm "));
    }

    #[test]
    fn rejects_unknown_active_profile_and_bad_threshold() {
        let bad = EXAMPLE.replace("active_profile = \"fara\"", "active_profile = \"nope\"");
        assert!(Config::parse(&bad).is_err());
        let bad = EXAMPLE.replace("diff_threshold = 0.03", "diff_threshold = 3.0");
        assert!(Config::parse(&bad).is_err());
    }

    #[test]
    fn missing_file_falls_back_to_example() {
        let c = Config::load(Path::new("/definitely/not/here/config.toml")).unwrap();
        assert_eq!(c.capture.max_width, 1920);
    }
}

//! WASAPI microphone capture + Silero VAD + barge-in signal.

use crate::config::Audio;
use anyhow::{Context, Result};
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Sender;
use std::thread::JoinHandle;

pub const SAMPLE_RATE: u32 = 16_000;
/// Speech before VAD fires is kept so streaming STT hears the first syllable.
const PREROLL_SAMPLES: usize = SAMPLE_RATE as usize * 3 / 10;

/// Captures the default microphone as 16 kHz mono f32 in ~32 ms chunks until `stop` is set.
pub fn start_capture(tx: Sender<Vec<f32>>, stop: Arc<AtomicBool>) -> Result<JoinHandle<()>> {
    #[cfg(windows)]
    return win::start_capture(tx, stop);
    #[cfg(not(windows))]
    {
        let _ = (tx, stop);
        anyhow::bail!("microphone capture requires Windows (WASAPI)")
    }
}

/// Root-mean-square level of a chunk, for the Dev mic meter.
pub fn rms(chunk: &[f32]) -> f32 {
    if chunk.is_empty() {
        return 0.0;
    }
    (chunk.iter().map(|s| s * s).sum::<f32>() / chunk.len() as f32).sqrt()
}

/// Per-chunk speech decision (Silero in production, scripted in tests).
pub trait Detector: Send {
    fn is_speech(&mut self, chunk: &[f32]) -> bool;
}

/// Silero VAD via sherpa-onnx; its own hysteresis (`min_silence_ms`) smooths the decision.
pub struct Silero(sherpa_onnx::VoiceActivityDetector);

impl Silero {
    pub fn new(cfg: &Audio) -> Result<Self> {
        let mut c = sherpa_onnx::VadModelConfig::default();
        c.silero_vad.model = Some(cfg.vad_model.clone());
        c.silero_vad.threshold = cfg.vad_threshold;
        c.silero_vad.min_silence_duration = cfg.min_silence_ms as f32 / 1000.0;
        c.silero_vad.min_speech_duration = 0.25;
        c.silero_vad.window_size = 512;
        c.silero_vad.max_speech_duration = 30.0;
        c.sample_rate = SAMPLE_RATE as i32;
        c.num_threads = 1;
        let vad = sherpa_onnx::VoiceActivityDetector::create(&c, 60.0)
            .with_context(|| format!("loading Silero VAD from {}", cfg.vad_model))?;
        Ok(Self(vad))
    }
}

impl Detector for Silero {
    fn is_speech(&mut self, chunk: &[f32]) -> bool {
        self.0.accept_waveform(chunk);
        // We only use the live flag; drop finished segments so the buffer never grows.
        while !self.0.is_empty() {
            self.0.pop();
        }
        self.0.detected()
    }
}

#[derive(Debug, PartialEq)]
pub enum VadEvent {
    /// Speech began (barge-in signal); carries pre-roll + this chunk.
    Start(Vec<f32>),
    Speech(Vec<f32>),
    End,
}

/// Turns per-chunk speech decisions into utterance boundaries.
pub struct Segmenter<D> {
    det: D,
    preroll: VecDeque<f32>,
    speaking: bool,
}

impl<D: Detector> Segmenter<D> {
    pub fn new(det: D) -> Self {
        Self { det, preroll: VecDeque::with_capacity(PREROLL_SAMPLES), speaking: false }
    }

    pub fn push(&mut self, chunk: &[f32]) -> Option<VadEvent> {
        let speech = self.det.is_speech(chunk);
        match (self.speaking, speech) {
            (false, true) => {
                self.speaking = true;
                let mut audio: Vec<f32> = self.preroll.drain(..).collect();
                audio.extend_from_slice(chunk);
                Some(VadEvent::Start(audio))
            }
            (true, true) => Some(VadEvent::Speech(chunk.to_vec())),
            (true, false) => {
                self.speaking = false;
                Some(VadEvent::End)
            }
            (false, false) => {
                self.preroll.extend(chunk);
                let excess = self.preroll.len().saturating_sub(PREROLL_SAMPLES);
                self.preroll.drain(..excess);
                None
            }
        }
    }
}

#[cfg(windows)]
mod win {
    use anyhow::{Result, bail};
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::sync::mpsc::Sender;
    use std::thread::JoinHandle;

    pub fn start_capture(_tx: Sender<Vec<f32>>, _stop: Arc<AtomicBool>) -> Result<JoinHandle<()>> {
        bail!("TODO(win): WASAPI capture")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scripted(Vec<bool>);
    impl Detector for Scripted {
        fn is_speech(&mut self, _: &[f32]) -> bool {
            self.0.remove(0)
        }
    }

    #[test]
    fn segments_with_preroll_and_bounded_buffer() {
        let mut s = Segmenter::new(Scripted(vec![false; 20].into_iter().chain([true, true, false]).collect()));
        let chunk = vec![0.1f32; 512];
        for _ in 0..20 {
            assert_eq!(s.push(&chunk), None);
        }
        match s.push(&[0.5; 512]) {
            Some(VadEvent::Start(a)) => assert_eq!(a.len(), PREROLL_SAMPLES + 512),
            e => panic!("{e:?}"),
        }
        assert_eq!(s.push(&[0.5; 4]), Some(VadEvent::Speech(vec![0.5; 4])));
        assert_eq!(s.push(&chunk), Some(VadEvent::End));
    }

    #[test]
    fn rms_level() {
        assert_eq!(rms(&[]), 0.0);
        assert!((rms(&[0.5, -0.5]) - 0.5).abs() < 1e-6);
    }
}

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
    use super::SAMPLE_RATE;
    use anyhow::{Context, Result, anyhow};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{self, Sender};
    use std::thread::JoinHandle;
    use std::time::Duration;
    use windows::Win32::Media::Audio::*;
    use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};

    const CHUNK: usize = 512;
    /// mmreg.h `WAVE_FORMAT_IEEE_FLOAT`; saves pulling in the whole Win32_Media_Multimedia feature.
    const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;

    pub fn start_capture(tx: Sender<Vec<f32>>, stop: Arc<AtomicBool>) -> Result<JoinHandle<()>> {
        let (ready, ready_rx) = mpsc::channel();
        let handle = std::thread::Builder::new().name("mic".into()).spawn(move || match open() {
            Ok((client, capture)) => {
                let _ = ready.send(Ok(()));
                if let Err(e) = pump(&capture, &tx, &stop) {
                    eprintln!("mic capture stopped: {e}");
                }
                let _ = unsafe { client.Stop() };
            }
            Err(e) => {
                let _ = ready.send(Err(e));
            }
        })?;
        ready_rx.recv().map_err(|_| anyhow!("mic thread died during init"))??;
        Ok(handle)
    }

    fn open() -> Result<(IAudioClient, IAudioCaptureClient)> {
        // AUTOCONVERTPCM makes the shared-mode engine resample/downmix to our 16 kHz mono f32.
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_IEEE_FLOAT,
            nChannels: 1,
            nSamplesPerSec: SAMPLE_RATE,
            nAvgBytesPerSec: SAMPLE_RATE * 4,
            nBlockAlign: 4,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        let flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        // SAFETY: plain COM calls on this freshly COM-initialized thread; `format` outlives Initialize.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().context("CoInitializeEx")?;
            let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let device = devices.GetDefaultAudioEndpoint(eCapture, eConsole).context("no default microphone")?;
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None).context("activating IAudioClient")?;
            // 200 ms engine buffer (100 ns units) gives plenty of slack for the 10 ms poll.
            client
                .Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 2_000_000, 0, &format, None)
                .context("IAudioClient::Initialize (16 kHz mono f32)")?;
            let capture: IAudioCaptureClient = client.GetService()?;
            client.Start().context("IAudioClient::Start")?;
            Ok((client, capture))
        }
    }

    /// Polls WASAPI every ~10 ms and forwards 512-sample chunks until `stop` or the receiver hangs up.
    fn pump(capture: &IAudioCaptureClient, tx: &Sender<Vec<f32>>, stop: &AtomicBool) -> windows::core::Result<()> {
        let mut pending: Vec<f32> = Vec::with_capacity(CHUNK * 4);
        while !stop.load(Ordering::Relaxed) {
            while unsafe { capture.GetNextPacketSize() }? > 0 {
                let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0u32, 0u32);
                unsafe { capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None) }?;
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 {
                    pending.resize(pending.len() + frames as usize, 0.0);
                } else {
                    // SAFETY: GetBuffer yielded `frames` mono f32 samples at `data`, valid until ReleaseBuffer.
                    pending
                        .extend_from_slice(unsafe { std::slice::from_raw_parts(data as *const f32, frames as usize) });
                }
                unsafe { capture.ReleaseBuffer(frames) }?;
            }
            while pending.len() >= CHUNK {
                if tx.send(pending.drain(..CHUNK).collect()).is_err() {
                    return Ok(());
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(())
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

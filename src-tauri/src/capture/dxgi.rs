//! Desktop Duplication ring buffer + pixel-diff gate.

use anyhow::Result;
use image::{ImageBuffer, Rgb, codecs::jpeg::JpegEncoder, imageops};
use std::collections::VecDeque;
use std::sync::Arc;

/// One captured monitor frame: tightly packed top-down BGRA, `origin` = monitor's desktop offset.
#[derive(Clone)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub origin: (i32, i32),
    pub bgra: Vec<u8>,
}

/// A frame source polled by the capture thread.
pub trait FrameSource: Send {
    /// Waits up to `timeout_ms` for a new frame; `Ok(None)` means the screen did not change.
    fn grab(&mut self, timeout_ms: u32) -> Result<Option<Frame>>;
}

/// Opens DXGI Desktop Duplication on `monitor` ("primary" or a 0-based output index).
pub fn open(monitor: &str) -> Result<Box<dyn FrameSource>> {
    #[cfg(windows)]
    return win::open(monitor);
    #[cfg(not(windows))]
    anyhow::bail!("screen capture requires Windows (monitor `{monitor}`)")
}

/// The JPEG actually sent to the model plus the mapping back to desktop pixels.
#[derive(Clone, Debug)]
pub struct Encoded {
    pub jpeg: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub screen_w: u32,
    pub screen_h: u32,
    pub origin: (i32, i32),
}

impl Encoded {
    /// Image-pixel point → desktop pixel point.
    pub fn to_screen(&self, x: f64, y: f64) -> (i32, i32) {
        let sx = (x * self.screen_w as f64 / self.width as f64).clamp(0.0, self.screen_w as f64 - 1.0);
        let sy = (y * self.screen_h as f64 / self.height as f64).clamp(0.0, self.screen_h as f64 - 1.0);
        (self.origin.0 + sx.round() as i32, self.origin.1 + sy.round() as i32)
    }
}

/// Qwen-VL style models resize to multiples of 28; matching that keeps their pixel coords exact.
const PATCH: u32 = 28;

/// Size after downscaling to `max_width`, rounded to multiples of [`PATCH`].
pub fn target_size(w: u32, h: u32, max_width: u32) -> (u32, u32) {
    let scale = (max_width as f64 / w as f64).min(1.0);
    let round = |v: f64| ((v / PATCH as f64).round() as u32).max(1) * PATCH;
    (round(w as f64 * scale), round(h as f64 * scale))
}

/// Downscales and JPEG-encodes `f` for the vision model.
pub fn encode(f: &Frame, max_width: u32) -> Result<Encoded> {
    let rgb: Vec<u8> = f.bgra.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0]]).collect();
    let img = ImageBuffer::<Rgb<u8>, _>::from_raw(f.width, f.height, rgb)
        .ok_or_else(|| anyhow::anyhow!("frame buffer size mismatch"))?;
    let (w, h) = target_size(f.width, f.height, max_width);
    let small = imageops::resize(&img, w, h, imageops::FilterType::Triangle);
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, 80).encode_image(&small)?;
    Ok(Encoded { jpeg, width: w, height: h, screen_w: f.width, screen_h: f.height, origin: f.origin })
}

/// Fraction (0..=1) of sampled pixels whose color changed noticeably between two frames.
pub fn diff_fraction(a: &Frame, b: &Frame) -> f32 {
    if a.width != b.width || a.height != b.height {
        return 1.0;
    }
    const STEP: usize = 4; // sample every 4th pixel in x and y
    const TOLERANCE: u8 = 24; // ignore dithering / subpixel AA noise
    let (w, h) = (a.width as usize, a.height as usize);
    let (mut changed, mut total) = (0u32, 0u32);
    for y in (0..h).step_by(STEP) {
        for x in (0..w).step_by(STEP) {
            let i = (y * w + x) * 4;
            total += 1;
            if (0..3).any(|c| a.bgra[i + c].abs_diff(b.bgra[i + c]) > TOLERANCE) {
                changed += 1;
            }
        }
    }
    if total == 0 { 0.0 } else { changed as f32 / total as f32 }
}

/// Rolling buffer of recent frames plus the diff gate against the last frame sent to the model.
pub struct Ring {
    frames: VecDeque<Arc<Frame>>,
    cap: usize,
    last_sent: Option<Arc<Frame>>,
    pub threshold: f32,
    pub sent: u64,
    pub skipped: u64,
}

impl Ring {
    pub fn new(cap: usize, threshold: f32) -> Self {
        Self { frames: VecDeque::with_capacity(cap), cap: cap.max(1), last_sent: None, threshold, sent: 0, skipped: 0 }
    }

    pub fn push(&mut self, f: Frame) {
        if self.frames.len() == self.cap {
            self.frames.pop_front();
        }
        self.frames.push_back(Arc::new(f));
    }

    pub fn latest(&self) -> Option<Arc<Frame>> {
        self.frames.back().cloned()
    }

    /// Diff of the latest frame against the last sent one (1.0 if nothing was sent yet).
    pub fn pending_diff(&self) -> f32 {
        match (self.latest(), &self.last_sent) {
            (Some(l), Some(s)) => diff_fraction(&l, s),
            (Some(_), None) => 1.0,
            _ => 0.0,
        }
    }

    /// Gate for monitoring: true when the screen changed enough to justify a model step.
    pub fn changed(&self) -> bool {
        self.pending_diff() >= self.threshold
    }

    /// Takes the latest frame for a model step. Speech/settle triggers pass `force` and always send.
    pub fn take(&mut self, force: bool) -> Option<(Arc<Frame>, f32)> {
        let diff = self.pending_diff();
        let latest = self.latest()?;
        if force || diff >= self.threshold {
            self.sent += 1;
            self.last_sent = Some(latest.clone());
            Some((latest, diff))
        } else {
            self.skipped += 1;
            None
        }
    }
}

#[cfg(windows)]
mod win {
    use super::FrameSource;
    use anyhow::{Result, bail};

    pub fn open(monitor: &str) -> Result<Box<dyn FrameSource>> {
        bail!("TODO(win): DXGI capture for {monitor}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: u32, h: u32, v: u8) -> Frame {
        Frame { width: w, height: h, origin: (0, 0), bgra: vec![v; (w * h * 4) as usize] }
    }

    #[test]
    fn diff_detects_changes_above_tolerance() {
        let a = solid(64, 64, 10);
        assert_eq!(diff_fraction(&a, &a), 0.0);
        assert_eq!(diff_fraction(&a, &solid(64, 64, 20)), 0.0); // within tolerance
        assert_eq!(diff_fraction(&a, &solid(64, 64, 200)), 1.0);
        let mut half = a.clone();
        half.bgra[..(64 * 32 * 4)].fill(255); // top half
        assert!((diff_fraction(&a, &half) - 0.5).abs() < 0.01);
        assert_eq!(diff_fraction(&a, &solid(32, 64, 10)), 1.0);
    }

    #[test]
    fn ring_gates_sends_and_counts() {
        let mut r = Ring::new(3, 0.03);
        assert!(r.take(false).is_none() && r.skipped == 0); // empty
        r.push(solid(32, 32, 0));
        assert!(r.take(false).is_some()); // first frame always differs
        r.push(solid(32, 32, 0));
        assert!(!r.changed());
        assert!(r.take(false).is_none());
        assert!(r.take(true).is_some()); // speech trigger forces a send
        r.push(solid(32, 32, 255));
        assert!(r.changed());
        for _ in 0..5 {
            r.push(solid(32, 32, 1));
        }
        assert_eq!(r.frames.len(), 3);
        assert_eq!((r.sent, r.skipped), (2, 1));
    }

    #[test]
    fn encode_downscales_to_patch_multiples_and_maps_back() {
        assert_eq!(target_size(2560, 1440, 1280), (1288, 728));
        assert_eq!(target_size(800, 600, 1280), (812, 588));
        let mut f = solid(1920, 1080, 128);
        f.origin = (-1920, 0);
        let e = encode(&f, 1280).unwrap();
        assert_eq!((e.width, e.height), (1288, 728));
        assert_eq!(&e.jpeg[..2], &[0xFF, 0xD8]);
        assert_eq!(e.to_screen(644.0, 364.0), (-1920 + 960, 540));
        assert_eq!(e.to_screen(5000.0, -3.0), (-1, 0)); // clamped onto the monitor
    }
}

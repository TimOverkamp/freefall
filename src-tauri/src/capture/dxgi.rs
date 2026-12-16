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

    /// Inverse of [`Self::to_screen`]: physical desktop px → pixel in this frame.
    pub fn to_image(&self, x: i32, y: i32) -> (f64, f64) {
        let ix = (x - self.origin.0) as f64 * self.width as f64 / self.screen_w as f64;
        let iy = (y - self.origin.1) as f64 * self.height as f64 / self.screen_h as f64;
        (ix, iy)
    }
}

/// Size after downscaling to `max_width`, rounded to multiples of `patch`. Qwen-VL style models
/// resize to multiples of their patch grid (28 for Qwen2.5-VL, 32 for Qwen3.x); sending exactly
/// that size keeps their pixel coordinates in our frame instead of a silently resized one.
pub fn target_size(w: u32, h: u32, max_width: u32, patch: u32) -> (u32, u32) {
    let scale = (max_width as f64 / w as f64).min(1.0);
    let round = |v: f64| ((v / patch as f64).round() as u32).max(1) * patch;
    (round(w as f64 * scale), round(h as f64 * scale))
}

/// Copies the desktop-px rectangle `(x, y, w, h)` out of `f`, clamped to the frame.
pub fn crop(f: &Frame, x: i32, y: i32, w: u32, h: u32) -> Frame {
    let w = w.clamp(1, f.width);
    let h = h.clamp(1, f.height);
    let lx = (x - f.origin.0).clamp(0, (f.width - w) as i32) as u32;
    let ly = (y - f.origin.1).clamp(0, (f.height - h) as i32) as u32;
    let mut bgra = Vec::with_capacity((w * h * 4) as usize);
    for row in ly..ly + h {
        let start = ((row * f.width + lx) * 4) as usize;
        bgra.extend_from_slice(&f.bgra[start..start + (w * 4) as usize]);
    }
    Frame { width: w, height: h, origin: (f.origin.0 + lx as i32, f.origin.1 + ly as i32), bgra }
}

/// Downscales and JPEG-encodes `f` for the vision model.
pub fn encode(f: &Frame, max_width: u32, patch: u32) -> Result<Encoded> {
    let rgb: Vec<u8> = f.bgra.as_chunks::<4>().0.iter().flat_map(|p| [p[2], p[1], p[0]]).collect();
    let img = ImageBuffer::<Rgb<u8>, _>::from_raw(f.width, f.height, rgb)
        .ok_or_else(|| anyhow::anyhow!("frame buffer size mismatch"))?;
    let (w, h) = target_size(f.width, f.height, max_width, patch);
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
    use super::{Frame, FrameSource};
    use anyhow::{Context, Result, bail};
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
    use windows::Win32::Graphics::Dxgi::*;
    use windows::core::Interface;

    struct Duplication {
        device: ID3D11Device,
        ctx: ID3D11DeviceContext,
        output: IDXGIOutput1,
        /// `None` after `DXGI_ERROR_ACCESS_LOST` until re-created.
        dup: Option<IDXGIOutputDuplication>,
        staging: Option<(ID3D11Texture2D, u32, u32)>,
    }

    // SAFETY: D3D11 devices/DXGI objects are free-threaded; the immediate context is only touched by
    // whichever single thread currently owns this source.
    unsafe impl Send for Duplication {}

    pub fn open(monitor: &str) -> Result<Box<dyn FrameSource>> {
        let (adapter, output) = find_output(monitor)?;
        let (mut device, mut ctx) = (None, None);
        // SAFETY: out-params are valid locals; D3D_DRIVER_TYPE_UNKNOWN is required with an explicit adapter.
        unsafe {
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut ctx),
            )
        }
        .context("D3D11CreateDevice")?;
        let (device, ctx) = (device.context("no D3D11 device")?, ctx.context("no D3D11 context")?);
        let output: IDXGIOutput1 = output.cast()?;
        let dup = unsafe { output.DuplicateOutput(&device) }.context("DuplicateOutput")?;
        Ok(Box::new(Duplication { device, ctx, output, dup: Some(dup), staging: None }))
    }

    /// `"primary"` = the attached output at desktop origin (0,0); otherwise a 0-based index over all adapters.
    fn find_output(monitor: &str) -> Result<(IDXGIAdapter1, IDXGIOutput)> {
        let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.context("CreateDXGIFactory1")?;
        let mut outputs = Vec::new();
        for adapter in (0..).map_while(|i| unsafe { factory.EnumAdapters1(i) }.ok()) {
            for output in (0..).map_while(|i| unsafe { adapter.EnumOutputs(i) }.ok()) {
                outputs.push((adapter.clone(), output));
            }
        }
        let found = if monitor == "primary" {
            outputs.into_iter().find(|(_, o)| {
                unsafe { o.GetDesc() }.is_ok_and(|d| {
                    let r = d.DesktopCoordinates;
                    d.AttachedToDesktop.as_bool() && r.left == 0 && r.top == 0
                })
            })
        } else {
            let index: usize = monitor
                .parse()
                .with_context(|| format!("monitor must be \"primary\" or an output index, got `{monitor}`"))?;
            outputs.into_iter().nth(index)
        };
        found.with_context(|| format!("no DXGI output for monitor `{monitor}`"))
    }

    impl Duplication {
        fn read(&mut self, info: &DXGI_OUTDUPL_FRAME_INFO, resource: Option<IDXGIResource>) -> Result<Option<Frame>> {
            if info.LastPresentTime == 0 {
                return Ok(None); // cursor-only update
            }
            let texture: ID3D11Texture2D = resource.context("AcquireNextFrame returned no resource")?.cast()?;
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            unsafe { texture.GetDesc(&mut desc) };
            if desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM {
                bail!("unexpected desktop format {:?}", desc.Format);
            }
            // shortcut: rotated (portrait) outputs come back unrotated; DXGI_OUTPUT_DESC.Rotation is ignored.
            let (w, h) = (desc.Width, desc.Height);
            let staging = match &self.staging {
                Some((t, sw, sh)) if (*sw, *sh) == (w, h) => t.clone(),
                _ => {
                    let sd = D3D11_TEXTURE2D_DESC {
                        Usage: D3D11_USAGE_STAGING,
                        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                        BindFlags: 0,
                        MiscFlags: 0,
                        MipLevels: 1,
                        ArraySize: 1,
                        ..desc
                    };
                    let mut t = None;
                    unsafe { self.device.CreateTexture2D(&sd, None, Some(&mut t)) }.context("staging texture")?;
                    let t = t.context("no staging texture")?;
                    self.staging = Some((t.clone(), w, h));
                    t
                }
            };
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            unsafe {
                self.ctx.CopyResource(&staging, &texture);
                self.ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut map))
            }
            .context("mapping staging texture")?;
            let row = w as usize * 4;
            let mut bgra = Vec::with_capacity(row * h as usize);
            for y in 0..h as usize {
                // SAFETY: the mapping holds `h` rows of `RowPitch >= w * 4` bytes until Unmap.
                bgra.extend_from_slice(unsafe {
                    std::slice::from_raw_parts((map.pData as *const u8).add(y * map.RowPitch as usize), row)
                });
            }
            unsafe { self.ctx.Unmap(&staging, 0) };
            let r = unsafe { self.output.GetDesc() }?.DesktopCoordinates;
            Ok(Some(Frame { width: w, height: h, origin: (r.left, r.top), bgra }))
        }
    }

    impl FrameSource for Duplication {
        fn grab(&mut self, timeout_ms: u32) -> Result<Option<Frame>> {
            let Some(dup) = self.dup.clone() else {
                // The lost duplication was released first, as DXGI requires before re-creating.
                let dup = unsafe { self.output.DuplicateOutput(&self.device) };
                self.dup = Some(dup.context("re-creating desktop duplication")?);
                return Ok(None);
            };
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource = None;
            match unsafe { dup.AcquireNextFrame(timeout_ms, &mut info, &mut resource) } {
                Ok(()) => {}
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(None),
                Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => {
                    // Mode change, secure desktop (UAC) or fullscreen switch.
                    drop(dup);
                    self.dup = None;
                    return self.grab(0);
                }
                Err(e) => return Err(e).context("AcquireNextFrame"),
            }
            let frame = self.read(&info, resource);
            let released = unsafe { dup.ReleaseFrame() };
            let frame = frame?;
            released.context("ReleaseFrame")?;
            Ok(frame)
        }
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
        assert_eq!(target_size(2560, 1440, 1280, 28), (1288, 728));
        assert_eq!(target_size(2560, 1440, 1280, 32), (1280, 736));
        assert_eq!(target_size(800, 600, 1280, 28), (812, 588));
        let mut f = solid(1920, 1080, 128);
        f.origin = (-1920, 0);
        let e = encode(&f, 1280, 28).unwrap();
        assert_eq!((e.width, e.height), (1288, 728));
        assert_eq!(&e.jpeg[..2], &[0xFF, 0xD8]);
        assert_eq!(e.to_screen(644.0, 364.0), (-1920 + 960, 540));
        assert_eq!(e.to_image(-1920 + 960, 540), (644.0, 364.0));
        assert_eq!(e.to_screen(5000.0, -3.0), (-1, 0)); // clamped onto the monitor
    }

    #[test]
    fn crop_clamps_to_the_frame_and_keeps_desktop_origin() {
        let mut f = solid(100, 50, 0);
        f.origin = (-100, 0);
        f.bgra[(10 * 100 + 95) * 4] = 7; // pixel (95, 10)
        let c = crop(&f, -10, 5, 20, 10); // wants x -10..10 desktop = 90..110 local: clamps to 80..100
        assert_eq!((c.width, c.height, c.origin), (20, 10, (-20, 5)));
        assert_eq!(c.bgra[(5 * 20 + 15) * 4], 7);
    }
}

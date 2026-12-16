//! Live overlay window styling: click-through + hidden from screen capture.

use anyhow::Result;
use tauri::WebviewWindow;

/// Excludes `window` from capture (`WDA_EXCLUDEFROMCAPTURE`) and, when `click_through`,
/// lets clicks fall through to the desktop. Click-through goes through Tauri, not raw
/// `SetWindowLongPtrW`: tao rewrites `GWL_EXSTYLE` from its own flags on `show()` etc.
pub fn style_overlay(window: &WebviewWindow, click_through: bool) -> Result<()> {
    if click_through {
        window.set_ignore_cursor_events(true)?;
    }
    #[cfg(windows)]
    win::exclude_from_capture(window)?;
    Ok(())
}

/// Starts remembering the last foreground window owned by another process.
pub fn track_foreground() {
    #[cfg(windows)]
    win::track_foreground();
}

/// The window of the app the agent works on (never Freefall's own), for UI Automation.
#[cfg(windows)]
pub fn target_window() -> Option<windows::Win32::Foundation::HWND> {
    win::target_window()
}

/// Hands keyboard focus back to the app the user was in before clicking the pill or Dev window,
/// so the agent's keystrokes land there instead of in Freefall's own input box.
pub fn restore_focus() {
    #[cfg(windows)]
    win::restore_focus();
}

#[cfg(windows)]
mod win {
    use anyhow::Result;
    use std::sync::atomic::{AtomicIsize, Ordering};
    use tauri::WebviewWindow;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
    use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook};
    use windows::Win32::UI::WindowsAndMessaging::{
        EVENT_SYSTEM_FOREGROUND, GW_HWNDNEXT, GWL_EXSTYLE, GetForegroundWindow, GetMessageW, GetTopWindow, GetWindow,
        GetWindowLongPtrW, GetWindowThreadProcessId, IsIconic, IsWindowVisible, MSG, SetForegroundWindow,
        SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
        WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    };

    /// Last foreground app window of another process (0 = none yet).
    static LAST_FOREGROUND: AtomicIsize = AtomicIsize::new(0);

    /// A visible, restored, non-tool, uncloaked window of another process: something the user types into.
    /// Excludes the taskbar (tool window) and dismissed Start/Search/Alt-Tab surfaces (cloaked).
    fn is_app_window(h: HWND) -> bool {
        // SAFETY: read-only user32/dwmapi queries; an invalid handle just yields false/errors.
        unsafe {
            let mut pid = 0;
            GetWindowThreadProcessId(h, Some(&mut pid));
            let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
            let mut cloaked = 0u32;
            let is_cloaked =
                DwmGetWindowAttribute(h, DWMWA_CLOAKED, (&raw mut cloaked).cast(), size_of::<u32>() as u32).is_ok()
                    && cloaked != 0;
            pid != 0
                && pid != std::process::id()
                && IsWindowVisible(h).as_bool()
                && !IsIconic(h).as_bool()
                && ex & WS_EX_TOOLWINDOW.0 as isize == 0
                && !is_cloaked
        }
    }

    fn remember(h: HWND) {
        if is_app_window(h) {
            LAST_FOREGROUND.store(h.0 as isize, Ordering::Relaxed);
        }
    }

    unsafe extern "system" fn on_foreground(_: HWINEVENTHOOK, _: u32, hwnd: HWND, _: i32, _: i32, _: u32, _: u32) {
        remember(hwnd);
    }

    pub fn track_foreground() {
        // SAFETY: plain query; seeds the target for a submit before any app switch.
        remember(unsafe { GetForegroundWindow() });
        std::thread::spawn(|| {
            // SAFETY: out-of-context hook delivered to this thread's message loop.
            unsafe {
                let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
                let hook = SetWinEventHook(
                    EVENT_SYSTEM_FOREGROUND,
                    EVENT_SYSTEM_FOREGROUND,
                    None,
                    Some(on_foreground),
                    0,
                    0,
                    flags,
                );
                if hook.is_invalid() {
                    return eprintln!("foreground tracking unavailable");
                }
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).0 > 0 {}
            }
        });
    }

    /// The app the agent works on: the foreground window unless it is Freefall's own, else the
    /// tracked last app window, else the highest non-topmost app window in z-order.
    pub fn target_window() -> Option<HWND> {
        // SAFETY: plain queries; every handle is checked by is_app_window before use.
        unsafe {
            let fg = GetForegroundWindow();
            if is_app_window(fg) {
                return Some(fg);
            }
            let last = HWND(LAST_FOREGROUND.load(Ordering::Relaxed) as *mut _);
            let mut target = is_app_window(last).then_some(last);
            let mut next = GetTopWindow(None).ok();
            while target.is_none()
                && let Some(h) = next
            {
                let topmost = GetWindowLongPtrW(h, GWL_EXSTYLE) & WS_EX_TOPMOST.0 as isize != 0;
                if !topmost && is_app_window(h) {
                    target = Some(h);
                }
                next = GetWindow(h, GW_HWNDNEXT).ok();
            }
            target
        }
    }

    pub fn restore_focus() {
        let fg = unsafe { GetForegroundWindow() };
        if let Some(h) = target_window().filter(|&h| h != fg) {
            // SAFETY: h passed is_app_window; SetForegroundWindow is allowed while we are foreground.
            let _ = unsafe { SetForegroundWindow(h) };
        }
    }

    pub fn exclude_from_capture(window: &WebviewWindow) -> Result<()> {
        // tauri and this crate share windows 0.62, so its HWND is ours.
        let hwnd = window.hwnd()?;
        // SAFETY: hwnd is a live top-level window owned by this process.
        unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)? };
        Ok(())
    }
}

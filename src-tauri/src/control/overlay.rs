//! Live overlay window styling: click-through + hidden from screen capture.

use anyhow::Result;
use tauri::WebviewWindow;

/// Excludes `window` from capture (`WDA_EXCLUDEFROMCAPTURE`) and, when `click_through`,
/// makes it `WS_EX_LAYERED | WS_EX_TRANSPARENT` so clicks fall through to the desktop.
pub fn style_overlay(window: &WebviewWindow, click_through: bool) -> Result<()> {
    #[cfg(windows)]
    return win::style(window, click_through);
    #[cfg(not(windows))]
    {
        // Best effort elsewhere: Tauri's portable click-through, no capture exclusion.
        if click_through {
            window.set_ignore_cursor_events(true)?;
        }
        Ok(())
    }
}

/// Starts remembering the last foreground window owned by another process.
pub fn track_foreground() {
    #[cfg(windows)]
    win::track_foreground();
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
    use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook};
    use windows::Win32::UI::WindowsAndMessaging::{
        EVENT_SYSTEM_FOREGROUND, GWL_EXSTYLE, GetMessageW, GetWindowLongPtrW, IsWindow, MSG, SetForegroundWindow,
        SetWindowDisplayAffinity, SetWindowLongPtrW, WDA_EXCLUDEFROMCAPTURE, WINEVENT_OUTOFCONTEXT,
        WINEVENT_SKIPOWNPROCESS, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
    };

    /// Last foreground HWND of another process (0 = none yet).
    static LAST_FOREGROUND: AtomicIsize = AtomicIsize::new(0);

    unsafe extern "system" fn on_foreground(_: HWINEVENTHOOK, _: u32, hwnd: HWND, _: i32, _: i32, _: u32, _: u32) {
        LAST_FOREGROUND.store(hwnd.0 as isize, Ordering::Relaxed);
    }

    pub fn track_foreground() {
        std::thread::spawn(|| {
            // SAFETY: out-of-context hook delivered to this thread's message loop; the proc only stores an integer.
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

    pub fn restore_focus() {
        let hwnd = HWND(LAST_FOREGROUND.load(Ordering::Relaxed) as *mut _);
        // SAFETY: IsWindow guards a stale handle; SetForegroundWindow is allowed while we are foreground.
        unsafe {
            if !hwnd.is_invalid() && IsWindow(Some(hwnd)).as_bool() {
                let _ = SetForegroundWindow(hwnd);
            }
        }
    }

    pub fn style(window: &WebviewWindow, click_through: bool) -> Result<()> {
        // tauri and this crate share windows 0.62, so its HWND is ours.
        let hwnd = window.hwnd()?;
        let mut ex = WS_EX_TOOLWINDOW;
        if click_through {
            ex |= WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE;
        }
        // SAFETY: hwnd is a live top-level window owned by this process.
        unsafe {
            SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)?;
            let current = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, current | ex.0 as isize);
        }
        Ok(())
    }
}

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

/// Hands keyboard focus back to the app the user was in before clicking the pill or Dev window,
/// so the agent's keystrokes land there instead of in Freefall's own input box.
pub fn restore_focus() {
    #[cfg(windows)]
    win::restore_focus();
}

#[cfg(windows)]
mod win {
    use anyhow::Result;
    use tauri::WebviewWindow;
    use windows::Win32::UI::WindowsAndMessaging::{
        GW_HWNDNEXT, GWL_EXSTYLE, GetTopWindow, GetWindow, GetWindowLongPtrW, GetWindowThreadProcessId, IsIconic,
        IsWindowVisible, SetForegroundWindow, SetWindowDisplayAffinity, SetWindowLongPtrW, WDA_EXCLUDEFROMCAPTURE,
        WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
    };

    /// Activates the topmost visible, non-minimized, non-tool window of another process.
    /// Z-order follows activation order, so that is the app the user just left.
    pub fn restore_focus() {
        let me = std::process::id();
        // SAFETY: plain user32 queries on window handles; a stale handle just fails the call.
        unsafe {
            let mut next = GetTopWindow(None).ok();
            while let Some(h) = next {
                let mut pid = 0;
                GetWindowThreadProcessId(h, Some(&mut pid));
                let tool = GetWindowLongPtrW(h, GWL_EXSTYLE) & WS_EX_TOOLWINDOW.0 as isize != 0;
                if pid != me && !tool && IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() {
                    let _ = SetForegroundWindow(h); // allowed: we are the foreground process right now
                    return;
                }
                next = GetWindow(h, GW_HWNDNEXT).ok();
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

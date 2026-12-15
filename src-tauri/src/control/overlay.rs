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

#[cfg(windows)]
mod win {
    use anyhow::Result;
    use tauri::WebviewWindow;
    use windows::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetWindowLongPtrW, SetWindowDisplayAffinity, SetWindowLongPtrW, WDA_EXCLUDEFROMCAPTURE,
        WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
    };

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

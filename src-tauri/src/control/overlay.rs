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
    use anyhow::{Result, bail};
    use tauri::WebviewWindow;

    pub fn style(window: &WebviewWindow, click_through: bool) -> Result<()> {
        let _ = (window.hwnd()?, click_through);
        bail!("TODO(win)")
    }
}

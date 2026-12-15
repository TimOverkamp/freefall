//! Active window metadata + optional `IUIAutomation` element tree.

use anyhow::Result;

/// Text outline of the foreground window's UI Automation tree
/// (`ControlType "Name" [x,y,w,h]` per line, indented by depth), or `None` where unsupported.
pub fn snapshot() -> Result<Option<String>> {
    #[cfg(windows)]
    return win::snapshot().map(Some);
    #[cfg(not(windows))]
    Ok(None)
}

#[cfg(windows)]
mod win {
    use anyhow::{Result, bail};

    pub fn snapshot() -> Result<String> {
        bail!("TODO(win)")
    }
}

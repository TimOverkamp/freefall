//! `SendInput` wrapper (mouse, wheel, keyboard, hotkeys).

use crate::control::tools::InputBackend;
#[cfg(not(windows))]
use crate::control::tools::Button;
#[cfg(not(windows))]
use anyhow::{Result, bail};

/// The platform input backend: `SendInput` on Windows, a refusing stub elsewhere.
pub fn platform_input() -> Box<dyn InputBackend> {
    #[cfg(windows)]
    return Box::new(win::SendInputBackend);
    #[cfg(not(windows))]
    Box::new(Unsupported)
}

#[cfg(not(windows))]
struct Unsupported;

#[cfg(not(windows))]
impl InputBackend for Unsupported {
    fn click(&mut self, _: i32, _: i32, _: Button, _: u8) -> Result<()> {
        bail!("input injection requires Windows")
    }
    fn type_text(&mut self, _: &str) -> Result<()> {
        bail!("input injection requires Windows")
    }
    fn scroll(&mut self, _: i32, _: i32, _: i32, _: i32) -> Result<()> {
        bail!("input injection requires Windows")
    }
    fn hotkey(&mut self, _: &[String]) -> Result<()> {
        bail!("input injection requires Windows")
    }
}

#[cfg(windows)]
mod win {
    use crate::control::tools::{Button, InputBackend};
    use anyhow::{Result, bail};

    pub struct SendInputBackend;

    impl InputBackend for SendInputBackend {
        fn click(&mut self, _x: i32, _y: i32, _button: Button, _count: u8) -> Result<()> {
            bail!("TODO(win)")
        }
        fn type_text(&mut self, _text: &str) -> Result<()> {
            bail!("TODO(win)")
        }
        fn scroll(&mut self, _x: i32, _y: i32, _dx: i32, _dy: i32) -> Result<()> {
            bail!("TODO(win)")
        }
        fn hotkey(&mut self, _keys: &[String]) -> Result<()> {
            bail!("TODO(win)")
        }
    }
}

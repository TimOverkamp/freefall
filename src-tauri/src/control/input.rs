//! `SendInput` wrapper (mouse, wheel, keyboard, hotkeys).

#[cfg(not(windows))]
use crate::control::tools::Button;
use crate::control::tools::InputBackend;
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
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, WHEEL_DELTA,
    };

    pub struct SendInputBackend;

    fn mouse(dx: i32, dy: i32, data: i32, flags: MOUSE_EVENT_FLAGS) -> INPUT {
        let mi = MOUSEINPUT { dx, dy, mouseData: data as u32, dwFlags: flags, ..Default::default() };
        INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi } }
    }

    fn key(vk: VIRTUAL_KEY, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
        let ki = KEYBDINPUT { wVk: vk, wScan: scan, dwFlags: flags, ..Default::default() };
        INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki } }
    }

    fn send(inputs: &[INPUT]) -> Result<()> {
        // SAFETY: a slice of fully initialized INPUTs with the matching struct size.
        let sent = unsafe { SendInput(inputs, size_of::<INPUT>() as i32) };
        if (sent as usize) < inputs.len() {
            bail!(
                "SendInput injected {sent}/{} events (target is elevated / UIPI-blocked?): {}",
                inputs.len(),
                windows::core::Error::from_thread()
            );
        }
        Ok(())
    }

    /// Absolute move to physical desktop pixel (x, y) across the whole virtual screen.
    fn move_to(x: i32, y: i32) -> INPUT {
        // SAFETY: GetSystemMetrics has no preconditions.
        let (vx, vy, vw, vh) = unsafe {
            (
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
                GetSystemMetrics(SM_CXVIRTUALSCREEN),
                GetSystemMetrics(SM_CYVIRTUALSCREEN),
            )
        };
        // Ceil so Windows' floor(n * size / 65536) lands exactly on the requested pixel.
        let norm = |v: i32, origin: i32, size: i32| {
            let size = size.max(1) as i64;
            (((v - origin) as i64 * 65536 + size - 1) / size) as i32
        };
        let flags = MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK | MOUSEEVENTF_MOVE;
        mouse(norm(x, vx, vw), norm(y, vy, vh), 0, flags)
    }

    /// Canonical key name (see `tools::canonical_key`) → virtual key + whether it is an extended key.
    fn vk(name: &str) -> Result<(VIRTUAL_KEY, bool)> {
        Ok(match name {
            "ctrl" => (VK_CONTROL, false),
            "alt" => (VK_MENU, false),
            "shift" => (VK_SHIFT, false),
            "win" => (VK_LWIN, true),
            "enter" => (VK_RETURN, false),
            "escape" => (VK_ESCAPE, false),
            "tab" => (VK_TAB, false),
            "backspace" => (VK_BACK, false),
            "space" => (VK_SPACE, false),
            "delete" => (VK_DELETE, true),
            "insert" => (VK_INSERT, true),
            "home" => (VK_HOME, true),
            "end" => (VK_END, true),
            "pageup" => (VK_PRIOR, true),
            "pagedown" => (VK_NEXT, true),
            "up" => (VK_UP, true),
            "down" => (VK_DOWN, true),
            "left" => (VK_LEFT, true),
            "right" => (VK_RIGHT, true),
            _ => {
                if let Some(n) =
                    name.strip_prefix('f').and_then(|n| n.parse::<u16>().ok()).filter(|n| (1..=24).contains(n))
                {
                    return Ok((VIRTUAL_KEY(VK_F1.0 + n - 1), false));
                }
                let mut units = name.encode_utf16();
                let (Some(ch), None) = (units.next(), units.next()) else { bail!("unknown key `{name}`") };
                // SAFETY: VkKeyScanW has no preconditions.
                let scan = unsafe { VkKeyScanW(ch) };
                if scan == -1 {
                    bail!("key `{name}` is not on the current keyboard layout");
                }
                // Low byte is the VK; the shift-state byte is ignored since hotkeys name modifiers explicitly.
                (VIRTUAL_KEY(scan as u16 & 0xFF), false)
            }
        })
    }

    impl InputBackend for SendInputBackend {
        fn click(&mut self, x: i32, y: i32, button: Button, count: u8) -> Result<()> {
            let (down, up) = match button {
                Button::Left => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
                Button::Right => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
                Button::Middle => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
            };
            let mut inputs = vec![move_to(x, y)];
            for _ in 0..count {
                inputs.extend([mouse(0, 0, 0, down), mouse(0, 0, 0, up)]);
            }
            send(&inputs)
        }

        fn type_text(&mut self, text: &str) -> Result<()> {
            let mut inputs = Vec::new();
            for c in text.chars().filter(|&c| c != '\r') {
                if c == '\n' {
                    inputs.extend([key(VK_RETURN, 0, KEYBD_EVENT_FLAGS(0)), key(VK_RETURN, 0, KEYEVENTF_KEYUP)]);
                    continue;
                }
                // Both surrogate halves go down before either goes up so apps see one character.
                let mut buf = [0u16; 2];
                let units = c.encode_utf16(&mut buf);
                inputs.extend(units.iter().map(|&u| key(VIRTUAL_KEY(0), u, KEYEVENTF_UNICODE)));
                inputs.extend(units.iter().map(|&u| key(VIRTUAL_KEY(0), u, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP)));
            }
            send(&inputs)
        }

        fn scroll(&mut self, x: i32, y: i32, dx: i32, dy: i32) -> Result<()> {
            let notch = WHEEL_DELTA as i32;
            let mut inputs = vec![move_to(x, y)];
            if dy != 0 {
                inputs.push(mouse(0, 0, -dy * notch, MOUSEEVENTF_WHEEL));
            }
            if dx != 0 {
                inputs.push(mouse(0, 0, dx * notch, MOUSEEVENTF_HWHEEL));
            }
            send(&inputs)
        }

        fn hotkey(&mut self, keys: &[String]) -> Result<()> {
            if keys.is_empty() {
                bail!("hotkey needs at least one key");
            }
            let vks = keys.iter().map(|k| vk(k)).collect::<Result<Vec<_>>>()?;
            let flags = |ext: bool, up: bool| {
                let mut f = KEYBD_EVENT_FLAGS(0);
                if ext {
                    f |= KEYEVENTF_EXTENDEDKEY;
                }
                if up {
                    f |= KEYEVENTF_KEYUP;
                }
                f
            };
            let mut inputs: Vec<INPUT> = vks.iter().map(|&(v, ext)| key(v, 0, flags(ext, false))).collect();
            inputs.extend(vks.iter().rev().map(|&(v, ext)| key(v, 0, flags(ext, true))));
            send(&inputs)
        }
    }
}

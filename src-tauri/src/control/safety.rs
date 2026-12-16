//! Human takeover (physical mouse / double-Esc) and confirm-gates.

use crate::config::Safety;
use crate::control::tools::Action;
use std::time::{Duration, Instant};

/// Two physical Esc presses within this window pause control.
pub const DOUBLE_ESC_WINDOW: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbortReason {
    MouseMoved,
    DoubleEsc,
}

/// Pure takeover logic fed by the low-level hooks. Injected (`SendInput`) events never abort.
pub struct AbortDetector {
    threshold_px: f64,
    anchor: Option<(i32, i32)>,
    last_esc: Option<Instant>,
}

impl AbortDetector {
    pub fn new(threshold_px: u32) -> Self {
        Self { threshold_px: threshold_px as f64, anchor: None, last_esc: None }
    }

    /// Forget the mouse anchor (call when control starts).
    pub fn rearm(&mut self) {
        self.anchor = None;
    }

    /// Returns true when a physical move travels past the threshold while `active`.
    pub fn on_mouse_move(&mut self, x: i32, y: i32, injected: bool, active: bool) -> bool {
        if injected || !active {
            // Our own cursor jumps (or idle use) re-anchor at the next physical event.
            self.anchor = None;
            return false;
        }
        let (ax, ay) = *self.anchor.get_or_insert((x, y));
        let dist = (((x - ax) as f64).powi(2) + ((y - ay) as f64).powi(2)).sqrt();
        dist > self.threshold_px
    }

    /// Returns true on the second physical Esc key-down inside [`DOUBLE_ESC_WINDOW`].
    pub fn on_escape(&mut self, injected: bool, now: Instant) -> bool {
        if injected {
            return false;
        }
        match self.last_esc.take() {
            Some(prev) if now.duration_since(prev) <= DOUBLE_ESC_WINDOW => true,
            _ => {
                self.last_esc = Some(now);
                false
            }
        }
    }
}

/// Why `action` must wait for Confirm in the Live Pill, if it must.
/// `context` is the model's reasoning for this step, so clicking a "Delete" button is caught too.
pub fn confirm_reason(action: &Action, context: &str, cfg: &Safety) -> Option<String> {
    if let Action::AskConfirm { reason, .. } = action {
        return Some(reason.clone());
    }
    if !action.is_input() {
        return None;
    }
    if cfg.confirm_all_clicks && matches!(action, Action::Click { .. }) {
        return Some("confirm_all_clicks is on".into());
    }
    if cfg.confirm_risky_actions {
        let haystack = format!("{} {}", action.describe(), context).to_lowercase();
        if let Some(kw) = cfg.risky_keywords.iter().find(|k| !k.is_empty() && haystack.contains(&k.to_lowercase())) {
            return Some(format!("Risky action (matched \"{}\"): {}", kw.trim(), action.describe()));
        }
        // Elevated shells: Win+R / Ctrl+Shift+Enter (run as admin).
        if let Action::Hotkey { keys } = action {
            let has = |k: &str| keys.iter().any(|x| x == k);
            if (has("win") && has("r")) || (has("ctrl") && has("shift") && has("enter")) {
                return Some(format!("Possible elevated shell: {}", action.describe()));
            }
        }
    }
    None
}

#[cfg(windows)]
pub use win::install_hooks;

/// Non-Windows builds have no global hooks; takeover is Windows-only.
#[cfg(not(windows))]
pub fn install_hooks(
    _threshold_px: u32,
    _active: std::sync::Arc<std::sync::atomic::AtomicBool>,
    _on_abort: impl Fn(AbortReason) + Send + 'static,
) -> anyhow::Result<()> {
    anyhow::bail!("global input hooks require Windows")
}

#[cfg(windows)]
mod win {
    use super::{AbortDetector, AbortReason};
    use anyhow::anyhow;
    use std::cell::RefCell;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;
    use std::time::Instant;
    use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, GetMessageW, HC_ACTION, KBDLLHOOKSTRUCT, LLKHF_INJECTED, LLMHF_INJECTED, MSG, MSLLHOOKSTRUCT,
        SetWindowsHookExW, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_KEYDOWN, WM_MOUSEMOVE, WM_SYSKEYDOWN,
    };

    struct HookState {
        detector: AbortDetector,
        active: Arc<AtomicBool>,
        on_abort: Box<dyn Fn(AbortReason)>,
    }

    // Low-level hook procs run on the installing thread's message loop, so thread-local state suffices.
    thread_local! {
        static STATE: RefCell<Option<HookState>> = const { RefCell::new(None) };
    }

    /// Installs `WH_KEYBOARD_LL` (and `WH_MOUSE_LL` unless `threshold_px` is 0) on a dedicated
    /// message-loop thread. `active` gates mouse takeover (only while the agent controls input);
    /// double-Esc always fires.
    pub fn install_hooks(
        threshold_px: u32,
        active: Arc<AtomicBool>,
        on_abort: impl Fn(AbortReason) + Send + 'static,
    ) -> anyhow::Result<()> {
        let (ready, ready_rx) = mpsc::channel();
        std::thread::Builder::new().name("input-hooks".into()).spawn(move || {
            let detector = AbortDetector::new(threshold_px);
            STATE.set(Some(HookState { detector, active, on_abort: Box::new(on_abort) }));
            // SAFETY: the procs are 'static fns; hooks die with this thread, which never returns while hooked.
            let installed = unsafe {
                GetModuleHandleW(None).and_then(|module| {
                    if threshold_px > 0 {
                        SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), Some(module.into()), 0)?;
                    }
                    SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), Some(module.into()), 0)
                })
            };
            let ok = installed.is_ok();
            let _ = ready.send(installed.map(drop));
            if ok {
                let mut msg = MSG::default();
                // Hook callbacks are dispatched from inside GetMessageW; nothing else to pump.
                while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {}
            }
        })?;
        ready_rx
            .recv()
            .map_err(|_| anyhow!("input hook thread died"))?
            .map_err(|e| anyhow!("installing input hooks: {e}"))
    }

    fn fire(check: impl FnOnce(&mut AbortDetector, bool) -> Option<AbortReason>) {
        STATE.with_borrow_mut(|state| {
            if let Some(s) = state
                && let Some(reason) = check(&mut s.detector, s.active.load(Ordering::Relaxed))
            {
                (s.on_abort)(reason);
            }
        });
    }

    unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code == HC_ACTION as i32 && wparam.0 as u32 == WM_MOUSEMOVE {
            // SAFETY: for HC_ACTION, lparam points to an MSLLHOOKSTRUCT.
            let m = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
            let injected = m.flags & LLMHF_INJECTED != 0;
            fire(|d, active| d.on_mouse_move(m.pt.x, m.pt.y, injected, active).then_some(AbortReason::MouseMoved));
        }
        unsafe { CallNextHookEx(None, code, wparam, lparam) }
    }

    unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        let msg = wparam.0 as u32;
        if code == HC_ACTION as i32 && (msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN) {
            // SAFETY: for HC_ACTION, lparam points to a KBDLLHOOKSTRUCT.
            let k = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
            if k.vkCode == VK_ESCAPE.0 as u32 {
                let injected = k.flags.contains(LLKHF_INJECTED);
                fire(|d, _| d.on_escape(injected, Instant::now()).then_some(AbortReason::DoubleEsc));
            }
        }
        unsafe { CallNextHookEx(None, code, wparam, lparam) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, EXAMPLE};
    use crate::control::tools::Button;

    fn safety() -> Safety {
        Config::parse(EXAMPLE).unwrap().safety
    }

    fn click() -> Action {
        Action::Click { x: 1, y: 2, button: Button::Left, count: 1 }
    }

    #[test]
    fn mouse_abort_ignores_injected_and_idle_and_small_moves() {
        let mut d = AbortDetector::new(32);
        assert!(!d.on_mouse_move(100, 100, false, false)); // idle: user owns the mouse
        assert!(!d.on_mouse_move(100, 100, false, true)); // anchor
        assert!(!d.on_mouse_move(120, 110, false, true)); // 22 px: jitter
        assert!(!d.on_mouse_move(900, 900, true, true)); // our SendInput jump
        assert!(!d.on_mouse_move(905, 905, false, true)); // re-anchored after injected move
        assert!(d.on_mouse_move(905, 940, false, true)); // 35 px physical
    }

    #[test]
    fn double_esc_needs_two_physical_presses_in_window() {
        let mut d = AbortDetector::new(32);
        let t = Instant::now();
        assert!(!d.on_escape(false, t));
        assert!(!d.on_escape(true, t + Duration::from_millis(100)));
        assert!(d.on_escape(false, t + Duration::from_millis(200)));
        assert!(!d.on_escape(false, t + Duration::from_secs(5)));
        assert!(!d.on_escape(false, t + Duration::from_secs(6))); // 1 s apart: too slow
    }

    #[test]
    fn gates_risky_keywords_context_and_modes() {
        let mut cfg = safety();
        let ty = Action::TypeText { text: "rm -rf build".into() };
        assert!(confirm_reason(&ty, "", &cfg).unwrap().contains("rm"));
        assert!(confirm_reason(&click(), "I will click the Send button", &cfg).is_some());
        assert!(confirm_reason(&click(), "open the settings menu", &cfg).is_none());
        let admin = Action::Hotkey { keys: vec!["ctrl".into(), "shift".into(), "enter".into()] };
        assert!(confirm_reason(&admin, "", &cfg).is_some());
        // Annotations and waits are never gated, even with risky words.
        let wait = Action::Wait { ms: 10 };
        assert!(confirm_reason(&wait, "delete", &cfg).is_none());

        cfg.confirm_risky_actions = false;
        assert!(confirm_reason(&ty, "", &cfg).is_none());
        cfg.confirm_all_clicks = true;
        assert!(confirm_reason(&click(), "", &cfg).is_some());
        let ask = Action::AskConfirm { reason: "sure?".into(), pending_action: Box::new(click()) };
        assert_eq!(confirm_reason(&ask, "", &cfg).as_deref(), Some("sure?"));
    }
}

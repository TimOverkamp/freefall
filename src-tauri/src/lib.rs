pub mod audio;
pub mod brain;
pub mod capture;
pub mod config;
pub mod control;
pub mod events;
pub mod trace;
pub mod tts;

use anyhow::Result;
use audio::mic::{self, Segmenter, Silero, VadEvent};
use audio::stt::{self, Utterance};
use base64::Engine;
use brain::acp::AcpProvider;
use brain::openai_compat::OpenAiCompat;
use brain::{ConfirmSlot, Ports, run_task};
use capture::dxgi::{self, Encoded, Ring};
use config::{BrainKind, Config, Mode, SttKind};
use control::safety::AbortReason;
use control::tools::ToolExecutor;
use events::{AgentState, Bus, Event, Settings};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::async_runtime::JoinHandle;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, State};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

/// Shared runtime state behind every loop, command and hotkey.
pub struct App {
    cfg: Mutex<Config>,
    bus: Bus,
    trace: Arc<trace::Trace>,
    exec: Mutex<ToolExecutor>,
    confirm: ConfirmSlot,
    ring: Mutex<Ring>,
    /// Set on takeover; the executor refuses to inject while set.
    abort: Arc<AtomicBool>,
    /// True while the agent controls input, arming physical-mouse takeover.
    active: Arc<AtomicBool>,
    task: Mutex<Option<JoinHandle<()>>>,
    /// Bumped per task so a replaced task's epilogue can't clobber its successor's state.
    task_gen: AtomicU64,
    /// Stop flag of the running audio pipeline, if listening.
    listening: Mutex<Option<Arc<AtomicBool>>>,
    tts: Box<dyn tts::TtsProvider>,
}

#[derive(Deserialize)]
struct SettingsPatch {
    stt: Option<SttKind>,
    profile: Option<String>,
    dry_run: Option<bool>,
    guide_only: Option<bool>,
}

impl App {
    fn new(cfg: Config) -> Result<Self> {
        let abort = Arc::new(AtomicBool::new(false));
        let mut exec = ToolExecutor::new(control::input::platform_input(), abort.clone());
        exec.dry_run = cfg.safety.dry_run;
        exec.guide_only = cfg.safety.guide_only;
        // Small ring: only recent frames matter and a 4K BGRA frame is ~33 MB.
        let ring = Ring::new(3, cfg.capture.diff_threshold);
        let tts = tts::create(&cfg.tts.provider)?;
        Ok(Self {
            cfg: Mutex::new(cfg),
            bus: Bus::new(),
            trace: Arc::new(trace::Trace::new()),
            exec: Mutex::new(exec),
            confirm: ConfirmSlot::default(),
            ring: Mutex::new(ring),
            abort,
            active: Arc::new(AtomicBool::new(false)),
            task: Mutex::new(None),
            task_gen: AtomicU64::new(0),
            listening: Mutex::new(None),
            tts,
        })
    }

    fn settings(&self) -> Settings {
        let cfg = self.cfg.lock().unwrap();
        let exec = self.exec.lock().unwrap();
        Settings {
            stt: cfg.stt.provider,
            profile: cfg.brain.active_profile.clone(),
            profiles: cfg.brain.profiles.keys().cloned().collect(),
            dry_run: exec.dry_run,
            guide_only: exec.guide_only,
            listening: self.listening.lock().unwrap().is_some(),
        }
    }

    fn emit_settings(&self) {
        self.bus.emit(Event::Settings(self.settings()));
    }

    fn rest_state(&self) -> AgentState {
        if self.listening.lock().unwrap().is_some() { AgentState::Listening } else { AgentState::Idle }
    }

    fn task_running(&self) -> bool {
        self.task.lock().unwrap().as_ref().is_some_and(|h| !h.inner().is_finished())
    }

    /// Stops the running task (barge-in, takeover, new command). Returns whether one was running.
    fn cancel_task(&self) -> bool {
        self.confirm.answer(false);
        self.active.store(false, Ordering::SeqCst);
        self.tts.stop();
        self.task.lock().unwrap().take().is_some_and(|h| {
            h.abort();
            !h.inner().is_finished()
        })
    }

    fn takeover(&self, why: &str) {
        self.abort.store(true, Ordering::SeqCst);
        self.cancel_task();
        self.bus.state(AgentState::Paused);
        self.bus.emit(Event::ToolResult { ok: false, message: format!("Paused: {why}") });
    }

    fn resume(&self) {
        self.abort.store(false, Ordering::SeqCst);
        self.bus.state(self.rest_state());
    }

    /// Latest frame for the model, through the diff gate; publishes the Frame inspector event.
    fn grab(&self, force: bool) -> Option<Encoded> {
        let (max_width, patch) = {
            let c = self.cfg.lock().unwrap();
            (c.capture.max_width, c.active_profile().adapter.patch())
        };
        let mut ring = self.ring.lock().unwrap();
        let taken = ring.take(force);
        let (sent_count, skipped_count) = (ring.sent, ring.skipped);
        drop(ring);
        let (frame, diff) = taken?;
        let encoded =
            dxgi::encode(&frame, max_width, patch).map_err(|e| self.bus.error(format!("frame encode: {e}"))).ok()?;
        self.bus.emit(Event::Frame {
            width: encoded.width,
            height: encoded.height,
            screen: (frame.origin.0, frame.origin.1, frame.width, frame.height),
            diff,
            sent: true,
            sent_count,
            skipped_count,
            jpeg: Some(base64::engine::general_purpose::STANDARD.encode(&encoded.jpeg)),
        });
        Some(encoded)
    }

    /// Native-resolution crop (a third of the monitor each way) of the latest frame around a
    /// desktop point, encoded for the active model.
    fn zoom(&self, x: i32, y: i32) -> Option<Encoded> {
        let (max_width, patch) = {
            let c = self.cfg.lock().unwrap();
            (c.capture.max_width, c.active_profile().adapter.patch())
        };
        let frame = self.ring.lock().unwrap().latest()?;
        let (w, h) = (frame.width / 3, frame.height / 3);
        let part = dxgi::crop(&frame, x - w as i32 / 2, y - h as i32 / 2, w, h);
        dxgi::encode(&part, max_width, patch).ok()
    }

    /// Replaces any running task with a new one for `instruction` (or a raw audio utterance).
    fn start_task(self: &Arc<Self>, instruction: String, audio_wav: Option<Vec<u8>>, stages: Vec<(String, u64)>) {
        self.cancel_task();
        // Voice commands often arrive while the Dev window has focus; act on the app instead.
        control::overlay::restore_focus();
        self.abort.store(false, Ordering::SeqCst); // a fresh command is consent to act again
        let generation = self.task_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let me = self.clone();
        let handle = tauri::async_runtime::spawn(async move {
            me.active.store(true, Ordering::SeqCst);
            let (kind, profile, safety, settle, max_steps, use_uia, zoom_refine) = {
                let c = me.cfg.lock().unwrap();
                let settle = Duration::from_millis(c.capture.settle_delay_ms);
                (
                    c.brain.provider,
                    c.active_profile().clone(),
                    c.safety.clone(),
                    settle,
                    c.brain.max_steps,
                    c.capture.use_uia_tree,
                    c.capture.zoom_refine,
                )
            };
            let grab = |force| me.grab(force);
            let uia = || if use_uia { capture::uia::snapshot().unwrap_or(None) } else { None };
            let zoom = |x: i32, y: i32| if zoom_refine { me.zoom(x, y) } else { None };
            let ports = Ports {
                bus: &me.bus,
                exec: &me.exec,
                grab: &grab,
                uia: &uia,
                zoom: &zoom,
                confirm: &me.confirm,
                safety,
                settle,
                max_steps,
                active: &me.active,
            };
            let res = match kind {
                BrainKind::OpenaiCompat => {
                    run_task(&OpenAiCompat::new(profile), &ports, instruction, audio_wav, stages).await
                }
                BrainKind::Acp => run_task(&AcpProvider, &ports, instruction, audio_wav, stages).await,
            };
            if me.task_gen.load(Ordering::SeqCst) != generation {
                return; // replaced while finishing; the new task owns `active` and state
            }
            me.active.store(false, Ordering::SeqCst);
            if me.abort.load(Ordering::SeqCst) {
                return; // takeover already reported Paused
            }
            if let Err(e) = res {
                me.bus.error(format!("{e:#}"));
            }
            me.bus.state(me.rest_state());
        });
        *self.task.lock().unwrap() = Some(handle);
    }

    fn toggle_listening(self: &Arc<Self>) {
        if let Some(stop) = self.listening.lock().unwrap().take() {
            stop.store(true, Ordering::SeqCst);
        } else {
            let stop = Arc::new(AtomicBool::new(false));
            *self.listening.lock().unwrap() = Some(stop.clone());
            let me = self.clone();
            std::thread::spawn(move || {
                if let Err(e) = me.audio_loop(&stop) {
                    me.bus.error(format!("voice input: {e:#}"));
                }
                // Only clear our own session; a newer one may already be running.
                let mut slot = me.listening.lock().unwrap();
                if slot.as_ref().is_some_and(|s| Arc::ptr_eq(s, &stop)) {
                    *slot = None;
                }
                drop(slot);
                me.emit_settings();
                if !me.task_running() {
                    me.bus.state(me.rest_state());
                }
            });
        }
        self.emit_settings();
        if !self.task_running() {
            self.bus.state(self.rest_state());
        }
    }

    /// Mic → VAD → STT until `stop`; finished utterances start tasks, speech onset barges in.
    fn audio_loop(self: &Arc<Self>, stop: &Arc<AtomicBool>) -> Result<()> {
        let (audio_cfg, stt_cfg) = {
            let c = self.cfg.lock().unwrap();
            (c.audio.clone(), c.stt.clone())
        };
        let mut seg = Segmenter::new(Silero::new(&audio_cfg)?);
        let mut stt = stt::create(&stt_cfg)?;
        let (tx, rx) = std::sync::mpsc::channel();
        let _mic = mic::start_capture(tx, stop.clone())?;
        let mut last_voice = Instant::now();
        let partial = |me: &App, r: Result<Option<String>>| match r {
            Ok(Some(text)) => {
                me.bus.emit(Event::Transcript { text, is_final: false, language: None, latency_ms: None })
            }
            Ok(None) => {}
            Err(e) => me.bus.error(format!("STT: {e:#}")),
        };
        while let Ok(chunk) = rx.recv() {
            let level = mic::rms(&chunk);
            self.bus.emit(Event::MicLevel { rms: level });
            if level > 0.01 {
                last_voice = Instant::now();
            }
            match seg.push(&chunk) {
                Some(VadEvent::Start(audio)) => {
                    self.bus.emit(Event::Vad { speaking: true });
                    if self.cancel_task() {
                        self.bus.emit(Event::ToolResult { ok: false, message: "Interrupted by voice".into() });
                        self.bus.state(self.rest_state());
                    }
                    partial(self, stt.accept(&audio));
                }
                Some(VadEvent::Speech(audio)) => partial(self, stt.accept(&audio)),
                Some(VadEvent::End) => {
                    self.bus.emit(Event::Vad { speaking: false });
                    let vad_ms = last_voice.elapsed().as_millis() as u64;
                    let t = Instant::now();
                    let utt = match stt.finish() {
                        Ok(u) => u,
                        Err(e) => {
                            self.bus.error(format!("STT: {e:#}"));
                            continue;
                        }
                    };
                    let stt_ms = t.elapsed().as_millis() as u64;
                    let stages = vec![("VAD".to_string(), vad_ms), ("STT".to_string(), stt_ms)];
                    match utt {
                        Utterance::Text { text, .. } if text.is_empty() => {}
                        Utterance::Text { text, language } => {
                            self.bus.emit(Event::Transcript {
                                text: text.clone(),
                                is_final: true,
                                language,
                                latency_ms: Some(stt_ms),
                            });
                            self.start_task(text, None, stages);
                        }
                        Utterance::Audio { wav } => {
                            self.bus.emit(Event::Transcript {
                                text: "Spoken request sent as audio".into(),
                                is_final: true,
                                language: None,
                                latency_ms: None,
                            });
                            let task = "The user's request is the attached audio. Listen to it and do what it asks.";
                            self.start_task(task.into(), Some(wav), stages);
                        }
                    }
                }
                None => {}
            }
        }
        Ok(())
    }
}

type AppState<'a> = State<'a, Arc<App>>;

#[tauri::command]
fn submit_text(app: AppState, text: String) {
    let text = text.trim().to_string();
    if !text.is_empty() {
        app.bus.emit(Event::Transcript { text: text.clone(), is_final: true, language: None, latency_ms: None });
        control::overlay::restore_focus();
        app.start_task(text, None, vec![]);
    }
}

#[tauri::command]
fn confirm(app: AppState, approved: bool) -> bool {
    if approved {
        control::overlay::restore_focus();
    }
    app.confirm.answer(approved)
}

#[tauri::command]
fn toggle_listening(app: AppState) {
    app.toggle_listening();
}

#[tauri::command]
fn pause(app: AppState) {
    app.takeover("paused from the app");
}

#[tauri::command]
fn resume(app: AppState) {
    app.resume();
}

#[tauri::command]
fn get_settings(app: AppState) -> Settings {
    app.settings()
}

#[tauri::command]
fn set_settings(app: AppState, patch: SettingsPatch) -> Result<Settings, String> {
    let listening = app.listening.lock().unwrap().is_some();
    let mut restart_mic = false;
    {
        let mut cfg = app.cfg.lock().unwrap();
        if let Some(p) = patch.profile {
            if !cfg.brain.profiles.contains_key(&p) {
                return Err(format!("unknown brain profile `{p}`"));
            }
            cfg.brain.active_profile = p;
        }
        if let Some(s) = patch.stt
            && s != cfg.stt.provider
        {
            cfg.stt.provider = s;
            restart_mic = listening;
        }
        let mut exec = app.exec.lock().unwrap();
        exec.dry_run = patch.dry_run.unwrap_or(exec.dry_run);
        exec.guide_only = patch.guide_only.unwrap_or(exec.guide_only);
    }
    if restart_mic {
        // The STT backend is built when listening starts, so switch it over now.
        app.toggle_listening();
        app.toggle_listening();
    }
    app.emit_settings();
    Ok(app.settings())
}

#[tauri::command]
fn export_trace(app: AppState) -> Result<String, String> {
    let path = app.trace.export(Path::new("traces")).map_err(|e| e.to_string())?;
    Ok(std::path::absolute(&path).unwrap_or(path).display().to_string())
}

fn toggle_dev(handle: &AppHandle) {
    if let Some(w) = handle.get_webview_window("dev") {
        let _ = if w.is_visible().unwrap_or(false) { w.hide() } else { w.show().and_then(|_| w.set_focus()) };
    }
}

/// Covers the primary monitor with the overlay and docks the pill at its bottom center.
fn place_windows(handle: &AppHandle) -> Result<()> {
    let overlay = handle.get_webview_window("overlay").ok_or_else(|| anyhow::anyhow!("overlay window missing"))?;
    let pill = handle.get_webview_window("pill").ok_or_else(|| anyhow::anyhow!("pill window missing"))?;
    if let Some(m) = overlay.primary_monitor()? {
        let (pos, size) = (*m.position(), *m.size());
        overlay.set_position(PhysicalPosition::new(pos.x, pos.y))?;
        overlay.set_size(PhysicalSize::new(size.width, size.height))?;
        let pill_size = pill.outer_size()?;
        let x = pos.x + (size.width as i32 - pill_size.width as i32) / 2;
        let y = pos.y + size.height as i32 - pill_size.height as i32 - (96.0 * m.scale_factor()) as i32;
        pill.set_position(PhysicalPosition::new(x, y))?;
    }
    control::overlay::style_overlay(&overlay, true)?;
    control::overlay::style_overlay(&pill, false)?;
    overlay.show()?;
    pill.show()?;
    Ok(())
}

/// `$FREEFALL_CONFIG`, else `config.toml` here or one level up (`tauri dev` runs in `src-tauri/`).
fn config_path() -> PathBuf {
    if let Some(p) = std::env::var_os("FREEFALL_CONFIG") {
        return p.into();
    }
    ["config.toml", "../config.toml"]
        .map(PathBuf::from)
        .into_iter()
        .find(|p| p.exists())
        .unwrap_or("config.toml".into())
}

fn setup(handle: &AppHandle) -> Result<()> {
    let path = config_path();
    let cfg = Config::load(&path)?;
    // Relative paths in the config (models, traces) resolve next to the config file.
    if let Some(dir) = path.parent().filter(|d| path.exists() && !d.as_os_str().is_empty()) {
        std::env::set_current_dir(dir)?;
    }
    let app = Arc::new(App::new(cfg.clone())?);
    handle.manage(app.clone());

    // Bus → webviews (both Live and Dev listen to `ff`) and → trace recorder.
    app.trace.attach(&app.bus);
    let (h, mut rx) = (handle.clone(), app.bus.subscribe());
    tauri::async_runtime::spawn(async move {
        use tokio::sync::broadcast::error::RecvError;
        loop {
            match rx.recv().await {
                Ok(e) => {
                    let _ = h.emit("ff", &e);
                }
                Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => break,
            }
        }
    });

    control::overlay::track_foreground();
    if let Err(e) = place_windows(handle) {
        eprintln!("overlay setup failed: {e:#}");
    }
    if cfg.app.default_mode == Mode::Dev {
        toggle_dev(handle);
    }

    // Tray.
    let item = |id: &str, label: &str| MenuItem::with_id(handle, id, label, true, None::<&str>);
    let menu = Menu::with_items(
        handle,
        &[
            &item("dev", "Toggle Dev inspector")?,
            &item("listen", "Toggle listening")?,
            &item("pause", "Pause")?,
            &item("resume", "Resume")?,
            &item("quit", "Quit Freefall")?,
        ],
    )?;
    let icon = handle.default_window_icon().cloned().ok_or_else(|| anyhow::anyhow!("no app icon"))?;
    TrayIconBuilder::new()
        .icon(icon)
        .tooltip("Freefall")
        .menu(&menu)
        .on_menu_event(|h, ev| {
            let app = h.state::<Arc<App>>();
            match ev.id.as_ref() {
                "dev" => toggle_dev(h),
                "listen" => app.toggle_listening(),
                "pause" => app.takeover("paused from the tray"),
                "resume" => app.resume(),
                "quit" => h.exit(0),
                _ => {}
            }
        })
        .build(handle)?;

    // Global hotkeys. Double-Esc is handled by the low-level hook, not a global shortcut.
    // A hotkey taken by another app is reported, not fatal: the tray and Dev controls still work.
    let gs = handle.global_shortcut();
    let report = |key: &str, r: Result<(), tauri_plugin_global_shortcut::Error>| {
        if let Err(e) = r {
            app.bus.error(format!("hotkey {key} unavailable: {e}"));
            eprintln!("hotkey {key} unavailable: {e}");
        }
    };
    let key = cfg.app.toggle_mode_hotkey.as_str();
    report(
        key,
        gs.on_shortcut(key, |h, _, ev| {
            if ev.state == ShortcutState::Pressed {
                toggle_dev(h);
            }
        }),
    );
    let key = cfg.app.listen_hotkey.as_str();
    report(
        key,
        gs.on_shortcut(key, |h, _, ev| {
            if ev.state == ShortcutState::Pressed {
                h.state::<Arc<App>>().toggle_listening();
            }
        }),
    );
    let key = cfg.app.pause_hotkey.as_str();
    if !key.eq_ignore_ascii_case("Escape+Escape") {
        report(
            key,
            gs.on_shortcut(key, |h, _, ev| {
                if ev.state == ShortcutState::Pressed {
                    let app = h.state::<Arc<App>>();
                    if app.abort.load(Ordering::SeqCst) { app.resume() } else { app.takeover("pause hotkey") }
                }
            }),
        );
    }

    // Physical takeover hooks: the hook callback only signals; the pause runs on the async runtime.
    let (tx, mut takeovers) = tokio::sync::mpsc::unbounded_channel::<AbortReason>();
    let hook_abort = app.abort.clone();
    let hooks = control::safety::install_hooks(cfg.app.physical_mouse_abort_px, app.active.clone(), move |r| {
        // The hook keeps firing until the pause lands; only the first trigger counts.
        if !hook_abort.swap(true, Ordering::SeqCst) {
            let _ = tx.send(r);
        }
    });
    if let Err(e) = hooks {
        eprintln!("takeover hooks unavailable: {e:#}");
    }
    let me = app.clone();
    tauri::async_runtime::spawn(async move {
        while let Some(r) = takeovers.recv().await {
            me.takeover(match r {
                AbortReason::MouseMoved => "you moved the mouse",
                AbortReason::DoubleEsc => "double Esc",
            });
        }
    });

    // Capture loop: DXGI → ring buffer. Frames only arrive when the screen changes.
    let me = app.clone();
    std::thread::spawn(move || {
        let (monitor, fps) = {
            let c = me.cfg.lock().unwrap();
            (c.capture.monitor.clone(), c.capture.ring_buffer_fps)
        };
        let mut src = match dxgi::open(&monitor) {
            Ok(s) => s,
            Err(e) => return eprintln!("screen capture unavailable: {e:#}"),
        };
        let period = Duration::from_millis(1000 / fps as u64);
        loop {
            let t = Instant::now();
            match src.grab(period.as_millis() as u32) {
                Ok(Some(f)) => me.ring.lock().unwrap().push(f),
                Ok(None) => {}
                Err(e) => {
                    me.bus.error(format!("capture: {e:#}"));
                    std::thread::sleep(Duration::from_secs(1));
                }
            }
            std::thread::sleep(period.saturating_sub(t.elapsed()));
        }
    });

    app.bus.state(AgentState::Idle);
    Ok(())
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .setup(|app| Ok(setup(app.handle())?))
        .invoke_handler(tauri::generate_handler![
            submit_text,
            confirm,
            toggle_listening,
            pause,
            resume,
            get_settings,
            set_settings,
            export_trace
        ])
        .run(tauri::generate_context!())
        .expect("error while running Freefall");
}

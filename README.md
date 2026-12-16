<p align="center">
  <img src="assets/banner.svg" alt="Freefall — Local voice and screen companion for Windows" width="100%" />
</p>

<p align="center">
  <strong>Status:</strong> MVP implemented and verified offline. Live testing on Windows 11 is still pending.
</p>

Freefall is a local, voice-and-screen companion for Windows. It watches your active monitor through a lightweight capture loop, listens to live speech, draws subtle click-through annotations directly on screen, and operates your mouse and keyboard with instant human takeover.

All inference runs through decoupled local endpoints, such as **Ollama**, **`llama.cpp`**, and **`sherpa-onnx`**, so you can swap models without touching the desktop shell. An open **ACP (Agent Client Protocol)** slot is reserved so cloud or CLI agents can plug in later without changing the app core.

## Two Modes

**Live mode** keeps only what you need on screen:
- a transparent, click-through overlay that is excluded from screen capture (`WDA_EXCLUDEFROMCAPTURE`);
- temporary highlight rings and labels;
- a frosted floating pill showing status, short text replies, and Confirm/Cancel prompts.

**Dev mode** opens a full inspector beside it:
- live microphone levels, VAD boundaries, and partial vs. finalized transcripts;
- the exact frame sent to the vision model, with its diff score;
- streaming reasoning, raw model output, and parsed actions;
- per-step latency timings;
- live switching for STT backend and brain profile, plus Dry-run, Guide-only, and JSONL export.

## What Is Built

The five milestones from [`docs/mvp-plan.md`](docs/mvp-plan.md) are all implemented. The Rust is ~3.8k lines in `src-tauri/src` and the web frontend is ~1.2k lines in `src/`.

| Milestone | Implementation |
|---|---|
| **1. Shell & Overlay** | Tauri v2 app with a tray menu and global hotkeys (toggle Dev, toggle listening, optional pause hotkey). It has three windows: a click-through overlay, the Live Pill, and the Dev inspector. All three share one vanilla-JS frontend themed by `src/theme.css`. |
| **2. Capture & Safety** | DXGI Desktop Duplication fills a small ring buffer, and a pixel-diff gate decides which frames reach the model. JPEG frames are downscaled to the active model's patch grid (32 px for Fara1.5, 28 px for UI-TARS). The optional UI Automation tree goes with them, each proposed click gets a second look on a native-resolution crop around it (`zoom_refine`), and a click that lands within 20 px of a button, tab, menu or list item snaps onto it. `SendInput` runs through one `ToolExecutor` that supports dry-run and guide-only. `WH_MOUSE_LL` / `WH_KEYBOARD_LL` hooks pause on double-`Esc` (and, if `physical_mouse_abort_px` is set, on physical mouse travel) and ignore Freefall's own injected events. |
| **3. Voice Input** | WASAPI capture at 16 kHz mono feeds the Silero VAD segmenter, which keeps a short pre-roll and gives the barge-in signal. `SttProvider` has three backends: `sherpa_onnx` (in-process Parakeet TDT v3 for the final text and a re-decoded live preview, optionally with a streaming transducer for the preview), `openai_ws` (realtime WebSocket), and `direct_audio` (sends the WAV to a native-audio brain). |
| **4. Brain Loop** | `BrainProvider` streams from OpenAI-compatible `/v1/chat/completions` endpoints. Prompt/parser adapters cover `Fara1.5-9B` (`<tool_call>` JSON), `UI-TARS-1.5-7B` (`Action:` calls) and `Gemma 4 E4B` (JSON, 0–1000 coordinates). Every adapter's output becomes one action enum in desktop pixels. Reasoning streams and the per-step waterfall (`VAD → STT → Capture → TTFT → Decode → Act → Settle`) go to the Dev trace. |
| **5. Confirm Gates & Polish** | Risky actions wait for Confirm in the Live Pill. A gate fires on `risky_keywords` in the action or the model's reasoning, on elevated-shell hotkeys, on `ask_confirm`, or on every click when `confirm_all_clicks` is set. Barge-in cancels the running step. Session traces export as JSONL to `traces/`. `TtsProvider` (`noop`) and `brain/acp.rs` are reserved v2 slots. |

Win32, DXGI, WASAPI and UI Automation code is behind `#[cfg(windows)]`. On other platforms those calls return clear errors, so the crate still builds, lints and runs its tests on Linux.

## Build and Run (Windows 11)

Prerequisites:
- Rust (stable, MSVC toolchain);
- [Bun](https://bun.sh) 1.2+ (`winget install Oven-sh.Bun`);
- Visual Studio Build Tools (C++);
- WebView2 (preinstalled on Windows 11).

`sherpa-onnx` downloads its prebuilt static libraries on the first build.

```bash
bun install
bun run dev          # tauri dev (debug build + webviews)
bun run build        # release binary in target/release/ (bundling is off for the MVP)
```

## Configure

Copy [`config.example.toml`](config.example.toml) to `config.toml` in the repository root, or point `FREEFALL_CONFIG` at another path. Without a config file, the example values are used as defaults. Relative paths resolve next to the config file.

A minimal local stack uses **Ollama** for vision models and **`sherpa-onnx`** on CPU for live transcription:

```bash
ollama pull hf.co/bartowski/Fara1.5-9B-GGUF:Q4_K_M   # vision-action model
ollama pull gemma4:e4b                               # optional: native audio + vision
# Put Parakeet TDT v3 and silero_vad.onnx under ./models/ (see docs/setup.md)
```

Any OpenAI-compatible `http://localhost:<port>/v1` server works, including `llama-server`, vLLM, LM Studio, or a local model-swap proxy. Each brain profile names its `adapter` (`fara`, `ui_tars`, or `gemma`). Full setup is in [`docs/setup.md`](docs/setup.md).

Default hotkeys: `Ctrl+Space` toggles listening, `Ctrl+Shift+D` toggles the Dev inspector, and pressing `Esc` twice pauses control. Pausing on physical mouse movement is off by default (`app.physical_mouse_abort_px`). Use **Resume** in the tray or the Dev inspector to continue.

## Test

```bash
bun run verify    # bun check (JSDoc types), bun fmt --check, bun test, cargo fmt --check, clippy -D warnings, cargo test
bun run fix       # bun fmt + cargo fmt
rustup target add x86_64-pc-windows-msvc
cargo clippy --target x86_64-pc-windows-msvc -- -D warnings   # type-checks the Win32 code from Linux/macOS
```

`bun fmt` (configured in `bunfig.toml`) formats the frontend, JSON and YAML; Markdown and TOML stay hand-formatted (`.prettierignore`), and Rust uses `rustfmt`. CI (`.github/workflows/ci.yml`) runs `bun run verify` on Ubuntu and clippy, tests and a full release build on `windows-latest`.

### Verification Status

| Verified offline | Pending live Windows testing |
|---|---|
| Config parsing and validation | DXGI capture, capture exclusion of overlay + pill |
| Diff gate, ring buffer, JPEG downscale, coordinate mapping | `SendInput` click/type/scroll/hotkey accuracy (incl. DPI scaling) |
| Fara / UI-TARS / Gemma output parsing and normalization | Low-level hooks: mouse-travel and double-`Esc` takeover |
| Streaming SSE client and realtime WebSocket STT against mock servers | WASAPI mic, Silero VAD, `sherpa-onnx` with real models |
| Step loop: multi-step, dry-run, confirm approve/cancel, max-steps | Real model grounding quality and latency |
| Confirm-gate rules and takeover detector logic | Overlay/pill click-through and placement on real monitors |
| JSONL trace export, frontend helpers, Windows target type-check | Tray, global hotkeys, and the end-to-end voice → act loop |

## Out of Scope (Reserved for v2)

- **ACP backends** (`agy acp`, `claude-code-acp`) and an MCP server around the `ToolExecutor`. `brain.provider = "acp"` currently returns a clear error.
- **Spoken replies** (`Piper` / `Kokoro` behind `TtsProvider`).
- External MCP integrations, multi-monitor spanning, drag actions, and an installer or auto-updater.

## Documentation

| Document | Contents |
|---|---|
| [`docs/mvp-plan.md`](docs/mvp-plan.md) | MVP scope, Live vs. Dev mode features, safety model, milestones, and deferred v2 items |
| [`docs/architecture.md`](docs/architecture.md) | Rust + Tauri v2 structure, three decoupled loops, provider traits, and future ACP + MCP design |
| [`docs/setup.md`](docs/setup.md) | Standalone local setup for Ollama, `llama.cpp`, and `sherpa-onnx` |
| [`docs/DESIGN.md`](docs/DESIGN.md) | Logo mark, typography (`Instrument Sans` + `JetBrains Mono`), and dark sky/cloud palette tokens |

## Brand Assets

- [`assets/banner.svg`](assets/banner.svg): hero banner
- [`assets/logo-mark.svg`](assets/logo-mark.svg): app icon mark (`src-tauri/icons/` is generated from it)
- [`assets/logo-mark-mono.svg`](assets/logo-mark-mono.svg): monochrome glyph for favicons and monochrome contexts

## License

[MIT](LICENSE)

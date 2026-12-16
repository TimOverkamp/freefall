# Architecture

Freefall separates real-time desktop work (capture, input hooks, overlay rendering, audio I/O) from model inference. The Rust + Tauri v2 shell owns everything that must never stall; speech and vision models run behind pluggable localhost interfaces so they can be swapped freely without recompiling the app.

## Repository Layout

```text
freefall/
├── Cargo.toml                   # Workspace (single member: src-tauri)
├── package.json                 # Bun scripts (verify / fix), Tauri CLI; no bundler, JSDoc types via bun check
├── config.example.toml          # Also the built-in defaults when no config.toml exists
├── assets/                      # Banner, logo mark, mono tray glyph
├── src-tauri/
│   ├── tauri.conf.json          # overlay, pill, and dev windows
│   └── src/
│       ├── main.rs              # Binary entry point
│       ├── lib.rs               # App boot, tray menu, global hotkeys, Live ↔ Dev toggle, commands, loop wiring
│       ├── config.rs            # TOML loader + validation (runtime profile/STT switching lives in lib.rs)
│       ├── events.rs            # Typed event bus feeding both Live and Dev views (`ff` webview event)
│       ├── trace.rs             # Session trace recorder + JSONL export
│       ├── tts.rs               # TtsProvider trait (Noop in MVP; Piper / Kokoro in v2)
│       ├── capture/
│       │   ├── dxgi.rs          # Desktop Duplication ring buffer + pixel-diff gate + JPEG downscale
│       │   └── uia.rs           # Foreground window IUIAutomation tree snapshot
│       ├── audio/
│       │   ├── mic.rs           # WASAPI capture + Silero VAD segmenter + barge-in signal
│       │   └── stt.rs           # SttProvider trait: sherpa_onnx | openai_ws | direct_audio
│       ├── brain/
│       │   ├── mod.rs           # BrainProvider trait + step loop + coordinate normalizer + confirm slot
│       │   ├── openai_compat.rs # Streaming /v1/chat/completions client + Fara / UI-TARS / Gemma adapters
│       │   └── acp.rs           # Reserved Agent Client Protocol slot (v2, returns an error)
│       └── control/
│           ├── overlay.rs       # Win32 layered/click-through + WDA_EXCLUDEFROMCAPTURE
│           ├── input.rs         # SendInput wrapper (mouse, wheel, keyboard, hotkeys)
│           ├── tools.rs         # Action enum + shared ToolExecutor (future MCP server target)
│           └── safety.rs        # WH_MOUSE_LL / WH_KEYBOARD_LL abort hook + confirm-gates
└── src/                         # One web frontend for all windows (vanilla ES modules)
    ├── theme.css                # Dark sky and cloud tokens from docs/DESIGN.md
    ├── lib/                     # Tauri bridge + DOM-free helpers (unit-tested with bun test)
    ├── overlay/                 # Live mode: annotation canvas (click-through) + Live Pill window
    └── dev/                     # Dev mode: Transcript, Frame, Trace, and Controls panes
```

Win32, DXGI, WASAPI, and UI Automation code sits behind `#[cfg(windows)]`; other platforms get small stubs that return clear errors, so the crate builds and its logic is tested on Linux too. The Live Pill is its own small window (excluded from capture but clickable) because the annotation overlay must stay fully click-through.

## Three Decoupled Loops

```text
Loop 1: Perception (CPU, 0 VRAM)
  WASAPI Mic ──► Silero VAD ──► SttProvider (partial + final text / barge-in)
  DXGI (30 Hz) ► Ring Buffer ► Pixel-Diff Gate + optional UIA Tree
                                         │
                                         ▼
Loop 2: Reasoning & Action (Local or Future ACP Backend)
  Event Bus ──► BrainProvider ──► Parsed Action Enum ──► Confirm-Gate ──► ToolExecutor
                                         │                                   │
                                         ▼                                   ▼
Loop 3: Feedback & Safety (Native Win32 + WebView)
  Overlay Window (WDA_EXCLUDEFROMCAPTURE) ◄── annotations, state pill, Dev traces
  Global Input Hook (physical mouse move / 2× Esc) ──► instant PAUSED abort
```

### Why Frame Gating Matters

Sending 30 full-resolution frames per second to a local vision model wastes VRAM bandwidth and saturates prefill. Instead, DXGI keeps a rolling in-memory buffer and triggers a brain step only when:

1. The user finishes or pauses a spoken utterance (or types a command),
2. An action just ran and the settle timer (`settle_delay_ms`) elapsed for verification, or
3. A meaningful pixel delta occurs while monitoring an active multi-step task.

Overview frames are downscaled (default `1280 px` wide) while keeping a full-resolution coordinate mapping back to the desktop.

## Core Traits

### `SttProvider`

- `sherpa_onnx` — In-process or local worker CPU streaming (zero VRAM contention with vision models).
- `openai_ws` — WebSocket client for OpenAI-style realtime transcription endpoints (for example `llama-server` serving `Voxtral-Mini-4B-Realtime`).
- `direct_audio` — Skips separate transcription and forwards the raw audio segment directly to a native-audio VLM profile such as `Gemma 4 E4B`.

### `BrainProvider`

One normalized loop consumes a `StepContext` (latest transcript or text, gated JPEG/PNG frame, optional UIA tree, recent step history) and yields streamed reasoning/text plus normalized `Action` items.

- `openai_compat` *(MVP)* — Talks to any OpenAI-compatible `/v1/chat/completions` endpoint (Ollama, `llama-server`, vLLM, LM Studio, or local swap proxies), with thin prompt/parser adapters for `Fara1.5-9B`, `UI-TARS-1.5-7B`, and `Gemma 4 E4B`. Fara (`<tool_call>` JSON) and UI-TARS (`Thought:` / `Action:` calls) answer in pixels of the sent frame, which is downscaled to multiples of 28 px so Qwen-VL resizing keeps those pixels exact; Gemma answers in a JSON action schema with 0–1000 normalized coordinates. Both map back to desktop pixels before any confirm-gate or input.
- `acp` *(planned v2)* — Speaks **Agent Client Protocol** (JSON-RPC 2.0 over `stdio`).

### `TtsProvider`

- `noop` *(MVP)* — Keeps the floating pill text-only.
- `piper` / `kokoro` *(planned v2)* — CPU-friendly spoken replies paired with VAD playback cancellation.

## Future ACP + MCP Integration

Keeping `control/tools.rs` as a single typed `ToolExecutor` makes future **ACP** support clean:

1. Spawn an ACP-compliant agent process (for example Antigravity via `agy acp` or Claude Code via an adapter like `claude-code-acp`).
2. Expose Freefall's `ToolExecutor` (`annotate`, `click`, `type_text`, `scroll`, `hotkey`, `get_uia_tree`, `capture_frame`) as a small local **MCP server** and pass it in `session/new`.
3. Send gated desktop screenshots as ACP `image` content blocks in `session/prompt`.
4. Stream `session/update` chunks straight into the Dev trace pane and Live Pill, and map ACP permission prompts onto Freefall's existing Confirm/Cancel gate.

Because general coding agents are not dedicated GUI coordinate grounders, exposing `get_uia_tree` (and optionally a local grounding tool backed by `Fara1.5-9B`) keeps click accuracy high when running cloud/CLI agents.

## Safety Model

- **Overlay isolation:** `WDA_EXCLUDEFROMCAPTURE` hides Freefall's own highlights and pill from DXGI capture so the model always sees the clean desktop.
- **Physical override:** Low-level Windows hooks ignore synthetic `SendInput` events and immediately pause the active loop on double-`Esc`, and optionally on physical mouse movement (`physical_mouse_abort_px > 0`, off by default).
- **Dry-run & Guide-only:** Dev mode can disable `SendInput` entirely while still drawing intended click targets so grounding can be verified safely.
- **Risky action gates:** Destructive or irreversible actions pause execution until explicitly confirmed in the Live Pill.

# Architecture

Freefall separates real-time desktop work (capture, input hooks, overlay rendering, audio I/O) from model inference. The Rust + Tauri v2 shell owns everything that must never stall; speech and vision models run behind pluggable localhost interfaces so they can be swapped freely without recompiling the app.

## Repository Layout (Target)

```text
freefall/
├── Cargo.toml
├── package.json
├── config.example.toml
├── assets/
│   ├── banner.svg
│   ├── logo-mark.svg
│   └── logo-mark-mono.svg
├── src-tauri/
│   ├── tauri.conf.json          # Tray icon, Live overlay window, Dev inspector window
│   └── src/
│       ├── main.rs              # App boot, tray menu, global hotkeys, Live ↔ Dev toggle
│       ├── config.rs            # TOML loader + runtime profile switching
│       ├── events.rs            # Typed event bus feeding both Live and Dev views
│       ├── capture/
│       │   ├── dxgi.rs          # Desktop Duplication ring buffer + pixel-diff gate
│       │   └── uia.rs           # Active window metadata + optional IUIAutomation tree
│       ├── audio/
│       │   ├── mic.rs           # WASAPI capture + Silero VAD + barge-in signal
│       │   └── stt.rs           # SttProvider trait: sherpa-onnx | openai_ws | direct_audio
│       ├── brain/
│       │   ├── mod.rs           # BrainProvider trait + step loop + action normalizer
│       │   ├── openai_compat.rs # HTTP client for Ollama, llama-server, or compatible APIs
│       │   └── acp.rs           # Reserved trait impl for Agent Client Protocol (v2)
│       ├── control/
│       │   ├── overlay.rs       # Win32 layered/click-through + WDA_EXCLUDEFROMCAPTURE
│       │   ├── input.rs         # SendInput wrapper (mouse, wheel, keyboard, hotkeys)
│       │   ├── tools.rs         # Shared ToolExecutor (future MCP server target)
│       │   └── safety.rs        # WH_MOUSE_LL / WH_KEYBOARD_LL abort hook + confirm-gates
│       └── tts.rs               # TtsProvider trait (Noop in MVP; Piper / Kokoro in v2)
└── src/
    ├── theme.css                # Dark sky and cloud tokens from docs/DESIGN.md
    ├── overlay/                 # Live mode: transparent annotations canvas + Live Pill
    └── dev/                     # Dev mode: Transcript, Frame, Trace, and Settings panes
```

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

- `openai_compat` *(MVP)* — Talks to any OpenAI-compatible `/v1/chat/completions` endpoint (Ollama, `llama-server`, vLLM, LM Studio, or local swap proxies), with thin prompt/parser adapters for `Fara1.5-9B`, `UI-TARS-1.5-7B`, and `Gemma 4 E4B`.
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
- **Physical override:** Low-level Windows hooks ignore synthetic `SendInput` events and immediately pause the active loop on deliberate physical mouse movement (`> physical_mouse_abort_px`) or double-`Esc`.
- **Dry-run & Guide-only:** Dev mode can disable `SendInput` entirely while still drawing intended click targets so grounding can be verified safely.
- **Risky action gates:** Destructive or irreversible actions pause execution until explicitly confirmed in the Live Pill.

# MVP Plan

Goal: ship a minimal, rock-solid Windows 11 desktop companion built with **Rust + Tauri v2** that runs completely locally against swappable OpenAI-compatible and streaming STT endpoints, with both a minimal **Live mode** overlay and a full **Dev mode** inspector from day one.

## Locked-In Choices

| Area | Decision |
|---|---|
| **Desktop shell** | Rust + Tauri v2 with decoupled localhost HTTP/WS inference backends |
| **Voice input** | Pluggable: CPU streaming (`sherpa-onnx`), GPU WebSocket streaming (`Voxtral Realtime`), and direct-audio VLM (`Gemma 4 E4B`), selectable in Dev mode |
| **Vision / action models** | `Fara1.5-9B`, `UI-TARS-1.5-7B`, and `Gemma 4 E4B`, all selectable in Dev mode |
| **Voice output (TTS)** | Text-only floating pill in MVP; clean `TtsProvider` trait reserved for `Piper` / `Kokoro` in v2 |
| **Control scope** | Guide/annotate plus full `click`, `type_text`, `scroll`, and `hotkey` with confirm-gates from day one |
| **External integrations** | Purely local desktop in MVP (no third-party app or smart-home hooks) |
| **Future cloud/CLI option** | Reserved `AcpProvider` trait slot for Agent Client Protocol (for example Gemini via `agy acp` or Haiku via Claude Code adapters) |

## Feature List

### Core Loop

- System tray app with global hotkeys: push-to-talk / toggle listening, toggle Live ↔ Dev mode, pause / resume.
- Active-monitor DXGI capture into a rolling memory buffer with pixel-diff gating (captures on speech, post-action settle, or meaningful screen changes rather than streaming 30 FPS to the model).
- Optional foreground Windows UI Automation (`IUIAutomation`) element tree snapshot to complement pixel coordinates.
- WASAPI microphone capture with Silero VAD and barge-in interruption when speech resumes mid-task.
- Unified internal tool executor:
  - `annotate(shape, bounds, label)` — non-destructive highlight on screen
  - `click(x, y, button, count)` — single, double, or right click
  - `type_text(text)` — keyboard text input
  - `scroll(x, y, dx, dy)` — wheel scrolling
  - `hotkey(keys)` — key chords
  - `wait(ms)` — pause for UI settle
  - `ask_confirm(reason, pending_action)` — hold inside the Live Pill until approved
  - `done(summary)` — complete task and return to idle

### Live Mode (Minimal Overlay)

- Frameless, always-on-top, click-through transparent window (`WS_EX_LAYERED | WS_EX_TRANSPARENT`).
- Excluded from DXGI screen capture via `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)` so annotations never feed back into the vision model.
- Crisp vector annotations (rings, boxes, arrows, cursor target markers, brief labels) that fade automatically after an action lands or a timeout elapses.
- Minimal floating frosted pill:
  - State dot (`Idle`, `Listening`, `Thinking`, `Acting`, `Paused`, `Confirm`)
  - Last 1–2 lines of streamed agent text
  - Click-to-type text fallback input
  - Inline **Confirm** / **Cancel** buttons for gated actions

### Dev Mode (Full Inspector)

- Separate window built from the same web frontend codebase:
  - **Transcript pane:** mic level meter, VAD boundaries, live partial vs. finalized text, detected language, RTF / emit latency.
  - **Frame inspector:** last frame actually sent to the vision model (with drawn target crosshairs), diff score, resolution, sent vs. skipped counter, and optional UIA tree view.
  - **Trace log:** prompt summary, streaming reasoning/thinking text, raw unparsed model output, parsed action JSON, tool result, and per-step latency waterfall (`VAD → STT → Capture → TTFT → Decode → Act → Settle`).
  - **Live controls:** switch STT backend, switch brain profile (`Fara1.5-9B`, `UI-TARS-1.5-7B`, `Gemma 4 E4B`), toggle `Guide-only`, toggle `Dry-run` (draws intended clicks without moving the cursor), and export session logs as JSONL.

### Safety & Human Takeover

- Global low-level hook (`WH_MOUSE_LL` / `WH_KEYBOARD_LL`) that ignores synthetic `SendInput` events (`LLMHF_INJECTED` / `LLKHF_INJECTED`).
- Moving the physical mouse past the abort threshold (default `32 px`) or double-tapping `Esc` immediately halts execution and switches to `Paused`.
- Configurable confirm-gate rules: confirm risky actions by default (delete, uninstall, send, publish, purchase, elevated shells) plus a `confirm_all_clicks` toggle for testing.
- Voice barge-in cancels the current step immediately so you can redirect mid-task.

## Out of Scope for MVP (Reserved v2 Slots)

- **`AcpProvider` implementation** (`agy acp`, `claude-code-acp`, and an MCP server wrapper around the shared tool executor).
- **Spoken replies** (`Piper` / `Kokoro` behind `TtsProvider`, plus audio playback barge-in).
- **External MCP integrations** beyond local desktop control.
- **Multi-monitor spanning** beyond the primary or active monitor.
- **Installer / auto-updater** (run from local build output during MVP).

## Suggested Milestones

1. **Shell & Overlay** — Tauri v2 tray app, global hotkeys, transparent click-through overlay with `WDA_EXCLUDEFROMCAPTURE`, Live Pill + empty Dev window using the `freefall` dark sky theme.
2. **Capture & Safety** — DXGI ring buffer, pixel-diff gate, frame inspector in Dev mode, `SendInput` tool executor, dry-run crosshair mode, and physical-mouse / double-`Esc` abort hook.
3. **Voice Input** — WASAPI mic + Silero VAD + `SttProvider` trait with `sherpa-onnx` CPU streaming first, then `openai_ws` (`Voxtral Realtime`) and `direct_audio` passthrough.
4. **Brain Loop** — `BrainProvider` trait + `openai_compat` adapters for `Fara1.5-9B`, `UI-TARS-1.5-7B`, and `Gemma 4 E4B` (normalizing coordinate formats into one action enum), streaming reasoning + waterfall timing into Dev mode.
5. **Confirm Gates & Polish** — Risky-action pauses in the Live Pill, barge-in cancellation, JSONL trace export, and tuning frame downscaling/settle delays on real tasks.

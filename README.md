<p align="center">
  <img src="assets/banner.svg" alt="Freefall — Local voice and screen companion for Windows" width="100%" />
</p>

<p align="center">
  <strong>Status:</strong> Design and MVP plan only. No application code has been written yet.
</p>

Freefall is a local, voice-and-screen companion for Windows. It watches your active monitor through a lightweight capture loop, listens to live speech, draws subtle click-through annotations directly on screen, and operates your mouse and keyboard with instant human takeover.

All inference runs through decoupled local endpoints—such as **Ollama**, **`llama.cpp`**, and **`sherpa-onnx`**—so models stay swappable without touching the desktop shell. An open **ACP (Agent Client Protocol)** slot is planned so cloud or CLI agents can plug in later without changing the app core.

## Two Modes

**Live mode** keeps only what you need on screen: a transparent, click-through overlay excluded from screen capture (`WDA_EXCLUDEFROMCAPTURE`), temporary highlight rings and labels, and a frosted floating pill showing status, short text replies, and Confirm/Cancel prompts.

**Dev mode** opens a full inspector beside it: live microphone levels, VAD boundaries, partial vs. finalized transcripts, the exact frame sent to the vision model with its diff score, streaming reasoning tokens, raw model output, parsed tool calls, step-by-step latency timings, and live switching for STT and vision models.

## Planned Highlights

- **Continuous screen loop with diff gating** — Windows Desktop Duplication (DXGI) captures at 30 Hz into a ring buffer and only sends frames when pixels change, you speak, or an action settles.
- **Pluggable live speech-to-text** — CPU streaming via `sherpa-onnx` (`0 MB` VRAM) alongside optional GPU WebSocket streaming (`Voxtral Realtime` via `llama-server`) or native audio input (`Gemma 4 E4B`).
- **Selectable local brains** — Switch in Dev mode between `Fara1.5-9B`, `UI-TARS-1.5-7B`, and `Gemma 4 E4B` over standard OpenAI-compatible HTTP endpoints.
- **Guide and Act from day one** — Non-destructive on-screen annotations plus `click`, `type_text`, `scroll`, and `hotkey` actions via `SendInput`.
- **Instant safety handoff** — Moving your physical mouse or pressing `Esc` twice immediately pauses control, and risky actions pause inside the pill for confirmation.
- **Text-first MVP, future-ready slots** — Text-only replies first, with clean traits reserved for local TTS (`Piper` or `Kokoro`) and ACP backends (such as Antigravity `agy acp` or Claude Code adapters).

## Quick Local Setup (Planned)

Freefall talks to standard local servers configured in [`config.example.toml`](config.example.toml). A minimal local stack uses **Ollama** for vision models and **`sherpa-onnx`** on CPU for live transcription:

```bash
# 1. Start Ollama and pull a local vision-action model
ollama pull hf.co/bartowski/Fara1.5-9B-GGUF:Q4_K_M

# 2. Optional: pull Gemma 4 E4B for native audio + vision experiments
ollama pull gemma4:e4b

# 3. Copy the example config and point stt.sherpa_onnx.model_dir at your extracted model
cp config.example.toml config.toml
```

Any OpenAI-compatible `http://localhost:<port>/v1` server works—including `llama-server`, vLLM, LM Studio, or a local model-swap proxy. Full setup options are documented in [`docs/setup.md`](docs/setup.md).

## Documentation

| Document | Contents |
|---|---|
| [`docs/mvp-plan.md`](docs/mvp-plan.md) | MVP scope, Live vs. Dev mode features, safety model, milestones, and deferred v2 items |
| [`docs/architecture.md`](docs/architecture.md) | Rust + Tauri v2 structure, three decoupled loops, provider traits, and future ACP + MCP design |
| [`docs/setup.md`](docs/setup.md) | Standalone local setup for Ollama, `llama.cpp`, and `sherpa-onnx` |
| [`docs/DESIGN.md`](docs/DESIGN.md) | Logo mark, typography (`Instrument Sans` + `JetBrains Mono`), and dark sky/cloud palette tokens |

## Brand Assets

- [`assets/banner.svg`](assets/banner.svg) — Hero banner
- [`assets/logo-mark.svg`](assets/logo-mark.svg) — App icon mark
- [`assets/logo-mark-mono.svg`](assets/logo-mark-mono.svg) — Monochrome system tray / favicon glyph

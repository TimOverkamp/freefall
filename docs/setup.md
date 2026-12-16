# Local Setup

Freefall connects to standard open local inference servers. Nothing is bundled into the desktop app itself, so you can choose the lightest stack that fits your hardware.

## Recommended Baseline (Zero-VRAM STT + Local Vision)

Running speech-to-text on CPU keeps your full GPU VRAM available for the vision-action model.

### 1. Speech-to-Text (`sherpa-onnx`, CPU)

1. Download a pre-exported **streaming transducer** model archive from [`k2-fsa/sherpa-onnx`](https://github.com/k2-fsa/sherpa-onnx) releases (for example **`sherpa-onnx-nemotron-3.5-asr-streaming-0.6b-560ms-int8-2026-06-11`** for multilingual streaming including German and English). The directory must contain `encoder*.onnx`, `decoder*.onnx`, `joiner*.onnx` (int8 exports are preferred automatically), and `tokens.txt`.
2. Extract it locally (for example into `./models/`).
3. Point `stt.sherpa_onnx.model_dir` in `config.toml` at that directory.
4. Download `silero_vad.onnx` (sherpa-onnx releases, `asr-models` tag) to `./models/silero_vad.onnx` or set `audio.vad_model`. Voice activity detection is needed by every STT provider.

From the repository root (PowerShell or bash; Windows 10+ ships `curl.exe` and `tar.exe`):

```bash
mkdir models
cd models
curl -LO https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-nemotron-3.5-asr-streaming-0.6b-560ms-int8-2026-06-11.tar.bz2
tar xf sherpa-onnx-nemotron-3.5-asr-streaming-0.6b-560ms-int8-2026-06-11.tar.bz2
curl -LO https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/silero_vad.onnx
# Second pass for the final transcript (stt.sherpa_onnx.final_model_dir; optional)
curl -LO https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8.tar.bz2
tar xf sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8.tar.bz2
cd ..
```

The streaming model shows live partial transcripts. When the VAD ends an utterance, the offline **Parakeet TDT 0.6B v3** model (25 European languages including German and English, with punctuation) re-transcribes the whole utterance for the final text, which is noticeably more accurate. Set `final_model_dir = ""` to skip the second pass.

> Offline (non-streaming) exports such as `sherpa-onnx-qwen3-asr-0.6B-int8` are not wired up in the MVP.

Expected CPU behavior (reference: modern 8-core desktop CPU, `num_threads = 8`, `0 MB` VRAM):
- `Nemotron 3.5 Streaming 0.6B INT8`: ~`0.18` RTF (~5.5× real-time), ~`800 MB` RAM, true streaming with mid-stream language switching.

### 2. Vision / Action Model (Ollama)

Install [Ollama](https://ollama.com/) and pull the models you want selectable in Dev mode:

```bash
# Dedicated pixel-to-coordinate computer-use model (~6.8 GB Q4_K_M)
ollama pull hf.co/bartowski/Fara1.5-9B-GGUF:Q4_K_M

# Optional: native audio + vision model (~6.6 GB)
ollama pull gemma4:e4b
```

Copy [`../config.example.toml`](../config.example.toml) to `config.toml` in the repository root (or point `FREEFALL_CONFIG` at any path) and confirm the Ollama base URL (`http://127.0.0.1:11434/v1`). Each `[brain.profiles.*]` entry names its prompt/parser `adapter` (`fara`, `ui_tars`, or `gemma`), so custom model names work. Relative paths in the config resolve next to the config file.

## Optional: `llama.cpp` (`llama-server`)

If you prefer running GGUF weights directly (for `UI-TARS-1.5-7B`, `Fara1.5-9B` with an explicit `--mmproj`, or GPU streaming STT via `Voxtral-Mini-4B-Realtime`), start `llama-server` with its OpenAI-compatible API:

```bash
# Example: vision-action model with explicit multimodal projector
llama-server -m Fara1.5-9B-Q4_K_M.gguf --mmproj Fara1.5-9B.mmproj-f16.gguf \
  -ngl 999 -c 8192 --host 127.0.0.1 --port 8080

# Example: realtime streaming STT on GPU (~4 GB VRAM, Vulkan or CUDA)
llama-server -m Voxtral-Mini-4B-Realtime-2602-Q4_K_M.gguf \
  --mmproj mmproj-Voxtral-Mini-4B-Realtime-2602-Q8_0.gguf \
  -ngl 999 -np 1 -c 4096 --host 127.0.0.1 --port 8080
```

> **Note:** Any other OpenAI-compatible endpoint (`http://localhost:<port>/v1`) works identically—including vLLM, LM Studio, or local model-swap proxies that load one model at a time on demand.

## Optional: Future ACP Backends (Planned)

When `brain.acp` lands after the MVP, no local GPU is required for reasoning if you prefer cloud/CLI agents:

- **Antigravity:** `agy acp` (JSON-RPC 2.0 over `stdio`)
- **Claude Code:** standard ACP adapter such as `claude-code-acp`

Freefall will expose its desktop actions as a local MCP server to whichever ACP process is configured.

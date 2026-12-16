# Local Setup

Freefall connects to standard open local inference servers. Nothing is bundled into the desktop app itself, so you can choose the lightest stack that fits your hardware.

## Recommended Baseline (Zero-VRAM STT + Local Vision)

Running speech-to-text on CPU keeps your full GPU VRAM available for the vision-action model.

### 1. Speech-to-Text (`sherpa-onnx`, CPU)

The default is **Parakeet TDT 0.6B v3** (`sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8`): an offline transducer for 25 European languages including German and English, with punctuation and capitalization. Silero VAD cuts your speech into utterances; Parakeet transcribes each one, and re-decodes the growing utterance about once a second while you speak for the live preview.

From the repository root (PowerShell or bash; Windows 10+ ships `curl.exe` and `tar.exe`):

```bash
mkdir models
cd models
curl -LO https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8.tar.bz2
tar xf sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8.tar.bz2
curl -LO https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/silero_vad.onnx
cd ..
```

This matches `stt.sherpa_onnx.offline_model_dir` and `audio.vad_model` in `config.example.toml`. Any model folder must contain `encoder*.onnx`, `decoder*.onnx`, `joiner*.onnx` (int8 exports are preferred automatically) and `tokens.txt`.

**Optional streaming preview:** set `stt.sherpa_onnx.model_dir` to a streaming transducer such as `sherpa-onnx-nemotron-3.5-asr-streaming-0.6b-560ms-int8-2026-06-11` (same release page) for lower-latency partials. Parakeet still writes the final text.

> Other offline exports (Qwen3-ASR, Whisper, SenseVoice) are not wired up in the MVP.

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

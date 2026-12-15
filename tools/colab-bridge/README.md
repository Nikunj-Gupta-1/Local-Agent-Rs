# `colab_bridge.py` — Google Colab GPU Bridge for `Local-Agent-Rs`

Use your **Google AI Pro Colab compute units** (`G4`, `A100`, `L4`, `T4`, `H100`) as an OpenAI-compatible backend for `Local-Agent-Rs` **without exposing Colab via public tunnels/proxies** and **without modifying any Rust code**.

## How It Works
- Runs **locally** (on Windows 11 inside **WSL 2**, or natively on macOS/Linux) and binds strictly to `127.0.0.1:1235` (WSL 2 auto-forwards localhost ports to Windows `127.0.0.1:1235`, avoiding LM Studio on `1234`).
- Uses **only** the official [`google-colab-cli`](https://github.com/googlecolab/google-colab-cli) (`colab new`, `colab exec`, `colab stop`, `colab usage`).
- Inside the Colab VM, runs `ollama serve` strictly on `127.0.0.1:11434` (never exposed publicly), auto-detects the actual allocated GPU via `nvidia-smi`, pulls the **single best-fit 2026 model** for that GPU over Ollama's fast CDN (~45–75s cold boot), and streams tokens + tool calls live over Google's official Jupyter WebSocket.
- **0 CU used while idle:** boots lazily on your first prompt, enforces smart per-GPU idle auto-stop (**10 min** on `L4`/`T4`, **5 min** on `G4`/`A100`/`H100`), enforces dual budget caps (`--max-units` + `--min-balance`), and always calls `colab stop` on `Ctrl+C` or exit.

## Automatic GPU → Model Mapping (1 Best-Fit Model Per Tier)

| Allocated GPU (`nvidia-smi`) | Default Model | Alternates (Pre-Launch Selectable) | Context (`Q8_0` KV) | Idle Auto-Stop |
|---|---|---|---|---|
| **G4** (RTX PRO 6000 Blackwell · 96 GB) | `qwen4` | `qwen3-coder-next`, `nemotron-3.5-super`, `devstral-2:123b` | `128k` | `5 min` |
| **H100 / A100-80GB** (80 GB) | `qwen4` | `qwen3-coder-next`, `gemma4:31b` | `128k` | `5 min` |
| **A100-40GB** (40 GB) | `gemma4:31b` | `glm-4.7-flash`, `devstral-small-2`, `qwen4` | `128k` | `5 min` |
| **L4** (24 GB · best CU value) | `gemma4:26b` (MoE · 3.8B active) | `devstral-small-2`, `glm-4.7-flash` | `64k` | `10 min` |
| **T4** (16 GB · fallback) | `gemma4:12b` | `qwen3.5:9b`, `nemotron-3.5-bolt:e4b` | `64k` | `10 min` |

*(Google TPUs `v5e1`/`v6e1` are intentionally excluded because Ollama/`llama.cpp` require CUDA and XLA compilation on TPU adds 3–10 min per cold boot.)*

---

## Setup on Windows 11 (WSL 2) or macOS/Linux

```bash
# 1. Install uv & official google-colab-cli (inside WSL 2 on Windows, or Terminal on macOS/Linux)
curl -LsSf https://astral.sh/uv/install.sh | sh
# Note: `--with keyrings.alt` ensures OAuth2 tokens persist in headless WSL 2 / Linux
# environments that do not run a desktop SecretService keyring daemon.
uv tool install --with keyrings.alt google-colab-cli
uv tool update-shell

# 2. Authenticate once with your Google account (first `colab usage` triggers OAuth2 sign-in)
colab usage

# 3. Optional one-shot live persistence & GPU detection check (~0.1 CU, auto-stops VM)
cd tools/colab-bridge
uv run --python 3.12 colab_bridge.py --probe-persistence
```

## Running the Bridge

```bash
cd tools/colab-bridge

# Interactive pre-launch selector (choose GPU & model BEFORE spending any units;
# --min-balance 400 protects your permanent units when burning 200 expiring units)
uv run --python 3.12 colab_bridge.py --min-balance 400 --max-units 15
```

Then in `Local-Agent-Rs` (**Settings → OpenAI-Compatible / LM Studio**):
1. Set **API Base URL** to `http://127.0.0.1:1235/v1`.
2. Click **Test & Fetch Models** (responds instantly with 0 CU spent).
3. Start chatting! Your first message boots the VM (~45–75s) and subsequent turns stream immediately.

### Useful Control Endpoints
- **Check live GPU, model, idle countdown & CU balance:** `curl http://127.0.0.1:1235/admin/status`
- **Stop Colab VM immediately (0 CU burn right away):** `curl -X POST http://127.0.0.1:1235/admin/stop`
- **Or simply press `Ctrl+C`** in the bridge terminal — `colab stop` is invoked automatically.

## Automated Tests (0 CU Used)

```bash
cd tools/colab-bridge
uv run --python 3.12 --extra dev pytest -v
```

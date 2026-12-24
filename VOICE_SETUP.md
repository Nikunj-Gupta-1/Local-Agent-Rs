# Local Neural Voice Setup Guide (Windows 11 & macOS — 100% CPU, Zero VRAM)

Local-Agent-Rs v2.0 includes a native, 100% offline **Voice Worker** (`scripts/voice-server/server.py`) that runs completely on **CPU** (keeping 100% of your GPU VRAM free for local LLMs like Magnitude, LM Studio, or Ollama):

- **Speech-to-Text (STT):** `faster-whisper` (`base` int8 on CPU, with PyAV 16 kHz mono decoding for WebM/Opus, WAV, OGG, and iOS Safari MP4/M4A — no external `ffmpeg` required)
- **Text-to-Speech (TTS):** `Kokoro-82M` (`kokoro-onnx` on CPU, streaming 24 kHz natural neural WAV audio directly to your phone, Mac, or Windows browser)
- **Low-RAM Serialized Pipeline:** Inference is serialized with `_kokoro_infer_lock` / `_whisper_infer_lock` and automatic 380-character chunking on the worker, paired with a 1-ahead prefetch pipeline in the Web UI — keeping RAM around ~300–550 MB even during fast streaming replies and ensuring consistent Kokoro voice playback from start to finish.

---

## Windows 11 Setup (Native Python — No WSL2 Needed)

Run once from the repository root:

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\voice-server\setup-voice.ps1
```

This creates an isolated virtual environment at `%LOCALAPPDATA%\LocalAgent\voice-venv\`, installs `faster-whisper`, `kokoro-onnx`, `soundfile`, `fastapi`, and `uvicorn`, and downloads the CPU voice models (`faster-whisper` `base` + `kokoro-v1.0.onnx` + `voices-v1.0.bin`) into `%LOCALAPPDATA%\LocalAgent\voice-models\`.

Once installed, `local-agent-service.exe` automatically spawns and supervises the voice worker windowlessly on `http://127.0.0.1:8178` whenever you start Local-Agent-Rs (`.\scripts\start-workspace.cmd`), and stops both cleanly on `.\scripts\stop-workspace.cmd`.

---

## Phone Microphone & Live Voice over Tailscale (HTTPS)

iOS Safari and Android Chrome **require HTTPS** for microphone recording (`getUserMedia`). Enable Tailscale's free, tailnet-only HTTPS proxy once on your Windows host:

```powershell
tailscale serve --bg 7860
```

*(Requires **HTTPS Certificates** enabled once in your Tailscale Admin Console → DNS.)*

Then open **`https://<your-host>.<your-tailnet>.ts.net`** on your phone or laptop:
- **Mic Button (Tap-to-Talk):** Tap to start recording, tap again (or tap **Send Now** in the Voice banner) to transcribe into the input box.
- **Voice Button (Live Hands-Free Mode):** Immediately unlocks mobile audio (`AudioContext`), listens continuously with a live mic level meter, auto-sends when you pause, streams Kokoro-82M speech straight to your phone speaker, and automatically resumes listening once the reply finishes. Tap **Interrupt** at any time to barge in, or **End Voice** to exit.
- **Local URLs Unchanged:** `http://127.0.0.1:7860` on the host and `http://<tailscale-ip>:7860` keep working untouched.

---

## macOS Setup (Optional Local Voice)

```bash
python3 -m venv "$HOME/Library/Application Support/LocalAgent/voice-venv"
"$HOME/Library/Application Support/LocalAgent/voice-venv/bin/pip" install faster-whisper kokoro-onnx soundfile fastapi uvicorn
```

After installing, `local-agent-daemon` automatically detects `"$HOME/Library/Application Support/LocalAgent/voice-venv/bin/python"` and starts `scripts/voice-server/server.py` alongside the daemon when you run `./scripts/macos/run.sh` (or you can run it manually anytime):

```bash
"$HOME/Library/Application Support/LocalAgent/voice-venv/bin/python" scripts/voice-server/server.py
```

---

## Troubleshooting

- **"Microphone requires HTTPS":** On a phone or another laptop, open `https://<your-host>.<your-tailnet>.ts.net` instead of `http://<tailscale-ip>:7860` (the Voice banner includes a direct **Open HTTPS** button when Tailscale MagicDNS is detected).
- **Check Voice Worker Health:** Visit `http://127.0.0.1:8178/health` on the host (or check **Settings → Voice** in the Web UI).
- **Zero-Install Cloud/Browser Fallbacks:** In **Settings → Voice**, you can switch STT to **Gemini Audio** (reusing your Gemini API key) or TTS to **Browser SpeechSynthesis** at any time.

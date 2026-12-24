#!/usr/bin/env python3
"""
Local-Agent-Rs v2.0 Native CPU Local Neural Voice Worker
- STT: faster-whisper (CTranslate2 CPU int8, bundled PyAV decodes WebM/MP4/M4A/WAV/OGG)
- TTS: kokoro-onnx (Kokoro-82M neural TTS on CPU via onnxruntime -> 24kHz WAV)
- 100% CPU-only so 100% of GPU VRAM stays dedicated to local LLMs (Magnitude/LM Studio/Ollama)
- Works natively on both Windows 11 and macOS (zero WSL2 or Docker required).
"""

import io
import os
import sys
import tempfile
import threading
import urllib.request
from pathlib import Path
from typing import Optional

# Force CPU-only execution so we NEVER touch local LLM GPU VRAM
os.environ.setdefault("CUDA_VISIBLE_DEVICES", "")
os.environ.setdefault("ORT_DISABLE_CUDA", "1")

import numpy as np
import soundfile as sf
from fastapi import FastAPI, Request, Response
from fastapi.responses import JSONResponse
from pydantic import BaseModel
import uvicorn

KOKORO_MODEL_URL = (
    "https://github.com/thewh1teagle/kokoro-onnx/releases/download/model-files-v1.0/kokoro-v1.0.onnx"
)
KOKORO_VOICES_URL = (
    "https://github.com/thewh1teagle/kokoro-onnx/releases/download/model-files-v1.0/voices-v1.0.bin"
)

def default_models_dir() -> Path:
    if sys.platform == "win32":
        base = os.environ.get("LOCALAPPDATA") or str(Path.home() / "AppData" / "Local")
        return Path(base) / "LocalAgent" / "voice-models"
    if sys.platform == "darwin":
        return Path.home() / "Library" / "Application Support" / "LocalAgent" / "voice-models"
    return Path.home() / ".local" / "share" / "local-agent" / "voice-models"

MODELS_DIR = Path(os.environ.get("LOCAL_AGENT_VOICE_MODELS_DIR", str(default_models_dir())))
WHISPER_MODEL_NAME = os.environ.get("LOCAL_AGENT_WHISPER_MODEL", "base")
HOST = os.environ.get("LOCAL_AGENT_VOICE_HOST", "127.0.0.1")
PORT = int(os.environ.get("LOCAL_AGENT_VOICE_PORT", "8178"))

app = FastAPI(title="Local-Agent Voice Worker (CPU)", version="2.0.0")

_whisper_lock = threading.Lock()
_kokoro_lock = threading.Lock()
_whisper_infer_lock = threading.Lock()
_kokoro_infer_lock = threading.Lock()
_whisper_model = None
_kokoro_model = None


def ensure_file(url: str, dst: Path) -> Path:
    dst.parent.mkdir(parents=True, exist_ok=True)
    if dst.exists() and dst.stat().st_size > 1_000_000:
        return dst
    tmp = dst.with_suffix(dst.suffix + ".part")
    print(f"[voice] Downloading {dst.name} ...", flush=True)
    urllib.request.urlretrieve(url, tmp)
    tmp.replace(dst)
    print(f"[voice] Ready: {dst} ({dst.stat().st_size // (1024*1024)} MB)", flush=True)
    return dst


def get_whisper():
    global _whisper_model
    if _whisper_model is not None:
        return _whisper_model
    with _whisper_lock:
        if _whisper_model is None:
            from faster_whisper import WhisperModel

            cache_dir = MODELS_DIR / "whisper"
            cache_dir.mkdir(parents=True, exist_ok=True)
            print(f"[voice] Loading faster-whisper '{WHISPER_MODEL_NAME}' (CPU int8)...", flush=True)
            _whisper_model = WhisperModel(
                WHISPER_MODEL_NAME,
                device="cpu",
                compute_type="int8",
                download_root=str(cache_dir),
            )
            print("[voice] faster-whisper ready.", flush=True)
        return _whisper_model


def get_kokoro():
    global _kokoro_model
    if _kokoro_model is not None:
        return _kokoro_model
    with _kokoro_lock:
        if _kokoro_model is None:
            from kokoro_onnx import Kokoro

            model_path = ensure_file(KOKORO_MODEL_URL, MODELS_DIR / "kokoro-v1.0.onnx")
            voices_path = ensure_file(KOKORO_VOICES_URL, MODELS_DIR / "voices-v1.0.bin")
            print("[voice] Loading Kokoro-82M ONNX (CPU)...", flush=True)
            _kokoro_model = Kokoro(str(model_path), str(voices_path))
            print("[voice] Kokoro-82M ready.", flush=True)
        return _kokoro_model


@app.get("/health")
def health():
    voices = [
        "af_heart",
        "af_bella",
        "af_nova",
        "am_adam",
        "am_michael",
        "bf_emma",
        "bm_george",
    ]
    if _kokoro_model is not None:
        try:
            voices = sorted(list(_kokoro_model.get_voices()))
        except Exception:
            pass
    return {
        "ok": True,
        "device": "cpu",
        "stt": f"faster-whisper ({WHISPER_MODEL_NAME})",
        "tts": "kokoro-82m-onnx",
        "voices": voices,
        "detail": f"Local CPU Voice ready (faster-whisper {WHISPER_MODEL_NAME} + Kokoro-82M)",
    }


def decode_audio_16k_mono(path: Path) -> np.ndarray:
    """Decode WAV/OGG/FLAC/WebM/MP4/M4A to 16kHz mono float32 numpy array cleanly across PyAV 11-19+."""
    import av

    with av.open(str(path)) as container:
        audio_streams = [s for s in container.streams if s.type == "audio"]
        if not audio_streams:
            raise ValueError("No audio stream found in recording")
        stream = audio_streams[0]
        resampler = av.AudioResampler(format="fltp", layout="mono", rate=16000)
        chunks = []
        for frame in container.decode(stream):
            for out_frame in resampler.resample(frame):
                arr = out_frame.to_ndarray()
                if arr.ndim == 2:
                    arr = arr[0]
                chunks.append(arr.astype(np.float32, copy=False))
        for out_frame in resampler.resample(None):
            arr = out_frame.to_ndarray()
            if arr.ndim == 2:
                arr = arr[0]
            chunks.append(arr.astype(np.float32, copy=False))
    if not chunks:
        return np.zeros(0, dtype=np.float32)
    return np.concatenate(chunks, axis=0)


@app.post("/v1/audio/transcriptions")
async def transcribe(request: Request):
    raw = await request.body()
    if not raw:
        return JSONResponse({"ok": False, "error": "Empty audio body"}, status_code=400)

    filename = request.headers.get("x-audio-filename", "recording.webm")
    ext = Path(filename).suffix.lower() or ".webm"
    if ext not in {".webm", ".mp4", ".m4a", ".wav", ".ogg", ".mp3", ".flac"}:
        ext = ".webm"

    tmp_path: Optional[Path] = None
    try:
        with tempfile.NamedTemporaryFile(delete=False, suffix=ext) as tf:
            tf.write(raw)
            tmp_path = Path(tf.name)
        audio_16k = decode_audio_16k_mono(tmp_path)
        if audio_16k.size == 0:
            return {"ok": True, "text": "", "language": "en"}
        model = get_whisper()
        with _whisper_infer_lock:
            segments, info = model.transcribe(
                audio_16k,
                beam_size=1,
                vad_filter=True,
            )
            text = " ".join(seg.text.strip() for seg in segments if seg.text.strip()).strip()
        return {
            "ok": True,
            "text": text,
            "language": getattr(info, "language", "en"),
        }
    except Exception as exc:
        return JSONResponse({"ok": False, "error": str(exc)}, status_code=500)
    finally:
        if tmp_path and tmp_path.exists():
            try:
                tmp_path.unlink()
            except OSError:
                pass


class SpeechRequest(BaseModel):
    input: str
    voice: str = "af_heart"
    speed: float = 1.0
    response_format: str = "wav"


def _chunk_for_kokoro(text: str, max_chars: int = 380) -> list[str]:
    """Keep each Kokoro-82M ONNX call safely within its 510-phoneme limit."""
    text = " ".join(text.split())
    if len(text) <= max_chars:
        return [text]
    chunks: list[str] = []
    cur = ""
    for word in text.split(" "):
        if cur and len(cur) + 1 + len(word) > max_chars:
            chunks.append(cur)
            cur = word
        else:
            cur = f"{cur} {word}" if cur else word
    if cur:
        chunks.append(cur)
    return chunks


@app.post("/v1/audio/speech")
def speak(req: SpeechRequest):
    text = (req.input or "").strip()
    if not text:
        return JSONResponse({"ok": False, "error": "Input text is empty"}, status_code=400)
    try:
        kokoro = get_kokoro()
        available = set(kokoro.get_voices())
        voice = req.voice if req.voice in available else "af_heart"
        speed = max(0.6, min(1.8, float(req.speed)))
        pieces = _chunk_for_kokoro(text)
        audio_parts: list[np.ndarray] = []
        sample_rate = 24000
        # Serialize ONNX + phonemizer inference so concurrent requests NEVER thrash CPU/RAM
        with _kokoro_infer_lock:
            for piece in pieces:
                samples, sr = kokoro.create(piece, voice=voice, speed=speed, lang="en-us")
                sample_rate = sr
                arr = np.asarray(samples, dtype=np.float32)
                if arr.size > 0:
                    audio_parts.append(arr)
        if not audio_parts:
            return JSONResponse({"ok": False, "error": "Kokoro produced empty audio"}, status_code=500)
        combined = np.concatenate(audio_parts, axis=0) if len(audio_parts) > 1 else audio_parts[0]
        buf = io.BytesIO()
        sf.write(buf, combined, sample_rate, format="WAV", subtype="PCM_16")
        return Response(content=buf.getvalue(), media_type="audio/wav")
    except Exception as exc:
        return JSONResponse({"ok": False, "error": str(exc)}, status_code=500)


if __name__ == "__main__":
    # Preload models if --preload passed (used during setup verification)
    if "--preload" in sys.argv:
        get_whisper()
        get_kokoro()
        print("[voice] Preload complete.", flush=True)
        if "--exit-after-preload" in sys.argv:
            sys.exit(0)
    uvicorn.run(app, host=HOST, port=PORT, log_level="warning")

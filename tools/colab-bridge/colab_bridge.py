#!/usr/bin/env python3
"""Local OpenAI-compatible bridge from Local-Agent-Rs to Google AI Pro Colab GPUs.

Uses ONLY the official `google-colab-cli` (no Cloudflare/ngrok tunnels or public
endpoints). Inside the allocated Colab VM, runs `ollama serve` strictly on
127.0.0.1:11434, auto-detects the allotted GPU via `nvidia-smi`, pulls the
single best-fit 2026 model for that GPU over Ollama's fast CDN, and streams
tokens/tool-calls back over Google's official Jupyter WebSocket to a local
FastAPI server on 127.0.0.1:1235.
"""

from __future__ import annotations

import argparse
import asyncio
import atexit
import base64
import contextlib
from dataclasses import dataclass, field
import json
import logging
import re
import signal
import subprocess
import sys
import time
from typing import Any, AsyncIterator, Callable

from fastapi import FastAPI, HTTPException, Request
from fastapi.responses import JSONResponse, StreamingResponse
import uvicorn

logging.basicConfig(
    level=logging.INFO,
    format="%(asctime)s [colab-bridge] %(levelname)s: %(message)s",
    datefmt="%H:%M:%S",
)
log = logging.getLogger("colab_bridge")

SSE_SENTINEL = "__COLAB_SSE__:"
JSON_SENTINEL = "__COLAB_JSON__:"
ERR_SENTINEL = "__COLAB_ERR__:"


@dataclass(frozen=True)
class GpuTierProfile:
    tier_key: str
    colab_gpu_flag: str
    display_name: str
    default_model: str
    alternates: tuple[str, ...]
    num_ctx: int
    idle_timeout_secs: int
    est_cu_per_hour: float


GPU_TIERS: dict[str, GpuTierProfile] = {
    "G4-96G": GpuTierProfile(
        tier_key="G4-96G",
        colab_gpu_flag="G4",
        display_name="NVIDIA RTX PRO 6000 Blackwell (96 GB)",
        default_model="qwen4",
        alternates=("qwen3-coder-next", "nemotron-3.5-super", "devstral-2:123b"),
        num_ctx=131_072,
        idle_timeout_secs=300,
        est_cu_per_hour=8.5,
    ),
    "H100-80G": GpuTierProfile(
        tier_key="H100-80G",
        colab_gpu_flag="H100",
        display_name="NVIDIA H100 (80 GB)",
        default_model="qwen4",
        alternates=("qwen3-coder-next", "gemma4:31b"),
        num_ctx=131_072,
        idle_timeout_secs=300,
        est_cu_per_hour=13.0,
    ),
    "A100-80G": GpuTierProfile(
        tier_key="A100-80G",
        colab_gpu_flag="A100",
        display_name="NVIDIA A100 (80 GB)",
        default_model="qwen4",
        alternates=("qwen3-coder-next", "gemma4:31b"),
        num_ctx=131_072,
        idle_timeout_secs=300,
        est_cu_per_hour=10.5,
    ),
    "A100-40G": GpuTierProfile(
        tier_key="A100-40G",
        colab_gpu_flag="A100",
        display_name="NVIDIA A100 (40 GB)",
        default_model="gemma4:31b",
        alternates=("glm-4.7-flash", "devstral-small-2", "qwen4"),
        num_ctx=131_072,
        idle_timeout_secs=300,
        est_cu_per_hour=7.5,
    ),
    "L4-24G": GpuTierProfile(
        tier_key="L4-24G",
        colab_gpu_flag="L4",
        display_name="NVIDIA L4 (24 GB)",
        default_model="gemma4:26b",
        alternates=("devstral-small-2", "glm-4.7-flash"),
        num_ctx=65_536,
        idle_timeout_secs=600,
        est_cu_per_hour=2.8,
    ),
    "T4-16G": GpuTierProfile(
        tier_key="T4-16G",
        colab_gpu_flag="T4",
        display_name="NVIDIA T4 (16 GB)",
        default_model="gemma4:12b",
        alternates=("qwen3.5:9b", "nemotron-3.5-bolt:e4b"),
        num_ctx=32_768,
        idle_timeout_secs=600,
        est_cu_per_hour=1.3,
    ),
}

GPU_FLAG_TO_DEFAULT_TIER: dict[str, str] = {
    "G4": "G4-96G",
    "H100": "H100-80G",
    "A100": "A100-40G",
    "L4": "L4-24G",
    "T4": "T4-16G",
}

FALLBACK_CHAINS: dict[str, list[str]] = {
    "H100": ["H100", "G4", "A100", "L4", "T4"],
    "G4": ["G4", "A100", "L4", "T4"],
    "A100": ["A100", "L4", "T4"],
    "L4": ["L4", "T4"],
    "T4": ["T4"],
}


def classify_gpu(gpu_name: str, vram_mib: int) -> GpuTierProfile:
    """Map live `nvidia-smi` GPU name + total VRAM (MiB) to the best-fit tier."""
    upper = gpu_name.upper()
    if "PRO 6000" in upper or "BLACKWELL" in upper or vram_mib >= 90_000:
        return GPU_TIERS["G4-96G"]
    if "H100" in upper:
        return GPU_TIERS["H100-80G"]
    if "A100" in upper and vram_mib >= 72_000:
        return GPU_TIERS["A100-80G"]
    if "A100" in upper or vram_mib >= 36_000:
        return GPU_TIERS["A100-40G"]
    if "L4" in upper or vram_mib >= 20_000:
        return GPU_TIERS["L4-24G"]
    return GPU_TIERS["T4-16G"]


def parse_usage_balance(raw_output: str) -> float | None:
    """Defensively extract remaining Colab compute units from `colab usage` output."""
    if not raw_output:
        return None
    patterns = [
        r"(?:remaining|available|balance)\s*(?:compute\s*units?)?\s*[:=]\s*([0-9]+(?:\.[0-9]+)?)",
        r"([0-9]+(?:\.[0-9]+)?)\s*(?:compute\s*units?|cu)\s*(?:remaining|available|left)",
        r"compute\s*units?\s*[:=]\s*([0-9]+(?:\.[0-9]+)?)",
    ]
    low = raw_output.lower()
    for pat in patterns:
        m = re.search(pat, low)
        if m:
            try:
                return float(m.group(1))
            except ValueError:
                continue
    return None


class BudgetExceededError(RuntimeError):
    """Raised when per-run CU cap or minimum remaining balance floor is hit."""


@dataclass
class BridgeConfig:
    host: str = "127.0.0.1"
    port: int = 1235
    session_name: str = "local-agent-gpu"
    preferred_gpu: str = "L4"
    high_mem: bool = True
    fallback_gpus: list[str] = field(default_factory=lambda: ["L4", "T4"])
    model_overrides: dict[str, str] = field(default_factory=dict)
    global_model_override: str | None = None
    idle_overrides_secs: dict[str, int] = field(default_factory=dict)
    max_units: float = 15.0
    min_balance: float | None = None
    watchdog_interval_secs: float = 15.0
    usage_poll_interval_secs: float = 120.0
    warm_on_start: bool = False

    def model_for_tier(self, tier: GpuTierProfile) -> str:
        if self.global_model_override:
            return self.global_model_override
        return self.model_overrides.get(tier.tier_key, tier.default_model)

    def idle_timeout_for_tier(self, tier: GpuTierProfile) -> int:
        if tier.tier_key in self.idle_overrides_secs:
            return self.idle_overrides_secs[tier.tier_key]
        if tier.colab_gpu_flag in self.idle_overrides_secs:
            return self.idle_overrides_secs[tier.colab_gpu_flag]
        return tier.idle_timeout_secs

    def nominal_model(self) -> str:
        tier_key = GPU_FLAG_TO_DEFAULT_TIER.get(self.preferred_gpu.upper(), "L4-24G")
        return self.model_for_tier(GPU_TIERS[tier_key])


class ColabCli:
    """Async wrapper over the official `google-colab-cli` binary."""

    def __init__(self, binary: str = "colab") -> None:
        self.binary = binary
        self._high_mem_supported: bool | None = None

    async def _run(
        self,
        args: list[str],
        stdin_text: str | None = None,
        timeout_secs: float = 180.0,
    ) -> tuple[int, str, str]:
        proc = await asyncio.create_subprocess_exec(
            self.binary,
            *args,
            stdin=asyncio.subprocess.PIPE if stdin_text is not None else asyncio.subprocess.DEVNULL,
            stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.PIPE,
            limit=4 * 1024 * 1024,
        )
        try:
            in_bytes = stdin_text.encode("utf-8") if stdin_text is not None else None
            out_b, err_b = await asyncio.wait_for(proc.communicate(in_bytes), timeout=timeout_secs)
        except (asyncio.TimeoutError, asyncio.CancelledError) as exc:
            with contextlib.suppress(ProcessLookupError):
                proc.kill()
            with contextlib.suppress(Exception):
                await proc.wait()
            if isinstance(exc, asyncio.CancelledError):
                raise
            raise TimeoutError(f"Command timed out: {self.binary} {' '.join(args)}") from exc
        return (
            proc.returncode or 0,
            out_b.decode("utf-8", errors="replace"),
            err_b.decode("utf-8", errors="replace"),
        )

    async def stop_orphaned_sessions(self) -> int:
        """Stop any server-side `[?] <endpoint>` sessions missing from local sessions.json."""
        stopped = 0
        try:
            rc, out, _err = await self._run(["sessions"], timeout_secs=25.0)
            if rc != 0 or not out:
                return 0
            for line in out.splitlines():
                m = re.match(r"^\s*\[\?\]\s+(\S+)", line)
                if m:
                    endpoint = m.group(1)
                    log.warning("Stopping orphaned Colab backend session '%s'...", endpoint)
                    rc2, _o2, _e2 = await self._run(["stop", "-s", endpoint], timeout_secs=45.0)
                    if rc2 == 0:
                        stopped += 1
        except Exception as exc:
            log.warning("Orphaned session check failed: %s", exc)
        return stopped

    async def new_session(self, name: str, gpu: str, high_mem: bool = True) -> None:
        args = ["new", "-s", name, "--gpu", gpu]
        # L4 only offers a single Standard shape in Colab CLI; skip --high-mem for L4
        use_hm = high_mem and gpu.upper() != "L4" and (self._high_mem_supported is not False)
        try:
            if use_hm:
                rc, out, err = await self._run([*args, "--high-mem"], timeout_secs=180.0)
                if rc == 0:
                    self._high_mem_supported = True
                    return
                combined = f"{out}\n{err}".lower()
                if "no such option" in combined or "unrecognized" in combined:
                    log.info("--high-mem not supported by installed colab CLI; retrying without it.")
                    self._high_mem_supported = False
                else:
                    raise RuntimeError(f"colab new --gpu {gpu} failed (rc={rc}): {(err or out).strip()}")

            rc, out, err = await self._run(args, timeout_secs=180.0)
            if rc != 0:
                raise RuntimeError(f"colab new --gpu {gpu} failed (rc={rc}): {(err or out).strip()}")
        except (TimeoutError, asyncio.CancelledError):
            await self.stop_orphaned_sessions()
            raise

    async def exec_code(self, name: str, code: str, timeout_secs: float = 480.0) -> str:
        cli_timeout = max(60, int(timeout_secs))
        rc, out, err = await self._run(
            ["exec", "-s", name, "--timeout", str(cli_timeout)],
            stdin_text=code,
            timeout_secs=timeout_secs,
        )
        if rc != 0:
            raise RuntimeError(f"colab exec failed (rc={rc}): {(err or out).strip()}")
        return out

    async def exec_stream(
        self,
        name: str,
        code: str,
        cancel_event: asyncio.Event | None = None,
        timeout_secs: float = 600.0,
    ) -> AsyncIterator[str]:
        cli_timeout = max(60, int(timeout_secs))
        proc = await asyncio.create_subprocess_exec(
            self.binary,
            "exec",
            "-s",
            name,
            "--timeout",
            str(cli_timeout),
            stdin=asyncio.subprocess.PIPE,
            stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.PIPE,
            limit=4 * 1024 * 1024,
        )
        assert proc.stdin is not None and proc.stdout is not None and proc.stderr is not None
        proc.stdin.write(code.encode("utf-8"))
        await proc.stdin.drain()
        proc.stdin.close()

        async def _kill_proc() -> None:
            if proc.returncode is None:
                with contextlib.suppress(ProcessLookupError):
                    proc.terminate()
                try:
                    await asyncio.wait_for(proc.wait(), timeout=2.0)
                except asyncio.TimeoutError:
                    with contextlib.suppress(ProcessLookupError):
                        proc.kill()
                    await proc.wait()

        try:
            while True:
                if cancel_event is not None and cancel_event.is_set():
                    await _kill_proc()
                    return
                read_task = asyncio.create_task(proc.stdout.readline())
                if cancel_event is not None:
                    cancel_task = asyncio.create_task(cancel_event.wait())
                    done, pending = await asyncio.wait(
                        {read_task, cancel_task},
                        return_when=asyncio.FIRST_COMPLETED,
                    )
                    for p in pending:
                        p.cancel()
                    if cancel_task in done:
                        await _kill_proc()
                        return
                    raw_line = read_task.result()
                else:
                    raw_line = await read_task

                if not raw_line:
                    break
                yield raw_line.decode("utf-8", errors="replace").rstrip("\r\n")

            rc = await proc.wait()
            if rc != 0 and not (cancel_event and cancel_event.is_set()):
                err_txt = (await proc.stderr.read()).decode("utf-8", errors="replace").strip()
                raise RuntimeError(f"colab exec stream exited with rc={rc}: {err_txt}")
        finally:
            await _kill_proc()

    async def stop_session(self, name: str) -> bool:
        try:
            rc, _out, _err = await self._run(["stop", "-s", name], timeout_secs=45.0)
            orphans = await self.stop_orphaned_sessions()
            return rc == 0 or orphans > 0
        except Exception as exc:
            log.warning("colab stop -s %s raised: %s", name, exc)
            return False

    def stop_session_sync(self, name: str) -> bool:
        try:
            res = subprocess.run(
                [self.binary, "stop", "-s", name],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                timeout=30,
                check=False,
            )
            return res.returncode == 0
        except Exception:
            return False

    async def get_usage(self) -> tuple[float | None, str]:
        try:
            rc, out, err = await self._run(["usage"], timeout_secs=25.0)
            raw = (out or err).strip()
            if rc != 0:
                return None, raw
            return parse_usage_balance(raw), raw
        except Exception as exc:
            return None, str(exc)


REMOTE_DETECT_AND_BOOT_TEMPLATE = r'''
import json, os, shutil, subprocess, sys, time, urllib.request

def run_cmd(cmd, env=None):
    return subprocess.run(cmd, capture_output=True, text=True, env=env)

# 1. Detect allocated GPU + VRAM via nvidia-smi
smi = run_cmd(["nvidia-smi", "--query-gpu=name,memory.total", "--format=csv,noheader,nounits"])
if smi.returncode != 0 or not smi.stdout.strip():
    raise RuntimeError(f"nvidia-smi failed: {smi.stderr}")
first_line = smi.stdout.strip().splitlines()[0]
parts = [p.strip() for p in first_line.split(",")]
gpu_name = parts[0]
vram_mib = int(float(parts[1])) if len(parts) > 1 else 16384
print(f"__GPU_INFO__:{json.dumps({'name': gpu_name, 'vram_mib': vram_mib})}", flush=True)
'''


def build_remote_ollama_start_script(model: str, num_ctx: int) -> str:
    payload = base64.b64encode(json.dumps({"model": model, "num_ctx": num_ctx}).encode("utf-8")).decode("ascii")
    return f'''
import base64, json, os, shutil, subprocess, time, urllib.request

cfg = json.loads(base64.b64decode("{payload}").decode("utf-8"))
model = cfg["model"]
num_ctx = int(cfg["num_ctx"])

if shutil.which("ollama") is None:
    if shutil.which("zstd") is None:
        print("__BOOT_STATUS__:Installing zstd prerequisite (~4s)...", flush=True)
        apt_prefix = "" if os.geteuid() == 0 else "sudo "
        zr = subprocess.run(
            ["sh", "-c", f"{{apt_prefix}}apt-get update -qq && {{apt_prefix}}apt-get install -y -qq zstd"],
            capture_output=True,
            text=True,
        )
        if zr.returncode != 0:
            raise RuntimeError(f"zstd install failed: {{(zr.stderr or zr.stdout)[-400:]}}")
    print("__BOOT_STATUS__:Installing Ollama binary (~6s)...", flush=True)
    r = subprocess.run(["sh", "-c", "curl -fsSL https://ollama.com/install.sh | sh"], capture_output=True, text=True)
    if r.returncode != 0:
        raise RuntimeError(f"Ollama install failed: {{(r.stderr or r.stdout)[-500:]}}")

def ollama_healthy():
    try:
        with urllib.request.urlopen("http://127.0.0.1:11434/api/tags", timeout=2) as resp:
            return resp.status == 200
    except Exception:
        return False

if not ollama_healthy():
    print("__BOOT_STATUS__:Starting localhost-only Ollama server inside Colab VM...", flush=True)
    env = os.environ.copy()
    env["OLLAMA_HOST"] = "127.0.0.1:11434"
    env["OLLAMA_FLASH_ATTENTION"] = "1"
    env["OLLAMA_KV_CACHE_TYPE"] = "q8_0"
    env["OLLAMA_KEEP_ALIVE"] = "-1"
    env["OLLAMA_CONTEXT_LENGTH"] = str(num_ctx)
    log_f = open("/tmp/ollama.log", "ab")
    subprocess.Popen(
        ["ollama", "serve"],
        env=env,
        stdout=log_f,
        stderr=log_f,
        start_new_session=True,
    )
    deadline = time.time() + 45
    while time.time() < deadline:
        if ollama_healthy():
            break
        time.sleep(0.5)
    else:
        raise RuntimeError("Ollama server failed to become healthy on 127.0.0.1:11434")

# Stream ollama pull progress over localhost HTTP so status updates keep flowing
print(f"__BOOT_STATUS__:Pulling {{model}} via Ollama CDN...", flush=True)
pull_req = urllib.request.Request(
    "http://127.0.0.1:11434/api/pull",
    data=json.dumps({{"model": model, "stream": True}}).encode("utf-8"),
    headers={{"Content-Type": "application/json"}},
    method="POST",
)
last_log_ts = time.time()
last_pct = -1
with urllib.request.urlopen(pull_req, timeout=480) as pull_resp:
    for raw_line in pull_resp:
        line_str = raw_line.decode("utf-8", errors="replace").strip()
        if not line_str:
            continue
        ev = json.loads(line_str)
        if ev.get("error"):
            raise RuntimeError(f"ollama pull {{model}} failed: {{ev['error']}}")
        total = int(ev.get("total") or 0)
        completed = int(ev.get("completed") or 0)
        now_ts = time.time()
        if total > 0:
            pct = int((completed * 100) / total)
            if pct >= last_pct + 10 or (now_ts - last_log_ts) >= 8.0:
                gb_done = completed / (1024 ** 3)
                gb_tot = total / (1024 ** 3)
                print(f"__BOOT_STATUS__:Pulling {{model}}: {{pct}}% ({{gb_done:.1f}}/{{gb_tot:.1f}} GB)", flush=True)
                last_pct = pct
                last_log_ts = now_ts
        elif (now_ts - last_log_ts) >= 8.0 and ev.get("status"):
            print(f"__BOOT_STATUS__:Pulling {{model}}: {{ev['status']}}", flush=True)
            last_log_ts = now_ts

print(f"__BOOT_STATUS__:Warming {{model}} into GPU VRAM (ctx={{num_ctx}})...", flush=True)
warm_body = json.dumps({{"model": model, "prompt": "", "stream": False, "keep_alive": -1, "options": {{"num_ctx": num_ctx}}}}).encode("utf-8")
req = urllib.request.Request(
    "http://127.0.0.1:11434/api/generate",
    data=warm_body,
    headers={{"Content-Type": "application/json"}},
    method="POST",
)
with urllib.request.urlopen(req, timeout=240) as resp:
    _ = resp.read()
print(f"__BOOT_READY__:{{json.dumps({{'model': model, 'num_ctx': num_ctx}})}}", flush=True)
'''


def build_remote_chat_script(openai_payload: dict[str, Any], stream: bool) -> str:
    b64 = base64.b64encode(json.dumps(openai_payload, ensure_ascii=False).encode("utf-8")).decode("ascii")
    return f'''
import base64, json, sys, urllib.error, urllib.request

payload = json.loads(base64.b64decode("{b64}").decode("utf-8"))
req = urllib.request.Request(
    "http://127.0.0.1:11434/v1/chat/completions",
    data=json.dumps(payload, ensure_ascii=False).encode("utf-8"),
    headers={{"Content-Type": "application/json"}},
    method="POST",
)
try:
    with urllib.request.urlopen(req, timeout=540) as resp:
        if {str(stream)}:
            for raw in resp:
                line = raw.decode("utf-8", errors="replace").rstrip("\\r\\n")
                if line:
                    print("{SSE_SENTINEL}" + line, flush=True)
        else:
            body = resp.read().decode("utf-8", errors="replace")
            print("{JSON_SENTINEL}" + body, flush=True)
except urllib.error.HTTPError as e:
    err_body = e.read().decode("utf-8", errors="replace")
    print("{ERR_SENTINEL}" + json.dumps({{"status": e.code, "detail": err_body[:500]}}), flush=True)
except Exception as e:
    print("{ERR_SENTINEL}" + json.dumps({{"status": 502, "detail": str(e)}}), flush=True)
'''


class ColabBridgeManager:
    """Manages single-VM lifecycle, auto GPU->model selection, idle stop, and CU budgets."""

    def __init__(self, config: BridgeConfig, cli: ColabCli | None = None) -> None:
        self.config = config
        self.cli = cli or ColabCli()
        self._lock = asyncio.Lock()

        self.vm_active: bool = False
        self.active_tier: GpuTierProfile | None = None
        self.active_gpu_name: str | None = None
        self.active_vram_mib: int | None = None
        self.active_model: str | None = None

        self.session_started_at: float | None = None
        self.last_activity_at: float | None = None
        self.in_flight: int = 0

        self.baseline_balance: float | None = None
        self.latest_balance: float | None = None
        self.last_usage_raw: str = ""
        self.last_usage_checked_at: float = 0.0
        self.wall_clock_cu_accumulated: float = 0.0

        self._watchdog_task: asyncio.Task[None] | None = None
        self._stopped_flag = False

    def current_model_id(self) -> str:
        return self.active_model or self.config.nominal_model()

    def estimated_wall_clock_cu(self) -> float:
        total = self.wall_clock_cu_accumulated
        if self.vm_active and self.session_started_at is not None and self.active_tier is not None:
            elapsed_hrs = max(0.0, time.monotonic() - self.session_started_at) / 3600.0
            total += elapsed_hrs * self.active_tier.est_cu_per_hour
        return total

    def effective_cu_spent(self) -> float:
        wall = self.estimated_wall_clock_cu()
        cli_delta = 0.0
        if self.baseline_balance is not None and self.latest_balance is not None:
            cli_delta = max(0.0, self.baseline_balance - self.latest_balance)
        return max(wall, cli_delta)

    async def refresh_usage(self) -> float | None:
        bal, raw = await self.cli.get_usage()
        self.last_usage_checked_at = time.monotonic()
        self.last_usage_raw = raw
        if bal is not None:
            if self.baseline_balance is None:
                self.baseline_balance = bal
            self.latest_balance = bal
            log.info(
                "Colab usage balance: %.2f CU (session spent ~%.2f / %.2f CU cap)",
                bal,
                self.effective_cu_spent(),
                self.config.max_units,
            )
        return bal

    async def check_budget_or_raise(self, force_poll: bool = False) -> None:
        now = time.monotonic()
        if force_poll or (now - self.last_usage_checked_at >= self.config.usage_poll_interval_secs):
            await self.refresh_usage()

        spent = self.effective_cu_spent()
        if spent >= self.config.max_units:
            await self.stop_vm(reason=f"per-run unit cap reached ({spent:.2f} >= {self.config.max_units:.2f} CU)")
            raise BudgetExceededError(
                f"Hard per-run compute unit cap reached ({spent:.2f} / {self.config.max_units:.2f} CU). Colab VM stopped."
            )

        if (
            self.config.min_balance is not None
            and self.latest_balance is not None
            and self.latest_balance <= self.config.min_balance
        ):
            await self.stop_vm(
                reason=f"account balance floor hit ({self.latest_balance:.2f} <= {self.config.min_balance:.2f} CU)"
            )
            raise BudgetExceededError(
                f"Colab account balance ({self.latest_balance:.2f} CU) reached minimum floor ({self.config.min_balance:.2f} CU). Colab VM stopped."
            )

    async def stop_vm(self, reason: str = "manual stop") -> bool:
        async with self._lock:
            return await self._stop_vm_unlocked(reason=reason)

    async def _stop_vm_unlocked(self, reason: str) -> bool:
        if not self.vm_active:
            return False
        log.info("Stopping Colab session '%s' (%s)...", self.config.session_name, reason)
        if self.session_started_at is not None and self.active_tier is not None:
            elapsed_hrs = max(0.0, time.monotonic() - self.session_started_at) / 3600.0
            self.wall_clock_cu_accumulated += elapsed_hrs * self.active_tier.est_cu_per_hour
        ok = await self.cli.stop_session(self.config.session_name)
        self.vm_active = False
        self.session_started_at = None
        self.last_activity_at = None
        self.active_tier = None
        self.active_gpu_name = None
        self.active_vram_mib = None
        self.active_model = None
        await self.refresh_usage()
        return ok

    def emergency_stop_sync(self) -> None:
        if self.vm_active and not self._stopped_flag:
            self._stopped_flag = True
            log.info("Shutdown hook: stopping Colab session '%s'...", self.config.session_name)
            self.cli.stop_session_sync(self.config.session_name)
            self.vm_active = False

    async def ensure_vm_ready(self, on_status: Callable[[str], None] | None = None) -> tuple[GpuTierProfile, str]:
        await self.check_budget_or_raise(force_poll=not self.vm_active)

        async with self._lock:
            if self.vm_active and self.active_tier is not None and self.active_model is not None:
                self.last_activity_at = time.monotonic()
                return self.active_tier, self.active_model

            await self.check_budget_or_raise(force_poll=True)

            # Provision VM along fallback chain
            last_err: Exception | None = None
            allocated_flag: str | None = None
            for gpu_flag in self.config.fallback_gpus:
                msg = f"Provisioning Colab {gpu_flag} session '{self.config.session_name}'..."
                log.info(msg)
                if on_status:
                    on_status(msg)
                try:
                    await self.cli.new_session(
                        self.config.session_name,
                        gpu=gpu_flag,
                        high_mem=self.config.high_mem,
                    )
                    allocated_flag = gpu_flag
                    break
                except Exception as exc:
                    log.warning("Could not allocate Colab %s: %s", gpu_flag, exc)
                    last_err = exc

            if allocated_flag is None:
                raise RuntimeError(f"Failed to allocate any Colab GPU ({self.config.fallback_gpus}): {last_err}")

            self.vm_active = True
            self.session_started_at = time.monotonic()
            self.last_activity_at = self.session_started_at
            self._stopped_flag = False

            try:
                if on_status:
                    on_status(f"Detecting actual GPU VRAM via nvidia-smi on {allocated_flag}...")
                smi_out = await self.cli.exec_code(
                    self.config.session_name,
                    REMOTE_DETECT_AND_BOOT_TEMPLATE,
                    timeout_secs=90.0,
                )
                gpu_info = _parse_prefixed_json(smi_out, "__GPU_INFO__:")
                gpu_name = str(gpu_info.get("name", allocated_flag))
                vram_mib = int(gpu_info.get("vram_mib", 16_384))
                tier = classify_gpu(gpu_name, vram_mib)
                model = self.config.model_for_tier(tier)

                log.info(
                    "Allocated GPU: %s (%d MiB) -> tier=%s -> auto-selected model=%s (ctx=%d, idle=%ds)",
                    gpu_name,
                    vram_mib,
                    tier.tier_key,
                    model,
                    tier.num_ctx,
                    self.config.idle_timeout_for_tier(tier),
                )
                if on_status:
                    on_status(f"Detected {gpu_name} ({vram_mib} MiB) -> loading {model}...")

                boot_script = build_remote_ollama_start_script(model=model, num_ctx=tier.num_ctx)
                remote_tail: list[str] = []
                async for line in self.cli.exec_stream(self.config.session_name, boot_script):
                    if line.startswith("__BOOT_STATUS__:"):
                        st = line.removeprefix("__BOOT_STATUS__:").strip()
                        log.info("[remote] %s", st)
                        if on_status:
                            on_status(st)
                    elif line.strip() and not line.startswith("__BOOT_READY__:"):
                        remote_tail.append(line.strip())
                        if len(remote_tail) > 12:
                            remote_tail.pop(0)

                self.active_tier = tier
                self.active_gpu_name = gpu_name
                self.active_vram_mib = vram_mib
                self.active_model = model
                self.last_activity_at = time.monotonic()
                return tier, model
            except Exception as exc:
                tail_note = f" | remote output: {' / '.join(remote_tail[-4:])}" if remote_tail else ""
                log.error("Colab bootstrap failed: %s%s", exc, tail_note)
                await self._stop_vm_unlocked(reason="bootstrap failed")
                raise

    def start_watchdog(self) -> None:
        if self._watchdog_task is None or self._watchdog_task.done():
            self._watchdog_task = asyncio.create_task(self._watchdog_loop())

    async def stop_watchdog(self) -> None:
        if self._watchdog_task is not None:
            self._watchdog_task.cancel()
            with contextlib.suppress(asyncio.CancelledError):
                await self._watchdog_task
            self._watchdog_task = None

    async def _watchdog_loop(self) -> None:
        while True:
            await asyncio.sleep(self.config.watchdog_interval_secs)
            if not self.vm_active:
                continue
            try:
                await self.check_budget_or_raise(force_poll=False)
            except BudgetExceededError as exc:
                log.warning("Watchdog budget stop: %s", exc)
                continue

            if (
                self.in_flight == 0
                and self.last_activity_at is not None
                and self.active_tier is not None
            ):
                idle_limit = self.config.idle_timeout_for_tier(self.active_tier)
                idle_elapsed = time.monotonic() - self.last_activity_at
                if idle_elapsed >= idle_limit:
                    await self.stop_vm(reason=f"idle timeout ({int(idle_elapsed)}s >= {idle_limit}s)")

    def status_snapshot(self) -> dict[str, Any]:
        idle_remaining: int | None = None
        if self.vm_active and self.last_activity_at is not None and self.active_tier is not None:
            limit = self.config.idle_timeout_for_tier(self.active_tier)
            idle_remaining = max(0, int(limit - (time.monotonic() - self.last_activity_at)))
        return {
            "vm_active": self.vm_active,
            "session_name": self.config.session_name,
            "preferred_gpu": self.config.preferred_gpu,
            "fallback_gpus": self.config.fallback_gpus,
            "active_tier": self.active_tier.tier_key if self.active_tier else None,
            "active_gpu_name": self.active_gpu_name,
            "active_vram_mib": self.active_vram_mib,
            "active_model": self.current_model_id(),
            "in_flight_requests": self.in_flight,
            "idle_seconds_remaining": idle_remaining,
            "usage_balance_cu": self.latest_balance,
            "estimated_cu_spent": round(self.effective_cu_spent(), 3),
            "max_units_cap": self.config.max_units,
            "min_balance_floor": self.config.min_balance,
        }

    async def probe_persistence(self) -> dict[str, Any]:
        """Verify stateful kernel persistence + live stdout streaming + usage parsing, then stop VM."""
        await self.check_budget_or_raise(force_poll=True)
        await self.cli.new_session(
            self.config.session_name,
            gpu=self.config.preferred_gpu,
            high_mem=self.config.high_mem,
        )
        self.vm_active = True
        self.session_started_at = time.monotonic()
        try:
            smi_out = await self.cli.exec_code(self.config.session_name, REMOTE_DETECT_AND_BOOT_TEMPLATE)
            gpu_info = _parse_prefixed_json(smi_out, "__GPU_INFO__:")
            tier = classify_gpu(str(gpu_info.get("name", "")), int(gpu_info.get("vram_mib", 16384)))
            await self.cli.exec_code(self.config.session_name, '_BRIDGE_PROBE_VAR = "persisted_ok"')
            check_out = await self.cli.exec_code(self.config.session_name, "print(globals().get('_BRIDGE_PROBE_VAR', 'MISSING'))")
            persists = "persisted_ok" in check_out

            streamed: list[str] = []
            async for line in self.cli.exec_stream(
                self.config.session_name,
                "import time\nfor i in range(3):\n  print(f'__TICK__:{i}', flush=True)\n  time.sleep(0.2)\n",
            ):
                if line.startswith("__TICK__:"):
                    streamed.append(line)

            bal, raw_usage = await self.cli.get_usage()
            return {
                "ok": True,
                "gpu_info": gpu_info,
                "matched_tier": tier.tier_key,
                "matched_model": self.config.model_for_tier(tier),
                "kernel_state_persists": persists,
                "live_stream_ticks": len(streamed),
                "usage_balance_cu": bal,
                "usage_raw": raw_usage,
            }
        finally:
            await self.stop_vm(reason="probe complete")


def _parse_prefixed_json(text: str, prefix: str) -> dict[str, Any]:
    for line in text.splitlines():
        if line.startswith(prefix):
            return json.loads(line.removeprefix(prefix).strip())
    raise RuntimeError(f"Expected '{prefix}' JSON in remote output, got: {text[:300]}")


def create_app(manager: ColabBridgeManager) -> FastAPI:
    @contextlib.asynccontextmanager
    async def lifespan(_app: FastAPI):
        manager.start_watchdog()
        if manager.config.warm_on_start:
            try:
                await manager.ensure_vm_ready()
            except Exception as exc:
                log.error("Warm-on-start failed: %s", exc)
        try:
            yield
        finally:
            await manager.stop_watchdog()
            await manager.stop_vm(reason="server shutdown")

    app = FastAPI(title="Local-Agent-Rs Colab Bridge", version="0.1.0", lifespan=lifespan)

    @app.get("/v1/models")
    async def list_models() -> dict[str, Any]:
        """Return single configured/active model immediately (<10ms, 0 CU used)."""
        model_id = manager.current_model_id()
        return {
            "object": "list",
            "data": [
                {
                    "id": model_id,
                    "object": "model",
                    "created": int(time.time()),
                    "owned_by": "google-colab-ollama-bridge",
                }
            ],
        }

    @app.get("/admin/status")
    async def admin_status() -> dict[str, Any]:
        return manager.status_snapshot()

    @app.post("/admin/stop")
    async def admin_stop() -> dict[str, Any]:
        stopped = await manager.stop_vm(reason="POST /admin/stop")
        return {"ok": True, "stopped": stopped, "status": manager.status_snapshot()}

    @app.post("/admin/warmup")
    async def admin_warmup() -> dict[str, Any]:
        try:
            tier, model = await manager.ensure_vm_ready()
        except BudgetExceededError as exc:
            raise HTTPException(status_code=429, detail=str(exc)) from exc
        except Exception as exc:
            raise HTTPException(status_code=503, detail=str(exc)) from exc
        return {"ok": True, "tier": tier.tier_key, "model": model, "status": manager.status_snapshot()}

    @app.post("/v1/chat/completions")
    async def chat_completions(request: Request):
        body = await request.json()
        want_stream = bool(body.get("stream", False))

        # Translate Local-Agent-Rs's `chat_template_kwargs.enable_thinking` cleanly if present
        chat_kwargs = body.pop("chat_template_kwargs", None)
        if isinstance(chat_kwargs, dict) and "enable_thinking" in chat_kwargs:
            body.setdefault("think", bool(chat_kwargs["enable_thinking"]))

        try:
            await manager.check_budget_or_raise(force_poll=False)
        except BudgetExceededError as exc:
            raise HTTPException(status_code=429, detail=str(exc)) from exc

        if not want_stream:
            manager.in_flight += 1
            try:
                _tier, active_model = await manager.ensure_vm_ready()
                body["model"] = active_model
                body["stream"] = False
                script = build_remote_chat_script(body, stream=False)
                out = await manager.cli.exec_code(manager.config.session_name, script, timeout_secs=540.0)
                manager.last_activity_at = time.monotonic()
                for line in out.splitlines():
                    if line.startswith(ERR_SENTINEL):
                        err = json.loads(line.removeprefix(ERR_SENTINEL))
                        raise HTTPException(status_code=int(err.get("status", 502)), detail=err.get("detail", "error"))
                    if line.startswith(JSON_SENTINEL):
                        return JSONResponse(content=json.loads(line.removeprefix(JSON_SENTINEL)))
                raise HTTPException(status_code=502, detail="No JSON response received from remote Ollama.")
            except BudgetExceededError as exc:
                raise HTTPException(status_code=429, detail=str(exc)) from exc
            finally:
                manager.in_flight = max(0, manager.in_flight - 1)
                if manager.vm_active:
                    manager.last_activity_at = time.monotonic()

        async def sse_generator() -> AsyncIterator[bytes]:
            manager.in_flight += 1
            cancel_event = asyncio.Event()
            disconnect_task: asyncio.Task[None] | None = None

            async def _watch_disconnect() -> None:
                while not cancel_event.is_set():
                    if await request.is_disconnected():
                        cancel_event.set()
                        return
                    await asyncio.sleep(0.15)

            try:
                disconnect_task = asyncio.create_task(_watch_disconnect())

                # Cold-boot VM while streaming SSE keep-alive comments so Local-Agent-Rs never times out
                if not manager.vm_active:
                    status_queue: asyncio.Queue[str | None] = asyncio.Queue()

                    async def _boot() -> tuple[GpuTierProfile, str]:
                        try:
                            return await manager.ensure_vm_ready(on_status=lambda m: status_queue.put_nowait(m))
                        finally:
                            status_queue.put_nowait(None)

                    boot_task = asyncio.create_task(_boot())
                    yield b": booting Colab GPU session...\n\n"
                    while True:
                        if cancel_event.is_set():
                            boot_task.cancel()
                            return
                        try:
                            st = await asyncio.wait_for(status_queue.get(), timeout=5.0)
                        except asyncio.TimeoutError:
                            yield b": keep-alive\n\n"
                            continue
                        if st is None:
                            break
                        yield f": {st}\n\n".encode("utf-8")
                    _tier, active_model = await boot_task
                else:
                    _tier, active_model = await manager.ensure_vm_ready()

                body["model"] = active_model
                body["stream"] = True
                script = build_remote_chat_script(body, stream=True)

                saw_done = False
                async for line in manager.cli.exec_stream(
                    manager.config.session_name,
                    script,
                    cancel_event=cancel_event,
                ):
                    if cancel_event.is_set():
                        return
                    if line.startswith(ERR_SENTINEL):
                        err = json.loads(line.removeprefix(ERR_SENTINEL))
                        err_chunk = {"error": {"message": err.get("detail", "Remote Ollama error")}}
                        yield f"data: {json.dumps(err_chunk, ensure_ascii=False)}\n\n".encode("utf-8")
                        return
                    if line.startswith(SSE_SENTINEL):
                        raw_sse = line.removeprefix(SSE_SENTINEL)
                        if raw_sse.strip() == "data: [DONE]":
                            saw_done = True
                        yield f"{raw_sse}\n\n".encode("utf-8")

                if not saw_done and not cancel_event.is_set():
                    yield b"data: [DONE]\n\n"
            except BudgetExceededError as exc:
                err_chunk = {"error": {"message": str(exc)}}
                yield f"data: {json.dumps(err_chunk, ensure_ascii=False)}\n\n".encode("utf-8")
            except Exception as exc:
                err_chunk = {"error": {"message": f"Colab bridge error: {exc}"}}
                yield f"data: {json.dumps(err_chunk, ensure_ascii=False)}\n\n".encode("utf-8")
            finally:
                cancel_event.set()
                if disconnect_task is not None:
                    disconnect_task.cancel()
                    with contextlib.suppress(asyncio.CancelledError):
                        await disconnect_task
                manager.in_flight = max(0, manager.in_flight - 1)
                if manager.vm_active:
                    manager.last_activity_at = time.monotonic()

        return StreamingResponse(
            sse_generator(),
            media_type="text/event-stream; charset=utf-8",
            headers={"Cache-Control": "no-cache", "X-Accel-Buffering": "no"},
        )

    return app


def prompt_prelaunch_config(cfg: BridgeConfig, balance: float | None) -> BridgeConfig:
    """Interactive pre-launch selector so you choose GPU & model BEFORE spending any units."""
    print("\n=== Local-Agent-Rs Colab Bridge (Pre-Launch Setup · 0 CU spent) ===")
    if balance is not None:
        print(f"  Colab balance:   {balance:.2f} CU")
    print(f"  Budget cap:      {cfg.max_units:.1f} CU per run" + (f" | Balance floor: {cfg.min_balance:.1f} CU" if cfg.min_balance else ""))
    print(f"  Local endpoint:  http://{cfg.host}:{cfg.port}/v1\n")

    gpu_choices = [
        ("1", "L4", "L4 (24 GB · ~2.7 CU/hr · default: gemma4:26b · 10m idle)"),
        ("2", "G4", "G4 RTX PRO 6000 Blackwell (96 GB · ~8.5 CU/hr · default: qwen4 · 5m idle)"),
        ("3", "A100", "A100 (40/80 GB · ~7.5-10.5 CU/hr · default: gemma4:31b / qwen4 · 5m idle)"),
        ("4", "T4", "T4 (16 GB · ~1.3 CU/hr · default: gemma4:12b · 10m idle)"),
        ("5", "H100", "H100 (80 GB · ~13 CU/hr · default: qwen4 · 5m idle)"),
    ]
    print("Choose preferred Colab GPU (auto-falls back & matches best model via nvidia-smi):")
    for num, flag, desc in gpu_choices:
        mark = "*" if flag == cfg.preferred_gpu.upper() else " "
        print(f"  {mark} {num}. {desc}")

    raw_gpu = input(f"GPU choice [default {cfg.preferred_gpu}]: ").strip()
    by_num = {num: flag for num, flag, _ in gpu_choices}
    if raw_gpu in by_num:
        cfg.preferred_gpu = by_num[raw_gpu]
    elif raw_gpu.upper() in FALLBACK_CHAINS:
        cfg.preferred_gpu = raw_gpu.upper()
    cfg.fallback_gpus = FALLBACK_CHAINS.get(cfg.preferred_gpu.upper(), ["L4", "T4"])

    tier_key = GPU_FLAG_TO_DEFAULT_TIER[cfg.preferred_gpu.upper()]
    tier = GPU_TIERS[tier_key]
    print(f"\nDefault model for {tier.display_name}: {tier.default_model}")
    print(f"  Alternates: {', '.join(tier.alternates)} (or type any Ollama / hf.co/... tag)")
    raw_model = input(f"Model override for {tier.tier_key} [Enter = {tier.default_model}]: ").strip()
    if raw_model:
        cfg.model_overrides[tier.tier_key] = raw_model

    warm_ans = input("Boot Colab VM now or lazily on first prompt? [lazy/warm, default lazy]: ").strip().lower()
    cfg.warm_on_start = warm_ans in {"w", "warm", "now", "y", "yes"}
    print("")
    return cfg


def build_arg_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(description="Local OpenAI-compatible bridge to Google Colab GPUs via official google-colab-cli")
    p.add_argument("--host", default="127.0.0.1", help="Local bind host (default: 127.0.0.1)")
    p.add_argument("--port", type=int, default=1235, help="Local bind port (default: 1235, avoids LM Studio on 1234)")
    p.add_argument("--session", default="local-agent-gpu", help="Colab session name")
    p.add_argument("--gpu", default="L4", choices=["G4", "H100", "A100", "L4", "T4"], help="Preferred Colab GPU")
    p.add_argument("--no-high-mem", action="store_true", help="Do not request --high-mem")
    p.add_argument("--model", default=None, help="Force a specific Ollama model tag regardless of GPU tier")
    p.add_argument("--idle-l4", type=int, default=600, help="Idle auto-stop seconds for L4 (default: 600)")
    p.add_argument("--idle-t4", type=int, default=600, help="Idle auto-stop seconds for T4 (default: 600)")
    p.add_argument("--idle-a100", type=int, default=300, help="Idle auto-stop seconds for A100 (default: 300)")
    p.add_argument("--idle-g4", type=int, default=300, help="Idle auto-stop seconds for G4 (default: 300)")
    p.add_argument("--idle-h100", type=int, default=300, help="Idle auto-stop seconds for H100 (default: 300)")
    p.add_argument("--max-units", type=float, default=15.0, help="Hard per-run CU spend cap (default: 15.0)")
    p.add_argument("--min-balance", type=float, default=None, help="Stop & block boots if balance drops to/below this CU floor")
    p.add_argument("--warm", action="store_true", help="Boot Colab VM immediately on launch instead of lazily")
    p.add_argument("--yes", "-y", action="store_true", help="Skip interactive pre-launch menu")
    p.add_argument("--probe-persistence", action="store_true", help="Run a quick live persistence + GPU + usage probe, then stop VM")
    return p


def main() -> None:
    args = build_arg_parser().parse_args()
    gpu_flag = args.gpu.upper()
    cfg = BridgeConfig(
        host=args.host,
        port=args.port,
        session_name=args.session,
        preferred_gpu=gpu_flag,
        high_mem=not args.no_high_mem,
        fallback_gpus=FALLBACK_CHAINS[gpu_flag],
        global_model_override=args.model,
        idle_overrides_secs={
            "L4": args.idle_l4,
            "T4": args.idle_t4,
            "A100": args.idle_a100,
            "G4": args.idle_g4,
            "H100": args.idle_h100,
        },
        max_units=args.max_units,
        min_balance=args.min_balance,
        warm_on_start=args.warm,
    )

    manager = ColabBridgeManager(cfg)

    if args.probe_persistence:
        res = asyncio.run(manager.probe_persistence())
        print(json.dumps(res, indent=2))
        return

    if not args.yes and sys.stdin.isatty():
        bal = asyncio.run(manager.refresh_usage())
        cfg = prompt_prelaunch_config(cfg, bal)
        manager.config = cfg

    atexit.register(manager.emergency_stop_sync)

    def _sig_handler(_signum: int, _frame: Any) -> None:
        manager.emergency_stop_sync()
        raise SystemExit(0)

    signal.signal(signal.SIGINT, _sig_handler)
    if hasattr(signal, "SIGTERM"):
        signal.signal(signal.SIGTERM, _sig_handler)

    app = create_app(manager)
    log.info(
        "Colab Bridge ready at http://%s:%d/v1 (preferred=%s, model=%s, max_units=%.1f CU)",
        cfg.host,
        cfg.port,
        cfg.preferred_gpu,
        manager.current_model_id(),
        cfg.max_units,
    )
    uvicorn.run(app, host=cfg.host, port=cfg.port, log_level="warning")


if __name__ == "__main__":
    main()

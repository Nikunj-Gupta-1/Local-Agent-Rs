"""Offline unit & FastAPI integration tests for colab_bridge.py (0 Colab CU spent)."""

from __future__ import annotations

import asyncio
import json
from typing import AsyncIterator

from httpx import ASGITransport, AsyncClient
import pytest

import colab_bridge as cb


class FakeColabCli(cb.ColabCli):
    def __init__(
        self,
        *,
        fail_gpus: set[str] | None = None,
        gpu_name: str = "NVIDIA L4",
        vram_mib: int = 23_034,
        usage_balance: float = 600.0,
        sse_lines: list[str] | None = None,
        slow_stream: bool = False,
    ) -> None:
        super().__init__(binary="fake-colab")
        self.fail_gpus = fail_gpus or set()
        self.gpu_name = gpu_name
        self.vram_mib = vram_mib
        self.usage_balance = usage_balance
        self.sse_lines = sse_lines or [
            'data: {"choices":[{"delta":{"content":"Clean UTF-8 — ’ 🚀"}}]}',
            'data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"list_dir","arguments":"{\\"path\\":\\".\\"}"}}]}}]}',
            "data: [DONE]",
        ]
        self.slow_stream = slow_stream
        self.new_calls: list[str] = []
        self.stop_calls: list[str] = []
        self.exec_streams_cancelled: int = 0
        self.last_pulled_model: str | None = None

    async def new_session(self, name: str, gpu: str, high_mem: bool = True) -> None:
        self.new_calls.append(gpu)
        if gpu in self.fail_gpus:
            raise RuntimeError(f"GPU {gpu} currently unavailable")

    async def exec_code(self, name: str, code: str, timeout_secs: float = 480.0) -> str:
        if "nvidia-smi" in code:
            return f"__GPU_INFO__:{json.dumps({'name': self.gpu_name, 'vram_mib': self.vram_mib})}\n"
        if "v1/chat/completions" in code:
            resp = {
                "id": "chatcmpl-test",
                "object": "chat.completion",
                "choices": [{"index": 0, "message": {"role": "assistant", "content": "Hello — non-stream"}, "finish_reason": "stop"}],
            }
            return f"{cb.JSON_SENTINEL}{json.dumps(resp, ensure_ascii=False)}\n"
        return ""

    async def exec_stream(
        self,
        name: str,
        code: str,
        cancel_event: asyncio.Event | None = None,
    ) -> AsyncIterator[str]:
        if "ollama pull" in code:
            # Extract model name from embedded base64 payload
            import base64, re
            m = re.search(r'b64decode\("([A-Za-z0-9+/=]+)"\)', code)
            if m:
                cfg = json.loads(base64.b64decode(m.group(1)).decode("utf-8"))
                self.last_pulled_model = cfg["model"]
            yield "__BOOT_STATUS__:Pulling model..."
            yield "__BOOT_READY__:{}"
            return

        for line in self.sse_lines:
            if self.slow_stream:
                for _ in range(20):
                    if cancel_event and cancel_event.is_set():
                        self.exec_streams_cancelled += 1
                        return
                    await asyncio.sleep(0.02)
            if cancel_event and cancel_event.is_set():
                self.exec_streams_cancelled += 1
                return
            yield f"{cb.SSE_SENTINEL}{line}"

    async def stop_session(self, name: str) -> bool:
        self.stop_calls.append(name)
        return True

    async def get_usage(self) -> tuple[float | None, str]:
        return self.usage_balance, f"Remaining compute units: {self.usage_balance:.2f} CU"


def test_classify_gpu_maps_all_colab_nvidia_tiers() -> None:
    assert cb.classify_gpu("NVIDIA RTX PRO 6000 Blackwell Server Edition", 97_887).tier_key == "G4-96G"
    assert cb.classify_gpu("NVIDIA RTX PRO 6000 Blackwell Server Edition", 97_887).default_model == "qwen4"
    assert cb.classify_gpu("NVIDIA H100 80GB HBM3", 81_559).tier_key == "H100-80G"
    assert cb.classify_gpu("NVIDIA A100-SXM4-80GB", 81_920).tier_key == "A100-80G"
    assert cb.classify_gpu("NVIDIA A100-SXM4-40GB", 40_960).default_model == "gemma4:31b"
    assert cb.classify_gpu("NVIDIA L4", 23_034).default_model == "gemma4:26b"
    assert cb.classify_gpu("Tesla T4", 15_360).default_model == "gemma4:12b"


def test_remote_ollama_bootstrap_script_is_valid_python_and_installs_zstd() -> None:
    script = cb.build_remote_ollama_start_script(model="gemma4:26b", num_ctx=65536)
    compile(script, "<remote_ollama_start>", "exec")
    assert 'shutil.which("zstd")' in script
    assert "apt-get install -y -qq zstd" in script
    assert script.index("zstd") < script.index("https://ollama.com/install.sh")
    assert "/api/pull" in script
    assert '"prompt": ""' in script


def test_parse_usage_balance_handles_variants() -> None:
    assert cb.parse_usage_balance("Available compute units: 598.42") == pytest.approx(598.42)
    assert cb.parse_usage_balance("412.5 CU remaining") == pytest.approx(412.5)
    assert cb.parse_usage_balance("Compute Units: 200") == pytest.approx(200.0)


@pytest.mark.asyncio
async def test_models_instant_zero_boot_and_fallback_auto_selects_l4_model() -> None:
    cli = FakeColabCli(fail_gpus={"G4", "A100"}, gpu_name="NVIDIA L4", vram_mib=23_034)
    cfg = cb.BridgeConfig(preferred_gpu="G4", fallback_gpus=["G4", "A100", "L4", "T4"])
    mgr = cb.ColabBridgeManager(cfg, cli=cli)
    app = cb.create_app(mgr)

    async with AsyncClient(transport=ASGITransport(app=app), base_url="http://test") as client:
        # GET /v1/models must NOT boot any Colab VM
        r0 = await client.get("/v1/models")
        assert r0.status_code == 200
        assert cli.new_calls == []
        assert r0.json()["data"][0]["id"] == "qwen4"

        # First chat falls back G4 -> A100 -> L4, detects NVIDIA L4, and auto-loads gemma4:26b
        r1 = await client.post(
            "/v1/chat/completions",
            json={"model": "qwen4", "stream": True, "messages": [{"role": "user", "content": "hi"}]},
        )
        assert r1.status_code == 200
        assert "charset=utf-8" in r1.headers["content-type"].lower()
        body = r1.text
        assert "Clean UTF-8 — ’ 🚀" in body
        assert "list_dir" in body
        assert "data: [DONE]" in body

        assert cli.new_calls == ["G4", "A100", "L4"]
        assert cli.last_pulled_model == "gemma4:26b"

        # Now /v1/models reflects the actual active L4 model
        r2 = await client.get("/v1/models")
        assert r2.json()["data"][0]["id"] == "gemma4:26b"

        # Non-streaming path reuses the same warm VM without calling colab new again
        r3 = await client.post(
            "/v1/chat/completions",
            json={"model": "gemma4:26b", "stream": False, "messages": [{"role": "user", "content": "ping"}]},
        )
        assert r3.status_code == 200
        assert "Hello — non-stream" in r3.json()["choices"][0]["message"]["content"]
        assert len(cli.new_calls) == 3

        await mgr.stop_vm(reason="test cleanup")


@pytest.mark.asyncio
async def test_idle_watchdog_auto_stops_vm_and_restarts_on_next_request() -> None:
    cli = FakeColabCli(gpu_name="NVIDIA L4", vram_mib=23_034)
    cfg = cb.BridgeConfig(
        preferred_gpu="L4",
        fallback_gpus=["L4"],
        idle_overrides_secs={"L4": 0},
        watchdog_interval_secs=0.05,
    )
    mgr = cb.ColabBridgeManager(cfg, cli=cli)
    mgr.start_watchdog()
    try:
        await mgr.ensure_vm_ready()
        assert mgr.vm_active is True
        await asyncio.sleep(0.18)
        assert mgr.vm_active is False
        assert len(cli.stop_calls) == 1

        # Next request cleanly re-provisions
        await mgr.ensure_vm_ready()
        assert mgr.vm_active is True
        assert len(cli.new_calls) == 2
    finally:
        await mgr.stop_watchdog()
        await mgr.stop_vm(reason="cleanup")


@pytest.mark.asyncio
async def test_dual_budget_guard_enforces_balance_floor_and_max_units() -> None:
    cli = FakeColabCli(gpu_name="NVIDIA L4", vram_mib=23_034, usage_balance=399.5)
    cfg = cb.BridgeConfig(
        preferred_gpu="L4",
        fallback_gpus=["L4"],
        max_units=15.0,
        min_balance=400.0,
    )
    mgr = cb.ColabBridgeManager(cfg, cli=cli)
    app = cb.create_app(mgr)

    async with AsyncClient(transport=ASGITransport(app=app), base_url="http://test") as client:
        r = await client.post(
            "/v1/chat/completions",
            json={"model": "gemma4:26b", "stream": False, "messages": [{"role": "user", "content": "hi"}]},
        )
        assert r.status_code == 429
        assert "minimum floor" in r.json()["detail"].lower()
        assert cli.new_calls == []

    # Also test per-run wall-clock cap
    cli2 = FakeColabCli(gpu_name="NVIDIA L4", vram_mib=23_034, usage_balance=600.0)
    cfg2 = cb.BridgeConfig(preferred_gpu="L4", fallback_gpus=["L4"], max_units=1.0)
    mgr2 = cb.ColabBridgeManager(cfg2, cli=cli2)
    await mgr2.ensure_vm_ready()
    mgr2.wall_clock_cu_accumulated = 1.2
    with pytest.raises(cb.BudgetExceededError):
        await mgr2.check_budget_or_raise()
    assert mgr2.vm_active is False
    assert len(cli2.stop_calls) == 1


@pytest.mark.asyncio
async def test_cancel_event_aborts_exec_stream_without_stopping_vm() -> None:
    cli = FakeColabCli(gpu_name="NVIDIA L4", vram_mib=23_034, slow_stream=True)
    cfg = cb.BridgeConfig(preferred_gpu="L4", fallback_gpus=["L4"])
    mgr = cb.ColabBridgeManager(cfg, cli=cli)
    await mgr.ensure_vm_ready()

    cancel = asyncio.Event()
    received: list[str] = []

    async def _consume() -> None:
        script = cb.build_remote_chat_script({"model": "gemma4:26b", "messages": []}, stream=True)
        async for line in mgr.cli.exec_stream(cfg.session_name, script, cancel_event=cancel):
            received.append(line)

    task = asyncio.create_task(_consume())
    await asyncio.sleep(0.05)
    cancel.set()
    await task

    assert cli.exec_streams_cancelled == 1
    assert mgr.vm_active is True
    assert cli.stop_calls == []
    await mgr.stop_vm(reason="cleanup")


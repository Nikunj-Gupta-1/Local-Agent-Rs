# Continuing `Local-Agent-Rs` on Windows 11

Use the prompt below inside **Antigravity** on your **Windows 11 PC** after cloning/pulling this private repository:

```text
Clone or pull https://github.com/Nikunj-Gupta-1/Local-Agent-Rs (branch: main) and continue building Local-Agent-Rs for Windows 11.

First, read README.md, PROGRESS.md, and docs/IMPLEMENTATION_PLAN.md completely so you have the full architecture, verified Stages 1–4 status, and the Windows 11 handoff plan.

Context & environment:
- Stages 1–4 (`local-agent-core`, `local-agent-cli`, and `local-agent-daemon`) are already built and verified on macOS using Rust edition = "2024". Do NOT rewrite them from scratch.
- This machine is a headless Windows 11 PC running Magnitude, LM Studio (OpenAI-compatible), and Ollama locally (and reachable over Tailscale IP / VNC).
- Cross-platform rule: Keep all Windows additions cleanly gated with `#[cfg(windows)]` (and preserve `#[cfg(target_os = "macos")]` / `#[cfg(not(windows))]` paths and the `/v1/*` daemon HTTP/SSE API) so this repo can later be pulled back onto macOS to build the optional SwiftUI macOS app if desired.

Please work in quota-safe stages and pause after each stage after updating PROGRESS.md:
1. Start with **Stage 5A (Windows 11 Rust Compatibility Pass)**:
   - Update `crates/local-agent-core/src/tools/shell.rs` (`#[cfg(windows)]` PowerShell/cmd execution with `cwd = workspace_root` and `.kill_on_drop(true)`), `crates/local-agent-core/src/config.rs` (`#[cfg(windows)]` AppData & `USERPROFILE` tilde expansion), `crates/local-agent-core/src/tools/guard.rs` (strip Windows `\\?\` canonicalization prefixes consistently), and `crates/local-agent-cli/src/ui.rs` (Windows notification fallback).
   - Verify `cargo clippy --workspace --all-targets -- -D warnings` (0 warnings), `cargo test --workspace` (all unit + `stage3_engine` + `daemon_api` tests passing), and run live `local-agent-cli` tests against local Magnitude, LM Studio, and Ollama on this Windows 11 machine.
   - Update `PROGRESS.md` and pause for my go-ahead before Stage 5B.
2. After Stage 5A is approved, build **Stage 5B & Stage 6 (Windows 11 Desktop UI on top of `local-agent-daemon`)**, preferably using Tauri 2 + WebView2 (or ask me briefly first if choosing an alternative), preserving zero UTF-8 mojibake and implementing all F1–F6 features, live inspector, memory browser, and 5-provider settings.
```

## Notes for Later macOS Return

- Do **not** change `/v1/*` endpoint JSON schemas or SSE event tags (`AgentEvent`) in breaking ways without updating `docs/IMPLEMENTATION_PLAN.md`.
- Once Windows Stages 5A–6 are committed and pushed to `main`, pulling `main` onto macOS allows building the native SwiftUI app (`macos/` appendix in `docs/IMPLEMENTATION_PLAN.md`) cleanly against `local-agent-daemon`.

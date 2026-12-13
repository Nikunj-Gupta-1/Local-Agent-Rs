# Implementation Plan: `Local-Agent-Rs` (Windows 11 Continuation + macOS Return Path)

> [!IMPORTANT]
> **Platform Handoff Note (macOS → Windows 11, macOS Return Path Preserved)**
> Stages 1–4 (`local-agent-core`, `local-agent-cli`, and `local-agent-daemon`) were built and verified on macOS using Rust `1.100.1` (`edition = "2024"`). Active development is now moving to a **headless Windows 11 PC** running **Magnitude**, **LM Studio**, and **Ollama** locally (accessible remotely via Tailscale IP and VNC over Tailscale).
>
> All Rust crates (`core`, `cli`, `daemon`) share a clean HTTP/JSON + UTF-8 SSE boundary. Keeping OS-specific hooks behind `#[cfg(windows)]` / `#[cfg(target_os = "macos")]` ensures that:
> 1. Windows 11 becomes the primary desktop target right now (**Stage 5A** + **Stage 5B** + **Stage 6**).
> 2. If desired later, this repository can be pulled back onto macOS and the native SwiftUI macOS frontend (preserved in the **macOS Appendix** below) can be built directly on top of the exact same `local-agent-daemon` without rewriting any core or daemon code.

---

## Goal & Locked-In Architecture

Build **`Local-Agent-Rs`** as a clean-slate, high-performance Rust AI agent platform replacing the legacy Python `local-agent` (synced through commit `f06a9c3`, skipping Web UI):

- **Bridge Architecture (Option A — Managed Local Rust Daemon):** `local-agent-daemon` binds `127.0.0.1:0` with a per-launch 64-char random Bearer token printed once on `stdout` (`{"status":"ready","port":...,"token":"...","version":"0.1.0"}`), `tracing` strictly on `stderr`, and `stdin`-EOF auto-exit so GUI shutdown never leaves zombie processes.
- **5 AI Providers:** **Magnitude**, **OpenRouter** (replaces NVIDIA NIM), **OpenAI-Compatible** (alias `lmstudio`), **Local Ollama**, and **Google Gemini**.
- **Features Included (`F1`–`F6`):**
  - **F1:** `search_in_files` — ripgrep-style bounded content grep (`ignore` + `regex`)
  - **F2:** Workspace-scoped `write_file` — guarded by `WorkspaceGuard`, HITL approval, and fallback `output_dir`
  - **F3:** Persistent SQLite multi-session switcher (`SessionStore`)
  - **F4:** Visual before/after `DiffPreview` on `edit_file_lines` and `write_file` HITL approval cards
  - **F5:** Live `tok/s`, TTFT (`ttft_ms`), and context usage meter (`used / window · %`) via `UsageMetrics`
  - **F6:** Interactive expandable workspace file tree (`list_workspace_tree`) + file quick preview / *Reveal in OS File Manager* / *Copy Path* / *@Mention*
- **Deferred:** **F7** (OS Keychain / Credential Manager secret storage) — API keys remain in `config.toml` and environment variable fallbacks (`MAGNITUDE_API_KEY`, `OPENROUTER_API_KEY`, `OPENAI_API_KEY`, `GEMINI_API_KEY`).

---

## 11 Python Defects Fixed By Design

| # | Defect in Legacy Python App | Architectural Fix in `Local-Agent-Rs` |
|---|---|---|
| **1** | **Garbled UTF-8 / Weird Symbols (`â`, `â€”`, `â€™`, `$`, `&`)** | `Utf8LineBuffer` decodes raw TCP bytes strictly as incremental UTF-8 (never ISO-8859-1 fallback); `axum` explicitly emits `text/event-stream; charset=utf-8`; GUI decodes SSE as strict UTF-8 and renders clean Markdown/code/entities. |
| **2** | **HITL Deadlock on Interrupt / Quit** | `HitlGate` races pre-registered `oneshot::Receiver` against `CancellationToken::cancelled()` via `tokio::select!`. |
| **3** | **Out-of-Order Text Mixing Across Multi-Tool Turns** | Chronological timeline array seals prior text/thinking blocks on tool/plan/subtask boundaries. |
| **4** | **Shell Commands Run in Wrong `cwd`** | `tools/shell.rs` explicitly sets `.current_dir(&workspace_root)` and `.kill_on_drop(true)`. |
| **5** | **Blocking Modal Popup on Interrupt** | Separate instant **Stop** (`CancellationToken` abort) from lightweight inline **Redirect**. |
| **6** | **Mid-Run Races on New Session / Provider Switch** | Unique `run_id` + `CancellationToken` per run + config/provider snapshotting via `Arc<RwLock<...>>`. |
| **7** | **Static Non-Updating Plan Card & Scratchpad Popup** | Engine emits live `SubtaskStatusChanged` and `ScratchpadUpdated` events in real time. |
| **8** | **Plain-Text Nested Scroll Traps** | Rich Markdown renderer + syntax-highlighted fenced code blocks with per-block Copy buttons + smart auto-scroll. |
| **9** | **Stale Engine Config After Settings Save** | `AgentEngine` reads live `AppConfig` values per run with atomic hot-reload and `PATCH /v1/config`. |
| **10** | **Small-Model (`LFM3-1.7B` / Local Quant) Tool/JSON Fragility** | Resilient tool-argument coercer (`"1"` -> `1`, `"true"` -> `true`), balanced JSON plan/verdict extraction stripping `<think>` & fences, inline `<tool_call>` fallback, strict role normalization. |
| **11** | **Thinking Toggle Ambiguity** | Turning Thinking OFF attempts `chat_template_kwargs: {"enable_thinking": false}` (caching HTTP-400 once per endpoint) AND collapses/hides reasoning traces in UI. |

---

## Completed Foundation (Stages 1–4 — Done & Verified)

- **Stage 1 (`local-agent-core` Part 1):** Workspace scaffold (`edition = "2024"`), `types.rs`, `config.rs`, `context.rs` (`Low 16k` / `Normal 64k` / `High 128k+`, 4-pass atomic-turn eviction), `classifier.rs`, `scratchpad.rs`, `tools/{guard,files,writer,editing,shell,notify,mod}.rs` (**F1**, **F2**, **F4**, **F6**, 13 tools).
- **Stage 2 (`local-agent-core` Part 2):** `providers/{utf8_stream,think_parser,openai_compat,ollama,gemini,mod}.rs`, SQLite `FTS5` + packed `f32` BLOB vector RAG (`memory/{store,hook,indexer}.rs` + `tools/memory.rs`), and SQLite `SessionStore` (**F3**).
- **Stage 3 (`local-agent-core` Part 3):** `hitl.rs`, `agents/{bus,planner,critic,executor,engine,mod}.rs`, offline DAG/HITL/replan/non-deadlock tests (`tests/stage3_engine.rs`), and live E2E tests (`tests/live_magnitude.rs`).
- **Stage 4 (`local-agent-cli` + `local-agent-daemon`):** Full terminal CLI (`chat` REPL + slash commands, `run`, `test-provider`, `memory`) and authenticated `axum` daemon (`/v1/health`, `/v1/state`, `PATCH /v1/config`, `/v1/providers/test`, `/v1/runs` SSE, `/v1/actions/{id}/respond`, `/v1/runs/{interrupt,redirect}`, `/v1/session/reset`, `/v1/sessions/*`, `/v1/workspace/{tree,preview,root}`, `/v1/memory/*`).

---

## Remaining Stages for Windows 11 (Quota-Safe Incremental Plan)

### Stage 5A: Windows 11 Rust Compatibility Pass & Multi-Provider Live Verification
*Goal: Make `local-agent-core`, `local-agent-cli`, and `local-agent-daemon` compile, pass `clippy -D warnings`, and pass 100% of tests natively on Windows 11 without breaking macOS/Linux builds.*

- **`crates/local-agent-core/src/tools/shell.rs`:**
  - Add `#[cfg(windows)]` command spawning using `powershell.exe -NoProfile -NonInteractive -Command <cmd>` (or fallback `cmd.exe /C`) with `cwd = workspace_root` and `.kill_on_drop(true)`.
  - Ensure `check_blocked` remains safe across Windows & Unix command syntax.
  - Keep existing Unix `/bin/zsh` / `/bin/sh` execution behind `#[cfg(not(windows))]`.
- **`crates/local-agent-core/src/config.rs`:**
  - In `default_app_data_dir()`, add `#[cfg(windows)]` reading `%LOCALAPPDATA%` / `%APPDATA%` -> `<AppData>\LocalAgent`.
  - In `expand_tilde()`, fall back to `USERPROFILE` when `HOME` is unset on Windows.
- **`crates/local-agent-core/src/tools/guard.rs`:**
  - Strip Windows `\\?\` verbatim UNC/extended-length prefixes returned by `std::fs::canonicalize()` consistently across `roots` and target paths so prefix matching and relative paths work cleanly on NTFS drives (`C:\...`).
- **`crates/local-agent-cli/src/ui.rs`:**
  - Add an optional `#[cfg(windows)]` desktop notification helper (e.g., PowerShell toast or no-op clean log) while preserving `#[cfg(target_os = "macos")]` `osascript`.
- **Stage 5A Verification Gate:**
  - `cargo clippy --workspace --all-targets -- -D warnings` (0 warnings on Windows 11)
  - `cargo test --workspace` (all unit, Stage 3 engine, and `daemon_api` integration tests green on Windows 11)
  - Live `local-agent-cli` tests on the headless Windows 11 PC against local/Tailscale **Magnitude**, **LM Studio** (`openai_compatible`), and **Ollama**.

### Stage 5B: Windows 11 Desktop UI Shell, Daemon Lifecycle & Markdown Streaming Timeline
*Goal: Build a clean, responsive native Windows 11 desktop app (recommended: **Tauri 2 + WebView2**, bundled cleanly alongside `local-agent-daemon.exe`; or native Rust UI if explicitly preferred).*

- **Sidecar Lifecycle:** Spawns `local-agent-daemon.exe`, reads the single JSON readiness line on `stdout`, sends Bearer auth header on all `/v1/*` calls, and monitors daemon health cleanly.
- **Strict UTF-8 SSE Client:** Parses `/v1/runs` SSE frames via `TextDecoder("utf-8")` (strict UTF-8, zero `â` mojibake) and updates a strictly chronological timeline array (`TimelineItem`), sealing previous text/thinking blocks on tool/plan/subtask events.
- **Layout & Core Views:**
  - Split view matching dark/light Windows 11 aesthetic with left sidebar (`+ New Session`, **F3** multi-session switcher with rename/delete, **F6** expandable workspace file tree with filter, *Reveal in Explorer*, *Copy Path*, and *@Mention*).
  - Top toolbar & control strip: Provider badge + active model selector, Context mode (`Low`/`Normal`/`High`), Safety mode (`Safe`/`Auto`/`Strict`), `Thinking` toggle, `Critic` toggle, Workspace root picker, and Inspector drawer toggle.
  - Chat canvas: Smart auto-scroll, clean Markdown + KaTeX/math + syntax-highlighted fenced code blocks with per-block **Copy** button.
  - Composer & Footer: Multi-line composer (`Enter` send / `Shift+Enter` newline), instant **Stop** (`Ctrl+.`) vs lightweight inline **Redirect**, and **F5** live footer (`tok/s`, TTFT `ms`, context `used / window · %`).

### Stage 6: Windows 11 Interactive Cards, Inspector, Memory, Settings, Packaging & Full E2E
*Goal: Complete every interactive card, modal, Windows `.exe`/installer build, and run full end-to-end tests across Magnitude, LM Studio, and Ollama.*

- **Interactive Timeline Cards:**
  - Collapsible Thinking card synced with the `Thinking` toggle
  - Live-updating Task Plan DAG card (`pending` / `running` / `done` / `failed`)
  - **F4** Visual before/after diff preview (`DiffPreview`) inside `edit_file_lines` and `write_file` HITL Approval cards (Approve / Reject with optional feedback)
  - Plan Review HITL card (Approve / Revise), `AskUser` prompt card, and collapsible Tool Result card
- **Drawers & Modals:**
  - Right-hand live Inspector drawer (Scratchpad state, DAG subtasks, modified files, evidence)
  - Searchable Long-Term Memory modal (citation IDs, category badges, delete & clear)
  - **F6** File Quick-Preview modal
  - Settings view for all 5 providers (Magnitude, OpenRouter, OpenAI-Compatible / LM Studio, Ollama, Gemini) with inline **Test & Fetch Models**
- **Packaging & Verification:**
  - Build release `local-agent-daemon.exe`, `local-agent-cli.exe`, and the Windows 11 desktop bundle/installer.
  - Full E2E check across `cargo clippy`, `cargo test`, GUI tests, live multi-provider verification (Magnitude, LM Studio, Ollama over Tailscale/localhost), and clean daemon shutdown verification on app exit.

---

## Appendix: Preserved macOS SwiftUI Plan (For Future Return)

Whenever this repository is pulled back onto macOS, the original native SwiftUI macOS implementation (`macos/`, Swift 6 / macOS 14+) can be built directly on top of the exact same `/v1/*` API exposed by `local-agent-daemon`:

- `macos/Package.swift` + `macos/Sources/LocalAgentApp/`
  - `Services/{DaemonManager.swift, AgentAPIClient.swift, NotificationService.swift}`
  - `Models/{AgentModels.swift, TimelineItem.swift, AppState.swift}`
  - `Views/{MainSplitView, ToolbarView, ControlStripView, SidebarView, ChatCanvasView, MarkdownBlockView, ComposerView, InspectorView, MemorySheetView, FilePreviewSheet, SettingsView}.swift`
  - `Views/Cards/{ThinkingCard, PlanCard, ApprovalCard, AskUserCard, ToolResultCard, BadgesAndBanners}.swift`
  - `scripts/{dev.sh, bundle-app.sh}`

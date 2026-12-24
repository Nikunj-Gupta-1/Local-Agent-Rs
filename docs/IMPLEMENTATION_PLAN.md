# Implementation Plan: `Local-Agent-Rs` (Windows 11 Remote AI Workspace + Tailscale Responsive Web/Mobile GUI + macOS Return Path)

> [!IMPORTANT]
> **Platform & Product Direction (Remote AI Workspace on Windows 11, Accessible Anywhere Over Tailscale)**
> Stages 1–4 (`local-agent-core`, `local-agent-cli`, and `local-agent-daemon`) were built and verified on macOS using Rust `1.100.1` (`edition = "2024"`). Active hosting targets a **Windows 11 laptop (`my-host`, Tailscale `<tailscale-ip>`)** running **Magnitude**, **LM Studio**, and **Ollama** locally, with foreground macOS support added via `scripts/macos/`.
>
> **End Goal:** Turn a Windows 11 machine into an always-available **remote AI coding & workspace host** powered by local models, with a single responsive GUI that:
> 1. **Works cleanly right on the host laptop** (locally at `http://127.0.0.1:7860` and via desktop app/launcher window).
> 2. **Is accessible from any phone (e.g. iPhone) or laptop (e.g. MacBook / Windows) over Tailscale** (`http://<tailscale-ip>:7860` or MagicDNS `my-host.tailnet.ts.net`), looking polished and ergonomic on both **desktop/laptop screens** and **mobile phone screens** (installable PWA).
> 3. **Uses only the latest stable toolchains and frameworks** (Rust `1.100.1` `edition = "2024"`, Visual Studio BuildTools 2026 `18.13.0`, Node.js `26.15.0` LTS, WebView2 `159+`, latest Vite + React + TypeScript + Tailwind CSS v4).
> 4. **Preserves the macOS return path:** All Windows-specific Rust code stays gated behind `#[cfg(windows)]` and the `/v1/*` HTTP/JSON + strict UTF-8 SSE API (plus `--port 0` sidecar handshake mode) stays backward-compatible so the optional native SwiftUI macOS app (Appendix below) can still be built later without rewriting core or daemon code.

---

## Goal & Locked-In Architecture

Build **`Local-Agent-Rs`** as a clean-slate, high-performance Rust AI agent platform replacing the legacy Python `local-agent` (synced through commit `f06a9c3`):

- **Unified Authenticated Rust Server (`local-agent-daemon`):**
  - **Workspace Server Mode (`--serve` / default for remote hosting):** Binds configured host/port (e.g., `0.0.0.0:7860` or `127.0.0.1` + Tailscale IPv4 `<tailscale-ip>:7860`), serves the compiled responsive Web/PWA GUI directly from `/` alongside all `/v1/*` JSON + strict UTF-8 SSE endpoints, supports persistent access token/passphrase login with `HttpOnly; SameSite=Lax` session cookies (plus `Authorization: Bearer <token>` header and optional seamless localhost auto-auth), and exposes Tailscale connection info + QR code pairing for phones.
  - **Sidecar Mode (`--sidecar` / `--port 0`):** Preserves ephemeral `127.0.0.1:0` bind, single-line stdout JSON readiness handshake (`{"status":"ready","port":...,"token":"...","version":"0.1.0"}`), `stderr`-only `tracing`, and `stdin`-EOF auto-exit for local desktop wrappers (Windows Tauri/launcher or future macOS SwiftUI).
- **5 AI Providers:** **Magnitude**, **OpenRouter**, **OpenAI-Compatible** (alias `lmstudio`), **Local Ollama**, and **Google Gemini**.
- **Features Included (`F1`–`F6`):**
  - **F1:** `search_in_files` — ripgrep-style bounded content grep (`ignore` + `regex`)
  - **F2:** Workspace-scoped `write_file` — guarded by `WorkspaceGuard`, HITL approval, and fallback `output_dir`
  - **F3:** Persistent SQLite multi-session switcher (`SessionStore`)
  - **F4:** Visual before/after `DiffPreview` on `edit_file_lines` and `write_file` HITL approval cards
  - **F5:** Live `tok/s`, TTFT (`ttft_ms`), and context usage meter (`used / window · %`) via `UsageMetrics`
  - **F6:** Interactive expandable workspace file tree (`list_workspace_tree`) + file quick preview / remote folder switcher (usable from phone or laptop!) / *Copy Path* / *@Mention*
- **Deferred:** **F7** (OS Keychain / Credential Manager secret storage) — API keys remain in `config.toml` and environment variable fallbacks (`MAGNITUDE_API_KEY`, `OPENROUTER_API_KEY`, `OPENAI_API_KEY`, `GEMINI_API_KEY`).

---

## 11 Python Defects Fixed By Design

| # | Defect in Legacy Python App | Architectural Fix in `Local-Agent-Rs` |
|---|---|---|
| **1** | **Garbled UTF-8 / Weird Symbols (`â`, `â€”`, `â€™`, `$`, `&`)** | `Utf8LineBuffer` decodes raw TCP bytes strictly as incremental UTF-8 (never ISO-8859-1 fallback); `axum` explicitly emits `text/event-stream; charset=utf-8`; Web GUI decodes SSE via `TextDecoder("utf-8")` and renders clean Markdown/code/entities. |
| **2** | **HITL Deadlock on Interrupt / Quit** | `HitlGate` races pre-registered `oneshot::Receiver` against `CancellationToken::cancelled()` via `tokio::select!`. |
| **3** | **Out-of-Order Text Mixing Across Multi-Tool Turns** | Chronological timeline array seals prior text/thinking blocks on tool/plan/subtask boundaries. |
| **4** | **Shell Commands Run in Wrong `cwd`** | `tools/shell.rs` explicitly sets `.current_dir(&workspace_root)` and `.kill_on_drop(true)` (with UTF-8 PowerShell on Windows & zsh/sh on Unix). |
| **5** | **Blocking Modal Popup on Interrupt** | Separate instant **Stop** (`CancellationToken` abort) from lightweight inline **Redirect**. |
| **6** | **Mid-Run Races on New Session / Provider Switch** | Unique `run_id` + `CancellationToken` per run + config/provider snapshotting via `Arc<RwLock<...>>`. |
| **7** | **Static Non-Updating Plan Card & Scratchpad Popup** | Engine emits live `SubtaskStatusChanged` and `ScratchpadUpdated` events in real time. |
| **8** | **Plain-Text Nested Scroll Traps** | Rich Markdown renderer + syntax-highlighted fenced code blocks with per-block Copy buttons + smart auto-scroll (desktop & mobile touch friendly). |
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

## Remaining Stages for Windows 11 Remote Workspace + Tailscale Web/Mobile GUI (Quota-Safe Incremental Plan)

### Stage 5A: Windows 11 Rust Compatibility Pass & Multi-Provider Live Verification
*Goal: Make `local-agent-core`, `local-agent-cli`, and `local-agent-daemon` compile cleanly with latest Rust (`1.100.1`) + VS BuildTools 2026 (`18.13.0`), pass `clippy -D warnings`, and pass 100% of tests natively on Windows 11 without breaking macOS/Linux builds.*

- **`crates/local-agent-core/src/tools/shell.rs`:**
  - `#[cfg(windows)]` execution via `powershell.exe -NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass` with no-BOM UTF-8 output encoding (`UTF8Encoding($false)`), `CREATE_NO_WINDOW`, `cmd.exe /C` fallback, `cwd = workspace_root`, and `.kill_on_drop(true)`.
  - Case-insensitive `check_blocked` covering both Unix & Windows destructive command syntax.
  - Preserve `/bin/zsh` / `/bin/sh` execution under `#[cfg(not(windows))]`.
- **`crates/local-agent-core/src/config.rs`:**
  - `#[cfg(windows)]` `default_app_data_dir()` reading `%LOCALAPPDATA%` / `%APPDATA%` -> `<AppData>\LocalAgent`.
  - `expand_tilde()` supporting `~`, `~/`, and `~\` with `HOME` -> `USERPROFILE` -> `HOMEDRIVE+HOMEPATH` fallback on Windows.
- **`crates/local-agent-core/src/tools/guard.rs` & `scratchpad.rs`:**
  - `strip_windows_verbatim()` consistently strips `\\?\` and `\\?\UNC\` prefixes returned by `std::fs::canonicalize()`, with ancestor-consistent `canonical_roots()` and case-insensitive Windows component boundary checks.
- **`crates/local-agent-cli/src/ui.rs` & `crates/local-agent-core/src/tools/notify.rs`:**
  - `#[cfg(windows)]` non-blocking WinRT toast notification helper (`CREATE_NO_WINDOW`, env-var-passed title/message, silent headless fallback), preserving `#[cfg(target_os = "macos")]` (`terminal-notifier` / `osascript`) and Linux `notify-send`.
- **`prompts/system.txt` & `crates/local-agent-core/src/agents/engine.rs`:**
  - Dynamic `{os_platform}` (`Windows (PowerShell)` on Windows, `macOS` on macOS, `Linux` on Linux).
- **Stage 5A Verification Gate:**
  - `cargo clippy --workspace --all-targets -- -D warnings` (0 warnings)
  - `cargo test --workspace` (all unit, Stage 3 engine, and `daemon_api` tests passing)
  - Live `local-agent-cli` tests on Windows 11 against local **Magnitude**, **LM Studio** (`openai_compatible`), and **Ollama**.

### Stage 5B: Tailscale-Ready Daemon Hosting + Responsive Laptop & Phone Web GUI Shell (PWA)
*Goal: Turn `local-agent-daemon` into a secure, dual-mode remote workspace server (accessible locally on this laptop AND from phone/laptop over Tailscale) serving a sleek, latest-stack responsive Web GUI + PWA.*

- **Daemon Server & Remote Security (`crates/local-agent-daemon` + `[server]` config):**
  - Add `--serve`, `--bind` (e.g. `0.0.0.0` or `127.0.0.1`), and `--port` (default `7860` in serve mode; `--port 0` sidecar mode stays 100% preserved for desktop wrappers & macOS return path).
  - Dual authentication:
    - Existing `Authorization: Bearer <token>` header unchanged on `/v1/*`.
    - Cookie session auth (`POST /v1/auth/login`, `POST /v1/auth/logout`, `GET /v1/auth/status`) using `HttpOnly; SameSite=Lax` cookies backed by a persistent auto-generated (or user-configured) workspace access token/passphrase, plus optional seamless localhost auto-auth on `127.0.0.1` so local access on this laptop requires zero extra friction.
  - Remote workspace endpoints:
    - `GET /v1/server/info`: returns local URL (`http://127.0.0.1:<port>`), detected Tailscale IPv4 (`100.64.0.10`), MagicDNS hostname (`my-host.tailnet.ts.net`), reachable Tailscale URL, and QR pairing payload.
    - `GET /v1/workspace/browse`: browse directories on this Windows 11 host safely so users on a phone or MacBook can switch workspace folders remotely.
  - Serve built static frontend assets (`web/dist`) directly from `local-agent-daemon` at `/` with SPA fallback and explicit UTF-8 headers (single binary deployment, no separate frontend server needed in production!).
- **Responsive Web/Mobile Frontend (`web/` — Latest Vite + React + TypeScript + Tailwind CSS v4):**
  - **Strict UTF-8 SSE Client:** Parses `/v1/runs` SSE stream with `TextDecoder("utf-8")` (zero `â` mojibake) into a strictly chronological `TimelineItem[]` stream that seals prior text/thinking blocks on tool/plan/subtask boundaries.
  - **Adaptive Desktop & Mobile Layout:**
    - **Laptop/Desktop (`≥1024px`):** Clean 3-pane dark/light workspace with collapsible Left Sidebar (**F3** multi-session switcher with create/rename/delete + **F6** expandable workspace file tree with filter, Copy Path, @Mention, Remote Folder Picker), Center Chat Canvas + Composer + **F5** live footer, and Right Inspector drawer trigger.
    - **Phone (`<768px`, e.g. iPhone 14 Pro) & Tablet:** Mobile-first `100dvh` layout with safe-area insets (`env(safe-area-inset-*)`), sticky compact header (drawer buttons, Provider/Model quick pill, prominent Stop button), smooth slide-over drawers for Sessions/Files & Inspector, touch-friendly controls (`≥44px`), horizontally scrollable code/diff containers that never overflow screen width, and mobile keyboard-safe composer.
    - **Installable PWA:** `manifest.webmanifest`, app icons, and clean viewport meta tags so it installs to iOS/Android Home Screen or Edge/Chrome App Window.
  - **Rich Chat Canvas & Controls:**
    - Clean Markdown + KaTeX math + syntax-highlighted fenced code blocks with per-block **Copy** button + smart auto-scroll.
    - Top control strip / quick sheet: Provider & Model selector, Context mode (`Low`/`Normal`/`High`), Safety mode (`Safe`/`Auto`/`Strict`), `Thinking` toggle, `Critic` toggle, Workspace root switcher.
    - Multi-line composer (`Enter` send / `Shift+Enter` newline on desktop; ergonomic Send button on mobile), instant **Stop** vs lightweight inline **Redirect**, and **F5** live telemetry (`tok/s`, TTFT `ms`, context `used / window · %`).
- **Stage 5B Verification Gate:**
  - `cargo clippy --workspace --all-targets -- -D warnings` & `cargo test --workspace` (including new auth cookie, server-info, and remote workspace browse tests).
  - Frontend typecheck + production build (`npm run build`) embedded/served cleanly by `local-agent-daemon`.
  - Live verification on the Windows 11 host (`http://127.0.0.1:7860`) AND via Tailscale IP (`http://<tailscale-ip>:7860`), tested across both desktop (`1440×900`) and phone (`390×844`) viewports with live streaming from local models.

### Stage 6: Interactive Cards (`F4` Diffs), Inspector, Memory Browser, 5-Provider Settings, Laptop Launcher/Window & Full E2E
*Goal: Complete every interactive card, modal, laptop native viewer/tray launcher, Tailscale remote setup polish, and full end-to-end verification across desktop & mobile.*

- **Interactive Timeline Cards (Desktop & Mobile Ergonomics):**
  - Collapsible **Thinking** card synced with the `Thinking` toggle.
  - Live-updating **Task Plan DAG** card (`pending` / `running` / `done` / `failed`).
  - **F4 Visual `DiffPreview`** inside `edit_file_lines` and `write_file` **HITL Approval** cards (Approve / Reject with optional feedback; crisp mobile + desktop diff view).
  - **Plan Review** HITL card (Approve / Revise), **`AskUser`** inline response card, and collapsible **Tool Result** card.
- **Drawers & Modals (Responsive Sheets on Phone, Sidebars/Modals on Laptop):**
  - Right-hand **Live Inspector** (Scratchpad state, active DAG subtasks, modified files, evidence).
  - Searchable **Long-Term Memory Browser** (citation IDs, category badges, delete & clear).
  - **F6 File Quick-Preview** modal with syntax highlighting and line numbers.
  - **5-Provider Settings** view (Magnitude, OpenRouter, OpenAI-Compatible / LM Studio, Ollama, Gemini) with inline **Test & Fetch Models**.
  - **Connect / Remote Access** modal showing Local URL, Tailscale IP & MagicDNS URL, live **QR Code** for instant phone login, access token management, and optional `tailscale serve` HTTPS instructions.
- **Windows 11 Laptop Presence & Always-On Remote Host Packaging:**
  - Build release `local-agent-service.exe` (windowless `#![cfg_attr(windows, windows_subsystem = "windows")]` background server so closing terminal tabs or VNC never interrupts it), `local-agent-daemon.exe` (console/sidecar), and `local-agent-cli.exe`.
  - Deploy via persistent user-level Windows Task Scheduler (`scripts/install-service.cmd`), native Edge/Chrome app launcher (`scripts/open-gui.cmd`), and graceful stop (`scripts/stop-workspace.cmd`).
  - Enforce Tailscale-only network visibility on Windows 11: keep shared LAN/Ethernet on the **`Public`** profile and **`Tailscale`** on **`Private`** so `local-agent-service.exe` (`:7860`) and local model servers (`:10100`, `:1234`, `:11434`) remain blocked on shared LANs while reachable over Tailscale (`100.64.0.0/10`) and `127.0.0.1`.
- **Full E2E Verification:**
  - `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, frontend build/tests.
  - Live multi-provider runs (Magnitude, LM Studio, Ollama) with UTF-8 integrity check, HITL F4 DiffPreview approval, mid-stream Stop/Redirect, and desktop + phone layout checks over Tailscale.

---

## Version 1.5 Architecture & Design Rationale (Completed & Verified)

Version 1.5 expands `Local-Agent-Rs` from a coding-centric single-user workspace into a **general-purpose, multi-device personal assistant** engineered specifically for local LLM constraints (KV-cache sensitivity, finite VRAM, smaller context/output budgets) while seamlessly combining cloud models when desired.

### 1. Why 2 General-Purpose Modes (`Light` & `Deep`) Replaced Auto-Classification
- **Problem in v1.0:** Prompts were coding-biased and an automatic classifier guessed whether to plan or answer directly. Creative writing (e.g., 3,000-word chapters) or open-ended research either triggered fragile plans with a hard-coded `.min(2)` retry cap or stopped with placeholder stubs when output tokens ran out.
- **v1.5 Solution:**
  - **Light Assistant (`prompts/system_light.txt`):** Minimal general-purpose tool-aware prompt, direct execution, and an optional **Critic toggle** (OFF by default; retries until Critic accepts or user stops, with optional cap in Settings).
  - **Deep Assistant (`prompts/system_deep.txt`):** General-purpose `PlannerAgent` DAG (with DFS cycle breaking), **Critic auto-enabled**, and a **pure unbounded `Executor ↔ Critic` retry loop** (no retry limit; never auto-replans unless Critic explicitly returns `needs_replan: true` or the user submits redirection feedback).

### 2. Why KV-Cache-Friendly Context Engineering + Rolling Working Memory
- **Problem in v1.0:** Injecting mutable scratchpad/memory text into the top `System` message invalidated local GPU KV-cache prefixes every turn, causing slow full-prompt reprefills; meanwhile long multi-chapter/multi-turn tasks lost earlier continuity once old messages were pruned.
- **v1.5 Solution:**
  - **Static Prefix (`System`):** Contains only the base prompt, workspace roots, and static capped enabled skills catalog — 100% cacheable across turns.
  - **Tail `<working_memory>` Injection:** Appended right before the active turn/subtask, containing **Pinned Facts** (append-only hard constraints), **Rolling Summary**, replaceable **Continuity Ledger** (story/project state, characters, open threads), **Plan Progress**, **Files**, **Discoveries**, and **Evidence**.
  - **Post-Turn/Subtask `ContextCompactor` (`compactor.rs`):** Runs after every Deep subtask and substantial/tool-using Light turn, checkpoints working memory into SQLite (`sessions.db`: `scratchpad_json`, `overrides_json`) and `<data_dir>/scratchpads/<session_id>.md`, and pairs with an atomic 2-turn verbatim sliding window (`SessionHistory::recent_turns_window`).
  - **Reversible Observation Masking (`context.rs`):** Large stale tool results offload to `<data_dir>/observations/<session_id>/obs_<ts>_<seq>_<tool>.txt` so context stays lean while remaining recoverable via `read_file_lines`.
  - **Long-Form Output Guarantees:** Raised output token profiles (`Low 4k / Normal 8k / High 16k` + override), true `finish_reason` detection (`length`/`MAX_TOKENS`), automatic continuation on length cutoffs (up to 3×), and `words_written`/`total_file_words`/`word_count` telemetry on `write_file`/`stat_file`.

### 3. Why Two-Stage Internet Search with Zero Extra Accounts (`tools/web.rs`)
- **Problem:** Raw web scraping wastes thousands of tokens on navigation/boilerplate, while paid search APIs (Tavily, Brave, Jina) add external account dependencies.
- **v1.5 Solution:**
  - **Stage 1 (`web_search`):** Lightweight pre-indexed snippets from **DuckDuckGo** (free default + Lite fallback), **SearXNG / RustXNG** (self-hosted local URL), or **Gemini Google Search Grounding** (reuses the user's already-configured Gemini API key).
  - **Stage 2 (`fetch_url(url, focus_query?)`):** Pure-Rust HTML-to-Markdown (`scraper` + `htmd`), focus-query paragraph ranking, disk offloading for large pages, and **DNS-pinned, redirect-hop-safe SSRF protection** (`Policy::none()`, validates every hop up to 5 and pins resolved socket addresses to defeat DNS rebinding; blocks loopback, RFC1918, `0.0.0.0/8`, CGNAT/Tailscale `100.64.0.0/10`, link-local, IPv6 ULA/NAT64/translated/site-local).

### 4. Why `agentskills.io` `SKILL.md` with 3-Stage Progressive Disclosure (`skills.rs`)
- **Problem:** Loading dozens of community skills eagerly bloats local model system prompts.
- **v1.5 Solution:** Global (`<data_dir>/skills/`) + project (`<workspace>/.skills/`) discovery with 4 starter skills (`long-form-writer`, `deep-researcher`, `document-analyst`, `skill-creator`) and a pure-Rust GitHub tarball importer (`flate2` + `tar`, protected against tar-slip, symlinks, entry-count bombs, and size bombs). Stage 1 shows a capped 1-line catalog (`max_catalog_entries`, auto-disabling extras beyond 5 on bulk imports); Stage 2 loads full playbooks via `load_skill` / `search_skills` / `/skill <name>`; Stage 3 reads `references/` and runs `scripts/` strictly behind existing HITL approvals.

### 5. Why Per-Session Isolation + `LocalGpuLock` with Grace Window (`presence.rs`, `engine.rs`, `routes.rs`)
- **Problem:** Multiple devices sharing one host previously shared a single mutable workspace root, provider/model, and active run slot — causing one user to disrupt another's work or crash local VRAM with overlapping local model runs.
- **v1.5 Solution:**
  - **Per-Session `SessionRuntime` Map:** Isolates history, scratchpad, workspace root, provider/model, assistant mode, Critic/Web toggles, HITL gate, and active run per `session_id` (persisted in `overrides_json`).
  - **Cloud Concurrency + Local GPU Mutual Exclusion:** Cloud providers (`Gemini`, `OpenRouter`) run concurrently across sessions. Local providers (`Ollama`, `LM Studio`, `Magnitude`) acquire `LocalGpuLock` (`ActiveRunWithGrace` 120s default so multi-turn follow-ups aren't snatched mid-read, or optional `StrictTabLock`). Contention returns HTTP `409 Conflict` (`local_model_busy`) with a friendly modal to switch only that chat to a cloud model, wait/retry, or force-release.
  - **Single-Pipeline Coalesced SSE Reconnect & Presence:** All run events flow through one fan-out task into a token-coalesced replay buffer + broadcast channel (`GET /v1/sessions/{id}/events`), eliminating lost tokens or HITL prompts after mobile lock/tab refresh. Heartbeats (`POST /v1/presence/heartbeat`) + `pagehide` leave beacons power the **Active Devices & Local Model Lock** control panel.

---

## Version 1.6 & Version 2.0 Architecture & Design Rationale (Completed & Verified)

### Version 1.6: Deep Mode Capability Router, Full Timeline Replay & Multi-Model Endurance Hardening
- **Deep Mode Capability Router (`agents/router.rs`) + Helper Model:** Dynamically chooses which skills and optional tool groups (`documents`, `processes`, `api_and_diff`, `clipboard`, `web`) to activate before planning and after subtask compaction, respecting manual `Pinned ON` / `Pinned OFF` overrides and supporting a fast lightweight **Helper Model** for routing/compaction alongside large main models.
- **Full Session Replay & Mid-Loop Steering:** Added SQLite `timeline_json` persistence so reloading or switching sessions replays every thinking trace, tool card, diff, Critic verdict, and answer; added live mid-loop steering injection into Executor & Critic and smart `"continue"` confirmation via `ask_user`.
- **Multi-Model Audits:** Verified across 32 interactive scenarios (`LFM3-1.7B` + `Gemma4-E4B`) and a ~3-hour `Qwen4-35B-A3B` endurance audit (60–73 min continuous Deep Mode runs at ~25 MB daemon RSS).

### Version 2.0: Tool Consolidation, Universal Uploads/Vision, Artifacts, 24/7 Scheduler & Native CPU Voice
1. **Consolidated 28-Tool Engine (35 → 28 Tools + Silent Legacy Aliases):**
   - Collapsed overlapping schemas into multi-mode tools (`read_file` for text/code/PDF/PPTX/DOCX/XLSX/CSV/ODT/ODS/ODP/EPUB/RTF/images; `edit_file` for single, atomic batch `edits: [...]`, and line-range edits; `manage_process` for `start|read|send_input|stop|list`; `manage_files` for `move|copy|delete|mkdir`; `clipboard` for `read|write`; plus `manage_artifact` and `manage_schedule`). Reduces prompt token overhead and prevents local model tool-selection confusion while keeping legacy tool names aliased silently in the dispatcher.
2. **Unlimited Streaming Uploads & Multimodal Vision (`vision.rs`, `v2_routes.rs`):**
   - `axum` `"multipart"` routes stream files directly to `<data_dir>/uploads/<session_id>/` (~64 KB RAM regardless of size, auto-cleaned on session delete, optional Copy to Workspace).
   - Vision images are downscaled (`<= 1600px` API copy, original preserved) and formatted across all 5 providers (OpenAI-compat/Magnitude/OpenRouter `image_url`, Ollama `images`, Gemini `inlineData`) with automatic text-only retry on HTTP 400 if the active model has no Vision projector.
3. **Interactive Artifacts, Multi-Choice `ask_user`, Mermaid & Sandboxed Widgets (`artifacts.rs`, `ArtifactDrawer.tsx`, `WidgetFrame.tsx`):**
   - Commentable Markdown Artifacts open on demand via inline card or header button (never forced auto-open), supporting desktop text-highlight & mobile Tap-to-Comment reviews plus **Submit Review** / **Approve**.
   - Native Mermaid diagrams (` ```mermaid `) and opaque-origin sandboxed interactive HTML widgets (`<iframe sandbox="allow-scripts">`, zero access to cookies/DOM/tokens).
4. **24/7 GPU-Polite Scheduled Automations (`scheduler.rs`, `SchedulesModal.tsx`):**
   - SQLite `schedules` + `schedule_runs` tables checked on a 15-second background loop supporting cron expressions and one-shot ISO-8601 timers. Read-only tools auto-allow unattended by default (`allow_writes` opt-in per schedule), and local-model schedules defer cleanly whenever `LocalGpuLock` is held by an interactive chat.
5. **Native CPU-Only Local Neural Voice (`voice.rs`, `scripts/voice-server/server.py`, `runner.rs`, `VoiceBar.tsx`):**
   - Native Windows/macOS Python worker running `faster-whisper` (`base` int8 + PyAV 16 kHz mono decode) and `Kokoro-82M` (`kokoro-onnx`, 24 kHz WAV) strictly on CPU (**0 MB GPU VRAM**), auto-supervised windowlessly by `local-agent-service.exe`.
   - Serialized `_kokoro_infer_lock` / `_whisper_infer_lock` + 380-char Kokoro chunking paired with a 1-ahead frontend Web Audio `AudioContext` prefetch pipeline and Tailscale Serve HTTPS (`tailscale serve --bg 7860`) for low-RAM (~300–550 MB), consistent-voice, hands-free remote phone conversation.

---

## Appendix: Preserved macOS SwiftUI Plan (For Future Return)

Whenever this repository is pulled back onto macOS, the original native SwiftUI macOS implementation (`macos/`, Swift 6 / macOS 14+) can be built directly on top of the exact same `/v1/*` API and `--port 0` sidecar handshake exposed by `local-agent-daemon`:

- `macos/Package.swift` + `macos/Sources/LocalAgentApp/`
  - `Services/{DaemonManager.swift, AgentAPIClient.swift, NotificationService.swift}`
  - `Models/{AgentModels.swift, TimelineItem.swift, AppState.swift}`
  - `Views/{MainSplitView, ToolbarView, ControlStripView, SidebarView, ChatCanvasView, MarkdownBlockView, ComposerView, InspectorView, MemorySheetView, FilePreviewSheet, SettingsView}.swift`
  - `Views/Cards/{ThinkingCard, PlanCard, ApprovalCard, AskUserCard, ToolResultCard, BadgesAndBanners}.swift`
  - `scripts/{dev.sh, bundle-app.sh}`

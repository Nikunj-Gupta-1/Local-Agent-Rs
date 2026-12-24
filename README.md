# Local-Agent-Rs (v2.0)

> A **high-performance Rust + React/TypeScript general-purpose AI assistant & Tailscale remote workspace** — single-binary, KV-cache-friendly, multimodal, voice-enabled, and 24/7 automation-ready. Features **Light & Deep Assistant modes**, a **Deep Mode Capability Router**, **28 consolidated multi-mode tools** (with universal document/image reading), **streaming unlimited-size uploads & Multimodal Vision**, **commentable Markdown Artifacts & interactive diagrams/HTML widgets**, **24/7 GPU-polite Scheduled Automations**, **100% local CPU Neural Voice (Whisper + Kokoro-82M)** playable from your phone over Tailscale HTTPS, **rolling working memory**, **two-stage web search**, and **per-session multi-device isolation**.

`Local-Agent-Rs` turns a Windows 11 PC (or macOS/Linux host) running local models (**Magnitude**, **LM Studio**, **Ollama**) and/or cloud models (**Google Gemini**, **OpenRouter**) into an authenticated multi-agent personal assistant for **long-form writing, web research, document & image analysis, planning, recurring automations, voice conversation, and coding** — accessible from your laptop, phone, or browser over **Tailscale**, as well as in the terminal via CLI.

---

## What's New in v2.0

1. **Consolidated 28-Tool Architecture (Reduced Model Tool Confusion)**
   - Merged overlapping file, process, document, and clipboard tools from 35 → **28 unified multi-mode tools** (while keeping silent backward-compatible dispatcher aliases for older prompts/skills):
     - **Universal `read_file`:** One tool for everything — text/code with optional `line_numbers: true` + `start_line`/`end_line`, **PDF** (`page_start`/`page_end` pagination), **PowerPoint `.pptx`** (slides + speaker notes), **Word `.docx`**, **Excel `.xlsx`**, **`.csv`/`.tsv`**, **LibreOffice `.odt`/`.ods`/`.odp`**, **`.epub`**, **`.rtf`**, and **images** (loaded directly into Vision). Zero external LibreOffice/Python dependencies — pure Rust on Windows, macOS, and Linux.
     - **Unified `edit_file`:** Supports exact search-and-replace, atomic multi-hunk `edits: [...]` (1 HITL diff approval instead of N), and line-range edits.
     - **Unified `manage_process`:** `action: start | read | send_input | stop | list` with interactive stdin piping and session-scoped auto-cleanup.
     - **Unified `manage_files` (`move | copy | delete | mkdir`)** and **`clipboard` (`read | write`)**.
     - **New `manage_artifact`** & **`manage_schedule`** tools.
2. **Unlimited-Size Streaming Uploads & Multimodal Vision Across All 5 Providers**
   - Upload any file size (PDFs, PowerPoints, datasets, logs, archives, screenshots, phone photos) via drag-and-drop, paperclip picker, or clipboard paste (`Ctrl+V`).
   - Files stream straight to `<data_dir>/uploads/<session_id>/` using ~64 KB RAM regardless of file size (no artificial 30 MB cap), with optional 1-click **"Copy to Workspace"** and automatic cleanup when a session is deleted.
   - Images are automatically attached to model turns across **Magnitude**, **LM Studio/OpenAI-Compat**, **Ollama**, **OpenRouter**, and **Google Gemini** (auto-downscaled copy `<= 1600px` for API payloads; original preserved; automatic text-only retry fallback if the selected local model lacks a Vision projector).
3. **Interactive Artifacts, Inline Comment Review, Multi-Choice `ask_user`, Mermaid & Sandboxed Widgets**
   - **Commentable Markdown Artifacts:** Structured reports, plans, and chapters appear as inline cards and open on-demand from the header **Artifacts** button (never forced auto-open). Highlight text on desktop or tap paragraphs on mobile to attach inline comments, then click **Submit Review** or **Approve** to feed structured feedback straight back to the agent.
   - **Structured Multi-Choice `ask_user`:** Agents can present clickable option buttons (single- or multi-select) plus custom reply input.
   - **Rich Visuals:** Native **Mermaid** diagrams (` ```mermaid `) and strictly sandboxed interactive HTML/SVG/Chart widgets (` ```html-widget `, rendered inside `<iframe sandbox="allow-scripts">` with zero access to cookies, DOM, or API tokens).
4. **24/7 GPU-Polite Scheduled Automations (Cron & One-Shot Timers)**
   - Create recurring cron jobs (e.g., daily morning news/research briefings, periodic checks) or one-shot reminders via the **Schedules** UI modal or the agent's `manage_schedule` tool (`SQLite` persisted in `schedules` / `schedule_runs`, 15-second background scheduler loop).
   - **Read-Only by Default:** Unattended runs auto-allow read-only tools (web search, file/document reads, artifacts) without hanging on HITL prompts; file writes and shell commands are blocked unless you explicitly opt into **Allow writes** on that schedule.
   - **GPU-Polite:** Local-model scheduled runs automatically defer if you are actively using `LocalGpuLock` and execute once the GPU is free; cloud schedules run immediately.
5. **Native CPU-Only Local Neural Voice (`faster-whisper` + `Kokoro-82M`) + Remote Phone Voice**
   - Runs **100% natively on CPU** on Windows 11 and macOS (zero WSL2, zero Docker, **0 MB GPU VRAM** so your GPU stays 100% dedicated to local LLMs; ~300–550 MB RAM).
   - **Windowless Auto-Supervision:** `local-agent-service.exe` automatically spawns and stops the local voice worker (`http://127.0.0.1:8178`) cleanly alongside the daemon.
   - **Phone & Desktop Live Voice:** Tap **Mic** (Tap-to-Talk) or **Voice** (continuous Hands-Free mode with auto-send on silence, live mic level bar, **Interrupt**, and auto-resume after speaking). Audio plays directly through a pre-unlocked Web Audio `AudioContext` (works reliably on iOS Safari, Android Chrome, macOS, and Windows) with a serialized 1-ahead Kokoro prefetch pipeline so replies sound smooth, stay low-RAM, and never switch voices mid-reply.
   - **Tailscale HTTPS Support:** Works remotely from your phone over `tailscale serve --bg 7860` (`https://<your-host>.<your-tailnet>.ts.net`) — see [`VOICE_SETUP.md`](VOICE_SETUP.md).

---

## Previous Milestones (v1.5 → v1.6)

- **Light & Deep General-Purpose Modes:** Light Mode (minimal prompt + direct tools + optional Critic) and Deep Mode (full planning DAG + auto-enabled Critic + unbounded `Executor ↔ Critic` retry loop until satisfied or manually stopped).
- **Deep Mode Capability Router (`agents/router.rs`) & Helper Model:** Dynamically enables relevant skills and tool groups per turn and after compaction, with optional lightweight Helper Model for fast routing & compaction.
- **KV-Cache-Friendly Context Engineering:** 100% static system prefix + tail `<working_memory>` (`Pinned Facts`, `Rolling Summary`, replaceable `Continuity Ledger`, `Plan Progress`, `Files`, `Discoveries`, `Evidence`), post-turn/subtask `ContextCompactor`, reversible disk-offload observation masking, `finish_reason == "length"` auto-continuation, and `words_written` / `word_count` telemetry.
- **Two-Stage Internet Search:** Fast snippets (`DuckDuckGo`, self-hosted `SearXNG`, or `Gemini Google Search Grounding`) + pure-Rust local `fetch_url` HTML-to-Markdown with query-focused filtering and DNS-pinned, redirect-hop-safe SSRF protection.
- **Local `SKILL.md` Skills + `run_skill_script`:** 3-stage progressive disclosure, 5 built-in starter skills (`windows-terminal`, `long-form-writer`, `deep-researcher`, `document-analyst`, `skill-creator`), curated packs, and pure-Rust GitHub tarball importer.
- **Multi-Device Presence, Per-Session Isolation & `LocalGpuLock`:** Every session isolates its workspace root, provider/model, mode, toggles, timeline replay (`timeline_json`), scratchpad, uploads, artifacts, and HITL gate. Cloud providers run concurrently; local models share `LocalGpuLock` with friendly HTTP `409` cloud-switch controls and reconnectable SSE streams.

---

## Design Rationale (Why v2.0 Is Built This Way)

| Design Choice | Reasoning / Problem Solved |
|---|---|
| **28 Consolidated Multi-Mode Tools instead of 35+ single-purpose tools** | Local models degrade in tool-calling accuracy when presented with overlapping tools (`read_file` vs `read_document`, `edit_file` vs `edit_file_lines`, 4 separate process tools). Consolidating related capabilities under unified schemas (`read_file`, `edit_file`, `manage_process`, `manage_files`, `clipboard`) reduces schema tokens and improves first-try tool selection while silent aliases keep old skills working. |
| **Streaming Unlimited-Size Uploads + Paginated `read_file`** | Small fixed upload caps (e.g., 30 MB) arbitrarily block local logs, large PDFs, and media on your own machine. Streaming directly to disk keeps daemon RAM ~64 KB per upload, while paginated `read_file` (`start_line`/`end_line`, `page_start`/`page_end`, `start_char`/`max_chars`) ensures large files never blow up model context. |
| **Native CPU-Only Voice (`faster-whisper` + `Kokoro-82M`) instead of WSL2 or GPU TTS** | Keeping voice on CPU leaves 100% of GPU VRAM free for local LLMs (especially on 4–12 GB GPUs) and avoids WSL2 networking/RAM overhead. Serializing ONNX/Whisper inference with a 1-ahead frontend prefetch prevents multi-thread RAM spikes (keeping worker RAM ~300–550 MB instead of 3+ GB) and ensures consistent voice playback from first sentence to last. |
| **Web Audio `AudioContext` Pre-Unlock + Tailscale Serve HTTPS** | Mobile browsers block microphone capture on plain `http://` and block async `new Audio().play()` after long LLM generation waits. Pre-unlocking `AudioContext` synchronously inside the user's tap/click + using `tailscale serve --bg 7860` makes hands-free voice work reliably on iOS Safari and Android Chrome with zero port-forwarding. |
| **Read-Only Default & GPU-Polite Scheduler** | Unattended cron jobs should never silently modify files or OOM an active interactive local LLM chat. Defaulting schedules to read-only (with per-job opt-in for writes) and deferring local cron runs when `LocalGpuLock` is busy makes 24/7 automation safe on a personal PC. |
| **Sandboxed `<iframe sandbox="allow-scripts">` for HTML Widgets** | Allowing models to render interactive charts, calculators, and mini-visualizations directly in chat is hugely useful, while strict opaque-origin sandboxing (no `allow-same-origin`) guarantees generated HTML/JS can never access session cookies, localStorage, or daemon APIs. |

---

## Architecture

```mermaid
flowchart TB
    subgraph Clients["Clients (Desktop, Phone & Terminal)"]
        PWA["React 19 + Vite PWA<br/>(Artifacts, Mermaid, Widgets, VoiceBar)"]
        CLI["local-agent-cli<br/>(Terminal REPL & Setup Wizard)"]
    end

    subgraph Daemon["local-agent-daemon / local-agent-service.exe (Axum HTTP + UTF-8 SSE)"]
        AUTH["Auth, CSRF & Tailscale Serve HTTPS"]
        PRES["PresenceRegistry & LocalGpuLock"]
        V2["v2 Routes: Streaming Uploads, Artifacts, Schedules, Voice"]
    end

    subgraph Core["local-agent-core (Rust 2024)"]
        ENG["Light & Deep Agent Engine<br/>(Planner / Executor / Critic + Capability Router)"]
        TOOLS["28 Unified Tools + SKILL.md Registry<br/>(Pure-Rust Docs, Atomic Edits, Web Search, Processes)"]
        STORE["SQLite Store<br/>(FTS5 + Vector RAG, Sessions, Timeline, Cron Scheduler)"]
        HITL["Non-Deadlocking HitlGate & DiffPreview"]
    end

    subgraph Backends["Local & Cloud Backends"]
        LOCAL["Local LLM Providers<br/>(Magnitude, LM Studio, Ollama)"]
        CLOUD["Cloud LLM Providers<br/>(OpenRouter, Google Gemini)"]
        VOICE["CPU Neural Voice Worker :8178<br/>(faster-whisper + Kokoro-82M, 0 MB VRAM)"]
        COLAB["Optional Colab GPU Bridge :1235<br/>(google-colab-cli)"]
    end

    PWA <-->|"UTF-8 SSE / REST / Tailscale HTTPS"| Daemon
    CLI <-->|"Direct / Sidecar"| Core
    Daemon <--> Core
    ENG --> TOOLS
    ENG --> STORE
    ENG --> HITL
    ENG --> LOCAL
    ENG --> CLOUD
    V2 --> VOICE
    LOCAL -.-> COLAB
```

```text
crates/
├── local-agent-core/     # Config (TOML), KV-cache context budgeting & disk-offload masking,
│                         # ContextCompactor, ScratchpadManager, 28 unified workspace/doc/vision/
│                         # process/web/skill/artifact/schedule tools, CapabilityRouter,
│                         # SkillRegistry (SKILL.md + GitHub tarball importer), Vision image prep,
│                         # Artifacts store, Cron Scheduler, Voice client (STT/TTS),
│                         # 5 multimodal UTF-8 streaming providers, SQLite FTS5 + vector RAG,
│                         # SessionStore (history, timeline_json, scratchpad, uploads, overrides),
│                         # non-deadlocking HitlGate, and Planner/Executor/Critic engine
├── local-agent-cli/      # Terminal REPL, slash commands, setup wizard, ANSI diff & metrics UI
└── local-agent-daemon/   # Dual-mode axum HTTP/JSON + strict UTF-8 SSE server:
                          #   local-agent-service: windowless Windows background server + voice supervisor
                          #   --serve:             persistent localhost + Tailscale host serving web/dist
                          #   (default):           127.0.0.1:0 ephemeral sidecar + stdout JSON handshake
                          #   Includes v2_routes (streaming uploads, artifacts, schedules, voice),
                          #   PresenceRegistry, LocalGpuLock, reconnectable SSE, CSRF guard
prompts/
├── system_light.txt      # Minimal general-purpose Light Assistant prompt
└── system_deep.txt       # Thorough general-purpose Deep Assistant prompt
skills/                   # 5 built-in starter SKILL.md playbooks (auto-seeded into <data_dir>/skills/)
scripts/
├── voice-server/         # Native Windows/macOS CPU voice worker (faster-whisper + Kokoro-82M)
├── macos/                # macOS foreground Terminal build/run scripts
└── *.{ps1,cmd}           # Windows 11 service, start/stop/status & firewall scripts
web/                      # Responsive desktop & mobile Web GUI + installable PWA
                          # (React 19 + Vite 8 + TypeScript 7 + Tailwind CSS v4 + KaTeX + Mermaid + QR)
```

### Supported AI Providers (5 — All Multimodal Vision-Ready)
1. **Magnitude** *(Local — uses `LocalGpuLock`)*: `/inference/v1`, supports bare IP normalization (`100.64.0.10` → `http://100.64.0.10:10100/inference/v1`)
2. **OpenAI-Compatible / LM Studio** *(Local — uses `LocalGpuLock`)*: `http://127.0.0.1:1234/v1`
3. **Local Ollama** *(Local — uses `LocalGpuLock`)*: NDJSON `/api/chat` + optional local embeddings
4. **OpenRouter** *(Cloud — runs concurrently)*: OpenRouter attribution headers + API key support
5. **Google Gemini** *(Cloud — runs concurrently)*: `streamGenerateContent?alt=sse` + function declarations + inline Vision + optional Google Search Grounding

---

## Prerequisites

- **Git**
- **Rust `1.85+`** (`edition = "2024"`, tested on `1.100.1`): [rustup.rs](https://rustup.rs)
- **Windows C++ Build Tools *(Windows only)*:** [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/) with **Desktop development with C++**
- **Node.js `20+` LTS & `npm`** (tested on Node `26.x` LTS)
- **Python `3.10–3.12` *(optional, for local CPU Neural Voice)*:** Native Windows or macOS Python — see [`VOICE_SETUP.md`](VOICE_SETUP.md)
- **At least one AI provider:** local **Magnitude**, **LM Studio**, or **Ollama**, or an API key for **OpenRouter** or **Google Gemini**
- **Tailscale *(optional)*:** for remote desktop/phone access and HTTPS mobile microphone support (`tailscale.com`)

---

## Quick Start (Clone & First-Time Setup)

```bash
git clone https://github.com/Nikunj-Gupta-1/Local-Agent-Rs.git
cd Local-Agent-Rs
```

1. Follow the **Windows 11**, **macOS**, or **Linux** build & launch steps below.
2. *(Optional — Local Voice)* Run `powershell -ExecutionPolicy Bypass -File .\scripts\voice-server\setup-voice.ps1` once on Windows (or follow [`VOICE_SETUP.md`](VOICE_SETUP.md) on macOS) to install native CPU `faster-whisper` + `Kokoro-82M`.
3. Open `http://127.0.0.1:7860` on the host machine (localhost is auto-authenticated by default).
4. Click **Settings** (gear icon) to configure your AI provider(s), Web Search backend (`DuckDuckGo`, `SearXNG`, or `Gemini Grounding`), Voice settings (`Kokoro` voice/speed & Hands-Free silence timeout), and Local Lock policy.
5. Pick **Light** or **Deep** mode, attach any files/images with the paperclip or drag-and-drop, open **Schedules** for recurring automations, or tap **Voice** for hands-free neural voice chat.

---

## Windows 11 Host Deployment (Persistent Remote Workspace)

### Build
```powershell
# 1. Build responsive Web GUI / PWA
cd web
npm.cmd ci
npm.cmd run build
cd ..

# 2. Build optimized Rust CLI, Daemon, and Windowless Service
cargo build --release --workspace
```

### Manage & Launch on Windows 11
All scripts include `.cmd` wrappers so they work cleanly under default PowerShell execution policies:

```powershell
# Register & start persistent windowless background service (auto-starts at Windows login)
.\scripts\install-service.cmd

# Open the Web GUI right on the Windows 11 host in an app window
.\scripts\open-gui.cmd

# Check live status, Local / Tailscale / MagicDNS / HTTPS URLs, Voice status, and access token
.\scripts\status-workspace.cmd

# Start or stop manually (automatically supervises the local CPU voice worker if installed)
.\scripts\start-workspace.cmd
.\scripts\stop-workspace.cmd

# Remove automatic Windows logon startup task
.\scripts\uninstall-service.cmd
```

### Tailscale Access, HTTPS Voice & Shared-LAN Isolation
1. **Remote Access & Phone Voice (Recommended):** Enable Tailscale's built-in tailnet-only HTTPS proxy once:
   ```powershell
   tailscale serve --bg 7860
   ```
   Then open **`https://<your-host>.<your-tailnet>.ts.net`** on your phone or laptop (required by iOS Safari & Android Chrome for microphone access; session cookies automatically set `Secure` over HTTPS). Plain `http://127.0.0.1:7860` and `http://<tailscale-ip>:7860` keep working untouched.
2. **QR Pairing:** Click **Tailscale QR** in the top bar on the host to scan from your phone — or enter the access token shown by `.\scripts\status-workspace.cmd`.
3. **Keep services hidden from shared/campus LAN while reachable over Tailscale:**
   - Set your Wi-Fi / Ethernet Windows network profile to **`Public`** and keep the **`Tailscale`** interface set to **`Private`**.
   - Run the firewall helper once in an Administrator PowerShell:
     ```powershell
     powershell -ExecutionPolicy Bypass -File .\scripts\setup-firewall.ps1
     ```
4. **iPhone / iPad PWA:** Open your Tailscale HTTPS URL in Safari → tap **Share** → **Add to Home Screen**.

---

## macOS On-Demand Usage (Foreground Terminal App)

On macOS, `Local-Agent-Rs` runs strictly in the **foreground inside Terminal** — no background `launchd` service — so pressing `Ctrl+C` or closing the Terminal window stops it cleanly:

```bash
# Build (required on first setup AND after `git pull` to pick up new Rust & Web UI changes)
./scripts/macos/build.sh
./scripts/macos/run.sh
```

Or double-click `scripts/macos/Local-Agent.command` in Finder after building.

---

## Linux Quick Start

```bash
cd web && npm ci && npm run build
cd ..
cargo build --release --workspace
./target/release/local-agent-daemon --serve --web-dir web/dist
```

---

## Configuration, Data Paths & Environment Variables

`config.toml`, SQLite databases (`memory.db`, `sessions.db`), global skills (`skills/`), per-session uploads (`uploads/`), artifacts (`artifacts/`), scratchpads (`scratchpads/`), offloaded observations (`observations/`), optional local voice venv/models (`voice-venv/`, `voice-models/`), and logs are stored cleanly in:

- **Windows:** `%LOCALAPPDATA%\LocalAgent\`
- **macOS:** `~/Library/Application Support/LocalAgent/`
- **Linux:** `~/.local/share/local-agent/`

### Environment Variables

| Variable | Purpose |
|---|---|
| `OPENROUTER_API_KEY` | Fallback API key for OpenRouter |
| `GEMINI_API_KEY` | Fallback API key for Google Gemini (also reused by Gemini Web Search Grounding & optional Gemini STT) |
| `OPENAI_API_KEY` | Fallback API key for OpenAI-Compatible endpoints |
| `MAGNITUDE_API_KEY` | Optional Bearer key for Magnitude servers |
| `LOCAL_AGENT_CONFIG` | Custom path to `config.toml` |
| `LOCAL_AGENT_TOKEN` | Explicit remote access token for `--serve` mode |
| `LOCAL_AGENT_WEB_DIR` | Custom path to built `web/dist` static assets |
| `LOCAL_AGENT_VOICE_PORT` | Optional override for local voice worker port (default `8178`) |
| `LOCAL_AGENT_WHISPER_MODEL` | Optional faster-whisper model name (default `base`) |

---

## Rust CLI & Verification

### CLI Flags & Slash Commands
- Flags: `--assistant <light|deep>`, `--provider <name>`, `--model <id>`, `--mode <low|normal|high>`, `--safety <safe|auto|strict>`, `--workspace <dir>`, `--no-thinking`, `--no-critic`
- REPL slash commands: `/light`, `/deep`, `/assistant <light|deep>`, `/critic <on|off>`, `/web <on|off|ddg|searxng|gemini>`, `/skills [list|enable|disable|import <url_or_dir>]`, `/skill <name> [request]`, `/mode`, `/safety`, `/thinking`, `/provider`, `/model`, `/sessions [load|del]`, `/memory [list|search|clear]`, `/new`, `/exit`

### Lint & Test Commands
```bash
# Strict lint & offline workspace test suite (68 tests)
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# Live GitHub skill pack import verification (anthropics/skills + obra/superpowers)
cargo test -p local-agent-core --test live_github_skills -- --ignored --nocapture

# Optional live Magnitude E2E check
MAGNITUDE_TEST_URL=127.0.0.1 cargo test -p local-agent-core --test live_magnitude -- --ignored --nocapture

# Check provider connectivity & interactive terminal REPL
cargo run -p local-agent-cli -- --provider magnitude --url 127.0.0.1 test-provider
cargo run -p local-agent-cli
```

---

## More Docs & License
- [`VOICE_SETUP.md`](VOICE_SETUP.md) — Native CPU Local Neural Voice (`faster-whisper` + `Kokoro-82M`) & Tailscale HTTPS mobile voice guide
- [`SEARXNG_SETUP.md`](SEARXNG_SETUP.md) — Self-hosted local SearXNG setup & management guide (WSL2 Ubuntu, zero Docker)
- [`tools/colab-bridge/README.md`](tools/colab-bridge/README.md) — Optional Google Colab GPU bridge (`G4` / `A100` / `L4` / `T4`) via official `google-colab-cli`
- [`PROGRESS.md`](PROGRESS.md) — Stage-by-stage build, audit & verification log
- [`docs/IMPLEMENTATION_PLAN.md`](docs/IMPLEMENTATION_PLAN.md) — Architecture blueprint & design rationale
- Licensed under [MIT](LICENSE)

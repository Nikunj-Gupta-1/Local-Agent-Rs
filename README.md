# Local-Agent-Rs (v1.6)

> A **high-performance Rust + React/TypeScript general-purpose AI assistant & Tailscale remote workspace** — evolving from an AI-assisted port of Python [`local-agent`](https://github.com/Nikunj-Gupta-1/local-agent) into a single-binary, KV-cache-friendly, multi-device personal assistant with **Light & Deep Assistant modes**, a **Deep Mode Capability Router** (dynamic skill + tool-group selection with optional Helper Model), **33 guarded workspace/document/process/web/skill tools**, **rolling working memory**, **efficient two-stage web search**, **local `SKILL.md` skills + `run_skill_script`**, and **per-session multi-device isolation**.

`Local-Agent-Rs` turns a Windows 11 PC (or macOS/Linux host) running local models (**Magnitude**, **LM Studio**, **Ollama**) and/or cloud models (**Google Gemini**, **OpenRouter**) into an authenticated multi-agent assistant for **long-form writing, web research, document analysis, planning, automation, and coding** — accessible from your laptop, iPhone, or browser over **Tailscale**, as well as in the terminal via CLI.

---

## What's New in v1.6

1. **Deep Mode Capability Router (`agents/router.rs`) & Helper Model**
   - Automatically inspects your request, prior conversation history, rolling summary, and active pins before planning and after subtask compaction — dynamically toggling relevant skills and optional tool groups (`documents`, `processes`, `api_and_diff`, `clipboard`, `web`) with full UI sync (`Router`, `Pinned ON`, `Pinned OFF`).
   - Supports an optional lightweight **Helper Model** (e.g., a fast 1.7B local model alongside a large 35B main model) for Capability Routing and post-subtask compaction, cutting Deep Mode turn latency dramatically without compromising main reasoning quality.
   - Light Mode stays fast and predictable: Router is bypassed and only built-in starter skills are enabled by default unless you explicitly toggle others.
2. **Expanded Toolbelt (33 Guarded Tools)**
   - **Precision File & Editing:** `read_file` with optional `line_numbers: true` + `start_line`/`end_line`, `get_line_numbers`, `edit_file` (exact search-and-replace with uniqueness check & HITL diff preview), `edit_file_lines`, `write_file` (with automatic newline-boundary protection on `append=true`), `move_file`, `copy_file`, `delete_file`, `make_dir`, `glob_files`, `stat_file`.
   - **Native Documents, Network & Diff:** Pure-Rust `read_document` (`.pdf`, `.docx`, `.xlsx`, `.csv`, `.tsv`), `download_file`, `http_request` (with metadata-host blocking), `diff_files`, and OS-native `clipboard_read` / `clipboard_write` (PowerShell UTF-8 on Windows, `pbpaste`/`pbcopy` on macOS).
   - **Multi-Shell & Background Processes:** `run_command` with optional `shell` selector (`powershell`, `cmd`, `wsl` on Windows; `zsh`/`bash`/`sh` on macOS/Linux) plus `start_process`, `read_process_output`, and `stop_process` with session-scoped auto-cleanup.
   - **Self-Inspection & Skill Execution:** `read_scratchpad`, `read_history`, and HITL-gated `run_skill_script` (executes `.py`, `.js`, `.ts`, `.ps1`, `.cmd`, `.sh` strictly confined inside `<skill_dir>/scripts/`).
   - **Built-in `windows-terminal` Skill + 5 Curated Skill Packs:** Ships with 5 built-in starter skills (`windows-terminal`, `long-form-writer`, `deep-researcher`, `document-analyst`, `skill-creator`) and one-click curated pack imports (`anthropics/skills`, `obra/superpowers`, `AshExplained/roblox-skills`, `gamedev-skills/awesome-gamedev-agent-skills`, `addyosmani/agent-skills`).
3. **Full Session Replay, Steering, `ask_user` & Hardened Multi-Turn Critic (`v1.6.1`–`v1.6.2`)**
   - **Rich Session Timeline Replay (`timeline_json`):** Switching sessions or refreshing restores full chronological thinking blocks, tool calls, diffs, Critic verdicts, and answers — not just the last message.
   - **Mid-Loop Steering & Smart `"Continue"`:** Redirecting mid-run injects your feedback immediately into the active tool loop and Critic evaluation. Typing `"continue"` on a paused Deep Mode session pauses with an `ask_user` confirmation showing its understanding and remaining subtasks so you can approve or tweak before resuming.
   - **Accurate Critic Context & Endurance:** Critic sees full multi-turn conversation history, user steers, `ask_user` answers, and up to 12k chars of the assistant's actual deliverable without false rejections. Verified across 32 interactive scenarios (`LFM3-1.7B` & `Gemma4-E4B`) plus a ~3-hour `Qwen4-35B-A3B` endurance audit (60–73 min continuous Deep Mode runs at ~25 MB daemon RSS).

---

## Core Architecture Highlights (v1.5 → v1.6)

1. **Two General-Purpose Assistant Modes (Replacing Auto-Classification & Coding Lock-In)**
   - **Light Assistant Mode:** Minimal general-purpose tool-aware system prompt (`prompts/system_light.txt`), direct AI access + workspace/web/skill tools, and an **optional Critic toggle** (OFF by default; when toggled ON, retries until Critic is satisfied or you click Stop).
   - **Deep Assistant Mode:** Full general-purpose planning DAG (`PlannerAgent`), **Critic auto-enabled**, and a **pure unbounded `Executor ↔ Critic` retry loop** (no artificial retry cap; retries with Critic feedback until satisfied or manually stopped; only replans if Critic explicitly sets `needs_replan: true` or you redirect).
2. **Context Engineering Overhaul (KV-Cache Friendly + Rolling Working Memory)**
   - **100% Static Prefix:** `System` prompt + workspace roots + static enabled skills catalog never mutate mid-session, keeping local GPU KV-cache hit rates high.
   - **Tail `<working_memory>` Injection:** Compact structured memory (`Pinned Facts`, `Rolling Summary`, replaceable `Continuity Ledger`, `Plan Progress`, `Files`, `Discoveries`, `Evidence`) injected right before the active turn/subtask.
   - **Hybrid Sliding Window + Post-Turn/Subtask Compaction (`ContextCompactor`):** Automatically updates the rolling summary, continuity ledger, and append-only pinned facts after every Deep subtask and substantial/tool-using Light turn, persisted per session in `sessions.db` and `<data_dir>/scratchpads/<session_id>.md`.
   - **Reversible Observation Masking:** Large stale tool outputs offload to `<data_dir>/observations/<session_id>/obs_*.txt` with an `artifact_path` pointer readable on demand via `read_file_lines`.
   - **Long-Form Writing Reliability:** Upgraded output budgets (`Low 4k / Normal 8k / High 16k` + Settings override), true `finish_reason` detection (`length`/`MAX_TOKENS`), automatic continuation on length truncation (up to 3×), and `words_written` / `total_file_words` / `word_count` telemetry so 3,000+ word chapters never silently truncate or turn into stubs.
3. **Efficient Two-Stage Internet Search (Zero Extra Accounts)**
   - **Stage 1 (`web_search`):** Fast, token-light pre-indexed snippets across 3 backends:
     - **DuckDuckGo** (100% free default with Lite fallback)
     - **SearXNG / RustXNG** (self-hosted local metasearch URL)
     - **Gemini Google Search Grounding** (reuses your existing saved Google Gemini API key)
   - **Stage 2 (`fetch_url(url, focus_query?)`):** Pure-Rust local HTML-to-Markdown (`scraper` + `htmd`), query-focused paragraph filtering, disk offloading for large pages, and **DNS-pinned, redirect-hop-safe SSRF protection** blocking loopback/private/link-local/NAT64/rebinding attacks.
4. **Local Agent Skills (`agentskills.io` `SKILL.md` Standard + Multi-Skill GitHub Importer)**
   - Discovers global (`<data_dir>/skills/`) and project-local (`<workspace>/.skills/`) skills with **3-stage progressive disclosure**: capped 1-line startup catalog → on-demand `load_skill` / `search_skills` / `/skill <name>` → `references/` & HITL-gated `scripts/`.
   - Ships with 4 built-in starter skills (`long-form-writer`, `deep-researcher`, `document-analyst`, `skill-creator`) and a pure-Rust GitHub tarball importer (`flate2` + `tar`) supporting single skills and large multi-skill packs (live-verified on `anthropics/skills` and `obra/superpowers`).
5. **Multi-Device Presence, Per-Session Isolation & Local GPU Lock**
   - **Per-Session Isolation:** Every chat session keeps its own workspace root, provider/model, assistant mode, Critic/Web toggles, history, scratchpad, HITL gate, and active run — so switching folders or models on one device never disrupts another device.
   - **Cloud Concurrency + Local GPU Protection:** Cloud providers (**Gemini**, **OpenRouter**) run concurrently across sessions. Local providers (**Ollama**, **LM Studio**, **Magnitude**) share one `LocalGpuLock` (`ActiveRunWithGrace` 120s default or optional `StrictTabLock`), returning a friendly **HTTP `409 Conflict`** modal with one-click **[Switch this chat to Google Gemini (Cloud)]**, **[Switch to OpenRouter]**, **[Wait / Retry]**, or **[Force Release Lock]**.
   - **Reconnectable Streams & Presence Panel:** Refreshing a tab or unlocking your phone automatically reattaches to running sessions (`GET /v1/sessions/{id}/events`) without losing tokens or HITL approval cards. The **Active Devices & Local Model Lock** panel shows every connected device/session with per-session **Stop**, **Release Lock**, and **Force Stop Local Agent**.

---

## Why v1.5 Is Designed This Way (Design Rationale)

| Design Choice | Reasoning / Problem Solved |
|---|---|
| **2 General-Purpose Modes (`Light` / `Deep`) instead of coding-focused auto-routing** | Local models rarely match frontier cloud models on massive multi-repo software engineering, and brittle intent classifiers often misrouted creative writing or research prompts. Explicit `Light` (fast direct + optional Critic) and `Deep` (full planning + always-on Critic) modes put you in control for *any* task — writing, research, analysis, planning, or code. |
| **Unbounded `Executor ↔ Critic` retries in Deep Mode (no `.min(2)` cap, no auto-replan)** | In v1.0, hard-capped 2 retries and automatic replanning gave up prematurely when a local model wrote a placeholder or fell short of a 3,000-word target. In v1.5, Deep Mode keeps iterating with exact Critic feedback (e.g., actual `word_count` from `stat_file`) until the deliverable is genuinely complete or you manually click Stop. |
| **Static System Prefix + Tail `<working_memory>` + Rolling Summary + Continuity Ledger** | Mutating the top system prompt on every turn invalidates local GPU KV-cache (forcing slow full prefill). Keeping the prefix 100% static while injecting compact `Pinned Facts`, `Rolling Summary`, and a replaceable `Continuity Ledger` at the tail preserves KV-cache speed *and* prevents multi-chapter/long-session amnesia without re-sending entire prior chapters. |
| **Reversible Disk-Offload Observation Masking** | Permanently truncating old tool outputs caused models to re-read files repeatedly or forget exact facts. Offloading bulky observations to `<data_dir>/observations/<session_id>/` keeps active context lean while letting the agent recover exact lines via `read_file_lines` whenever needed. |
| **Two-Stage Web Search (DDG / SearXNG / Gemini Grounding + Pure-Rust `fetch_url`)** | Frontier agents avoid raw full-page scraping because raw HTML floods small context windows with boilerplate. Fetching compact search snippets first and locally converting only chosen URLs into query-filtered Markdown achieves comparable token efficiency with **zero extra third-party API accounts** (no Tavily/Brave/Jina required). |
| **3-Stage Progressive Disclosure for `SKILL.md`** | Importing 20–35 community skills from GitHub (`anthropics/skills`, `obra/superpowers`) would blow past a local model's context window if loaded eagerly. Putting only capped 1-line descriptions in the static catalog (and auto-disabling extras beyond 5 on bulk import) keeps startup overhead under ~600 tokens while full playbooks load on demand. |
| **Per-Session Workspace/Model Isolation + `LocalGpuLock` with 120s Grace Window** | Multiple family devices sharing one host previously stomped on each other's folder, model, and running stream, or OOM'd local VRAM by launching two local runs at once. Per-session overrides isolate every tab/device, while `ActiveRunWithGrace` lets a user finish a multi-turn local conversation comfortably without permanently stranding the GPU if they walk away. |

---

## Architecture

```text
crates/
├── local-agent-core/     # Config (TOML), KV-cache context budgeting & disk-offload masking,
│                         # ContextCompactor (rolling summary + continuity ledger + pinned facts),
│                         # ScratchpadManager, 33 workspace/document/process/web/skill tools,
│                         # CapabilityRouter (Deep Mode skill & tool-group router + Helper Model),
│                         # SkillRegistry (SKILL.md + curated packs + pure-Rust GitHub tarball importer),
│                         # 5 strict-UTF-8 streaming providers, SQLite FTS5 + vector RAG memory,
│                         # SessionStore (F3 + per-session history, timeline_json, scratchpad & overrides),
│                         # non-deadlocking HitlGate, and per-session Planner/Executor/Critic engine
├── local-agent-cli/      # Terminal REPL, slash commands (/light, /deep, /critic, /web, /skills,
│                         # /skill, /sessions, /memory), setup wizard, ANSI diff & metrics UI
└── local-agent-daemon/   # Dual-mode axum HTTP/JSON + strict UTF-8 SSE server:
                          #   local-agent-service: windowless Windows background server
                          #   --serve:             persistent localhost + Tailscale host serving web/dist
                          #   (default):           127.0.0.1:0 ephemeral sidecar + stdout JSON handshake
                          #   Includes PresenceRegistry, LocalGpuLock, reconnectable SSE, CSRF guard
prompts/
├── system_light.txt      # Minimal general-purpose Light Assistant prompt
└── system_deep.txt       # Thorough general-purpose Deep Assistant prompt
skills/                   # 5 built-in starter SKILL.md playbooks (auto-seeded into <data_dir>/skills/)
web/                      # Responsive desktop & mobile Web GUI + installable PWA
                          # (React 19 + Vite 8 + TypeScript 7 + Tailwind CSS v4 + KaTeX + QR)
scripts/                  # Windows 11 service/firewall scripts (.ps1/.cmd) & macOS foreground scripts
```

### Supported AI Providers (5)
1. **Magnitude** *(Local — uses `LocalGpuLock`)*: `/inference/v1`, supports bare IP normalization (`100.64.0.10` → `http://100.64.0.10:10100/inference/v1`)
2. **OpenAI-Compatible / LM Studio** *(Local — uses `LocalGpuLock`)*: `http://127.0.0.1:1234/v1`
3. **Local Ollama** *(Local — uses `LocalGpuLock`)*: NDJSON `/api/chat` + optional local embeddings
4. **OpenRouter** *(Cloud — runs concurrently)*: OpenRouter attribution headers + API key support
5. **Google Gemini** *(Cloud — runs concurrently)*: `streamGenerateContent?alt=sse` + function declarations + optional Google Search Grounding

### Core Capabilities (`F1`–`F6` + v1.5)
- **Zero UTF-8 Mojibake:** Incremental byte-level UTF-8 decoding (`Utf8LineBuffer`), explicit `text/event-stream; charset=utf-8` SSE framing, and strict `TextDecoder("utf-8")` parsing in the frontend.
- **Responsive Desktop & Mobile Design:** 3-pane desktop layout (Sessions/Files sidebar + Chat Canvas + Live Inspector showing Pinned Facts, Rolling Summary, Continuity Ledger, DAG & Evidence) adapting to `100dvh` mobile screens with QR pairing and PWA support.
- **F1 (`search_in_files`):** Bounded ripgrep-style regex/literal content search across workspaces.
- **F2 (`write_file`):** Workspace-guarded file creation & append mode with word-count telemetry (`words_written`, `total_file_words`) and HITL diff approval.
- **F3 (`SessionStore`):** SQLite multi-session persistence storing full conversation history, per-session working memory (`scratchpad_json`), and per-session settings (`overrides_json`).
- **F4 (`DiffPreview`):** Visual before/after diff previews attached to `edit_file_lines` and `write_file` HITL approval cards.
- **F5 (`UsageMetrics`):** Live `tok/s`, TTFT (`ttft_ms`), and context utilization telemetry bar.
- **F6 (`list_workspace_tree` & Per-Session Folder Switcher):** Expandable workspace file tree, XSS-safe syntax-highlighted Quick Preview, `@Mention`, and remote host folder browser (`GET /v1/workspace/browse`).

---

## Prerequisites

- **Git**
- **Rust `1.85+`** (`edition = "2024"`, tested on `1.100.1`): [rustup.rs](https://rustup.rs)
- **Windows C++ Build Tools *(Windows only)*:** [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/) with **Desktop development with C++**
- **Node.js `20+` LTS & `npm`** (tested on Node `26.x` LTS)
- **At least one AI provider:** local **Magnitude**, **LM Studio**, or **Ollama**, or an API key for **OpenRouter** or **Google Gemini**
- **Tailscale *(optional)*:** for remote desktop/phone access across devices (`tailscale.com`)

---

## Quick Start (Clone & First-Time Setup)

```bash
git clone https://github.com/Nikunj-Gupta-1/Local-Agent-Rs.git
cd Local-Agent-Rs
```

1. Follow the **Windows 11**, **macOS**, or **Linux** build & launch steps below.
2. Open `http://127.0.0.1:7860` on the host machine (localhost is auto-authenticated by default).
3. Click **Settings** (gear icon) to configure your AI provider(s), choose your Web Search backend (`DuckDuckGo`, `SearXNG`, or `Gemini Grounding`), and tune Local Lock policy if needed.
4. Pick **Light** or **Deep** mode in the toolbar, open **Skills** to enable or import `SKILL.md` packs from GitHub, pick your session folder, and start working.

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

# Check live status, Local / Tailscale / MagicDNS URLs, and access token
.\scripts\status-workspace.cmd

# Start or stop manually
.\scripts\start-workspace.cmd
.\scripts\stop-workspace.cmd

# Remove automatic Windows logon startup task
.\scripts\uninstall-service.cmd
```

### Tailscale Access & Shared-LAN Isolation
1. Click **Tailscale QR** in the top bar on the host to scan the pairing QR code from your phone — or open `http://<tailscale-ip>:7860` and enter the access token shown by `.\scripts\status-workspace.cmd`.
2. **Keep services hidden from shared/campus LAN while reachable over Tailscale (recommended):**
   - Set your Wi-Fi / Ethernet Windows network profile to **`Public`** and keep the **`Tailscale`** interface set to **`Private`**.
   - Run the firewall helper once in an Administrator PowerShell:
     ```powershell
     powershell -ExecutionPolicy Bypass -File .\scripts\setup-firewall.ps1
     ```
     This allows inbound TCP `7860` strictly on the `Private` profile from the Tailscale CGNAT subnet (`100.64.0.0/10`) and `127.0.0.1`.
   - Or use Tailscale Serve HTTPS directly: `tailscale serve --bg 7860` (session cookies automatically set `Secure` over HTTPS).
3. **iPhone / iPad PWA:** Open your Tailscale URL in Safari → tap **Share** → **Add to Home Screen**.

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

`config.toml`, SQLite databases (`memory.db`, `sessions.db`), global skills (`skills/`), per-session scratchpads (`scratchpads/`), offloaded observations (`observations/`), and logs are created automatically on first run:

- **Windows:** `%LOCALAPPDATA%\LocalAgent\`
- **macOS:** `~/Library/Application Support/LocalAgent/`
- **Linux:** `~/.local/share/local-agent/`

### Environment Variables

| Variable | Purpose |
|---|---|
| `OPENROUTER_API_KEY` | Fallback API key for OpenRouter |
| `GEMINI_API_KEY` | Fallback API key for Google Gemini (also reused by Gemini Web Search Grounding) |
| `OPENAI_API_KEY` | Fallback API key for OpenAI-Compatible endpoints |
| `MAGNITUDE_API_KEY` | Optional Bearer key for Magnitude servers |
| `LOCAL_AGENT_CONFIG` | Custom path to `config.toml` |
| `LOCAL_AGENT_TOKEN` | Explicit remote access token for `--serve` mode |
| `LOCAL_AGENT_WEB_DIR` | Custom path to built `web/dist` static assets |

---

## Rust CLI & Verification

### CLI Flags & Slash Commands
- Flags: `--assistant <light|deep>`, `--provider <name>`, `--model <id>`, `--mode <low|normal|high>`, `--safety <safe|auto|strict>`, `--workspace <dir>`, `--no-thinking`, `--no-critic`
- REPL slash commands: `/light`, `/deep`, `/assistant <light|deep>`, `/critic <on|off>`, `/web <on|off|ddg|searxng|gemini>`, `/skills [list|enable|disable|import <url_or_dir>]`, `/skill <name> [request]`, `/mode`, `/safety`, `/thinking`, `/provider`, `/model`, `/sessions [load|del]`, `/memory [list|search|clear]`, `/new`, `/exit`

### Lint & Test Commands
```bash
# Strict lint & offline workspace test suite (64 tests)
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
- [`SEARXNG_SETUP.md`](SEARXNG_SETUP.md) — Self-hosted local SearXNG setup & management guide (WSL2 Ubuntu, zero Docker)
- [`tools/colab-bridge/README.md`](tools/colab-bridge/README.md) — Optional Google Colab GPU bridge (`G4` / `A100` / `L4` / `T4`) via official `google-colab-cli`
- [`PROGRESS.md`](PROGRESS.md) — Stage-by-stage build, audit & verification log
- [`docs/IMPLEMENTATION_PLAN.md`](docs/IMPLEMENTATION_PLAN.md) — Architecture blueprint & design rationale
- Licensed under [MIT](LICENSE)

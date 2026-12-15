# Local-Agent-Rs

> An **AI-assisted Rust + React/TypeScript port** of my Python [`local-agent`](https://github.com/Nikunj-Gupta-1/local-agent) project — built for single-binary performance, strict UTF-8 streaming (eliminating mojibake), non-deadlocking human-in-the-loop approvals, and an always-available Tailscale remote AI workspace.

`Local-Agent-Rs` turns a Windows 11 PC running local models (**Magnitude**, **LM Studio**, **Ollama**) into an authenticated multi-agent AI coding & workspace host accessible from your laptop, iPhone, or browser over **Tailscale**, while also running on-demand in the foreground on macOS and in the terminal via CLI.

---

## Architecture

```text
crates/
├── local-agent-core/     # Config (TOML), context budgeting, intent classifier, scratchpad,
│                         # 13 workspace-guarded tools (F1 search_in_files, F2 write_file,
│                         # F4 DiffPreview, F6 tree), 5 strict-UTF-8 streaming providers,
│                         # SQLite FTS5 + vector RAG memory, SessionStore (F3),
│                         # non-deadlocking HitlGate, and Planner/Executor/Critic engine
├── local-agent-cli/      # Terminal REPL, slash commands, setup wizard, ANSI diff & metrics UI
└── local-agent-daemon/   # Dual-mode axum HTTP/JSON + strict UTF-8 SSE server:
                          #   local-agent-service: windowless Windows background server
                          #   --serve:             persistent localhost + Tailscale host serving web/dist
                          #   (default):           127.0.0.1:0 ephemeral sidecar + stdout JSON handshake
web/                      # Responsive desktop & mobile Web GUI + installable PWA
                          # (React 19 + Vite 8 + TypeScript 7 + Tailwind CSS v4 + KaTeX + QR)
scripts/                  # Windows 11 service/firewall scripts (.ps1/.cmd) & macOS foreground scripts (macos/*.sh)
```

### Supported AI Providers (5)
1. **Magnitude** (`/inference/v1`, supports bare IP normalization such as `100.64.0.10` -> `http://100.64.0.10:10100/inference/v1`)
2. **OpenAI-Compatible / LM Studio** (`http://127.0.0.1:1234/v1`)
3. **Local Ollama** (NDJSON `/api/chat` + optional local embeddings)
4. **OpenRouter** (OpenRouter attribution headers + API key support)
5. **Google Gemini** (`streamGenerateContent?alt=sse` + function declarations)

### Key Highlights (`F1`–`F6`)
- **Zero UTF-8 Mojibake:** Incremental byte-level UTF-8 decoding (`Utf8LineBuffer`), explicit `text/event-stream; charset=utf-8` SSE framing, and strict `TextDecoder("utf-8")` parsing in the frontend eliminate `â€”`/`â€™` corruption across TCP chunk boundaries.
- **Responsive Desktop & Mobile Design:** 3-pane desktop layout (Sessions/Files sidebar + Chat Canvas + Live Inspector) adapting cleanly to `100dvh` mobile phone screens with slide-over drawers, touch-friendly approvals, QR code pairing, and "Add to Home Screen" PWA support.
- **F1 (`search_in_files`):** Bounded ripgrep-style regex/literal content search across workspaces.
- **F2 (`write_file`):** Workspace-guarded file creation with atomic parent setup and HITL diff approval.
- **F3 (`SessionStore`):** SQLite multi-session persistence with CRUD and auto-titling synced across devices.
- **F4 (`DiffPreview`):** Visual before/after diff previews attached to `edit_file_lines` and `write_file` HITL approval cards.
- **F5 (`UsageMetrics`):** Live `tok/s`, TTFT (`ttft_ms`), and context utilization telemetry bar.
- **F6 (`list_workspace_tree` & Remote Folder Switcher):** Expandable workspace file tree, syntax-highlighted Quick Preview, `@Mention`, and remote host folder browser (`GET /v1/workspace/browse`).

---

## Prerequisites

Before building or running `Local-Agent-Rs`, install:

- **Git**
- **Rust `1.85+`** (required for `edition = "2024"`, tested on `1.100.1`):
  - Windows / Linux: [rustup.rs](https://rustup.rs) (`rustup update stable`)
  - macOS: `brew install rust` (or `rustup`)
- **Windows C++ Build Tools *(Windows only)*:** [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/) with the **Desktop development with C++** workload (required on Windows to compile bundled SQLite and native Rust crates)
- **Node.js `20+` LTS & `npm`** (tested on Node `26.x` LTS — required to build the Web GUI in `web/`)
- **At least one AI provider:** local **Magnitude**, **LM Studio**, or **Ollama**, or an API key for **OpenRouter** or **Google Gemini**
- **Tailscale *(optional)*:** only required if you want remote desktop/phone access across devices (`tailscale.com`)

---

## Quick Start (Clone & First-Time Setup)

```bash
git clone https://github.com/Nikunj-Gupta-1/Local-Agent-Rs.git
cd Local-Agent-Rs
```

1. Follow the **Windows 11**, **macOS**, or **Linux** build & launch steps below.
2. Open `http://127.0.0.1:7860` on the host machine (localhost is auto-authenticated by default).
3. Click **Settings** (gear icon), choose a provider, enter your server URL or API key, and click **Test & Fetch Models**.
4. Pick your project folder from the sidebar (**Switch Workspace Folder**), then start chatting or inspect files.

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
     This allows inbound TCP `7860` strictly on the `Private` profile from the Tailscale CGNAT subnet (`100.64.0.0/10`) and `127.0.0.1` (mirror the same `Private`-only rule for `:10100`, `:1234`, or `:11434` if you access host model servers over Tailscale).
   - Or use Tailscale Serve HTTPS directly: `tailscale serve --bg 7860`.
3. **iPhone / iPad PWA:** Open your Tailscale URL in Safari → tap **Share** → **Add to Home Screen**.

---

## macOS On-Demand Usage (Foreground Terminal App)

On macOS, `Local-Agent-Rs` runs strictly in the **foreground inside Terminal** — no background `launchd` service — so pressing `Ctrl+C` or closing the Terminal window stops it cleanly:

```bash
# Build Web GUI + Release Rust binaries
./scripts/macos/build.sh

# Start in foreground and open the Web GUI window (Ctrl+C or closing Terminal stops it)
./scripts/macos/run.sh
```

Or double-click `scripts/macos/Local-Agent.command` in Finder. To use models running on a remote Windows host over Tailscale, configure the **Magnitude** (`http://<tailscale-ip>:10100/inference/v1`), **LM Studio** (`http://<tailscale-ip>:1234/v1`), or **Ollama** (`http://<tailscale-ip>:11434`) URL inside **Settings**.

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

No manual config file setup is required — `config.toml`, SQLite databases (`memory.db`, `sessions.db`), and session logs are created automatically on first run:

- **Windows:** `%LOCALAPPDATA%\LocalAgent\`
- **macOS:** `~/Library/Application Support/LocalAgent/`
- **Linux:** `~/.local/share/local-agent/`

### Environment Variables

| Variable | Purpose |
|---|---|
| `OPENROUTER_API_KEY` | Fallback API key for OpenRouter |
| `GEMINI_API_KEY` | Fallback API key for Google Gemini |
| `OPENAI_API_KEY` | Fallback API key for OpenAI-Compatible endpoints |
| `MAGNITUDE_API_KEY` | Optional Bearer key for Magnitude servers |
| `LOCAL_AGENT_CONFIG` | Custom path to `config.toml` |
| `LOCAL_AGENT_TOKEN` | Explicit remote access token for `--serve` mode |
| `LOCAL_AGENT_WEB_DIR` | Custom path to built `web/dist` static assets |

---

## Rust CLI & Verification

```bash
# Lint & run offline workspace tests
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# Optional live Magnitude E2E check
MAGNITUDE_TEST_URL=127.0.0.1 cargo test -p local-agent-core --test live_magnitude -- --ignored --nocapture

# Check provider connectivity & interactive terminal REPL
cargo run -p local-agent-cli -- --provider magnitude --url 127.0.0.1 test-provider
cargo run -p local-agent-cli
```

---

## More Docs & License
- [`tools/colab-bridge/README.md`](tools/colab-bridge/README.md) — Optional Google Colab GPU bridge (`G4` / `A100` / `L4` / `T4`) via official `google-colab-cli`
- [`PROGRESS.md`](PROGRESS.md) — Stage-by-stage build & verification log
- [`docs/IMPLEMENTATION_PLAN.md`](docs/IMPLEMENTATION_PLAN.md) — Architecture blueprint & design decisions
- Licensed under [MIT](LICENSE)

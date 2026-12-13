# Local-Agent-Rs

Clean-slate, multi-agent local AI coding & workspace platform written in **Rust (`edition = "2024"`)** with a terminal CLI, an authenticated dual-mode HTTP + strict UTF-8 SSE daemon, and a responsive **Laptop + Mobile Phone Web GUI (PWA)** accessible both locally and remotely over **Tailscale**.

---

## Project Status

- **Complete & Deployed on Windows 11 (Stages 1–6):**
  - Core engine (`local-agent-core`), terminal CLI (`local-agent-cli`), dual-mode sidecar + remote workspace daemon (`local-agent-daemon`), and responsive Web GUI / PWA (`web/` — React 19, Vite 8, TypeScript 7, Tailwind CSS v4).
  - Turns a Windows 11 PC running local models (**Magnitude**, **LM Studio**, **Ollama**) into an always-available remote AI workspace accessible from your **iPhone**, **MacBook**, or other laptops over **Tailscale**, while also opening cleanly right on the host laptop itself.
  - Does **not** lock up Magnitude, LM Studio, or Ollama — acts purely as an HTTP client and makes zero background inference calls while idle.
- **Optional Future macOS SwiftUI Build Preserved:** All Windows hooks remain gated behind `#[cfg(windows)]` and the `/v1/*` API + `--port 0` sidecar handshake stays backward-compatible for building the optional native SwiftUI macOS app later (see Appendix in [`docs/IMPLEMENTATION_PLAN.md`](docs/IMPLEMENTATION_PLAN.md)).

See:
- [`PROGRESS.md`](PROGRESS.md) — Stage-by-stage completion log & verification evidence
- [`docs/IMPLEMENTATION_PLAN.md`](docs/IMPLEMENTATION_PLAN.md) — Full architecture, remote Tailscale design, and preserved macOS SwiftUI appendix

---

## Architecture

```text
crates/
├── local-agent-core/     # Config (TOML), Context budgeting, Classifier, Scratchpad,
│                         # 13 workspace-guarded tools (F1 search_in_files, F2 write_file,
│                         # F4 DiffPreview, F6 tree), 5 strict-UTF-8 streaming providers,
│                         # SQLite FTS5 + vector RAG memory, SessionStore (F3),
│                         # non-deadlocking HitlGate, and Planner/Executor/Critic engine
├── local-agent-cli/      # Terminal REPL, slash commands, setup wizard, ANSI diff/metrics UI
└── local-agent-daemon/   # Dual-mode axum HTTP/JSON + strict UTF-8 SSE server:
                          #   local-agent-service.exe: windowless Windows background server
                          #              (`windows_subsystem = "windows"`) serving `web/dist`
                          #              with cookie + Bearer auth, QR pairing & remote folder browser
                          #   local-agent-daemon.exe: console/sidecar binary (`--serve` or
                          #              127.0.0.1:0 ephemeral sidecar + stdout JSON handshake)
web/                      # Responsive Laptop & Phone Web GUI + Installable PWA
                          # (React 19 + Vite 8 + TypeScript 7 + Tailwind CSS v4 + KaTeX + QR)
scripts/                  # Windows 11 start/stop/status/open-gui/service/firewall scripts (.ps1 & .cmd)
```

### Supported AI Providers (5)
1. **Magnitude** (`/inference/v1`, supports bare IP normalization such as `100.91.164.14`)
2. **OpenAI-Compatible / LM Studio** (`http://127.0.0.1:1234/v1`)
3. **Local Ollama** (NDJSON `/api/chat` + optional local embeddings)
4. **OpenRouter** (attribution headers + API key support)
5. **Google Gemini** (`streamGenerateContent?alt=sse` + function declarations)

### Key Highlights (`F1`–`F6`)
- **Zero UTF-8 Mojibake:** Incremental byte-level UTF-8 decoding (`Utf8LineBuffer`), explicit `text/event-stream; charset=utf-8` SSE framing, and `TextDecoder("utf-8")` in the browser eliminate `â€”`/`â€™` corruption.
- **Responsive Desktop & Mobile Design:** 3-pane desktop layout (Sessions/Files sidebar + Chat Canvas + Live Inspector) adapting cleanly to `100dvh` mobile phone screens with slide-over drawers, touch-friendly approvals, QR code pairing, and "Add to Home Screen" PWA support.
- **F1 (`search_in_files`):** Bounded ripgrep-style regex/literal content search across workspaces.
- **F2 (`write_file`):** Workspace-guarded file creation with atomic parent setup and HITL diff approval.
- **F3 (`SessionStore`):** SQLite multi-session persistence with CRUD and auto-titling synced across devices.
- **F4 (`DiffPreview`):** Visual before/after diff previews attached to `edit_file_lines` and `write_file` HITL approval cards.
- **F5 (`UsageMetrics`):** Live `tok/s`, TTFT (`ttft_ms`), and context utilization telemetry bar.
- **F6 (`list_workspace_tree` & Remote Folder Switcher):** Expandable workspace file tree, syntax-highlighted Quick Preview, `@Mention`, and remote host folder browser (`GET /v1/workspace/browse`).

---

## Windows 11 Deployment & Usage

### Build Everything
```powershell
# 1. Build responsive Web GUI / PWA
cd web
npm.cmd install
npm.cmd run build
cd ..

# 2. Build optimized Rust CLI & Daemon
cargo build --release --workspace
```

### Run, View on Laptop, Check Status & Stop Cleanly
All scripts include `.cmd` wrappers so they work even under Windows PowerShell's default Restricted execution policy:

```powershell
# Register & start persistent background service (auto-starts at Windows login, survives terminal close)
.\scripts\install-service.cmd

# Open the Web GUI right on this Windows 11 laptop in a native desktop app window
.\scripts\open-gui.cmd

# Check live status, URLs (Local + Tailscale + MagicDNS), and remote access token
.\scripts\status-workspace.cmd

# Start manually (without logon auto-start)
.\scripts\start-workspace.cmd

# Stop cleanly at any time (sends graceful HTTP shutdown, cancels active runs, flushes SQLite)
.\scripts\stop-workspace.cmd

# Stop AND remove automatic Windows logon startup task
.\scripts\uninstall-service.cmd
```

### Accessing from iPhone or MacBook over Tailscale (Network Visibility & Firewall)
1. Click **Tailscale QR** (green Wi-Fi icon) in the top bar on this laptop to scan the pairing QR code from your phone — or open `http://<tailscale-ip>:7860` and enter the Access Token shown by `.\scripts\status-workspace.cmd`.
2. **Keep services invisible on shared/campus LAN while reachable over Tailscale (recommended):**
   - Set your Wi-Fi / Ethernet adapter's Windows network profile to **`Public`** and keep the **`Tailscale`** interface set to **`Private`** (and ensure inbound firewall rules for `local-agent-service.exe` `:7860`, `magnitude-service.exe` `:10100`, `LM Studio` `:1234`, and `ollama.exe` `:11434` apply to **`Private`** only). That blocks inbound connections on your shared LAN IP while keeping all four services reachable strictly over Tailscale (`100.64.0.0/10`) and `127.0.0.1`.
   - **Option A — Tailscale-only Firewall Rule (run once in Administrator PowerShell):**
     ```powershell
     powershell -ExecutionPolicy Bypass -File .\scripts\setup-firewall.ps1
     ```
     Allows inbound TCP `7860` strictly on the `Private` profile from the Tailscale subnet (`100.64.0.0/10`) and `127.0.0.1`.
   - **Option B — Trusted Tailscale HTTPS (no firewall rule needed):**
     Enable Serve on your tailnet once, then run:
     ```powershell
     tailscale serve --bg 7860
     ```
3. **No open terminal tab required:** `.\scripts\install-service.cmd` runs the windowless `local-agent-service.exe` (`#![cfg_attr(windows, windows_subsystem = "windows")]`), logging to `%LOCALAPPDATA%\LocalAgent\logs\service.log`. Closing terminal tabs, browser windows, or VNC/virtual displays will not stop the server.
4. **iPhone PWA Install:** Open the workspace URL in Safari → tap **Share** → **Add to Home Screen**.

---

## macOS Foreground Usage (Same Web GUI, On-Demand)

On macOS (daily laptop), `Local-Agent-Rs` runs strictly in the **foreground inside Terminal**—no background `launchd` service—so closing the Terminal window or pressing `Ctrl+C` stops the app cleanly:

```bash
# Build Web GUI + Release Rust binaries
./scripts/macos/build.sh

# Start in foreground and open the Web GUI window (Ctrl+C or closing Terminal stops it)
./scripts/macos/run.sh
```

Or double-click `scripts/macos/Local-Agent.command` from Finder. Once open, set your **Magnitude** (`http://<tailscale-ip>:10100/inference/v1`), **LM Studio** (`http://<tailscale-ip>:1234/v1`), or **Ollama** (`http://<tailscale-ip>:11434`) URL in **Settings** to use the remote models running on your Windows PC over Tailscale.

---

## Quick Start (Rust CLI & Tests)

```powershell
# Lint & run offline test suite
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# Check provider connectivity
.\target\release\local-agent-cli.exe --provider magnitude --url 127.0.0.1 test-provider

# Interactive terminal REPL
.\target\release\local-agent-cli.exe
```

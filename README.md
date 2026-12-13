# Local-Agent-Rs

Clean-slate, multi-agent local AI workspace assistant written in **Rust (`edition = "2024"`)** with a local CLI and an authenticated HTTP + strict UTF-8 SSE daemon ready for native desktop UIs.

---

## Project Status & Platform Handoff

- **Completed (Stages 1–4):** Core engine (`local-agent-core`), terminal CLI (`local-agent-cli`), and authenticated sidecar daemon (`local-agent-daemon`) are complete and verified.
- **Current Development Direction:** Development is continuing on **Windows 11** (on a headless PC running **Magnitude**, **LM Studio**, and **Ollama** locally, accessible via Tailscale IP & VNC).
- **Optional Future macOS Build:** All core/daemon `/v1/*` APIs and Unix code paths (`#[cfg(...)]`) are kept cross-platform. Whenever desired later, this repository can be pulled back onto macOS to build the native SwiftUI macOS app on top of the exact same `local-agent-daemon`.

See:
- [`PROGRESS.md`](PROGRESS.md) — Stage-by-stage completion log & verification evidence
- [`docs/IMPLEMENTATION_PLAN.md`](docs/IMPLEMENTATION_PLAN.md) — Full architecture, Windows 11 roadmap, and preserved macOS SwiftUI appendix
- [`docs/CONTINUE_ON_WINDOWS.md`](docs/CONTINUE_ON_WINDOWS.md) — Ready-to-use prompt to resume development in Antigravity on Windows 11

---

## Architecture & Crates

```text
crates/
├── local-agent-core/     # Config (TOML), Context budgeting, Classifier, Scratchpad,
│                         # 13 workspace-guarded tools (F1 search_in_files, F2 write_file,
│                         # F4 DiffPreview, F6 tree), 5 strict-UTF-8 streaming providers,
│                         # SQLite FTS5 + vector RAG memory, SessionStore (F3),
│                         # non-deadlocking HitlGate, and Planner/Executor/Critic engine
├── local-agent-cli/      # Terminal REPL, slash commands, setup wizard, ANSI diff/metrics UI
└── local-agent-daemon/   # Localhost axum HTTP/JSON + explicit charset=utf-8 SSE sidecar
                          # with per-launch Bearer token and stdin-EOF auto-shutdown
```

### Supported AI Providers (5)
1. **Magnitude** (`/inference/v1`, supports bare IP normalization such as `100.91.164.14`)
2. **OpenRouter** (OpenRouter attribution headers + API key support)
3. **OpenAI-Compatible / LM Studio**
4. **Local Ollama** (NDJSON `/api/chat` + optional local embeddings)
5. **Google Gemini** (`streamGenerateContent?alt=sse` + function declarations)

### Key Highlights (`F1`–`F6`)
- **Zero UTF-8 Mojibake:** Byte-level incremental UTF-8 stream decoder (`Utf8LineBuffer`) + explicit `text/event-stream; charset=utf-8` SSE framing eliminates `â€”`/`â€™` corruption.
- **F1 (`search_in_files`):** Bounded ripgrep-style regex/literal content search across workspaces.
- **F2 (`write_file`):** Workspace-guarded file creation with atomic parent setup and HITL diff approval.
- **F3 (`SessionStore`):** SQLite multi-session persistence with CRUD and auto-titling.
- **F4 (`DiffPreview`):** Structured before/after diff previews attached to `edit_file_lines` and `write_file` HITL approvals.
- **F5 (`UsageMetrics`):** Live `tok/s`, TTFT (`ttft_ms`), and context utilization telemetry.
- **F6 (`list_workspace_tree`):** Expandable workspace file tree and guarded file preview/stat routes.

---

## Quick Start (Rust CLI & Daemon)

```bash
# Build workspace & run offline tests
cargo test --workspace

# Check provider connectivity
cargo run -p local-agent-cli -- --provider magnitude --url 127.0.0.1 --model default test-provider

# Interactive REPL
cargo run -p local-agent-cli

# Single non-interactive run
cargo run -p local-agent-cli -- --provider ollama --model qwen2.5-coder run "Inspect Cargo.toml and summarize the workspace."

# Start authenticated local daemon (prints JSON {port, token} readiness handshake on stdout)
cargo run -p local-agent-daemon
```

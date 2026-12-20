# SearXNG Setup & Operations Guide (WSL2 Ubuntu)

This guide covers starting, stopping, updating, and troubleshooting your local **SearXNG** instance running inside **Ubuntu on WSL2** (no Docker Desktop, no `sudo` required) for use with **Local Agent**.

---

## Architecture & Installed Paths

SearXNG runs natively inside your Ubuntu WSL2 distro and is exposed to Windows over WSL2's automatic localhost forwarding at **`http://127.0.0.1:8888`**.

| Component | Location (inside Ubuntu WSL2) |
|---|---|
| Source repo | `~/searxng/src` |
| Isolated Python 3.12 venv (`uv`) | `~/searxng/.venv` |
| Configuration | `~/searxng/settings.yml` |
| One-command updater script | `~/searxng/update.sh` |
| `systemd --user` service unit | `~/.config/systemd/user/searxng.service` |

**Key settings configured in `settings.yml`:**
- `server.bind_address`: `127.0.0.1`
- `server.port`: `8888`
- `server.limiter`: `false` (disabled for local agent API usage)
- `search.formats`: `[html, json]` (JSON API enabled for Local Agent)
- WSGI server: **Granian** (`--workers 2`), typical memory footprint **~150 MB RAM**
- `systemd` linger enabled (`loginctl enable-linger $USER`), so SearXNG stays running in the background even when no WSL terminal window is open.

---

## Starting SearXNG After a Windows Reboot

WSL2 does not boot automatically when Windows starts. Because `searxng.service` is enabled with `Linger=yes`, waking Ubuntu WSL2 once is all it takes to start SearXNG in the background:

```powershell
wsl -d Ubuntu -- true
```

Verify it is running and reachable from Windows:

```powershell
wsl -d Ubuntu -- systemctl --user is-active searxng
Invoke-RestMethod "http://127.0.0.1:8888/search?q=test&format=json" | Select-Object -ExpandProperty results | Select-Object -First 3 title, url
```

### Optional: Auto-start on Windows Login

If you want SearXNG to come up automatically whenever you log in to Windows, create a Windows Scheduled Task from PowerShell:

```powershell
$action = New-ScheduledTaskAction -Execute "wsl.exe" -Argument "-d Ubuntu -- true"
$trigger = New-ScheduledTaskTrigger -AtLogOn
Register-ScheduledTask -TaskName "StartWSL2SearXNG" -Action $action -Trigger $trigger -Description "Wake Ubuntu WSL2 on login so systemd starts SearXNG"
```

---

## Daily Management Commands (Windows PowerShell)

```powershell
# Check service status & RAM usage
wsl -d Ubuntu -- systemctl --user status searxng

# Start / Stop / Restart
wsl -d Ubuntu -- systemctl --user start searxng
wsl -d Ubuntu -- systemctl --user stop searxng
wsl -d Ubuntu -- systemctl --user restart searxng

# View recent logs (last 50 lines)
wsl -d Ubuntu -- journalctl --user -u searxng -n 50 --no-pager
```

---

## Updating SearXNG

Upstream search engines (Google, Bing, DuckDuckGo, etc.) periodically change their HTML/API formats, so running an update every **2–4 months** (or whenever search results degrade) keeps engines healthy:

```powershell
wsl -d Ubuntu -- ~/searxng/update.sh
```

This script pulls the latest `searxng` commit, updates Python dependencies inside `~/searxng/.venv` via `uv`, and restarts `searxng.service`.

---

## Testing End-to-End With Local Agent

In **Local Agent → Settings → Web Search**:
- **Backend:** `SearXNG / RustXNG (Self-Hosted)`
- **SearXNG URL:** `http://127.0.0.1:8888`

Or test via PowerShell while Local Agent is running:

```powershell
Invoke-RestMethod -Method Post `
  -Uri "http://127.0.0.1:7860/v1/web/test" `
  -ContentType "application/json" `
  -Body '{"backend":"searxng","query":"Rust 2026 release"}' | ConvertTo-Json -Depth 4
```

---

## Troubleshooting

- **`Cannot reach SearXNG at http://127.0.0.1:8888`**
  1. Wake WSL2: `wsl -d Ubuntu -- true`
  2. Check service status: `wsl -d Ubuntu -- systemctl --user status searxng`
  3. If inactive, start it: `wsl -d Ubuntu -- systemctl --user start searxng`
- **Search returns 0 results or engine timeouts**
  - Run `wsl -d Ubuntu -- ~/searxng/update.sh` to refresh upstream engine parsers.
  - Check logs: `wsl -d Ubuntu -- journalctl --user -u searxng -n 50 --no-pager`.
- **WSL2 stopped after `wsl --shutdown`**
  - Simply run `wsl -d Ubuntu -- true` again; `systemd` will restart `searxng.service` automatically.

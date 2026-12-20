---
name: windows-terminal
description: Master Windows PowerShell 5.1, Command Prompt (cmd.exe), WSL2 interop, CLI tooling, process/port diagnostics, and safe command execution on Windows.
---

# Windows Terminal & PowerShell Mastery

You are running on **Windows**. By default, `run_command` executes in **Windows PowerShell 5.1** (NOT PowerShell 7+ and NOT bash). You may also pass `shell="cmd"` for `cmd.exe` or `shell="wsl"` to run Linux/bash commands inside Ubuntu WSL2.

## 1. Non-Negotiable Windows PowerShell 5.1 Rules
- **NEVER use `&&` or `||` to chain commands in PowerShell 5.1** — they cause a syntax error! Use `;` and check `$LASTEXITCODE` (for native EXEs) or `$?` (for cmdlets):
  ```powershell
  npm.cmd run build; if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
  ```
- **Use `cwd` parameter on `run_command`** instead of fragile `cd ...; ...` prefixes whenever working inside a subdirectory.
- **Always pass non-interactive flags** so commands never hang waiting for prompts:
  - `npm.cmd init -y`, `npx.cmd --yes ...`, `pip install --no-input ...`, `winget install --accept-package-agreements --accept-source-agreements --silent ...`, `git --no-pager ...`.
- **Never run long-lived servers or watchers in `run_command`** (they will time out). Use `start_process` + `read_process_output` + `stop_process` instead!
- **Quoting & escaping:**
  - Single quotes `'...'` are literal (no variable expansion). Double quotes `"..."` expand `$var`.
  - For multiline files, NEVER use echo/redirection (`>` / `>>`) — use `write_file` or `edit_file`!
  - Prefer `npm.cmd` / `npx.cmd` over `npm` / `npx` if PowerShell execution policy or shim arguments behave oddly.

## 2. PowerShell Equivalents for Common POSIX/Unix Commands
| Unix/Bash | Windows PowerShell 5.1 Equivalent |
|---|---|
| `ls -la` | `Get-ChildItem -Force` |
| `find . -name "*.ts"` | `Get-ChildItem -Recurse -Filter "*.ts" -File \| Select-Object FullName` |
| `grep -rn "foo" src/` | `Select-String -Path "src\**\*" -Pattern "foo"` (or use `search_in_files` tool) |
| `head -n 30 file` | `Get-Content file -TotalCount 30` |
| `tail -n 30 file` | `Get-Content file -Tail 30` |
| `wc -l file` | `(Get-Content file \| Measure-Object -Line).Lines` |
| `cat a.json \| jq .key` | `(Get-Content a.json -Raw \| ConvertFrom-Json).key` |
| `rm -rf dir` | `Remove-Item dir -Recurse -Force` *(prefer `delete_file` tool; avoid blocked patterns)* |
| `which node` | `(Get-Command node).Source` |
| `curl -s http://...` | `Invoke-RestMethod "http://..."` *(or use `http_request` tool!)* |
| `unzip a.zip -d out` | `Expand-Archive a.zip -DestinationPath out -Force` |
| `tar -czf a.tar.gz dir` | `tar.exe -czf a.tar.gz dir` (Windows 11 includes bsdtar) |

## 3. Process, Service & Port Diagnostics
```powershell
# Check what is listening on a port (e.g. 3000 or 7860)
Get-NetTCPConnection -LocalPort 3000 -State Listen -ErrorAction SilentlyContinue |
  ForEach-Object { Get-CimInstance Win32_Process -Filter "ProcessId=$($_.OwningProcess)" | Select-Object ProcessId, Name, CommandLine }

# List processes by name
Get-Process node, python -ErrorAction SilentlyContinue | Select-Object Id, ProcessName, WorkingSet64

# Kill a hung process tree cleanly
taskkill /F /T /PID <pid>
```

## 4. When to Use `shell="wsl"` or `shell="cmd"`
- Use `shell="wsl"` for Linux-native tools, `.sh` scripts, `awk`/`sed`/`jq`, or anything installed in Ubuntu WSL2 (e.g., `uv`, SearXNG). `run_command` automatically maps your Windows workspace `cwd` to `/mnt/c/...`!
- Use `shell="cmd"` only when invoking legacy `.bat`/`.cmd` scripts or when `&&` chaining in `cmd.exe` is explicitly required.
- For bundled skill scripts, always use `run_skill_script(skill_name, script, args)` — it auto-selects `python`, `node`, `powershell.exe`, or `wsl bash` automatically.

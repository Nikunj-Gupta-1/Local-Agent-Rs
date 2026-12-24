<#
.SYNOPSIS
  Starts Local-Agent-Rs Workspace Server (local + Tailscale remote Web GUI & API) cleanly in the background.
.PARAMETER Port
  TCP port to bind (default: 7860).
.PARAMETER Bind
  Bind address (default: 0.0.0.0 so both localhost and Tailscale can connect).
.PARAMETER Open
  Also open the Web GUI in a clean desktop app window on this laptop.
#>
param(
    [int]$Port = 7860,
    [string]$Bind = "0.0.0.0",
    [switch]$Open
)

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent $PSScriptRoot
$DataDir = Join-Path $env:LOCALAPPDATA "LocalAgent"
$LogDir = Join-Path $DataDir "logs"
$PidFile = Join-Path $DataDir "daemon.pid"
$StdOutLog = Join-Path $LogDir "daemon.stdout.log"
$StdErrLog = Join-Path $LogDir "daemon.stderr.log"

New-Item -ItemType Directory -Force -Path $LogDir | Out-Null

# Check if already running
if (Test-Path $PidFile) {
    try {
        $meta = Get-Content $PidFile -Raw | ConvertFrom-Json
        if ($meta.pid -and (Get-Process -Id $meta.pid -ErrorAction SilentlyContinue)) {
            Write-Host "Local-Agent-Rs Workspace Server is already running (PID $($meta.pid))." -ForegroundColor Yellow
            Write-Host "  Local URL:     $($meta.local_url)"
            if ($meta.tailscale_url) { Write-Host "  Tailscale URL: $($meta.tailscale_url)" }
            if ($Open) { & (Join-Path $PSScriptRoot "open-gui.ps1") -NoStart }
            exit 0
        }
    } catch {}
    Remove-Item $PidFile -Force -ErrorAction SilentlyContinue
}

$ReleaseExe = Join-Path $RepoRoot "target\release\local-agent-service.exe"
$DebugExe = Join-Path $RepoRoot "target\debug\local-agent-service.exe"
$DaemonExe = if (Test-Path $ReleaseExe) { $ReleaseExe } elseif (Test-Path $DebugExe) { $DebugExe } else { $null }

if (-not $DaemonExe) {
    throw "local-agent-service.exe not found. Run 'cargo build --release --workspace' first."
}

$WebDist = Join-Path $RepoRoot "web\dist"
if (-not (Test-Path (Join-Path $WebDist "index.html"))) {
    Write-Warning "web\dist not found. Run 'cd web; npm.cmd run build' to enable the Web GUI."
}

$TaskName = "Local-Agent-Rs-Workspace"
$usedTask = $false
if ($Port -eq 7860 -and $Bind -eq "0.0.0.0" -and (Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue)) {
    Start-ScheduledTask -TaskName $TaskName
    $usedTask = $true
} else {
    $ArgList = @(
        "--serve",
        "--bind", $Bind,
        "--port", "$Port",
        "--web-dir", $WebDist,
        "--pid-file", $PidFile
    )
    $proc = Start-Process -FilePath $DaemonExe `
        -ArgumentList $ArgList `
        -WorkingDirectory $RepoRoot `
        -WindowStyle Hidden `
        -RedirectStandardOutput $StdOutLog `
        -RedirectStandardError $StdErrLog `
        -PassThru
}

# Wait for HTTP readiness
$ready = $false
$deadline = (Get-Date).AddSeconds(12)
while ((Get-Date) -lt $deadline) {
    if (-not $usedTask -and $proc.HasExited) {
        $errTxt = if (Test-Path $StdErrLog) { Get-Content $StdErrLog -Raw } else { "" }
        throw "Daemon exited early (code $($proc.ExitCode)): $errTxt"
    }
    try {
        $st = Invoke-RestMethod -Uri "http://127.0.0.1:$Port/v1/auth/status" -TimeoutSec 2
        if ($st.version) {
            $ready = $true
            break
        }
    } catch {
        Start-Sleep -Milliseconds 250
    }
}

if (-not $ready) {
    throw "Timed out waiting for daemon on http://127.0.0.1:$Port. Check $StdErrLog"
}

$livePid = if (-not $usedTask -and $proc) { $proc.Id } elseif (Test-Path $PidFile) { (Get-Content $PidFile -Raw | ConvertFrom-Json).pid } else { "?" }

# Auto-start native Windows CPU Voice Worker if installed
$VoiceTask = "Local-Agent-Rs-Voice"
$VoiceLive = $false
try {
    $vh = Invoke-RestMethod -Uri "http://127.0.0.1:8178/health" -TimeoutSec 2
    if ($vh.ok) { $VoiceLive = $true }
} catch {}
if (-not $VoiceLive -and (Get-ScheduledTask -TaskName $VoiceTask -ErrorAction SilentlyContinue)) {
    Start-ScheduledTask -TaskName $VoiceTask
    $vDeadline = (Get-Date).AddSeconds(8)
    while ((Get-Date) -lt $vDeadline) {
        try {
            $vh = Invoke-RestMethod -Uri "http://127.0.0.1:8178/health" -TimeoutSec 2
            if ($vh.ok) { $VoiceLive = $true; break }
        } catch {
            Start-Sleep -Milliseconds 300
        }
    }
}

$info = Invoke-RestMethod -Uri "http://127.0.0.1:$Port/v1/server/info" -TimeoutSec 3
Write-Host ""
Write-Host "Local-Agent-Rs Workspace Server is LIVE (PID $livePid)" -ForegroundColor Green
Write-Host "  Host:          $($info.hostname) ($($info.os)) · v$($info.version)"
Write-Host "  Local Laptop:  $($info.local_url)" -ForegroundColor Cyan
if ($info.tailscale_url) {
    Write-Host "  Tailscale URL: $($info.tailscale_url)" -ForegroundColor Cyan
}
if ($info.tailscale_dns_url) {
    Write-Host "  MagicDNS URL:  $($info.tailscale_dns_url)" -ForegroundColor Cyan
    Write-Host "  HTTPS (Voice): https://$($info.tailscale_dns.TrimEnd('.'))" -ForegroundColor Cyan
}
if ($VoiceLive) {
    Write-Host "  Local Voice:   ONLINE (http://127.0.0.1:8178 · CPU Whisper + Kokoro-82M)" -ForegroundColor Green
}
Write-Host "  Access Token:  $($info.access_token)" -ForegroundColor Yellow
Write-Host "  Logs:          $StdErrLog"
Write-Host "  Stop cleanly:  .\scripts\stop-workspace.ps1"
Write-Host ""

if ($Open) {
    & (Join-Path $PSScriptRoot "open-gui.ps1") -NoStart
}

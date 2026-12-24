<#
.SYNOPSIS
  Stops the running Local-Agent-Rs Workspace Server cleanly via graceful HTTP shutdown (with PID fallback).
#>
$ErrorActionPreference = "SilentlyContinue"
$DataDir = Join-Path $env:LOCALAPPDATA "LocalAgent"
$PidFile = Join-Path $DataDir "daemon.pid"

$pidNum = $null
$port = 7860

if (Test-Path $PidFile) {
    try {
        $meta = Get-Content $PidFile -Raw | ConvertFrom-Json
        $pidNum = $meta.pid
        if ($meta.port) { $port = $meta.port }
    } catch {}
}

# 1. Try graceful HTTP shutdown first (auto-authenticated on 127.0.0.1 in --serve mode)
$gracefulSent = $false
try {
    $res = Invoke-RestMethod -Method Post -Uri "http://127.0.0.1:$port/v1/server/shutdown" -TimeoutSec 3
    if ($res.ok) {
        $gracefulSent = $true
        Write-Host "Sent graceful shutdown signal to http://127.0.0.1:$port..." -ForegroundColor Cyan
    }
} catch {}

# 2. Wait up to 5 seconds for PID to exit cleanly
if ($pidNum) {
    $deadline = (Get-Date).AddSeconds(5)
    while ((Get-Date) -lt $deadline) {
        if (-not (Get-Process -Id $pidNum -ErrorAction SilentlyContinue)) {
            break
        }
        Start-Sleep -Milliseconds 200
    }

    if (Get-Process -Id $pidNum -ErrorAction SilentlyContinue) {
        Stop-Process -Id $pidNum -Force
        Write-Host "Force-stopped daemon process PID $pidNum." -ForegroundColor Yellow
    } else {
        Write-Host "Local-Agent-Rs Workspace Server (PID $pidNum) stopped cleanly." -ForegroundColor Green
    }
} elseif ($gracefulSent) {
    Start-Sleep -Milliseconds 400
    Write-Host "Local-Agent-Rs Workspace Server stopped cleanly." -ForegroundColor Green
} else {
    $procs = Get-Process -Name "local-agent-service", "local-agent-daemon" -ErrorAction SilentlyContinue
    if ($procs) {
        $procs | Stop-Process -Force
        Write-Host "Stopped $($procs.Count) Local-Agent-Rs server process(es)." -ForegroundColor Green
    } else {
        Write-Host "Local-Agent-Rs Workspace Server is not currently running." -ForegroundColor Yellow
    }
}

if (Test-Path $PidFile) {
    Remove-Item $PidFile -Force -ErrorAction SilentlyContinue
}

# Stop optional native Windows Voice Worker if running
$VoiceTask = "Local-Agent-Rs-Voice"
if (Get-ScheduledTask -TaskName $VoiceTask -ErrorAction SilentlyContinue) {
    Stop-ScheduledTask -TaskName $VoiceTask -ErrorAction SilentlyContinue
}
Get-CimInstance Win32_Process -Filter "CommandLine LIKE '%voice-server%server.py%'" -ErrorAction SilentlyContinue | ForEach-Object {
    Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue
}

<#
.SYNOPSIS
  Displays live status, URLs, active provider/model, and Tailscale pairing info for Local-Agent-Rs.
#>
$ErrorActionPreference = "SilentlyContinue"
$DataDir = Join-Path $env:LOCALAPPDATA "LocalAgent"
$PidFile = Join-Path $DataDir "daemon.pid"

$port = 7860
$pidNum = $null
if (Test-Path $PidFile) {
    try {
        $meta = Get-Content $PidFile -Raw | ConvertFrom-Json
        $pidNum = $meta.pid
        if ($meta.port) { $port = $meta.port }
    } catch {}
}

try {
    $info = Invoke-RestMethod -Uri "http://127.0.0.1:$port/v1/server/info" -TimeoutSec 3
    $state = Invoke-RestMethod -Uri "http://127.0.0.1:$port/v1/state" -TimeoutSec 3
    Write-Host "Status:        RUNNING (PID $pidNum)" -ForegroundColor Green
    Write-Host "Host:          $($info.hostname) · v$($info.version)"
    Write-Host "Local URL:     $($info.local_url)" -ForegroundColor Cyan
    if ($info.tailscale_url) { Write-Host "Tailscale URL: $($info.tailscale_url)" -ForegroundColor Cyan }
    if ($info.tailscale_dns_url) { Write-Host "MagicDNS URL:  $($info.tailscale_dns_url)" -ForegroundColor Cyan }
    Write-Host "Access Token:  $($info.access_token)" -ForegroundColor Yellow
    Write-Host "Provider:      $($state.config.active_provider) ($($state.active_model))"
    Write-Host "Workspace:     $($state.workspace_root)"
    Write-Host "Sessions:      $($state.sessions.Count)"
} catch {
    Write-Host "Status:        STOPPED (nothing responding on http://127.0.0.1:$port)" -ForegroundColor Red
    exit 1
}

<#
.SYNOPSIS
  Registers and starts Local-Agent-Rs Workspace Server as a persistent Windows Scheduled Task (current user, no Admin needed).
  Runs hidden in the background, survives terminal closes, and auto-starts on Windows logon.
#>
param(
    [int]$Port = 7860,
    [string]$Bind = "0.0.0.0",
    [switch]$NoStart
)

$ErrorActionPreference = "Stop"
$TaskName = "Local-Agent-Rs-Workspace"
$RepoRoot = Split-Path -Parent $PSScriptRoot
$DataDir = Join-Path $env:LOCALAPPDATA "LocalAgent"
$LogDir = Join-Path $DataDir "logs"
$PidFile = Join-Path $DataDir "daemon.pid"

New-Item -ItemType Directory -Force -Path $LogDir | Out-Null

$ReleaseExe = Join-Path $RepoRoot "target\release\local-agent-service.exe"
$DebugExe = Join-Path $RepoRoot "target\debug\local-agent-service.exe"
$DaemonExe = if (Test-Path $ReleaseExe) { $ReleaseExe } elseif (Test-Path $DebugExe) { $DebugExe } else { $null }
if (-not $DaemonExe) {
    throw "local-agent-service.exe not found. Run 'cargo build --release --workspace' first."
}

$WebDist = Join-Path $RepoRoot "web\dist"
$ArgString = "--serve --bind $Bind --port $Port --web-dir `"$WebDist`" --pid-file `"$PidFile`""

$action = New-ScheduledTaskAction -Execute $DaemonExe -Argument $ArgString -WorkingDirectory $RepoRoot
$trigger = New-ScheduledTaskTrigger -AtLogOn -User $env:USERNAME
$settings = New-ScheduledTaskSettingsSet `
    -Hidden `
    -AllowStartIfOnBatteries `
    -DontStopIfGoingOnBatteries `
    -StartWhenAvailable `
    -ExecutionTimeLimit ([TimeSpan]::Zero) `
    -RestartCount 3 `
    -RestartInterval (New-TimeSpan -Minutes 1) `
    -MultipleInstances IgnoreNew

Register-ScheduledTask `
    -TaskName $TaskName `
    -Action $action `
    -Trigger $trigger `
    -Settings $settings `
    -Description "Local-Agent-Rs Remote AI Workspace Server (localhost + Tailscale Web GUI)" `
    -Force | Out-Null

Write-Host "Registered Windows Scheduled Task '$TaskName' (auto-starts at logon for $env:USERNAME)." -ForegroundColor Green

if (-not $NoStart) {
    # Stop any prior instance cleanly first
    & (Join-Path $PSScriptRoot "stop-workspace.ps1")
    Start-ScheduledTask -TaskName $TaskName

    $ready = $false
    $deadline = (Get-Date).AddSeconds(12)
    while ((Get-Date) -lt $deadline) {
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
        throw "Task '$TaskName' started but http://127.0.0.1:$Port did not respond within 12s."
    }

    & (Join-Path $PSScriptRoot "status-workspace.ps1")
}

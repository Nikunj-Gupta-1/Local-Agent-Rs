<#
.SYNOPSIS
  Stops Local-Agent-Rs Workspace Server cleanly and removes the Windows logon Scheduled Task.
#>
$ErrorActionPreference = "SilentlyContinue"
$TaskName = "Local-Agent-Rs-Workspace"

& (Join-Path $PSScriptRoot "stop-workspace.ps1")

if (Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue) {
    Stop-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue
    Unregister-ScheduledTask -TaskName $TaskName -Confirm:$false
    Write-Host "Removed Windows Scheduled Task '$TaskName'." -ForegroundColor Green
} else {
    Write-Host "Windows Scheduled Task '$TaskName' was not registered." -ForegroundColor Yellow
}

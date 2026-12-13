<#
.SYNOPSIS
  Opens the Local-Agent-Rs Web GUI on this Windows 11 laptop in a clean native app window (Edge/Chrome app mode).
#>
param(
    [int]$Port = 7860,
    [switch]$NoStart
)

$ErrorActionPreference = "Stop"
$Url = "http://127.0.0.1:$Port"

if (-not $NoStart) {
    $running = $false
    try {
        $null = Invoke-RestMethod -Uri "$Url/v1/auth/status" -TimeoutSec 2
        $running = $true
    } catch {}
    if (-not $running) {
        & (Join-Path $PSScriptRoot "start-workspace.ps1") -Port $Port
    }
}

$edgeCandidates = @(
    "$env:ProgramFiles(x86)\Microsoft\Edge\Application\msedge.exe",
    "$env:ProgramFiles\Microsoft\Edge\Application\msedge.exe",
    "$env:ProgramFiles\Google\Chrome\Application\chrome.exe"
)
$browser = $edgeCandidates | Where-Object { Test-Path $_ } | Select-Object -First 1

if ($browser) {
    Start-Process -FilePath $browser -ArgumentList "--app=$Url", "--window-size=1360,880"
    Write-Host "Opened Local-Agent-Rs desktop window ($Url)." -ForegroundColor Green
} else {
    Start-Process $Url
    Write-Host "Opened Local-Agent-Rs in default browser ($Url)." -ForegroundColor Green
}

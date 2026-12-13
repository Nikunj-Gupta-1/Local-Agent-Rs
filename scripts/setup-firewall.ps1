<#
.SYNOPSIS
  Run in an Administrator PowerShell once if Windows Firewall blocks inbound Tailscale connections to port 7860.
  Restricts inbound TCP 7860 strictly to the Private profile (Tailscale) and Tailscale CGNAT subnet (100.64.0.0/10) + localhost,
  keeping shared/campus Public LAN interfaces blocked.
#>
param(
    [int]$Port = 7860
)

$ErrorActionPreference = "Stop"
$RuleName = "Local-Agent-Rs Workspace (Tailscale TCP $Port)"

$existing = Get-NetFirewallRule -DisplayName $RuleName -ErrorAction SilentlyContinue
if ($existing) {
    Remove-NetFirewallRule -DisplayName $RuleName
}

New-NetFirewallRule `
    -DisplayName $RuleName `
    -Direction Inbound `
    -Action Allow `
    -Protocol TCP `
    -LocalPort $Port `
    -RemoteAddress @("100.64.0.0/10", "127.0.0.1") `
    -Profile Private | Out-Null

Write-Host "Allowed inbound TCP $Port strictly on Private profile from Tailscale (100.64.0.0/10) and localhost." -ForegroundColor Green

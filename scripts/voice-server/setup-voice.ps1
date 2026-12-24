<#
.SYNOPSIS
  Sets up the native Windows CPU-only Local Neural Voice Worker (faster-whisper + Kokoro-82M)
  inside %LOCALAPPDATA%\LocalAgent\voice-venv\ (zero WSL2, zero GPU VRAM used).
#>
$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$DataDir = Join-Path $env:LOCALAPPDATA "LocalAgent"
$VenvDir = Join-Path $DataDir "voice-venv"
$ServerPy = Join-Path $PSScriptRoot "server.py"

$PyExe = (Get-Command python -ErrorAction SilentlyContinue).Source
if (-not $PyExe) {
    throw "Python 3.10-3.12 not found on PATH. Install Python 3.12 from python.org first."
}

New-Item -ItemType Directory -Force -Path $DataDir | Out-Null

if (-not (Test-Path (Join-Path $VenvDir "Scripts\python.exe"))) {
    Write-Host "Creating isolated native Windows venv at $VenvDir ..." -ForegroundColor Cyan
    & $PyExe -m venv $VenvDir
}

$VenvPy = Join-Path $VenvDir "Scripts\python.exe"
$VenvPyW = Join-Path $VenvDir "Scripts\pythonw.exe"

Write-Host "Installing CPU-only voice packages (faster-whisper, kokoro-onnx, soundfile, fastapi, uvicorn)..." -ForegroundColor Cyan
& $VenvPy -m pip install --upgrade pip
& $VenvPy -m pip install faster-whisper kokoro-onnx soundfile fastapi uvicorn

Write-Host "Preloading Whisper 'base' + Kokoro-82M ONNX models into $DataDir\voice-models ..." -ForegroundColor Cyan
& $VenvPy $ServerPy --preload --exit-after-preload

Write-Host ""
Write-Host "Native Windows Local Voice setup COMPLETE!" -ForegroundColor Green
Write-Host "  Venv:       $VenvDir"
Write-Host "  Models:     $DataDir\voice-models (100% CPU, 0 MB VRAM)"
Write-Host "  Worker URL: http://127.0.0.1:8178 (auto-started by local-agent-service.exe)"

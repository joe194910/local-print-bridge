@echo off
set "WGPU_BACKEND=gl"
start "" "%~dp0LocalPrinterService.exe" --renderer=glow


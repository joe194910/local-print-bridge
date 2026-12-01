$ErrorActionPreference = 'Stop'

$projectRoot = Split-Path -Parent $PSScriptRoot
Set-Location $projectRoot

if (-not (Get-Command rustup -ErrorAction SilentlyContinue)) {
    throw 'rustup was not found. Install Rustup, MSVC C++ Build Tools, and a Windows SDK.'
}

$toolchain = '1.77.2-x86_64-pc-windows-msvc'
$installed = rustup toolchain list
if ($installed -notmatch '1\.77\.2-x86_64-pc-windows-msvc') {
    rustup toolchain install $toolchain --profile minimal
    if ($LASTEXITCODE -ne 0) {
        Write-Warning 'The default Rust server failed. Switching to the fallback mirror.'
        $env:RUSTUP_DIST_SERVER = 'https://rsproxy.cn'
        $env:RUSTUP_UPDATE_ROOT = 'https://rsproxy.cn/rustup'
        rustup toolchain install $toolchain --profile minimal
        if ($LASTEXITCODE -ne 0) {
            throw 'Rust 1.77.2 toolchain installation failed.'
        }
    }
}

if (-not (Test-Path -LiteralPath 'vendor\pdfium\bin\pdfium.dll')) {
    & (Join-Path $PSScriptRoot 'download-pdfium.ps1')
}

$env:CARGO_BUILD_JOBS = '1'
cargo +1.77.2 fetch --locked --target x86_64-pc-windows-msvc
if ($LASTEXITCODE -ne 0) {
    throw 'Cargo dependency download failed.'
}
Write-Host 'Rust 1.77.2, Cargo dependencies, and PDFium are ready.'


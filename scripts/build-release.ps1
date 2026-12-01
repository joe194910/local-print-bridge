$ErrorActionPreference = 'Stop'

$projectRoot = Split-Path -Parent $PSScriptRoot
$targetDir = Join-Path $env:TEMP 'dayinji-cargo-target'
$packageDir = Join-Path $projectRoot 'dist\LocalPrinterService'
$releaseName = (-join @(
    [char]0x4E00,
    [char]0x952E,
    [char]0x6253,
    [char]0x5370,
    [char]0x83B7,
    [char]0x53D6,
    [char]0x6253,
    [char]0x5370,
    [char]0x673A
)) + '.exe'
$rootExe = Join-Path $projectRoot $releaseName

Set-Location $projectRoot
& (Join-Path $PSScriptRoot 'setup-build.ps1')

$env:CARGO_BUILD_JOBS = '1'
$env:CARGO_TARGET_DIR = $targetDir
cargo +1.77.2 test --locked -- --test-threads=1
if ($LASTEXITCODE -ne 0) {
    throw 'Cargo tests failed.'
}
cargo +1.77.2 build --release --locked
if ($LASTEXITCODE -ne 0) {
    throw 'Cargo release build failed.'
}

$exePath = Join-Path $targetDir 'x86_64-pc-windows-msvc\release\local-printer-service.exe'
if (-not (Test-Path -LiteralPath $exePath)) {
    throw "Release executable was not found: $exePath"
}

New-Item -ItemType Directory -Force -Path $packageDir | Out-Null
Copy-Item -LiteralPath $exePath -Destination (Join-Path $packageDir $releaseName) -Force
Copy-Item -LiteralPath $exePath -Destination $rootExe -Force
$oldPackageExe = Join-Path $packageDir 'LocalPrinterService.exe'
if (Test-Path -LiteralPath $oldPackageExe) {
    Remove-Item -LiteralPath $oldPackageExe -Force
}
$oldPdfium = Join-Path $packageDir 'pdfium.dll'
if (Test-Path -LiteralPath $oldPdfium) {
    Remove-Item -LiteralPath $oldPdfium -Force
}
Copy-Item -LiteralPath 'vendor\pdfium\LICENSE' -Destination (Join-Path $packageDir 'PDFIUM-LICENSE.txt') -Force
Copy-Item -LiteralPath 'config.example.toml' -Destination (Join-Path $packageDir 'config.example.toml') -Force
Copy-Item -LiteralPath 'README_RUST.md' -Destination (Join-Path $packageDir 'README.txt') -Force
Copy-Item -LiteralPath 'scripts\start-win7-compat.cmd' -Destination (Join-Path $packageDir 'Start-Win7-Compat.cmd') -Force

Write-Host "Single-file executable created: $rootExe"
Write-Host "Release package created: $packageDir"


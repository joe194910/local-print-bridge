$ErrorActionPreference = 'Stop'

$projectRoot = Split-Path -Parent $PSScriptRoot
$vendorDir = Join-Path $projectRoot 'vendor\pdfium'
$archivePath = Join-Path $vendorDir 'pdfium-win-x64.tgz'
$downloadPath = Join-Path $vendorDir 'pdfium-win-x64.download'
$expectedSha256 = '211FD289819C4DD734BE663254C89FCE4D3CA29BA8DF335F355B57A6882F257F'
$downloadUri = 'https://github.com/bblanchon/pdfium-binaries/releases/download/chromium%2F5406/pdfium-win-x64.tgz'

New-Item -ItemType Directory -Force -Path $vendorDir | Out-Null
Invoke-WebRequest -UseBasicParsing -Uri $downloadUri -OutFile $downloadPath

$actualSha256 = (Get-FileHash -LiteralPath $downloadPath -Algorithm SHA256).Hash
if ($actualSha256 -ne $expectedSha256) {
    Remove-Item -LiteralPath $downloadPath -Force
    throw "PDFium SHA256 mismatch. Expected $expectedSha256, actual $actualSha256"
}

Move-Item -LiteralPath $downloadPath -Destination $archivePath -Force
tar -xzf $archivePath -C $vendorDir

$dllPath = Join-Path $vendorDir 'bin\pdfium.dll'
if (-not (Test-Path -LiteralPath $dllPath)) {
    throw "PDFium archive extracted, but DLL was not found at $dllPath"
}

Write-Host "PDFium 109.0.5406 is ready: $dllPath"


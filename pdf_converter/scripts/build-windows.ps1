$ErrorActionPreference = 'Stop'

Write-Host 'Checking Rust toolchain...' -ForegroundColor Cyan
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw 'Cargo was not found. Install the stable Rust toolchain from https://rustup.rs/ and reopen PowerShell.'
}

rustup update stable
if ($LASTEXITCODE -ne 0) { throw 'rustup update failed.' }

Write-Host 'Running compile checks...' -ForegroundColor Cyan
cargo check --all-targets
if ($LASTEXITCODE -ne 0) { throw 'cargo check --all-targets failed.' }

Write-Host 'Running automated tests...' -ForegroundColor Cyan
cargo test --all-targets
if ($LASTEXITCODE -ne 0) { throw 'cargo test --all-targets failed.' }

Write-Host 'Building optimized Windows executable...' -ForegroundColor Cyan
cargo build --release
if ($LASTEXITCODE -ne 0) { throw 'Release build failed.' }

$distDir = Join-Path (Get-Location) 'dist'
$packageDir = Join-Path $distDir 'PDF-to-Word-Windows-x64'
$archivePath = Join-Path $distDir 'PDF-to-Word-Windows-x64.zip'

New-Item -ItemType Directory -Path $packageDir -Force | Out-Null
Copy-Item 'target\release\PdfConverter.exe' $packageDir -Force
Copy-Item 'README.md' $packageDir -Force
Copy-Item 'LICENSE' $packageDir -Force

@'
PDF to Word - Windows x64 build

1. Extract this package to a folder you can write to.
2. Run PdfConverter.exe.
3. Configure optional external tools in Settings when needed.

Optional external components:
- A compatible 64-bit PDFium DLL for PDF rendering.
- Tesseract with the required language data for OCR.
- LibreOffice for legacy .doc export.

These components are not bundled, installed or downloaded by the application.
See README.md for detailed prerequisites and current limitations.
'@ | Set-Content -Path (Join-Path $packageDir 'PACKAGE-README.txt') -Encoding UTF8

if (Test-Path $archivePath) { Remove-Item $archivePath -Force }
Compress-Archive -Path (Join-Path $packageDir '*') -DestinationPath $archivePath -Force

Write-Host "Build complete: $packageDir\PdfConverter.exe" -ForegroundColor Green
Write-Host "Release package: $archivePath" -ForegroundColor Green

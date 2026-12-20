$ErrorActionPreference = 'Stop'

# Resolve the converter project root from this script's own location so the
# script works regardless of the caller's current PowerShell directory.
$projectRoot = Split-Path -Parent $PSScriptRoot
Set-Location $projectRoot

Write-Host 'Checking Rust toolchain...' -ForegroundColor Cyan
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw 'Cargo was not found. Install the stable Rust toolchain from https://rustup.rs/ and reopen PowerShell.'
}
cargo --version
rustc --version

Write-Host 'Running compile checks...' -ForegroundColor Cyan
cargo check --all-targets
if ($LASTEXITCODE -ne 0) { throw 'cargo check --all-targets failed.' }

Write-Host 'Running automated tests...' -ForegroundColor Cyan
cargo test --all-targets
if ($LASTEXITCODE -ne 0) { throw 'cargo test --all-targets failed.' }

Write-Host 'Building optimized Windows executable...' -ForegroundColor Cyan
cargo build --release
if ($LASTEXITCODE -ne 0) { throw 'Release build failed.' }

$executable = Join-Path $projectRoot 'target\release\PdfConverter.exe'
if (-not (Test-Path -LiteralPath $executable -PathType Leaf)) {
    throw "Release executable was not created: $executable"
}

$distDir = Join-Path $projectRoot 'dist'
$packageDir = Join-Path $distDir 'PDF-to-Word-Windows-x64'
$archivePath = Join-Path $distDir 'PDF-to-Word-Windows-x64.zip'
New-Item -ItemType Directory -Path $distDir -Force | Out-Null
if (Test-Path -LiteralPath $packageDir) { Remove-Item -LiteralPath $packageDir -Recurse -Force }
New-Item -ItemType Directory -Path $packageDir -Force | Out-Null
Copy-Item -LiteralPath $executable -Destination $packageDir -Force
Copy-Item -LiteralPath (Join-Path $projectRoot 'README.md') -Destination $packageDir -Force
Copy-Item -LiteralPath (Join-Path $projectRoot 'LICENSE') -Destination $packageDir -Force

@'
PDF to Word - Windows x64 build

1. Extract this package to a folder you can write to.
2. Run PdfConverter.exe.
3. Configure optional external tools in Settings when needed.

Optional external components:
- A compatible 64-bit PDFium DLL for PDF rendering and OCR input.
- Tesseract with the required language data for OCR.
- LibreOffice for legacy .doc export.

These components are not bundled, installed or downloaded by the application.
See README.md for detailed prerequisites and current limitations.
'@ | Set-Content -Path (Join-Path $packageDir 'PACKAGE-README.txt') -Encoding UTF8

if (Test-Path -LiteralPath $archivePath) { Remove-Item -LiteralPath $archivePath -Force }
Compress-Archive -Path (Join-Path $packageDir '*') -DestinationPath $archivePath -Force
if (-not (Test-Path -LiteralPath $archivePath -PathType Leaf)) {
    throw 'Windows package archive was not created.'
}
$archive = [System.IO.Compression.ZipFile]::OpenRead($archivePath)
try {
    $required = @('PdfConverter.exe', 'README.md', 'LICENSE', 'PACKAGE-README.txt')
    foreach ($name in $required) {
        if (-not ($archive.Entries | Where-Object { $_.FullName -eq $name })) {
            throw "Release archive is missing required entry: $name"
        }
    }
} finally {
    $archive.Dispose()
}

Write-Host "Build complete: $executable" -ForegroundColor Green
Write-Host "Release package: $archivePath" -ForegroundColor Green

$ErrorActionPreference = 'Stop'
Write-Host 'Checking Rust toolchain...' -ForegroundColor Cyan
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw 'Cargo was not found. Install the stable Rust toolchain from https://rustup.rs/ and reopen PowerShell.'
}
rustup update stable
cargo check
if ($LASTEXITCODE -ne 0) { throw 'cargo check failed.' }
cargo build --release
if ($LASTEXITCODE -ne 0) { throw 'Release build failed.' }
Write-Host 'Build complete: target\release\PdfConverter.exe' -ForegroundColor Green

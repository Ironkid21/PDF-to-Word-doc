# PDF Converter (Rust / Windows)

An offline-first Windows desktop application project for converting digital, scanned and mixed PDFs into editable Word documents using two methods: Bilingual Table (`Color_Table`) and Word Conversion (`Color_Source`).

## Current implementation status

This repository is the **initial application foundation**, not the completed converter. It currently includes:

- Rust desktop window using egui + eframe.
- Five-stage wizard shell and dark visual theme.
- Standalone/LAN mode selection UI.
- PDF file selection, folder selection and drag/drop.
- Recursive folder scanning for PDFs.
- SHA-256 duplicate detection for PDFs added to the selection.
- Conversion-method selection UI.
- Initial job/result screen placeholders.

Not implemented yet: ZIP/nested ZIP extraction, OCR, PDF layout reconstruction, Word generation, genuine legacy `.doc` export, SQLite job history, background worker, LAN discovery/election/security and full cancellation/retry behaviours. The prototype processing/results screens do not perform conversions.

## Prerequisites

- Windows 10/11 (64-bit)
- Rust stable toolchain (rustup)
- Visual Studio Build Tools with the C++ workload (required by some native dependencies)

## Build

```powershell
rustup update stable
cargo check
cargo run
cargo build --release
```

## Notes

The PDF/OCR and document-export dependencies must be selected and validated before integrating them. In particular, genuine Word 97–2003 `.doc` output must be verified with representative documents before claiming compatibility. Do not treat a renamed `.docx` as a `.doc` file.

## Project decisions

See `docs/PRODUCT_REQUIREMENTS.md`, `docs/ARCHITECTURE.md`, `docs/TECHNICAL_ROADMAP.md` and `docs/KNOWN_LIMITATIONS.md`.

## Publish to GitHub

Create an empty GitHub repository, then run PowerShell from this project folder:

```powershell
.\scripts\publish-to-github.ps1 -RemoteUrl "https://github.com/YOUR-USERNAME/YOUR-REPOSITORY.git"
```

Do not include passwords, API keys, private PDFs or generated output in the repository.

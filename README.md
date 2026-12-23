# PDF to Word

A Windows-first, offline-capable desktop application for converting PDFs into editable Word documents. Built with Rust, egui/eframe and a page-oriented conversion pipeline.

> **Development status:** This application is still under development and has not yet completed final Windows acceptance testing. Do not treat the current branch as a production release.

## Current capabilities

- Standalone conversion and LAN host/client workflows.
- PDF, folder and ZIP intake, with bounded submission and sequential FIFO processing.
- Native editable **DOCX** output for Color_Table and Color_Source, generated without Microsoft Word or LibreOffice.
- Bundled PDFium and Tesseract runtimes in the Windows package; the bundled OCR model is English.
- Optional multilingual OCR model downloads from a pinned Tesseract tessdata_fast revision, initiated only after explicit user consent in Settings.
- Per-page progress during PDF extraction, OCR and DOCX generation.
- Local job history, durable checkpoints and worker-process isolation.

## Important format limitation

The current build produces genuine editable **.docx** files. Native binary Word 97–2003 **.doc** generation is not implemented yet. The application does not rename DOCX or RTF data to a `.doc` extension and does not require LibreOffice as a workaround.

## Build from source

Requirements: Windows 10/11 x64, Rust stable (1.85 or later) and Visual Studio Build Tools with the C++ workload.

```powershell
cd pdf_converter
cargo build --release
```

The portable Windows package is assembled by the GitHub Actions workflow in `.github/workflows/windows-ci.yml`. It stages pinned PDFium and Tesseract runtimes, verifies their SHA-256 checksums and includes the corresponding third-party license notices.

The package requires no separate Word, LibreOffice, PDFium or Tesseract installation. Additional OCR language models can be downloaded from Settings when an internet connection is available; conversion itself remains offline.

## Project documentation

- [Desktop design specification](DESIGN.md)
- [Application README and developer notes](pdf_converter/README.md)
- [Product requirements](pdf_converter/docs/PRODUCT_REQUIREMENTS.md)
- [Architecture](pdf_converter/docs/ARCHITECTURE.md)
- [Technical roadmap](pdf_converter/docs/TECHNICAL_ROADMAP.md)
- [Known limitations](pdf_converter/docs/KNOWN_LIMITATIONS.md)
- [Acceptance test plan](pdf_converter/docs/ACCEPTANCE_TEST_PLAN.md)


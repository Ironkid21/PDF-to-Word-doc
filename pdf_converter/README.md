# PDF Converter (Rust / Windows)

An offline-first Windows desktop application project for converting digital, scanned and mixed PDFs into editable Word documents using two methods: Bilingual Table (`Color_Table`) and Word Conversion (`Color_Source`).

## Current implementation status

This repository is the **initial application foundation**, not the completed converter. It currently includes:

- Rust desktop window using egui + eframe.
- Five-stage wizard shell and dark visual theme.
- Standalone/LAN mode selection UI.
- PDF file selection, folder selection and drag/drop.
- Submission-item accounting: each selected PDF, folder or ZIP counts as one item toward the 30-item limit; only one ZIP is accepted per submission.
- Recursive folder scanning that expands nested PDFs into the processing list without counting each discovered PDF as a separate selected item.
- SHA-256 duplicate detection across discovered PDFs.
- Initial pure-Rust PDF inspection module using lopdf: page-by-page selectable-text extraction with a per-page decompression bound, inherited MediaBox/CropBox/rotation inspection, and embedded image XObject metadata.
- The PDF reader reports digital-text, image-based OCR-candidate, mixed and uncertain page classifications, and streams one extracted page at a time to a callback.
- Initial OCR adapter detects an existing Tesseract installation, inventories installed language packs, and can OCR a supplied page image into text plus word bounding boxes using TSV output. It does not download or install Tesseract or language packs.
- Optional PDFium renderer binds to a user-selected native DLL at runtime, renders pages sequentially into short-lived temporary PNGs and allows only selected OCR-candidate pages to be rasterized.
- OCR pipeline connects the PDF page classifier to PDFium and Tesseract: image-based, mixed, uncertain and no-extractable-text pages are candidates; digital-text-only pages are skipped.
- Shared page-oriented document-layout model for both output methods, with text spans/styles, source provenance, page geometry, image inventory, table/cell and column structures, reading-order fields and OCR bounds.
- Disk-backed page-layout spool: each page model is written to temporary JSON and reloaded one page at a time for OCR enrichment, rather than retaining every page's extracted content in RAM.
- Resilient OCR reporting: individual page rendering or recognition failures can create a visible page warning placeholder and continue processing later pages. Missing OCR language packs remain configuration errors requiring user action.
- Recursive ZIP and nested ZIP extraction in archive order, with PDF-only extraction into a temporary job workspace.
- ZIP safeguards for unsafe entry paths, symbolic links, damaged entries and low free disk space. Unsupported archive file types are skipped and reported.
- ZIP password prompt and decryption for encrypted entries using traditional ZIP encryption and AES; wrong-password retry, skip-protected-archive and cancel actions.
- Separate password prompts for protected nested ZIPs. Passwords are held temporarily in zeroizing memory buffers and are never saved to disk, job history or logs.
- Conversion-method selection UI.
- Initial job/result screen placeholders.

Not implemented yet: settings UI for selecting and validating the PDFium DLL/Tesseract executable, automatic page-level language detection, OCR language-pack permission/download workflow, PDF glyph/text coordinates and character-level font/colour extraction, reliable digital/OCR interleaving in natural reading order, mapping raster OCR coordinates back into PDF coordinates including rotated pages, vector-shape analysis, table and column detection, full layout reconstruction, Word generation, genuine legacy `.doc` export, SQLite job history, background worker, LAN discovery/election/security and full cancellation/retry behaviours. The prototype processing/results screens do not perform conversions.

## Prerequisites

- Windows 10/11 (64-bit)
- Rust stable toolchain (rustup)
- Visual Studio Build Tools with the C++ workload (required by some native dependencies)
- Rust stable 1.85 or later (required by the current PDF parser dependency)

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

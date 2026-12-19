# PDF Converter (Rust / Windows)

An offline-first Windows desktop application project for converting digital, scanned and mixed PDFs into editable Word documents using two methods: Bilingual Table (Color_Table) and Word Conversion (Color_Source).

## Current implementation status

This repository is under active development. It is **not yet a completed PDF-to-Word converter**.

Implemented foundation and engine components:

- Rust desktop window using egui + eframe, with a five-stage wizard and dark theme.
- Standalone/LAN mode selection UI.
- File selection, drag-and-drop, recursive folder selection and one-ZIP submission validation.
- Submission-item accounting: each selected PDF, folder or ZIP counts as one item toward the 30-item limit; only one ZIP is accepted per submission.
- Recursive folder and nested ZIP discovery, preserving deterministic processing order and ZIP archive order.
- Safe ZIP extraction with path/link checks, disk-space checks, damaged nested-archive handling, traditional ZIP and AES password prompts, retry, skip and cancel flows.
- SHA-256 duplicate detection across discovered PDFs.
- First-pass PDF inspection with lopdf: selectable-text extraction page by page, inherited MediaBox/CropBox/rotation, embedded image XObject inventory and digital/image-based/mixed/uncertain page classification.
- Optional PDFium renderer that binds to a user-selected native DLL, rasterizes selected pages one at a time and does not download or install native libraries.
- Tesseract adapter that detects an existing installation, inventories installed language packs and returns OCR text and word boxes from TSV output. No automatic downloads or installations.
- Candidate-page OCR pipeline that targets image-based, mixed and uncertain pages while skipping pages confidently identified as digital-text-only.
- Shared page-oriented document-layout model for text spans/styles, provenance, geometry, image inventory, tables, columns, reading-order fields and OCR bounds.
- Temporary disk-backed page-layout spool that reloads one page at a time for OCR enrichment.
- Resilient page-level OCR/render failure handling, including a visible placeholder and continuation with later pages.
- Settings window for selecting an existing PDFium DLL and Tesseract executable, viewing detected language packs, setting fallback OCR language codes and changing the output directory. Settings store paths and preferences only.
- Streaming OOXML/DOCX generators write the package ZIP and main document XML directly to a temporary file rather than building a document-wide DOCX object tree.
  - Color_Table: one-column Word table with one row per detected sentence; sentence segmentation is performed page by page and retains styled text spans available in the layout model.
  - Color_Source: editable page-based Word document with page dimensions and rotation where available, paragraphs, supported text-run formatting and modelled tables; page models are loaded one at a time.
- DOCX package validation checks for required OOXML package entries. Output is moved into place only after the ZIP package has been finished; existing output files are not overwritten.

## Important output distinction

The current generators create **intermediate .docx files**, not legacy Word 97–2003 .doc files. The application deliberately rejects a .doc extension at this stage; it never renames a DOCX file and presents it as a DOC file.

The genuine .doc export stage still needs to be implemented and tested against locally available office-conversion software. That software must not be downloaded or installed without the user's explicit permission.

## Not implemented yet

- Production integration of the DOCX generators into the Processing/Results wizard flow.
- Genuine legacy Word 97–2003 .doc export and its compatibility tests.
- PDF glyph coordinates, character-level font/colour extraction and precise element positioning.
- Natural reading-order interleaving of selectable PDF text and OCR text, including robust duplicate suppression.
- Raster-to-PDF coordinate mapping for OCR boxes, including rotated pages.
- Reliable multi-column detection, table detection from raw PDF pages, embedded-image byte extraction and placement, vector-object reconstruction, headers/footers and full layout fidelity.
- Automatic page-level language detection and user-approved OCR language-pack installation flow.
- SQLite Job History, persistent queue, worker process, full cancellation/retry lifecycle and LAN discovery/election/authentication/transfer.
- A complete conversion workflow in the desktop UI. Processing and Results remain prototype screens.

## Prerequisites

- Windows 10/11 (64-bit)
- Rust stable toolchain (Rust 1.85 or later)
- Visual Studio Build Tools with the C++ workload (required by some native dependencies)
- An existing compatible 64-bit PDFium DLL for PDF page rendering (select it in Settings; no DLL is bundled)
- An existing Tesseract installation with the required language data for OCR (select/detect it in Settings)

The application does not install or download PDFium, Tesseract or language packs automatically.

## Build

```powershell
rustup update stable
cargo check --all-targets
cargo test --all-targets
cargo run
cargo build --release
```

## Notes

Both Word generators produce editable DOCX intermediates and stream the OOXML package to disk page by page. Color_Table still materializes the current page's spans and sentence list while segmenting that page, so unusually dense single pages can temporarily use more memory than ordinary pages. Exact visual reproduction is not guaranteed yet: the current PDF extraction stage does not provide all element coordinates, font runs, image bytes or table geometry required for high-fidelity reconstruction. Those fields remain explicitly unknown rather than fabricated.

## Project decisions

See docs/PRODUCT_REQUIREMENTS.md, docs/ARCHITECTURE.md, docs/TECHNICAL_ROADMAP.md and docs/KNOWN_LIMITATIONS.md.

## Publish to GitHub

Create an empty GitHub repository, then run PowerShell from this project folder:

```powershell
.\scripts\publish-to-github.ps1 -RemoteUrl "https://github.com/YOUR-USERNAME/YOUR-REPOSITORY.git"
```

Do not include passwords, API keys, private PDFs or generated output in the repository.
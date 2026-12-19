# Technical Roadmap

## Preferred candidates (not all validated)
- GUI: egui + eframe.
- PDF structure and first-pass extraction: lopdf 0.48 with default features disabled for sequential parsing, page text extraction, inherited page boxes/rotation and image XObject metadata.
- PDF rendering: pdfium-render 0.9.7 with runtime-bound Pdfium DLL. The wrapper renders one page at a time to a temporary PNG and can filter to only pages that require OCR. The native PDFium DLL is not bundled or downloaded; a user-selected path is required.
- OCR: Tesseract 5 through a Rust-managed external process. Detect existing installs and installed language packs; never download or install OCR resources without explicit user permission. The resilient OCR pipeline connects selected PDFium page renders to Tesseract TSV word-box extraction, continues after individual page failures and distinguishes missing language configuration from recoverable page failures.
- Intermediate representation: shared page-oriented document layout model; one JSON page is spooled and reloaded at a time to limit RAM. It models text spans/styles, image inventory, tables, columns, geometry, provenance and OCR boxes.
- Archive: zip crate plus custom safe recursive archive manager.
- Hashing: SHA-256.
- Storage: SQLite via rusqlite.
- Async/network: Tokio, Axum, Rustls.
- Discovery: mDNS/DNS-SD (prototype mdns-sd and manual IP fallback).
- Logging: tracing.
- DOCX: evaluate Rust DOCX libraries.
- Legacy DOC: validate LibreOffice headless conversion from editable DOCX.

## Validation gates
1. PDF extraction prototype: first-pass page text, page geometry and image inventory is present; a page-oriented model and disk spool are present. Next validate glyph coordinates, fonts, colours, vector objects, rotated-page coordinate mapping and natural reading order.
2. OCR prototype: scanned/mixed/multilingual pages within 8 GB RAM.
3. DOCX-to-DOC prototype: genuine `.doc` output with tables, images, sections and formatting.
4. Worker prototype: processing continues after GUI exit.
5. LAN prototype: discovery, authentication, host lease, takeover and reconnect.

## Development phases
1. Desktop shell and state model.
2. File intake and safe recursive archive handling.
3. Queue, job lifecycle, cancellation, retry and SQLite history.
4. PDF parsing/rendering and page classification.
5. OCR, language detection, PDF/OCR text merging, and full layout reconstruction.
6. Color_Table and Color_Source generation; legacy DOC export.
7. Background worker and LAN host/client.
8. Validation, performance, security and Windows packaging.

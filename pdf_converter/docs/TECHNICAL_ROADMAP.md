# Technical Roadmap

## Preferred candidates (not all validated)
- GUI: egui + eframe.
- PDF: PDFium via pdfium-render; evaluate lopdf for complementary structural inspection.
- OCR: Tesseract 5, initially invoked as a managed external process.
- Archive: zip crate plus custom safe recursive archive manager.
- Hashing: SHA-256.
- Storage: SQLite via rusqlite.
- Async/network: Tokio, Axum, Rustls.
- Discovery: mDNS/DNS-SD (prototype mdns-sd and manual IP fallback).
- Logging: tracing.
- DOCX: evaluate Rust DOCX libraries.
- Legacy DOC: validate LibreOffice headless conversion from editable DOCX.

## Validation gates
1. PDF extraction prototype: text, coordinates, fonts, colours and images.
2. OCR prototype: scanned/mixed/multilingual pages within 8 GB RAM.
3. DOCX-to-DOC prototype: genuine `.doc` output with tables, images, sections and formatting.
4. Worker prototype: processing continues after GUI exit.
5. LAN prototype: discovery, authentication, host lease, takeover and reconnect.

## Development phases
1. Desktop shell and state model.
2. File intake and safe recursive archive handling.
3. Queue, job lifecycle, cancellation, retry and SQLite history.
4. PDF parsing/rendering and page classification.
5. OCR, language detection and layout model.
6. Color_Table and Color_Source generation; legacy DOC export.
7. Background worker and LAN host/client.
8. Validation, performance, security and Windows packaging.

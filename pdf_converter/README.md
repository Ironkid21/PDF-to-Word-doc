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
- First-pass PDF inspection with lopdf: selectable-text extraction page by page, inherited MediaBox/CropBox/rotation, embedded image XObject inventory and digital/image-based/mixed/uncertain page classification. Supported DCT/JPEG streams are retained as original bytes within a per-image size limit. Repeated `Do` invocations are represented as separate page-local image instances in content-stream order.
- Conservative position-aware PDF text extraction for supported horizontal text operators, using lopdf's font encodings/ToUnicode maps and retaining line-origin anchors plus font height in PDF user space. The positioned text is accepted only when its decoded content matches the standard extractor; otherwise the established text-only fallback is retained.
- First-pass layout reconstruction for positioned selectable text: groups nearby lines into editable paragraph blocks and detects recurring, clearly separated left-edge groups as columns. The pass uses only known line anchors/font heights and does not fabricate glyph widths or table geometry. Single-flow pages retain no synthetic column metadata; column regions are emitted only when multiple columns are detected.
- Optional PDFium renderer that binds to a user-selected native DLL, rasterizes selected pages one at a time and does not download or install native libraries.
- Tesseract adapter that detects an existing installation, inventories installed language packs and returns OCR text and word boxes from TSV output. No automatic downloads or installations.
- Candidate-page OCR pipeline that targets image-based, mixed and uncertain pages while skipping pages confidently identified as digital-text-only.
- Shared page-oriented document-layout model for text spans/styles, provenance, geometry, image inventory, tables, columns, reading-order fields and OCR bounds.
- Temporary disk-backed page-layout spool that reloads one page at a time for OCR enrichment.
- Resilient page-level OCR/render failure handling, including a visible placeholder and continuation with later pages.
- Settings window for selecting existing PDFium, Tesseract and LibreOffice executables, viewing detected OCR language packs, setting fallback OCR language codes and changing the output directory. Settings store local paths/preferences, not passwords.
- Streaming OOXML/DOCX generators write the package ZIP and main document XML directly to a temporary file rather than building a document-wide DOCX object tree. Unique embedded JPEG payloads are staged in a temporary disk-backed spool and copied into the ZIP as streams, avoiding retention of all document image bytes in RAM.
  - Color_Table: one-column Word table with one row per detected sentence; sentence segmentation is performed page by page and retains styled text spans available in the layout model.
  - Color_Source: editable page-based Word document with page dimensions and rotation where available, paragraphs, supported text-run formatting, modelled tables and supported embedded JPEG images. Simple axis-aligned image `Do`/`cm` placements are mapped to page-relative Word anchors, including repeated invocations of the same XObject. Repeated instances reuse one embedded JPEG media part; unsupported transforms retain an inline fallback. Page models are loaded one at a time.
- DOCX package validation checks for required OOXML package entries. Output is moved into place only after the ZIP package has been finished; existing output files are not overwritten.
- Legacy Word export module validates an existing LibreOffice executable and converts an intermediate DOCX through LibreOffice's Word 97–2003 Writer filter. It checks the resulting OLE Compound File header and refuses to rename DOCX data as .doc.
- Unified output API accepts the selected Color_Table or Color_Source method, creates a temporary intermediate DOCX, exports the final .doc and cleans the intermediate workspace. It also suggests sanitized Windows-safe output filenames.
- A supervised worker process now runs conversion separately from the GUI, streams JSON Lines progress/output/error events, supports cooperative cancellation, enforces a 12-hour runtime limit and terminates an unresponsive child after a 10-second cancellation grace period.
- LAN mode provides Host and Client roles. Hosts advertise through UDP discovery on port 39210 and accept authenticated PDF submissions on TCP port 39211. Clients can discover hosts, enter a pairing code, select conversion methods and submit PDFs; the host processes jobs sequentially through its worker.
- LAN input and output files are streamed in 64 KiB chunks and SHA-256 verified. Converted outputs are retained on the host under local application data before transfer. Results are sent over the original connection when available; clients can reconnect with the job ID and retrieve retained results after a dropped connection.
- SQLite Job History stores job IDs, selected mode/methods, input filenames and paths, per-file status/events, output paths, warnings/errors and final counts. Cancelled jobs and unfinished file records are marked Cancelled. It does not store PDF contents, OCR text or passwords.
- Generated Word files are organised under `Job_<job-id>/Bilingual Table` and/or `Job_<job-id>/Word Conversion`, depending on the selected methods. Existing files are never overwritten; collisions receive a numeric suffix.
- The Job History window shows recent jobs and event details. Deleting a history record leaves generated Word files untouched. Startup recovery marks unfinished jobs from a prior app session as Interrupted, protected by a single-instance recovery lock.

## Important output distinction

The Word generators create editable intermediate **.docx** files. A separate legacy exporter can turn those into genuine binary Word 97–2003 **.doc** files when a compatible LibreOffice installation already exists on the computer and has been selected or detected in Settings. LibreOffice is never downloaded or installed by the application.

The .doc validation currently verifies the OLE Compound File header and minimum header size. This is a format-signature check, not a full parser of every Word binary stream, and a real-world Word/LibreOffice round-trip test is still required.

## Not implemented yet

- A LAN host currently retains completed outputs across client connection loss, but queued/in-progress host jobs are not yet recovered automatically after the host application itself exits or crashes.
- LAN pairing currently authenticates the client with an HMAC challenge-response, but the TCP file stream is not encrypted. Use only on a trusted private network; transport encryption and pairing-attempt rate limiting remain outstanding.
- LAN host/client behaviour still requires Windows firewall validation and real two-computer acceptance testing. Allow inbound TCP 39211 and UDP 39210 on the trusted Private network profile only; do not expose them on Public networks.
- Worker process crash restart is not yet automatic; timeout, cooperative cancellation and forced termination are implemented.
- Character/glyph-level coordinates and font/colour extraction, measured text widths, rotated-page coordinate mapping and precise text positioning. Current positioned text records line-origin anchors only; unsupported transforms and rotated pages deliberately use the standard text-only fallback.
- Natural reading-order interleaving of selectable PDF text and OCR text, including robust duplicate suppression.
- Raster-to-PDF coordinate mapping for OCR boxes, including rotated pages.
- Nested Form XObject image placement, rotated/sheared/mirrored image transforms, non-JPEG image decoding, vector-object reconstruction, headers/footers and full layout fidelity. Image placement supports repeated simple axis-aligned invocations of a page-resource image XObject on an unrotated page; nested forms and unsupported transforms remain on conservative fallback paths. Original PDF paint order across text and image objects is not retained; positioned images are placed behind editable text to avoid obscuring it.
- Automatic page-level language detection and user-approved OCR language-pack installation flow.
- Persistent queue resume/recovery, independent worker process, pause/timeout/retry lifecycle and LAN discovery/election/authentication/transfer.
- The worker and DOC exporter still need real acceptance testing on Windows using installed PDFium, Tesseract and LibreOffice with representative digital, scanned and mixed PDFs. CI tests validate compilation and unit behaviour, not actual Office rendering or Word round trips. The image-position regression tests verify generated OOXML coordinates, but visual alignment still requires opening representative output in Microsoft Word or LibreOffice. Cancellation is cooperative and cannot interrupt an active OCR pass or LibreOffice export; closing the app still interrupts in-progress work.

## Prerequisites

- Windows 10/11 (64-bit)
- Rust stable toolchain (Rust 1.85 or later)
- Visual Studio Build Tools with the C++ workload (required by some native dependencies)
- An existing compatible 64-bit PDFium DLL for PDF page rendering (select it in Settings; no DLL is bundled)
- An existing Tesseract installation with the required language data for OCR (select/detect it in Settings)
- An existing LibreOffice installation for legacy .doc export (select/detect soffice.exe or soffice.com in Settings)

The application does not install or download PDFium, Tesseract, OCR language packs or LibreOffice automatically.

## Build

```powershell
rustup update stable
cargo check --all-targets
cargo test --all-targets
cargo run
cargo build --release
```

## Notes

Both Word generators produce editable DOCX intermediates and stream the OOXML package to disk page by page. Color_Table writes sentence rows incrementally instead of retaining the full sentence collection, but its current-page styled text and character scan remain in memory; unusually dense single pages can still use more memory than ordinary pages. Color_Source disk-spools unique JPEG payloads and streams them into the package, rather than keeping every image byte array resident until ZIP completion. Exact visual reproduction is not guaranteed: the current PDF extraction stage does not provide all glyph coordinates, font runs, image encodings or table geometry required for high-fidelity reconstruction. Those fields remain explicitly unknown rather than fabricated.

## Project decisions

See docs/PRODUCT_REQUIREMENTS.md, docs/ARCHITECTURE.md, docs/TECHNICAL_ROADMAP.md, docs/KNOWN_LIMITATIONS.md and docs/ACCEPTANCE_TEST_PLAN.md.

## Publish to GitHub

Create an empty GitHub repository, then run PowerShell from this project folder:

```powershell
.\scripts\publish-to-github.ps1 -RemoteUrl "https://github.com/YOUR-USERNAME/YOUR-REPOSITORY.git"
```

Do not include passwords, API keys, private PDFs or generated output in the repository.
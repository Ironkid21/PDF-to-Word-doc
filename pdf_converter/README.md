# PDF Converter (Rust / Windows)

An offline-first Windows desktop application project for converting digital, scanned and mixed PDFs into editable Word documents using two methods: Bilingual Table (Color_Table) and Word Conversion (Color_Source).

## Current implementation status

This repository is under active development. It is **not yet a completed PDF-to-Word converter**.

Implemented foundation and engine components:

- Rust desktop window using egui + eframe, with a four-step conversion wizard and a Scale-inspired cool dark theme.
- Standalone/LAN mode selection UI.
- File selection, drag-and-drop, recursive folder selection and one-ZIP submission validation.
- Submission-item accounting: each selected PDF, folder or ZIP counts as one item toward the 30-item limit; only one ZIP is accepted per submission.
- Recursive folder and nested ZIP discovery, preserving deterministic processing order and ZIP archive order.
- Safe ZIP extraction with path/link checks, disk-space checks, damaged nested-archive handling, traditional ZIP and AES password prompts, retry, skip and cancel flows.
- SHA-256 duplicate detection across discovered PDFs.
- First-pass PDF inspection with lopdf: selectable-text extraction page by page, inherited MediaBox/CropBox/rotation, embedded image XObject inventory and digital/image-based/mixed/uncertain page classification. Supported DCT/JPEG streams are retained as original bytes within a per-image size limit. Repeated `Do` invocations are represented as separate page-local image instances in content-stream order.
- Conservative position-aware PDF text extraction for supported horizontal text operators, using lopdf's font encodings/ToUnicode maps and retaining line-origin anchors plus font height in PDF user space. The positioned text is accepted only when its decoded content matches the standard extractor; otherwise the established text-only fallback is retained.
- First-pass layout reconstruction for positioned selectable text: groups nearby lines into editable paragraph blocks and detects recurring, clearly separated left-edge groups as columns. The pass uses only known line anchors/font heights and does not fabricate glyph widths or table geometry. Single-flow pages retain no synthetic column metadata; column regions are emitted only when multiple columns are detected.
- PDFium renderer that loads the compatible DLL bundled beside the portable Windows executable (or a user-selected DLL), rasterizes selected pages one at a time and runs fully offline.
- Tesseract adapter that prefers the portable runtime bundled with the Windows package, explicitly locates its tessdata directory, inventories language packs and returns OCR text and word boxes from TSV output. The package includes English; missing selected models can be downloaded only after the user clicks the explicit Settings consent button.
- Candidate-page OCR pipeline that targets image-based, mixed and uncertain pages while skipping pages confidently identified as digital-text-only.
- Shared page-oriented document-layout model for text spans/styles, provenance, geometry, image inventory, tables, columns, reading-order fields and OCR bounds.
- Temporary disk-backed page-layout spool that reloads one page at a time for OCR enrichment.
- Resilient page-level OCR/render failure handling, including a visible placeholder and continuation with later pages.
- Settings window for overriding PDFium/Tesseract runtime paths, viewing detected OCR language packs, setting fallback OCR language codes, explicitly downloading missing OCR models and changing the output directory. The portable release loads bundled runtimes automatically. Word DOCX export does not require an office suite.
- Streaming OOXML/DOCX generators write the package ZIP and main document XML directly to a temporary file rather than building a document-wide DOCX object tree. Unique embedded JPEG payloads are staged in a temporary disk-backed spool and copied into the ZIP as streams, avoiding retention of all document image bytes in RAM.
  - Color_Table: one-column Word table with one row per detected sentence; sentence segmentation is performed page by page and retains styled text spans available in the layout model.
  - Color_Source: editable page-based Word document with page dimensions and rotation where available, paragraphs, supported text-run formatting, modelled tables and supported embedded JPEG images. Simple axis-aligned image `Do`/`cm` placements are mapped to page-relative Word anchors, including repeated invocations of the same XObject. Repeated instances reuse one embedded JPEG media part; unsupported transforms retain an inline fallback. Page models are loaded one at a time.
- DOCX package validation checks for required OOXML package entries. Output is moved into place only after the ZIP package has been finished; existing output files are not overwritten.
- The worker reports per-page PDF extraction, OCR and DOCX-writing activity instead of leaving the progress indicator static during long conversion stages. It writes final editable `.docx` files directly through the in-process streaming OOXML writer for both Color_Table and Color_Source. It does not launch or require Microsoft Word, LibreOffice or another office application.
- The former LibreOffice-backed `.doc` exporter is not used by the conversion pipeline. Genuine offline binary `.doc` generation remains an open engineering requirement; no `.doc` extension is used for DOCX data.
- A supervised worker process now runs conversion separately from the GUI, streams JSON Lines progress/output/error events, supports cooperative cancellation, enforces a 12-hour runtime limit and terminates an unresponsive child after a 10-second cancellation grace period.
- LAN mode provides Host and Client roles. Hosts advertise through UDP discovery on port 39210 and accept authenticated PDF submissions on TCP port 39211. Clients can discover hosts, enter a pairing code, select conversion methods and submit PDFs; the host processes jobs sequentially through its worker.
- LAN input and output files are streamed in 64 KiB chunks and SHA-256 verified. Converted outputs are retained on the host under local application data before transfer. Results are sent over the original connection when available; clients can reconnect with the job ID and retrieve retained results after a dropped connection.
- SQLite Job History stores job IDs, selected mode/methods, input filenames and paths, per-file status/events, output paths, warnings/errors and final counts. Cancelled jobs and unfinished file records are marked Cancelled. It does not store PDF contents, OCR text or passwords.
- Generated Word files are organised under `Job_<job-id>/Bilingual Table` and/or `Job_<job-id>/Word Conversion`, depending on the selected methods. Existing files are never overwritten; collisions receive a numeric suffix.
- The Job History window shows recent jobs and event details. Deleting a history record leaves generated Word files untouched. Startup recovery marks unfinished jobs from a prior app session as Interrupted, protected by a single-instance recovery lock.

## Important output distinction

Both selected conversion methods currently generate final editable **.docx** files directly and fully offline. LibreOffice and Microsoft Word are not required. Genuine binary Word 97–2003 **.doc** output is not yet available. It must be implemented and validated as a real Compound File Binary document with valid Word streams and round-trip fixtures; the application must never disguise DOCX or RTF bytes by changing the file extension.

## Remaining limitations and acceptance work

- LAN transport uses an Argon2id-derived pairing-code PSK and the Noise_NNpsk0_25519_ChaChaPoly_BLAKE2s handshake. All TCP application records are encrypted and authenticated, with replay/tamper protection and no plaintext fallback (protocol v2).
- Verified LAN uploads are atomically retained on the host. Host startup reconciles uploads that predate worker-history creation; interrupted host jobs can be resumed from Job History using durable inputs and SQLite checkpoints. Completed results remain available for reconnect/download by job ID.
- LAN host/client behaviour still requires Windows firewall validation and real two-computer acceptance testing. Allow inbound TCP 39211 and UDP 39210 on the trusted Private network profile only; do not expose them on Public networks.
- Worker process crash recovery permits up to two automatic restarts using verified SQLite checkpoints. Windows crash-injection and edge-case idempotency validation remain pending.
- Rotated/skewed PDF text matrices, unsupported CMaps, vertical writing, mixed-font line positioning and fonts without usable width metrics still use conservative editable-paragraph fallbacks. Exact glyph placement and visual reproduction in Word/LibreOffice remain subject to manual review.
- Complex reading-order layouts such as spanning headings, sidebars and mixed column flows remain heuristic. Irregular tables, merged cells, precise borders/row sizing, vector graphics, headers/footers, backgrounds and watermarks are not fully reconstructed.
- Rotated, sheared, mirrored or otherwise unsupported image transforms and non-JPEG image decoding are not implemented; unsupported placements use conservative fallback paths where possible.
- Optional OCR model downloads require an internet connection and Windows curl.exe. They are never automatic; the user must explicitly request each download from Settings. Normal conversion remains offline.
- ZIP resume rebuilds extracted members from the original archive and verifies member order, names and SHA-256 before restoring checkpoints. Worker process recovery allows up to two automatic restarts; interrupted LAN-host jobs can be resumed from Job History.
- The worker still needs real acceptance testing on Windows using PDFium and Tesseract with representative digital, scanned and mixed PDFs. CI tests validate compilation and unit behaviour, not actual Word rendering or round trips. Visual alignment requires opening representative DOCX output in a compatible Word viewer.

## Prerequisites

- Windows 10/11 (64-bit)
- Rust stable toolchain (Rust 1.85 or later) and Visual Studio Build Tools with the C++ workload to build from source.
- The portable Windows release package includes a pinned compatible PDFium DLL and Tesseract 5.5.3 with the English OCR model. No separate PDFium, Tesseract or office-suite installation is required to run that package.
- Additional OCR language models are not bundled in the current package. The Settings page can download selected models from a pinned Tesseract tessdata_fast revision after explicit user consent.

The Windows package is assembled by CI from pinned upstream runtime versions. Native DOCX generation and the bundled English OCR path are offline after the package has been downloaded.

## Build

```powershell
rustup update stable
cargo check --all-targets
cargo test --all-targets
cargo run
cargo build --release
```

## Notes

Both Word generators produce final editable DOCX outputs and stream the OOXML package to disk page by page. Color_Table writes sentence rows incrementally instead of retaining the full sentence collection, but its current-page styled text and character scan remain in memory; unusually dense single pages can still use more memory than ordinary pages. Color_Source disk-spools unique JPEG payloads and streams them into the package, rather than keeping every image byte array resident until ZIP completion. Exact visual reproduction is not guaranteed: the current PDF extraction stage does not provide all glyph coordinates, font runs, image encodings or table geometry required for high-fidelity reconstruction. Those fields remain explicitly unknown rather than fabricated.

## Project decisions

See DESIGN.md for the visual system, plus docs/PRODUCT_REQUIREMENTS.md, docs/ARCHITECTURE.md, docs/TECHNICAL_ROADMAP.md, docs/KNOWN_LIMITATIONS.md and docs/ACCEPTANCE_TEST_PLAN.md.

## Publish to GitHub

Create an empty GitHub repository, then run PowerShell from this project folder:

```powershell
.\scripts\publish-to-github.ps1 -RemoteUrl "https://github.com/YOUR-USERNAME/YOUR-REPOSITORY.git"
```

Do not include passwords, API keys, private PDFs or generated output in the repository.
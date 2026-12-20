# Technical Roadmap

## Preferred components and current status

- GUI: egui + eframe.
- PDF structure and first-pass extraction: lopdf 0.48 with sequential page parsing, selectable text extraction, inherited page boxes/rotation, image XObject metadata and bounded page-content parsing for page-resource image invocations. Simple axis-aligned repeated invocations are recorded independently in content-stream order.
- PDF rendering: pdfium-render 0.9.7 with runtime-bound Pdfium DLL. The wrapper renders selected pages one at a time; the user must supply a compatible native library.
- OCR: Tesseract through a Rust-managed external process. Existing installations and installed language packs are detected. The resilient page OCR pipeline reports individual page failures and continues; missing language resources remain user-action errors.
- Shared intermediate model: page-oriented document model with text spans/styles, source provenance, page geometry, image inventory, tables, columns, reading-order fields and OCR boxes.
- Layout storage: one JSON page model at a time in a temporary disk-backed workspace.
- Word generation: in-repository streaming OOXML writer builds editable DOCX package parts with zip::ZipWriter. It emits document XML directly to the temporary ZIP file and loads one page model at a time. Color_Table emits sentence rows incrementally through a callback rather than retaining a page-wide sentence collection; the current page's styled character scan remains page-scoped. Color_Source emits page sections, text runs, modelled tables and supported embedded JPEG images. Axis-aligned page-resource image invocations become separate page-relative Word drawings; repeated instances reuse one JPEG media part. Unique JPEG payloads are spooled to a temporary disk workspace and streamed into the final ZIP after document XML, avoiding document-wide image-byte retention in RAM. This is not legacy DOC export.
- Archive: zip crate plus custom safe recursive archive manager.
- Hashing: SHA-256.
- Storage: SQLite via rusqlite stores local job metadata, selected methods, per-file status/events and output references in WAL mode. A startup session lock protects interrupted-job recovery; History deletion affects database records only. Filesystem stores inputs, temporary artefacts and generated Word documents.
- Async/network candidates: Tokio, Axum, Rustls.
- Discovery candidate: mDNS/DNS-SD with manual IP fallback.
- Logging: tracing.
- Legacy DOC export: implemented as a callable LibreOffice-backed module using the Writer filter named MS Word 97. The executable is selected/detected in Settings, conversion uses a unique headless user profile and temporary workspace, output is accepted only when OLE Compound File header fields are valid, and existing files are not overwritten. The method-to-output API is now called by the standalone FIFO background worker for Color_Table and Color_Source. A live conversion/Word round-trip acceptance test is still outstanding. The application does not download or install LibreOffice.

## Validation gates

1. PDF extraction: page text, page geometry, image inventory and bounded page-resource image invocation records are present; line-origin anchors, per-encoded-character start positions and advances, PDF text-matrix/text-line-matrix movement, font size, PDF BaseFont names, conservative bold/italic naming hints, DeviceGray/DeviceRGB/DeviceCMYK text fill colours and measured horizontal advances for supported simple fonts and Identity-H Type 0/CID fonts are retained. Other Type 0 CMaps and vertical writing still require dedicated handling. Repeated axis-aligned page image invocations are retained independently. A conservative first-pass layout reconstruction now groups adjacent lines into paragraphs and detects recurring separated left-edge groups as columns. Nested Form XObjects are now traversed with cumulative transforms and bounded recursion/decompression; per-character positions are retained in the page model and applied to editable Word text as glyph-level runs with measured horizontal tab stops. Original source-line-to-paragraph mappings survive layout reconstruction. Validate the generated layout visually in Word/LibreOffice and continue with mixed-font lines, rotated-page mapping, tables and mixed PDF/OCR reading order.
2. OCR: Tesseract adapter and page renderer are connected. OCR word rectangles are mapped from raster pixels back into PDF points after spatial reading-order reconstruction when page geometry is valid and the page is unrotated; rotated pages and pages without reliable geometry retain raster-space fallback. OCR/native text deduplication now uses normalized token coverage together with spatial overlap where both coordinate systems are available. Recognized Unicode writing systems are recorded, and a bundled offline language detector can label sufficiently long, reliable OCR lines only when the inferred language is among the user's selected OCR models. Simple aligned OCR tables can be reconstructed into editable table cells. Remaining validation includes real scanned/mixed multilingual PDFs, complex columns and tables, language identification within shared scripts, and 8 GB memory behaviour.
3. DOCX generation: page-streamed Color_Table and Color_Source OOXML writers are present. Color_Source emits editable glyph-level runs at measured horizontal positions for supported horizontal PDF text, preserving original source-line mapping through paragraph reconstruction; unsupported or inconsistent glyph geometry falls back to the existing editable paragraph path. Unique JPEG payloads are now disk-spooled and streamed into the DOCX ZIP rather than retained as a document-wide collection of byte vectors. Automated coverage verifies glyph tab stops and separate Word anchors for repeated uses of one JPEG XObject while embedding its media part once. Remaining acceptance: visual output in Microsoft Word/LibreOffice, bounded memory on dense text/image pages, tables, styles, unsupported image fallbacks, page sections and genuine DOC round-trip.
4. DOCX-to-DOC: the LibreOffice-backed exporter and unified method-to-output API are connected to the standalone in-process worker; header checks reject invalid/renamed DOCX packages. Next validate on Windows with an existing LibreOffice installation and representative PDFs, then confirm opening/round-trip in Microsoft Word.
5. Worker and history: the standalone wizard uses an in-process FIFO background thread, reports progress/results/errors, and persists jobs/events/output references in SQLite. Previous-session Running jobs are marked Interrupted on app startup, protected by a session lock. Outputs are separated by job and conversion method. Cooperative cancellation is available at safe file/method checkpoints and is persisted as Cancelled in history. Failed document-export operations now receive one bounded retry, with retry events recorded in SQLite. Windows session-lock contention is normalized as an already-held lock. The worker executable entry point and JSON Lines request/event protocol are now implemented and covered by serialization tests. Remaining work: have the GUI launch and supervise this process, add process-level cancellation/timeouts and durable per-method resume state.
6. LAN: the desktop wizard now has host/client roles, UDP discovery and pairing-code entry. Clients stream PDFs to the host with bounded metadata and SHA-256 checks; the host dispatches each accepted job to the existing conversion worker and processes submissions sequentially. Converted outputs are copied to a durable per-job folder on the host before delivery. The client keeps the authenticated connection open while conversion runs and receives outputs automatically if that connection remains available. If it drops, the host retains the outputs and accepts an authenticated reconnect/download request using the job ID. Result manifests and transfers are size-bounded and filename-validated. Pairing authentication now temporarily rate-limits repeated failed attempts from the same peer. It does not encrypt the TCP payload; LAN transfer must not be described as encrypted. Windows firewall/network validation, transport encryption, restart recovery of an in-progress host job, automatic worker restart after an unexpected exit, and actual two-machine testing remain outstanding.

### LAN host networking and data handling

- Host TCP listener: port 39211.
- UDP discovery: broadcast request/reply on port 39210.
- Windows Firewall must allow inbound TCP 39211 and UDP 39210 on the trusted Private network profile for discovery and job transfer to work. Do not expose these ports on Public networks.
- Input and output files are streamed in 64 KiB chunks; the whole PDF or DOCX payload is not held in memory by the LAN transfer layer.
- Completed host-side outputs are retained under the user's local application-data folder at `PDF Converter/LAN/results/<job-id>`. Client output is written beneath the configured output folder in a matching job-ID subfolder.
- The current HMAC pairing handshake authenticates possession of the pairing code but does not encrypt the TCP stream. Do not use this transport for sensitive documents on an untrusted network until transport encryption is added.

## Development phases

1. Desktop shell and wizard state.
2. File intake, safe recursive archive handling and password workflow.
3. Queue, job lifecycle, cancellation, retry and SQLite history.
4. PDF parsing, rendering, page inspection and classification.
5. OCR, language detection, text merging and full layout reconstruction.
6. Color_Table and Color_Source document generation, memory-bounded serialization and genuine DOC export.
7. Independent background worker and LAN host/client.
8. Validation, performance, security and Windows packaging.

## Worker process integration

- [x] Launch conversion through a supervised `--worker` child process.
- [x] Forward JSON Lines worker events to the existing GUI event receiver.
- [x] Send cooperative cancellation to the child over stdin.
- [x] Persist per-file/per-method conversion checkpoints and retain completed method outcomes when a job is marked Interrupted.
- [x] Add storage APIs to reconstruct interrupted-job inputs/methods and retain completed output references that still exist.
- [x] Reject resume metadata when original input paths are missing or refer to temporary ZIP extraction paths.
- [x] Add a user-facing resume action for eligible jobs, restore saved non-secret settings, verify SHA-256 input identity, and skip completed outputs whose checkpoint remains valid.
- [ ] Add ZIP reselect-and-rebuild resume support.
- [x] Add bounded worker runtime and cancellation grace-period handling.
- [x] Terminate the worker process when the cancellation control pipe is broken.
- [ ] Add a bounded, checkpoint-aware restart policy for unexpected worker exits.
- [x] Add LAN host/client setup UI, host discovery and pairing-code entry.
- [x] Accept and process LAN submissions sequentially through the host worker.
- [x] Retain converted outputs on the host before attempting client delivery.
- [x] Deliver results over the active client connection and support authenticated reconnect/download by job ID.
- [x] Rate-limit repeated failed pairing attempts from the same peer with a 60-second temporary lockout after five failed attempts.\n- [ ] Add authenticated transport encryption; current TCP payload remains plaintext.
- [ ] Recover queued/in-progress LAN jobs after host application restart.
- [ ] Validate Windows firewall rules and two-machine LAN operation.

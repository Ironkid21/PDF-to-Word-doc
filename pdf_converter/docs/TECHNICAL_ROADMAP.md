# Technical Roadmap

## Preferred components and current status

- GUI: egui + eframe.
- PDF structure and first-pass extraction: lopdf 0.48 with sequential page parsing, selectable text extraction, inherited page boxes/rotation, image XObject metadata and bounded page-content parsing for page-resource image invocations. Simple axis-aligned repeated invocations are recorded independently in content-stream order.
- PDF rendering: pdfium-render 0.9.7 with runtime-bound Pdfium DLL. The portable Windows package stages PDFium build 8179 to match the pdfium_8179 bindings and auto-loads it beside the executable; a configured override remains supported.
- OCR: Tesseract 5.5.3 through a Rust-managed external process. The portable Windows package stages the runtime and English traineddata after SHA-256 verification of the upstream installer. The adapter discovers the app-local executable and explicit tessdata directory before checking system installs. Additional language packs can be downloaded from a pinned tessdata_fast revision through an explicit Settings permission action and are stored under the current user's AppData folder.
- Shared intermediate model: page-oriented document model with text spans/styles, source provenance, page geometry, image inventory, tables, columns, reading-order fields and OCR boxes.
- Layout storage: one JSON page model at a time in a temporary disk-backed workspace.
- Word generation: in-repository streaming OOXML writer builds editable DOCX package parts with zip::ZipWriter. It emits document XML directly to the temporary ZIP file and loads one page model at a time. Color_Table emits sentence rows incrementally through a callback rather than retaining a page-wide sentence collection; the current page's styled character scan remains page-scoped. Color_Source emits page sections, text runs, modelled tables and supported embedded JPEG images. Axis-aligned page-resource image invocations become separate page-relative Word drawings; repeated instances reuse one JPEG media part. Unique JPEG payloads are spooled to a temporary disk workspace and streamed into the final ZIP after document XML, avoiding document-wide image-byte retention in RAM. This is not legacy DOC export.
- Archive: zip crate plus custom safe recursive archive manager.
- Hashing: SHA-256.
- Storage: SQLite via rusqlite stores local job metadata, selected methods, per-file status/events and output references in WAL mode. A startup session lock protects interrupted-job recovery; History deletion affects database records only. Filesystem stores inputs, temporary artefacts and generated Word documents.
- Async/network candidates: Tokio, Axum, Rustls.
- Discovery candidate: mDNS/DNS-SD with manual IP fallback.
- Logging: tracing.
- Word output routing: both Color_Table and Color_Source now write final editable DOCX packages directly using the in-process streaming OOXML writer; LibreOffice is not required or launched by the default worker path. The former LibreOffice-backed exporter remains in the repository only as legacy code and is not connected to conversion. Genuine offline binary DOC authoring remains open: the writer must create a valid MS-CFB container and the required WordDocument, 0Table/1Table and FIB/piece-table structures, preserve the supported text and formatting model, and pass independent parser plus Word-compatible round-trip tests. Do not advertise `.doc` output until those gates pass.
## Validation gates

1. PDF extraction: page text, page geometry, image inventory and bounded page-resource image invocation records are present; line-origin anchors, per-encoded-character start positions and advances, PDF text-matrix/text-line-matrix movement, font size, PDF BaseFont names, conservative bold/italic naming hints, DeviceGray/DeviceRGB/DeviceCMYK text fill colours and measured horizontal advances for supported simple fonts and Identity-H Type 0/CID fonts are retained. Other Type 0 CMaps and vertical writing still require dedicated handling. Repeated axis-aligned page image invocations are retained independently. A conservative first-pass layout reconstruction now groups adjacent lines into paragraphs and detects recurring separated left-edge groups as columns. Nested Form XObjects are now traversed with cumulative transforms and bounded recursion/decompression; per-character positions are retained in the page model and applied to editable Word text as glyph-level runs with measured horizontal tab stops. Original source-line-to-paragraph mappings survive layout reconstruction. Validate the generated layout visually in Word/LibreOffice and continue with mixed-font lines, rotated-page mapping, tables and mixed PDF/OCR reading order.
2. OCR: Tesseract adapter and page renderer are connected. OCR word rectangles are mapped from raster pixels back into PDF points after spatial reading-order reconstruction when page geometry is valid and the page is unrotated; rotated pages and pages without reliable geometry retain raster-space fallback. OCR/native text deduplication now uses normalized token coverage together with spatial overlap where both coordinate systems are available. Recognized Unicode writing systems are recorded, and a bundled offline language detector can label sufficiently long, reliable OCR lines only when the inferred language is among the user's selected OCR models. Simple aligned OCR tables can be reconstructed into editable table cells. Remaining validation includes real scanned/mixed multilingual PDFs, complex columns and tables, language identification within shared scripts, and 8 GB memory behaviour.
3. DOCX generation: page-streamed Color_Table and Color_Source OOXML writers are present. Color_Source emits editable glyph-level runs at measured horizontal positions for supported horizontal PDF text, preserving original source-line mapping through paragraph reconstruction; unsupported or inconsistent glyph geometry falls back to the existing editable paragraph path. Unique JPEG payloads are now disk-spooled and streamed into the DOCX ZIP rather than retained as a document-wide collection of byte vectors. Automated coverage verifies glyph tab stops and separate Word anchors for repeated uses of one JPEG XObject while embedding its media part once. Remaining acceptance: visual output in Microsoft Word/LibreOffice, bounded memory on dense text/image pages, tables, styles, unsupported image fallbacks, page sections and genuine DOC round-trip via the planned offline binary writer.
4. Native DOCX: both selected methods write their final `.docx` directly without an office-suite dependency. Native binary `.doc` authoring is not implemented yet; implement the MS-DOC/MS-CFB writer and require structural parser validation plus independent Word-compatible open/save round-trip fixtures before enabling it.
5. Worker and history: the GUI launches a separate worker process and forwards JSON Lines events. The supervisor applies a 12-hour runtime ceiling, cooperative cancellation with a 10-second grace period, and up to two automatic restarts after unexpected process exit. Restarts resume through SQLite checkpoints; completed outputs are retained and incomplete methods are re-queued. Local resume verifies source SHA-256 identity and completed output paths. ZIP resume reopens the original archive, rebuilds the extraction workspace, and verifies member order, names and hashes before restoring checkpoints. Windows session-lock contention is normalized as an already-held lock. Remaining work is crash-injection testing on Windows and edge-case idempotency verification around an output created immediately before a process crash.
6. LAN: the desktop wizard uses UDP discovery and a pairing-code-authenticated Noise_NNpsk0_25519_ChaChaPoly_BLAKE2s PSK handshake. An Argon2id-derived PSK authenticates both peers; TCP metadata, PDF inputs and DOCX results are sent in authenticated encrypted records with replay/tamper rejection. Protocol version 2 has no plaintext fallback. Uploads are staged and atomically published to durable host storage after SHA-256 verification. Host startup reconciles complete uploads that predate worker-history creation, while SQLite checkpoints and durable inputs allow interrupted host jobs to be resumed from Job History. Completed results remain available for reconnect/download by job ID. Pairing attempts remain rate-limited. Windows firewall/network validation and actual two-machine testing remain outstanding.

### LAN host networking and data handling

- Host TCP listener: port 39211.
- UDP discovery: broadcast request/reply on port 39210.
- Windows Firewall must allow inbound TCP 39211 and UDP 39210 on the trusted Private network profile for discovery and job transfer to work. Do not expose these ports on Public networks.
- Input and output files are streamed in 64 KiB chunks; the whole PDF or DOCX payload is not held in memory by the LAN transfer layer.
- Completed host-side outputs are retained under the user's local application-data folder at `PDF Converter/LAN/results/<job-id>`. Client output is written beneath the configured output folder in a matching job-ID subfolder.
- LAN transport uses an Argon2id-derived pairing-code PSK with Noise_NNpsk0_25519_ChaChaPoly_BLAKE2s. Protocol version 2 encrypts all TCP application records and authenticates them against tampering/replay. Older plaintext protocol versions are not accepted; no downgrade fallback is provided.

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

- [x] Emit page-by-page extraction and OCR activity progress events so long-running PDFs do not appear idle during pre-export work.
- [x] Bundle a pinned PDFium runtime and Tesseract 5.5.3 with English traineddata in the Windows CI package.
- [x] Add explicit user-consent flow for obtaining additional OCR language models; downloads are opt-in, pinned to a fixed tessdata_fast revision and installed per-user.

- [x] Launch conversion through a supervised `--worker` child process.
- [x] Forward JSON Lines worker events to the existing GUI event receiver.
- [x] Send cooperative cancellation to the child over stdin.
- [x] Persist per-file/per-method conversion checkpoints and retain completed method outcomes when a job is marked Interrupted.
- [x] Add storage APIs to reconstruct interrupted-job inputs/methods and retain completed output references that still exist.
- [x] Reject resume metadata when original input paths are missing or refer to temporary ZIP extraction paths.
- [x] Add a user-facing resume action for eligible jobs, restore saved non-secret settings, verify SHA-256 input identity, and skip completed outputs whose checkpoint remains valid.
- [x] Reopen ZIP inputs, rebuild extracted members, and verify archive member order, names and SHA-256 before resuming.
- [x] Add bounded worker runtime and cancellation grace-period handling.
- [x] Terminate the worker process when the cancellation control pipe is broken.
- [x] Add up to two bounded, checkpoint-aware worker-process restarts after unexpected exits.
- [x] Add LAN host/client setup UI, host discovery and pairing-code entry.
- [x] Accept and process LAN submissions sequentially through the host worker.
- [x] Retain converted outputs on the host before attempting client delivery.
- [x] Deliver results over the active client connection and support authenticated reconnect/download by job ID.
- [ ] Add byte-level download progress, cancellation and retry/resume for optional OCR language model downloads.
- [x] Rate-limit repeated failed pairing attempts from the same peer with a 60-second temporary lockout after five failed attempts.
- [x] Add authenticated Noise PSK transport encryption with tamper/replay protection and protocol version bump.
- [x] Retain verified LAN inputs durably, reconcile pre-worker uploads at host startup, and resume interrupted host jobs from SQLite checkpoints.
- [ ] Validate Windows firewall rules and two-machine LAN operation.

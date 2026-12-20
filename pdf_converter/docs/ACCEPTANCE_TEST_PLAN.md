# Windows Acceptance Test Plan

This checklist supplements automated Rust tests. It is intentionally explicit about tests that CI cannot perform: opening the generated document in a real office application and checking page-level visual fidelity.

## Automated checks

Run from the `pdf_converter` directory:

```powershell
cargo check --all-targets
cargo test --all-targets
cargo build --release
.\scripts\build-windows.ps1
```

The Windows CI workflow runs the compile checks, unit tests, optimized release build and ZIP packaging. The image-placement tests assert the generated DrawingML anchor and page-relative offsets.

## Manual acceptance matrix

Record the application build/commit, Windows version, input PDF, selected output method, and result for each test. Use copies of test files and compare output against the source PDF.

| ID | Input / scenario | Expected result | Status |
|---|---|---|---|
| A01 | Digital PDF with selectable text | Text is editable; source wording and reading order are retained as far as supported. | Not run |
| A02 | Scanned PDF with installed PDFium and Tesseract | OCR output is editable; pages without usable OCR show a visible warning/placeholder. | Not run |
| A03 | Mixed PDF with native text and scanned pages | Native text and OCR content are interleaved using geometry where available; duplicate suppression requires text similarity and spatial overlap for partial matches. | Automated heuristic regression; visual check pending |
| A04 | One JPEG XObject with a simple axis-aligned transform on an unrotated page | Word Conversion embeds the original JPEG bytes and places the image at the source page-relative rectangle. | Automated regression; visual check pending |
| A05 | Rotated page, rotated/sheared/mirrored image transform, or repeated image invocation | Conversion completes using the documented inline fallback and reports the unsupported placement. | Automated transform coverage; visual check pending |
| A06 | Non-JPEG image encoding | Unsupported image bytes are not mislabeled as JPEG; conversion reports that the image was not embedded. | Not run |
| A07 | Multi-page PDF with mixed page sizes/orientations | Word sections preserve supported page sizes/orientations and later pages continue converting. | Not run |
| A08 | Multi-column PDF | Text remains editable and detected column transitions are represented conservatively. | Automated synthetic layout coverage; visual check pending |
| A09 | PDF containing tables | Simple OCR tables with at least three consistently aligned rows and columns produce editable Word table cells; irregular tables are not guessed. | Automated synthetic OCR-table coverage; real-document check pending |
| A10 | Bilingual Table output | Sentence rows are editable and retain source wording. Image embedding is not part of this output method. | Not run |
| A11 | Legacy .doc export with LibreOffice configured | Export produces a real OLE-based .doc file and the output opens in a compatible office application. | Not run |
| A12 | 30-file submission / ZIP input / duplicate PDFs | Intake limits, ZIP-as-one-item handling and duplicate detection behave as specified. | Not run |
| A13 | Long PDF on an 8 GB Windows machine | Page-at-a-time processing remains usable without unbounded memory growth. | Not run |
| A14 | Cancel a queued job and restart the app | Cancellation/history state is accurate; current limitations around in-progress operations are documented. | Not run |
| A15 | Multilingual OCR with multiple selected language models | Unicode scripts are recorded; sufficiently long, reliable lines are labelled only when the inferred language belongs to the selected OCR model set. Short or ambiguous lines remain unlabelled. | Automated script/language regression coverage; real-document check pending |
| A16 | OCR paragraph reconstruction | Nearby lines with aligned geometry are grouped into editable paragraphs; large vertical gaps remain separate paragraphs. | Automated synthetic layout coverage; visual check pending |
| A17 | Dense PDF with repeated and unique JPEG images | DOCX generation embeds each unique JPEG media asset once, preserves each supported image invocation as a separate drawing, and spools image payloads to disk instead of retaining all image bytes in RAM. | Automated package/placement regression; 8 GB memory check pending |
| A18 | Genuine legacy DOC export | With an existing compatible LibreOffice installation, export creates a binary Word 97–2003 file, does not overwrite existing output, and the resulting document opens and round-trips in Word/LibreOffice. | Automated exporter/header checks; real Windows round-trip pending |
| A19 | Dense single-page text and image output | Color_Table emits sentence rows incrementally; Color_Source spools unique JPEG payloads to disk. Peak memory remains bounded by the current page and its styled-character scan rather than all document pages and image bytes. | Automated streaming-path coverage; 8 GB memory profile pending |

| A20 | LAN host discovery on two Windows PCs in the same Private LAN | Client discovers the host and displays the correct host address and TCP port. | Not run |
| A21 | LAN upload with a valid pairing code and multiple PDFs | Host authenticates the client, verifies SHA-256, queues the job FIFO and runs the selected conversion methods on the host. | Automated protocol tests; two-PC check pending |
| A22 | LAN upload with an incorrect pairing code or tampered file | Host rejects authentication or integrity mismatch and does not process invalid input. | Automated auth/hash tests; two-PC check pending |
| A23 | LAN client remains connected through conversion | Host retains outputs, then automatically sends them to the client over the original connection. | Automated active-session protocol test; two-PC check pending |
| A24 | LAN client disconnects during conversion or result transfer | Host finishes the job and retains outputs; client can reconnect with the job ID and download the retained results. | Reconnect protocol implemented; two-PC check pending |
| A25 | LAN transfer limits and unsafe names | File count, per-file and total byte limits, manifest size, hashes and Windows path traversal checks are enforced. | Automated validation coverage; large-file performance check pending |
| A26 | LAN security and firewall | TCP 39211 and UDP 39210 work only on the trusted Private profile; verify repeated failed pairing attempts are rate-limited, wrong pairing codes fail, and protocol v2 encrypts metadata and payloads. Confirm tampered and replayed Noise records are rejected. | Automated Noise tamper/replay and handshake tests; two-PC/firewall check pending |
| A27 | Worker cancellation and timeout | Worker receives cooperative cancellation and is forcibly terminated after the configured grace period if unresponsive. | Automated supervisor coverage; native OCR cancellation check pending |
| A28 | Unexpected worker-process crash | Kill the worker during a multi-file job; verify no completed checkpoint is repeated, the supervisor restarts no more than twice, and the remaining work resumes from SQLite. | Unit policy coverage; Windows crash-injection test pending |
| A29 | LAN host restart during upload/processing | Restart the host after a complete upload and during conversion; verify durable input reconciliation, interrupted-job resume from Job History, and reconnect/download after results are retained. | Durable storage/reconciliation implementation; two-PC Windows test pending |

## Visual review criteria

For each Word Conversion sample, check:
- Image position, size and aspect ratio against the source page.
- Text/image overlap, clipping and page-boundary placement.
- Page dimensions, orientation, columns and page breaks.
- Whether the document opens without a repair prompt in Microsoft Word or LibreOffice.
- Whether output content is missing, duplicated or altered.

## Exit criteria

Do not mark the application release-ready until:
1. Windows CI passes compile, unit-test and release-package steps.
2. The package launches on a clean supported Windows 10/11 x64 environment.
3. Representative digital, scanned and mixed PDFs have been converted and visually reviewed.
4. Both Word output methods have been opened and checked in a real office application.
5. Any known gaps are recorded in `KNOWN_LIMITATIONS.md`.

Automated CI success alone is not evidence of visual PDF-to-Word fidelity.

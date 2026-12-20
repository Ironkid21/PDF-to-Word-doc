# Known Limitations of Current Foundation

This project is still an early application foundation, not a completed PDF-to-Word converter.

## Implemented

- The GUI allows selection of individual PDFs, multiple folders and one ZIP archive.
- Each selected PDF, folder or ZIP counts as one submission item. The submission limit is 30 selected items; only one ZIP is allowed.
- Selected folders are scanned recursively and nested PDFs are expanded into the processing list in deterministic filename order.
- One selected ZIP is extracted recursively. Nested ZIPs are visited depth-first at the location where each nested archive appears in its parent archive's order.
- Only PDFs and nested ZIPs are extracted. Other file types are skipped and summarized in warnings.
- Extracted archive PDFs use generated temporary filenames. Untrusted archive entry names are never used as disk paths.
- Unsafe paths, symbolic links and non-regular entries are skipped.
- Entry extraction is streamed and bounded to the declared uncompressed size plus one byte; free disk space is checked before writing and a reserve is preserved.
- A nested ZIP nesting-depth safety limit of 64 prevents pathological recursion.
- Traditional ZIP encryption and WinZip AES-protected entries can request a password. The UI supports incorrect-password retry, skip-protected-archive and cancel actions, including separate requests for nested ZIPs. Passwords stay in zeroizing memory buffers and are never persisted or logged.
- Extracted archive PDFs remain in a temporary job workspace until the job is cleared.
- SHA-256 duplicate detection prevents identical PDF content from entering the discovered work list more than once.
- The first PDF inspection module uses lopdf in sequential mode. It loads one PDF, visits pages in PDF order, extracts selectable text with a per-page decompression bound, reads inherited MediaBox/CropBox/rotation, and inventories page image XObjects.
- PDF inspection sends one page's extracted text to a callback at a time. Its summary stores page metadata and text counts rather than retaining every page's text.
- Page classification distinguishes digital text, image-based OCR candidates, mixed pages, pages with no extractable text, and uncertain pages. Image-only is treated as an OCR candidate rather than proof that the page is a scan.
- The initial Tesseract adapter detects an existing executable via TESSERACT_EXE, common Windows install folders or PATH; it reports installed language packs and can call Tesseract on a supplied raster image, returning text and word coordinates/confidence from TSV.
- The PDFium renderer binds to an explicitly selected native DLL at runtime and does not download or install the native library. It opens a PDF once, rasterizes selected pages in PDF order to a single temporary PNG at a time, and removes each PNG after the callback returns.
- The OCR pipeline selects image-based candidate, mixed, no-extractable-text and uncertain pages from the PDF inspection summary, renders only those pages, and passes their raster images to Tesseract. Digital-text-only pages are skipped.
- The page-oriented document-layout model contains text spans/styles, origin, image inventory, table/cell and column structures, page geometry, raster OCR bounds and reading-order fields. Each supported page image `Do` invocation becomes a separate instance with its own bounds and reading-order index. Unknown formatting/positions remain unset rather than guessed.
- The page-layout pipeline writes one JSON page model at a time into a temporary disk-backed workspace, then reloads one page at a time when OCR is merged. The workspace is removed when the store is dropped.
- The resilient OCR pipeline records a visible warning placeholder on pages where individual rendering or recognition fails and continues with later pages. Missing language models and invalid language configuration still return a configuration error for user action.
- The Settings window supports local selection of PDFium, Tesseract, LibreOffice and output directory. Settings contain paths/preferences only; they do not contain archive passwords.
- The sentence splitter preserves existing TextStyle spans while splitting on likely sentence-ending full stops. It avoids selected decimals, versions, common abbreviations, initials, URLs/filenames and ellipses.
- Color_Table has a streaming OOXML/DOCX writer that writes one sentence row at a time into the Word document ZIP part while loading only one source page model at a time.
- Color_Source has a streaming OOXML/DOCX writer that emits editable paragraphs, supported character formatting, populated modelled tables and one Word section per source PDF page, using page size and rotation where known. Supported repeated placements of one image XObject become separate page-relative Word drawings while sharing a single embedded JPEG package part.
- The writer creates the minimum OOXML package parts directly through the ZIP writer, validates the resulting package and moves the temporary package to the requested output path only after completion. Existing outputs are not overwritten.

## Not implemented or not yet production-ready

- The generators create intermediate DOCX packages. A separate legacy exporter now invokes an existing LibreOffice installation with the Word 97–2003 Writer filter to produce binary .doc output. The exporter checks the OLE Compound File signature and size, but it does not yet parse the internal Word binary streams or perform a real-world Word round-trip acceptance test.
- A unified output API connects the selected Color_Table/Color_Source generator to the legacy DOC exporter. The GUI now launches a separate worker process, forwards JSON Lines events, and applies a 12-hour runtime ceiling with a 10-second cooperative-cancellation grace period before forced termination. Automatic process restart after an unexpected worker crash remains outstanding.
- The DOCX writer now streams the ZIP package and document XML page by page, but Color_Table currently materializes one page's text spans and sentence list while splitting. An unusually dense page can still create a temporary memory spike; a character-by-character sentence writer would reduce this further.
- Legacy DOC validation currently checks the OLE Compound File signature and minimum header size. This rejects a renamed DOCX ZIP, but it is not a full Compound File Binary parser and does not prove that all Word-specific internal streams are intact.
- The current first-pass lopdf text extraction does not provide per-character font changes or fully accurate paragraph and column geometry. For supported simple fonts and Identity-H Type 0/CID fonts, the extractor retains decoded per-character start positions and horizontal advances in the page model. It tracks the PDF text matrix separately from the text line matrix, including text-showing advances, TJ numeric adjustments, Tc, Tw, Tz, Tm, Td, TD and T*. Color_Source applies supported glyph positions to editable Word runs using measured horizontal tab stops, with source-line mappings retained through paragraph reconstruction. Mixed-font lines, rotated/skewed text, unsupported CMaps, fonts without usable width metrics, non-horizontal writing and inconsistent glyph geometry remain on the conservative paragraph fallback. Mixed-colour lines and unsupported colour spaces retain the text-only fallback. Font names do not guarantee that a matching font is installed on the user's system.
- OCR and positioned PDF text are interleaved using shared raster-space geometry on unrotated pages, with conservative left-edge column grouping and top-to-bottom ordering. OCR duplicate suppression now combines normalized text coverage with spatial overlap when native PDF bounds are available; exact normalized-line matches remain a fallback when geometry is unavailable. This is still heuristic and needs representative mixed-page acceptance testing.
- OCR word coordinates are mapped from raster pixels back to PDF user-space points after spatial reading-order reconstruction when valid page geometry is available and the page rotation is zero. Rotated pages and pages without reliable geometry retain raster-pixel bounds; tested rotation-aware mapping remains outstanding.
- Nested Form XObject image placement is now traversed recursively with cumulative page, Form Matrix and content-stream transforms, inherited Form resources, and depth/decompressed-byte/operator safety bounds. Placement remains limited to unrotated pages and axis-aligned, positive-scale transforms; rotated, sheared, mirrored, unresolved or malformed cases retain a conservative inline fallback when JPEG bytes are available. Non-JPEG image decoding is not implemented.
- Simple OCR tables can now be inferred when at least three rows share a stable number of widely separated, consistently aligned text columns. The inferred cells are editable Word table cells. Raw selectable-PDF table detection, irregular tables, merged cells, border styling and precise row/column sizing remain unsupported; inferred OCR tables require visual review.
- Conservative multi-column grouping is implemented for positioned PDF and OCR text, but complex newspaper layouts, spanning headings, sidebars and mixed column flows remain heuristic. Vector graphics/text, headers/footers, logos, backgrounds, watermarks, page decorations and high-fidelity visual positioning are not implemented.
- OCR output records the Unicode writing systems present and can infer a line-level ISO 639-3 language for sufficiently long, reliable text when multiple OCR language models were selected by the user. Inferred languages are restricted to that selected set; short, ambiguous, unsupported or out-of-selection text remains unlabelled. This lightweight offline detector is not a linguistic verification step. The UI permission flow for installing missing OCR language packs is not implemented; no resources are downloaded or installed automatically.
- Password-protected PDF user prompts are not implemented.
- The Processing/Results screens display worker progress, output paths and warnings/errors. LAN Host/Client screens support UDP discovery, pairing-code authentication, streamed PDF submission, sequential host-side worker processing, durable host-side output retention, active-connection result delivery and reconnect/download by job ID.
- SQLite Job History stores job IDs, selected mode/methods, input filenames and local paths, per-file statuses/events, warnings/errors, output paths and final counts. PDF contents, OCR text and ZIP passwords are not stored.
- The History window lists recent records and per-job event details. Deleting a record removes SQLite metadata only; generated Word files are left untouched.
- At application startup, unfinished jobs from a previous session are marked Interrupted. A held session lock prevents a second running app instance from incorrectly marking the first instance's live jobs interrupted.
- Generated Word files are placed in a job-specific folder under the configured output directory, with separate `Bilingual Table` and `Word Conversion` subfolders for the selected methods. Filename collisions receive a numeric suffix and do not overwrite existing outputs.
- Local interrupted-job resume is implemented for supported saved inputs and completed method checkpoints. ZIP reselect-and-rebuild resume and automatic worker-process restart remain outstanding. Cooperative cancellation stops at safe file/method checkpoints; the supervisor can forcibly terminate an unresponsive worker process after its grace period.
- LibreOffice conversion runs as a synchronous child process within the worker thread, so it does not block the GUI. It still has no application-level timeout or process termination control.
- LAN transfer is authenticated with an HMAC challenge-response, but payload encryption and failed-pairing rate limiting are not implemented. Use only on a trusted private network. Inbound TCP 39211 and UDP 39210 must be allowed on the Windows Private network profile; do not expose them on Public networks. Queued/in-progress host jobs are not recovered after host application exit, and two-computer Windows firewall/network acceptance testing remains outstanding.

## Validation status

The Windows GitHub Actions workflow runs cargo check --all-targets and cargo test --all-targets. Check the Actions tab for the latest commit before treating the newest changes as validated.

Do not use this foundation as a production converter until the remaining components are implemented and the application has passed representative Windows conversion tests.

## Composite Type 0/CID font positioning

- Horizontal advance measurement currently supports Type 0 fonts only when the Encoding is `Identity-H`, there is exactly one CIDFontType0/CIDFontType2 descendant, and the descendant's `DW`/`W` metrics are structurally valid.
- The implementation reads two-byte big-endian character codes as CIDs and supports both CID `W` array forms (explicit width arrays and start/end ranges), with `DW` defaulting to 1000 when absent.
- Embedded/predefined non-Identity CMaps, Identity-V/vertical writing, multi-descendant fonts, and malformed or incomplete codes remain on the text-only fallback. This does not yet calculate per-glyph coordinates.


## Per-character PDF text positioning

- Supported horizontal text-showing operations now retain one decoded glyph-position record per encoded PDF character code, including its PDF user-space start point and signed horizontal advance. One source code may decode to multiple Unicode characters through ToUnicode; the record intentionally remains tied to the encoded glyph/code rather than splitting Unicode scalars.
- Text matrix and text line matrix are tracked separately. Tm resets both; Td, TD and T* move the line matrix and reset the text matrix; Tj/TJ and quote operators advance the text matrix. TJ numeric adjustments, character spacing, word spacing and horizontal scaling contribute to the recorded advances.
- Glyph positions are preserved in the page layout model independently of paragraph reconstruction. Color_Source now emits editable glyph-level runs with measured horizontal tab stops for supported horizontal text. Lines with inconsistent baselines, non-monotonic x positions, negative advances, incomplete glyph coverage or unavailable page geometry fall back to reconstructed editable paragraphs. Rotated/skewed text matrices and unsupported font encodings remain conservative fallbacks. Word/LibreOffice visual acceptance testing is still required; OOXML tab-stop positioning may not reproduce every PDF font metric exactly.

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
- Unit tests cover folder item accounting, recursive discovery, single-ZIP validation, the 30-item limit, archive-order handling, nested ZIPs, unsafe paths, damaged nested archives, protected archive password flows, and synthetic digital/image/mixed PDF inspection.

## Not implemented yet

- Settings UI for selecting and validating an existing PDFium DLL and Tesseract executable. The user must provide the PDFium DLL; it is not bundled, fetched or installed automatically.
- Automatic page-level language detection and the UI permission flow for user-approved language-pack downloads/installations. The current adapter does not install or download any resources.
- Merging PDF text-layer output with OCR output into a unified reading-order model and removing duplicated OCR/text-layer content.
- PDF page text coordinates, font and colour extraction, vector-shape analysis, reading-order reconstruction and full layout analysis.
- The PDF inspection module is not yet connected to a production processing worker or document-layout model.
- Password-protected PDF user prompts are not implemented.
- Processing screen does not execute conversion; results screen does not contain generated Word documents.
- DOCX generation and genuine Word 97–2003 `.doc` export.
- Cancellation execution, retry handling and persistent queue recovery.
- SQLite persistence, Job History, output cleanup and the independent background worker.
- LAN discovery, host election, client/host protocol, authentication and encryption.

## Validation status

The Windows GitHub Actions workflow runs `cargo check --all-targets` and `cargo test --all-targets`. Check the Actions tab for the latest commit before treating the newest changes as validated.

Do not use this foundation as a production converter until the remaining components are implemented and the application has passed representative Windows conversion tests.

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
- The page-oriented document-layout model contains text spans/styles, origin, image inventory, table/cell and column structures, page geometry, raster OCR bounds and reading-order fields. Unknown formatting/positions remain unset rather than guessed.
- The page-layout pipeline writes one JSON page model at a time into a temporary disk-backed workspace, then reloads one page at a time when OCR is merged. The workspace is removed when the store is dropped.
- The resilient OCR pipeline records a visible warning placeholder on pages where individual rendering or recognition fails and continues with later pages. Missing language models and invalid language configuration still return a configuration error for user action.
- The Settings window supports local selection of PDFium, Tesseract and output directory. Settings contain paths/preferences only; they do not contain archive passwords.
- The sentence splitter preserves existing TextStyle spans while splitting on likely sentence-ending full stops. It avoids selected decimals, versions, common abbreviations, initials, URLs/filenames and ellipses.
- Color_Table has an initial OOXML/DOCX writer that creates a single-column editable table with a separate row for each sentence produced by the sentence splitter.
- Color_Source has an initial OOXML/DOCX writer that builds editable paragraphs, supported character formatting, modelled tables and one Word section per source PDF page, using page size and rotation where known.
- DOCX package validation checks for the required OOXML content-types, package relationships and main document XML entries.

## Not implemented or not yet production-ready

- The generated documents are intermediate DOCX packages, not genuine Word 97–2003 .doc files. The legacy DOC exporter and Word compatibility tests do not exist yet.
- The generators are not yet connected to the Processing/Results UI or the real job queue.
- Color_Table currently aggregates the page text spans before sentence segmentation. This is not yet a bounded-memory streaming writer for very large documents and needs to be changed before production use under the 8 GB memory target.
- Color_Source currently builds the docx-rs document package in memory. Its package ZIP is written to the output file, but the document object itself is not a bounded-memory page stream.
- The current first-pass lopdf text extraction does not provide glyph coordinates, per-character fonts/colours or accurate paragraph and column geometry.
- OCR text and PDF text do not yet have a validated natural reading-order interleaving algorithm. The current duplicate check is conservative normalized-line matching, not glyph-position matching.
- OCR word coordinates remain in raster-pixel space. A tested mapping back to PDF points, including rotated pages, is still required.
- Embedded image XObject metadata is inventoried, but image bytes are not yet extracted and placed in the Word document.
- TableElement structures can be exported if populated, but raw-PDF table detection and full merged-cell/border/width/height reconstruction are not implemented.
- Multi-column reading order, vector graphics/text, headers/footers, logos, backgrounds, watermarks, page decorations and high-fidelity visual positioning are not implemented.
- Automatic page-level language detection and the UI permission flow for installing missing OCR language packs are not implemented. No resources are downloaded or installed automatically.
- Password-protected PDF user prompts are not implemented.
- Processing screen does not yet execute the full job; Results screen does not yet show final DOC files.
- Cancellation execution, retry handling, SQLite Job History, persistent queue, output cleanup and the independent background worker are not yet implemented.
- LAN discovery, host election, client/host protocol, authentication, encryption and file transfer are not implemented.

## Validation status

The Windows GitHub Actions workflow runs cargo check --all-targets and cargo test --all-targets. Check the Actions tab for the latest commit before treating the newest changes as validated.

Do not use this foundation as a production converter until the remaining components are implemented and the application has passed representative Windows conversion tests.
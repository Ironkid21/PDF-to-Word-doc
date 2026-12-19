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
- Extracted PDFs remain in a temporary job workspace until the job is cleared.
- SHA-256 duplicate detection prevents identical PDF content from entering the discovered work list more than once.
- Encrypted ZIP entries support traditional ZIP encryption and AES decryption. The UI prompts separately for protected nested archives, retries incorrect passwords, allows skipping a protected archive or cancelling the attempt, and keeps passwords only in zeroizing in-memory buffers.
- Unit tests cover folder item accounting, recursive discovery, single-ZIP validation, the 30-item limit, archive-order handling, nested ZIPs, unsafe paths, damaged nested archives, encrypted archives, wrong-password retry, nested password prompts and skip behaviour.

## Not implemented yet

- Some unusual or non-standard encrypted archive formats may not be supported by the ZIP library; such entries should be reported as unsupported rather than silently extracted.
- Processing screen does not execute conversion; results screen does not contain generated files.
- Page-level OCR, language detection, PDF parsing, layout analysis and reconstruction.
- DOCX generation and genuine Word 97–2003 `.doc` export.
- Cancellation execution, retry handling and persistent queue recovery.
- SQLite persistence, Job History, output cleanup and the independent background worker.
- LAN discovery, host election, client/host protocol, authentication and encryption.

## Validation status

The Windows GitHub Actions workflow runs cargo check and the Rust unit tests. Check the Actions tab for the status of the latest commit before treating this milestone as validated.

Do not use this foundation as a production converter until the remaining components are implemented and the application has passed representative Windows conversion tests.

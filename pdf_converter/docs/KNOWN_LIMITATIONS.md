# Known Limitations of Current Foundation

This project is still an early application foundation, not a completed PDF-to-Word converter.

## Implemented in the current intake foundation

- The GUI allows selection of individual PDFs, folders and one ZIP archive.
- Each selected PDF, folder or ZIP counts as one submission item. The submission limit is 30 selected items.
- Only one ZIP archive is permitted per submission.
- Selected folders are scanned recursively and nested PDFs are expanded into the processing list in deterministic filename order.
- SHA-256 duplicate detection prevents identical PDF content from entering the discovered work list more than once.
- Unit tests cover folder item accounting, recursive PDF discovery, the single-ZIP rule and the 30-item limit.

## Not implemented yet

- ZIP and nested ZIP extraction, archive order preservation, password prompts, partial recovery and decompression-bomb protections.
- Processing screen does not execute conversion; results screen does not contain generated files.
- Page-level OCR, language detection, PDF parsing, layout analysis and reconstruction.
- DOCX generation and genuine Word 97–2003 `.doc` export.
- Cancellation execution, retry handling and persistent queue recovery.
- SQLite persistence, Job History, output cleanup and the independent background worker.
- LAN discovery, host election, client/host protocol, authentication and encryption.

## Validation status

The source has not yet been compiled or tested in this environment because the Rust toolchain is unavailable here. A Windows GitHub Actions workflow is being added so the repository can run `cargo check` and the Rust test suite on a Windows runner.

Do not use this foundation as a production converter until the remaining components are implemented and the application has passed representative Windows conversion tests.

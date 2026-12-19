# Known Limitations of Initial Foundation

This initial foundation is not a complete converter. The current GUI is a prototype shell.

- Processing screen does not execute conversion.
- Results screen does not contain generated files.
- ZIP and nested ZIP extraction are not implemented.
- Folder scanning currently adds discovered PDFs as individual list entries; the final submission-item accounting model (folder counts as one selected item) still needs implementation.
- Duplicate detection is currently limited to PDFs added through this selection helper.
- Page-level OCR, language detection, PDF parsing, layout analysis and reconstruction are not implemented.
- DOCX generation and genuine `.doc` export are not implemented.
- Password prompts, retries, cancellation execution and recovery are not implemented.
- SQLite persistence, Job History, output cleanup and background worker are not implemented.
- LAN discovery, election, host/client protocol, authentication and encryption are not implemented.
- This source has not been compiled in the current environment because the Rust toolchain is unavailable here.

Do not use this foundation as a production converter until these components are implemented and tested.

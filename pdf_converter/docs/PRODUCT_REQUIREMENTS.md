# Product Requirements (baseline)

## Purpose
Windows-only, Rust desktop application converting digital, scanned and mixed PDFs into editable Word documents (`.docx`, with genuine offline legacy `.doc` output as a required capability). No translation, paraphrasing or silent content rewriting.

## Modes
- Standalone: local processing, offline capable.
- LAN: automatic host/client discovery, central FIFO queue, host worker continues after GUI closes, client can reconnect and retrieve completed output. Host takeover accepts new jobs only; active jobs are not migrated.

## Conversion methods
- Color_Table: new editable table; one complete sentence per row; retain standalone numbers and original text colours; OCR text from images is inserted in reading order; do not recreate images.
- Color_Source: reconstruct original layout, page geometry, tables, images, colours, fonts and formatting as closely as possible while keeping content editable wherever practical.
- Both: two separate documents in separate method folders.
- Final output must support editable `.docx` and genuine binary Word 97–2003 `.doc` formats, generated offline without requiring Microsoft Word or LibreOffice. A `.doc` file must be a valid MS-DOC Compound File Binary document, never a renamed DOCX/RTF file.

## Wizard
1. Welcome / mode selection.
2. File selection.
3. Conversion method selection.
4. Processing.
5. Results.

## Intake
- Maximum 30 selected items per submission.
- Items may be individual PDFs, folders, and at most one ZIP.
- Folders and ZIP contents are recursively scanned, including nested ZIPs.
- ZIP counts as one selected item regardless of internal PDF count.
- Preserve deterministic traversal/archive order and submission FIFO order.
- Duplicate PDFs detected by SHA-256; process first occurrence only.
- No arbitrary input file-size limit; enforce resource and archive safety protections.

## Processing and failure behaviour
- One PDF at a time.
- Page-level OCR/reconstruction failure: continue and warn the user.
- Keep successful method output when the other method fails.
- Attempt recovery for damaged PDFs; continue when recoverable.
- Current-PDF and entire-job cancellation options.
- Password-protected PDFs prompt separately; do not persist passwords or log them.
- Retry failed PDF or failed conversion method manually.

## LAN and retention
- One coordinated active host; lease/ownership protocol prevents split-brain.
- Host worker survives GUI closure; host shutdown stops processing.
- Client disconnect does not stop host processing.
- New host accepts new submissions only; no job migration.
- Host output retained until successful retrieval acknowledgement, then 10-minute cleanup timer.
- Each computer has its own local Job History.

## Storage and history
- Permanent history by default, manual deletion.
- Deleting a history record does not delete generated output.
- Job-specific output folders, with separate `Bilingual Table` and `Word Conversion` folders as selected.
- Preserve original filenames and resolve collisions without overwriting.

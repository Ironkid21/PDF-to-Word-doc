# Architecture (proposed)

## Core principle
One shared conversion engine serves both Standalone and LAN modes. GUI, orchestration, conversion, storage and network concerns remain separate.

## Layers
1. GUI: egui/eframe wizard, settings, history, results.
2. Application core: workflow, validation, job manager, FIFO queue, cancellation and configuration.
3. Intake: file/folder selection, archive extraction, hashing and validation.
4. Shared conversion engine: PDF reader, page classifier, text/image extraction, OCR, language detection, layout analysis, reading order, table and colour analysis.
5. Document model: coordinate-aware intermediate representation shared by both generators.
6. Conversion: Color_Table and Color_Source generators, DOCX intermediate generation and legacy DOC export.
7. Execution adapters: standalone executor and LAN host/client adapter.
8. Worker: the standalone wizard currently uses an in-process FIFO thread and mpsc events; document-export failures receive one bounded retry and retry events are persisted. The executable now exposes a dedicated `--worker` mode that accepts a serialized job request on stdin and streams structured JSON Lines events on stdout. The GUI has not yet switched to launching/supervising this process; parent-side IPC, cancellation, crash detection and timeout handling remain in progress.
9. Storage: SQLite metadata/history and filesystem input/temp/output storage.

## Document Layout Model
Represent pages, dimensions, orientation, text runs, coordinates, fonts, colours, images, tables, columns, headers, footers, reading order, language and source provenance. Both conversion methods consume this shared model.

## LAN
Proposed Tokio + Axum + Rustls transport, mDNS/DNS-SD discovery with manual IP fallback, authenticated clients, encrypted transfer, and coordinated time-limited host lease. Discovery alone is not host ownership.

## Worker
Separate worker executable is preferred for LAN host mode. GUI communicates through local IPC. Worker persists queue state while the host computer remains running.

## Storage
SQLite stores job metadata, statuses, selected methods, per-file events and output references. The History UI deletes metadata without deleting generated outputs. Startup recovery marks unfinished jobs Interrupted only when the app acquires the recovery session lock. Filesystem stores source files, extracted content, temporary artifacts and output documents. PDF contents, OCR text and passwords must not be persisted or logged.

## Worker process supervision

The GUI starts a child process using the current executable and the `--worker` argument. It sends a serialized `WorkerProcessRequest` on stdin, receives `WorkerEvent` JSON Lines on stdout, and sends a JSON cancellation control message over stdin. The parent monitors child exit and reports abnormal termination if no `Finished` event was received. This is process isolation and cooperative cancellation, not durable resume or crash recovery.

# Application Architecture

## Core principle
One shared conversion engine serves Standalone and LAN modes. The GUI, orchestration, conversion, storage, worker process and LAN transport remain separate concerns.

## Layers
1. **GUI:** egui/eframe wizard, settings, history, processing and results screens.
2. **Application core:** workflow state, validation, FIFO job orchestration, cancellation and configuration.
3. **Intake:** file/folder selection, bounded recursive archive extraction, hashing and PDF validation.
4. **Shared conversion engine:** PDF parsing, page classification, text/image extraction, rendering, OCR, language detection, layout analysis, reading order, table and colour analysis.
5. **Document model:** page-oriented, disk-backed intermediate representation containing supported geometry, text spans/styles, glyph positions, images, tables, columns, OCR bounds and provenance.
6. **Conversion:** Color_Table and Color_Source native streaming DOCX generators. Genuine binary Word 97–2003 DOC generation remains an unimplemented requirement; LibreOffice is not used or required.
7. **Execution adapters:** standalone GUI submission and LAN host/client networking.
8. **Worker process:** the GUI starts the same executable with --worker, sends a serialized WorkerProcessRequest over stdin, reads JSON Lines WorkerEvent messages from stdout, and sends cooperative cancellation over stdin. The supervisor enforces a 12-hour runtime ceiling and a 10-second cancellation grace period before terminating an unresponsive child.
9. **Storage:** SQLite job metadata/history and filesystem input, temporary, checkpoint and output storage.

## Worker lifecycle and recovery
Conversion is isolated from the GUI in a child process. The worker processes the submitted FIFO queue and emits structured events. The supervisor detects abnormal exits and permits up to two automatic restarts, resuming from validated SQLite checkpoints. Local interrupted-job resume verifies original inputs and completed outputs. ZIP resume rebuilds extracted members from the original archive and verifies member order, names and hashes before reusing checkpoints.
The supervisor must not blindly replay an entire job after a crash: a child may have completed some outputs before failing. Any future restart policy must resume only from validated durable checkpoints, avoid overwriting existing outputs, and have a bounded retry count.

## LAN host/client
- UDP broadcast discovery uses port 39210; the host accepts authenticated TCP requests on port 39211.
- The host accepts PDF submissions sequentially and runs them through the same worker-process conversion path.
- Upload and result files are streamed in 64 KiB chunks with bounded manifests, file-count/size limits, safe filenames and SHA-256 integrity checks.
- Completed outputs are persisted under the host's local application-data directory before the host attempts delivery to the client.
- If the client remains connected, the host returns the outputs on the original connection. If the connection drops, the client can reconnect with the job ID and retrieve retained outputs.
- Pairing uses an Argon2id-derived pre-shared key with the Noise_NNpsk0_25519_ChaChaPoly_BLAKE2s handshake. All TCP metadata and file/result payloads use authenticated encrypted records; Noise counters reject replayed, reordered and modified records. Protocol version 2 has no plaintext fallback.
- Repeated failed pairing attempts from one peer are temporarily rate-limited. Fully verified uploads are atomically retained in durable host storage, reconciled with SQLite at host startup, and can be resumed through Job History using durable inputs and per-method checkpoints.
- A host job that is queued or active is not recovered after the host application exits or crashes. The LAN host currently runs within the desktop application's lifetime.

## Storage and privacy
SQLite stores job metadata, statuses, selected methods, per-file events and output references. It does not store PDF contents, OCR text or archive passwords. Filesystem storage holds source files, extracted content, temporary artifacts, checkpoints and generated documents. History deletion removes metadata only; it does not delete generated output files.

## Resource constraints
The application targets Windows x64 systems with 8 GB RAM. PDF pages are parsed/rendered sequentially, page models are stored in a temporary disk-backed workspace, OCR raster images are handled one at a time, and unique JPEG payloads are spooled to disk during DOCX generation. These design choices reduce document-wide memory retention but do not establish an 8 GB peak-memory guarantee. Dense pages and native libraries can still cause transient memory spikes; representative profiling is required.

## Validation boundary
Automated Rust CI verifies compilation, unit tests, release compilation and packaging. It cannot establish visual fidelity in Microsoft Word, future native .doc round-trip compatibility, clean-machine installation, two-PC LAN behaviour, firewall configuration or 8 GB memory performance. Those require the Windows acceptance matrix in ACCEPTANCE_TEST_PLAN.md.

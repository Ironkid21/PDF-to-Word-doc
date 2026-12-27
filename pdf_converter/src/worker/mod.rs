//! Sequential background conversion worker.
//!
//! Standalone jobs run on an in-process thread. Job metadata and output
//! references are persisted to SQLite; file contents and passwords are not.

use crate::{
    conversion::output_pipeline::{generate_word_document_with_progress, suggested_word_path},
    core::models::{AppMode, ConversionMethod, JobItem},
    engine::{
        layout_pipeline::PageLayoutStore,
        ocr::TesseractEngine,
        pdf_reader::PageContentKind,
        pdf_renderer::{PdfRenderOptions, PdfiumRenderer},
    },
    storage::{
        history::JobHistoryStore,
        settings::AppSettings,
    },
};
use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::io::{self, BufRead, BufReader, Write};
use std::{
    process::{Command, Stdio},
    time::{Duration, Instant},
    path::{Path, PathBuf},
    sync::{atomic::{AtomicBool, Ordering}, mpsc::{self, Receiver, Sender, TryRecvError}, Arc},
    thread::{self, JoinHandle},
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum WorkerEvent {
    FileStarted {
        file_index: usize,
        file_count: usize,
        input_name: String,
    },
    Progress {
        completed_units: usize,
        total_units: usize,
        message: String,
    },
    ActivityProgress { progress: f32, message: String },
    OutputCreated {
        input_name: String,
        method: ConversionMethod,
        output_path: PathBuf,
    },
    Warning {
        input_name: String,
        message: String,
    },
    Error {
        input_name: Option<String>,
        method: Option<ConversionMethod>,
        message: String,
    },
    Finished {
        outputs_created: usize,
        failed_operations: usize,
        cancelled: bool,
    },
}

/// Serializable request accepted by the dedicated worker-process entry point.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerProcessRequest {
    pub job_id: String,
    pub mode: AppMode,
    pub items: Vec<JobItem>,
    pub methods: Vec<ConversionMethod>,
    pub settings: AppSettings,
    #[serde(default)]
    pub resume: bool,
}

/// Runs one conversion request in worker-process mode. The parent sends one
/// JSON request followed by optional JSON control lines on stdin. Events are
/// streamed as JSON Lines on stdout.
pub fn run_worker_process() -> Result<()> {
    let stdin = io::stdin();
    let mut request_line = String::new();
    stdin.lock().read_line(&mut request_line).context("Could not read worker request from stdin")?;
    if request_line.trim().is_empty() { return Err(anyhow!("Worker request was empty")); }
    let request: WorkerProcessRequest = serde_json::from_str(&request_line)
        .context("Worker request was not valid JSON")?;
    let (sender, receiver) = mpsc::channel();
    let cancel_requested = Arc::new(AtomicBool::new(false));
    let control_cancel = Arc::clone(&cancel_requested);
    let _control_thread = thread::Builder::new().name("pdf-converter-worker-control".into())
        .spawn(move || {
            for line in io::stdin().lock().lines().flatten() {
                if let Ok(value) = serde_json::from_str::<serde_json::Value>(&line) {
                    if value.get("type").and_then(|v| v.as_str()) == Some("cancel") {
                        control_cancel.store(true, Ordering::Release);
                    }
                }
            }
        }).context("Could not start worker control reader")?;
    let worker = thread::Builder::new().name("pdf-converter-process-worker".into())
        .spawn(move || run_worker(request.job_id, request.mode, request.items,
            request.methods, request.settings, request.resume, sender, cancel_requested))
        .context("Could not start conversion inside worker process")?;
    let mut output = io::stdout();
    while let Ok(event) = receiver.recv() {
        serde_json::to_writer(&mut output, &event).context("Could not serialize worker event")?;
        output.write_all(b"\n").context("Could not write worker event")?;
        output.flush().context("Could not flush worker event")?;
    }
    worker.join().map_err(|_| anyhow!("Worker execution thread panicked"))?;
    Ok(())
}

/// Receiver-side handle owned by the desktop app. Conversion runs in a
/// separate process so an OCR/export crash cannot take down the GUI.
pub struct WorkerHandle {
    receiver: Receiver<WorkerEvent>,
    cancel_sender: Sender<()>,
    _supervisor: JoinHandle<()>,
}

impl WorkerHandle {
    pub fn spawn(job_id: String, mode: AppMode, items: Vec<JobItem>,
        methods: Vec<ConversionMethod>, settings: AppSettings) -> Result<Self> {
        Self::spawn_with_resume(job_id, mode, items, methods, settings, false, false)
    }

    pub fn spawn_resuming(job_id: String, mode: AppMode, items: Vec<JobItem>,
        methods: Vec<ConversionMethod>, settings: AppSettings) -> Result<Self> {
        Self::spawn_with_resume(job_id, mode, items, methods, settings, true, false)
    }

    /// Starts a worker for a job received by an authenticated LAN host.
    /// This entry point is intentionally separate from client-side spawn so a
    /// desktop client cannot silently run a LAN job on its own machine.
    pub fn spawn_lan_host_job(job_id: String, items: Vec<JobItem>,
        methods: Vec<ConversionMethod>, settings: AppSettings) -> Result<Self> {
        Self::spawn_with_resume(job_id, AppMode::Lan, items, methods, settings, false, true)
    }

    /// Resumes a previously accepted LAN-host job from durable local inputs and
    /// SQLite checkpoints. This is separate from the client-facing resume path.
    pub fn spawn_lan_host_job_resuming(job_id: String, items: Vec<JobItem>,
        methods: Vec<ConversionMethod>, settings: AppSettings) -> Result<Self> {
        Self::spawn_with_resume(job_id, AppMode::Lan, items, methods, settings, true, true)
    }

    fn spawn_with_resume(job_id: String, mode: AppMode, items: Vec<JobItem>,
        methods: Vec<ConversionMethod>, settings: AppSettings, resume: bool, authorized_lan_host: bool) -> Result<Self> {
        if mode != AppMode::Standalone && !(mode == AppMode::Lan && authorized_lan_host) {
            return Err(anyhow!("LAN processing is not available in this build. Select Standalone mode to run a local conversion."));
        }
        if items.is_empty() { return Err(anyhow!("The conversion queue is empty.")); }
        if methods.is_empty() { return Err(anyhow!("No conversion method was selected.")); }
        if job_id.trim().is_empty() { return Err(anyhow!("A job identifier is required.")); }

        let executable = std::env::current_exe().context("Could not locate the desktop executable")?;
        let mut request = WorkerProcessRequest { job_id, mode, items, methods, settings, resume };
        let (event_sender, receiver) = mpsc::channel();
        let (cancel_sender, cancel_receiver) = mpsc::channel();
        let supervisor = thread::Builder::new().name("pdf-converter-process-supervisor".into())
            .spawn(move || {
                const MAX_WORKER_RUNTIME: Duration = Duration::from_secs(12 * 60 * 60);
                const CANCEL_GRACE_PERIOD: Duration = Duration::from_secs(10);
                let started_at = Instant::now();
                let mut restart_count = 0usize;
                let mut cancel_sent = false;
                let mut timeout_triggered = false;

                loop {
                    let mut child = match crate::infrastructure::process::quiet_command(&executable).arg("--worker")
                        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn() {
                        Ok(child) => child,
                        Err(error) => {
                            let _ = event_sender.send(WorkerEvent::Error {
                                input_name: None, method: None,
                                message: format!("Could not launch the conversion worker process: {error}"),
                            });
                            let _ = event_sender.send(WorkerEvent::Finished {
                                outputs_created: 0, failed_operations: 1, cancelled: false,
                            });
                            return;
                        }
                    };
                    let mut child_stdin = match child.stdin.take() {
                        Some(stdin) => stdin,
                        None => {
                            let _ = child.kill();
                            let _ = child.wait();
                            let _ = event_sender.send(WorkerEvent::Error {
                                input_name: None, method: None,
                                message: "Worker stdin was unavailable.".into(),
                            });
                            let _ = event_sender.send(WorkerEvent::Finished {
                                outputs_created: 0, failed_operations: 1, cancelled: false,
                            });
                            return;
                        }
                    };
                    let child_stdout = match child.stdout.take() {
                        Some(stdout) => stdout,
                        None => {
                            let _ = child.kill();
                            let _ = child.wait();
                            let _ = event_sender.send(WorkerEvent::Error {
                                input_name: None, method: None,
                                message: "Worker stdout was unavailable.".into(),
                            });
                            let _ = event_sender.send(WorkerEvent::Finished {
                                outputs_created: 0, failed_operations: 1, cancelled: false,
                            });
                            return;
                        }
                    };
                    if let Err(error) = (|| -> Result<()> {
                        serde_json::to_writer(&mut child_stdin, &request)?;
                        child_stdin.write_all(b"\n")?;
                        child_stdin.flush()?;
                        Ok(())
                    })() {
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = event_sender.send(WorkerEvent::Error {
                            input_name: None, method: None,
                            message: format!("Could not send conversion request to worker: {error:#}"),
                        });
                        let _ = event_sender.send(WorkerEvent::Finished {
                            outputs_created: 0, failed_operations: 1, cancelled: false,
                        });
                        return;
                    }

                    let finished = Arc::new(AtomicBool::new(false));
                    let reader_finished = Arc::clone(&finished);
                    let reader_sender = event_sender.clone();
                    let reader = thread::Builder::new().name("pdf-converter-event-reader".into())
                        .spawn(move || {
                            for line in BufReader::new(child_stdout).lines().flatten() {
                                match serde_json::from_str::<WorkerEvent>(&line) {
                                    Ok(event) => {
                                        if matches!(&event, WorkerEvent::Finished { .. }) {
                                            reader_finished.store(true, Ordering::Release);
                                        }
                                        if reader_sender.send(event).is_err() { break; }
                                    }
                                    Err(error) => { let _ = reader_sender.send(WorkerEvent::Warning {
                                        input_name: "Worker process".into(),
                                        message: format!("Ignored malformed worker event: {error}"),
                                    }); }
                                }
                            }
                        });
                    let Ok(reader) = reader else {
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = event_sender.send(WorkerEvent::Error {
                            input_name: None, method: None,
                            message: "Could not start the worker event reader.".into(),
                        });
                        let _ = event_sender.send(WorkerEvent::Finished {
                            outputs_created: 0, failed_operations: 1, cancelled: false,
                        });
                        return;
                    };

                    let mut cancel_deadline = None;
                    let mut process_status = None;
                    loop {
                        if !cancel_sent {
                            let user_cancelled = matches!(cancel_receiver.try_recv(), Ok(()));
                            let runtime_expired = started_at.elapsed() >= MAX_WORKER_RUNTIME;
                            if user_cancelled || runtime_expired {
                                timeout_triggered = runtime_expired && !user_cancelled;
                                if send_cancel_command(&mut child_stdin).is_ok() {
                                    cancel_sent = true;
                                    cancel_deadline = Some(Instant::now() + CANCEL_GRACE_PERIOD);
                                } else {
                                    let _ = child.kill();
                                    process_status = child.wait().ok();
                                    break;
                                }
                            }
                        }
                        if cancel_deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                            let _ = child.kill();
                            process_status = child.wait().ok();
                            break;
                        }
                        match child.try_wait() {
                            Ok(Some(status)) => { process_status = Some(status); break; }
                            Ok(None) => thread::sleep(Duration::from_millis(40)),
                            Err(error) => {
                                let _ = event_sender.send(WorkerEvent::Error {
                                    input_name: None, method: None,
                                    message: format!("Could not monitor worker process: {error}"),
                                });
                                let _ = child.kill();
                                process_status = child.wait().ok();
                                cancel_sent = true;
                                break;
                            }
                        }
                    }
                    drop(child_stdin);
                    let _ = reader.join();
                    if finished.load(Ordering::Acquire) {
                        return;
                    }

                    if should_restart_worker(
                        finished.load(Ordering::Acquire), cancel_sent, timeout_triggered, restart_count,
                    ) && started_at.elapsed() < MAX_WORKER_RUNTIME {
                        restart_count += 1;
                        request.resume = true;
                        let _ = event_sender.send(WorkerEvent::Warning {
                            input_name: "Worker process".into(),
                            message: format!(
                                "Worker process exited unexpectedly ({}). Restarting from verified SQLite checkpoints ({restart_count}/{MAX_WORKER_PROCESS_RESTARTS}).",
                                process_status.map(|status| status.to_string()).unwrap_or_else(|| "unknown status".into())
                            ),
                        });
                        continue;
                    }

                    let message = if timeout_triggered {
                        "Worker exceeded the 12-hour safety limit and was stopped after its cancellation grace period.".to_string()
                    } else if cancel_sent {
                        "Worker did not complete after cancellation or could not be monitored; the process was stopped.".to_string()
                    } else {
                        format!(
                            "Worker process failed after {} automatic restart(s) ({}); incomplete work remains available for manual resume.",
                            restart_count,
                            process_status.map(|status| status.to_string()).unwrap_or_else(|| "unknown status".into())
                        )
                    };
                    if let Ok(mut history) = JobHistoryStore::open_default() {
                        let _ = history.mark_job_interrupted(&request.job_id, &message);
                    }
                    let _ = event_sender.send(WorkerEvent::Error { input_name: None, method: None, message });
                    let _ = event_sender.send(WorkerEvent::Finished {
                        outputs_created: 0, failed_operations: 1, cancelled: false,
                    });
                    return;
                }
            }).context("Could not start worker-process supervisor")?;
        Ok(Self { receiver, cancel_sender, _supervisor: supervisor })
    }

    pub fn try_recv(&self) -> std::result::Result<WorkerEvent, TryRecvError> {
        self.receiver.try_recv()
    }

    /// Requests cooperative cancellation at the worker's next safe checkpoint.
    pub fn cancel(&self) { let _ = self.cancel_sender.send(()); }
}


const MAX_WORKER_PROCESS_RESTARTS: usize = 2;

fn should_restart_worker(
    finished_event_received: bool,
    cancellation_sent: bool,
    timeout_triggered: bool,
    restart_count: usize,
) -> bool {
    !finished_event_received
        && !cancellation_sent
        && !timeout_triggered
        && restart_count < MAX_WORKER_PROCESS_RESTARTS
}

/// Sends the worker's cooperative cancellation command over its JSON-lines
/// control channel. Kept separate so broken-pipe behaviour is testable.
fn send_cancel_command(writer: &mut impl Write) -> io::Result<()> {
    let mut command = serde_json::to_vec(&serde_json::json!({"type":"cancel"}))
        .map_err(io::Error::other)?;
    command.push(b'\n');
    writer.write_all(&command)?;
    writer.flush()
}

fn run_worker(
    job_id: String,
    mode: AppMode,
    items: Vec<JobItem>,
    methods: Vec<ConversionMethod>,
    settings: AppSettings,
    resume: bool,
    sender: mpsc::Sender<WorkerEvent>,
    cancel_requested: Arc<AtomicBool>,
) {
    let mut history = match JobHistoryStore::open_default() {
        Ok(mut store) => {
            let initialized = if resume {
                match store.contains_job(&job_id) {
                    Ok(true) => store.mark_job_resuming(&job_id),
                    Ok(false) => {
                        // A process may crash before its initial history transaction
                        // commits. The bounded restart must still be able to create
                        // the first durable record rather than failing a second time.
                        store.create_job(&job_id, mode, &items, &methods, &settings)
                    }
                    Err(error) => Err(error),
                }
            } else {
                store.create_job(&job_id, mode, &items, &methods, &settings)
            };
            match initialized {
                Ok(()) => Some(store),
                Err(error) => {
                    let _ = sender.send(WorkerEvent::Error {
                        input_name: None,
                        method: None,
                        message: format!("Could not initialize job history: {error:#}"),
                    });
                    let _ = sender.send(WorkerEvent::Finished {
                        outputs_created: 0,
                        failed_operations: items.len().saturating_mul(methods.len()).max(1),
                        cancelled: false,
                    });
                    return;
                }
            }
        }
        Err(error) => {
            let message = format!("SQLite job history is unavailable: {error:#}");
            let _ = sender.send(WorkerEvent::Error {
                input_name: None,
                method: None,
                message,
            });
            let _ = sender.send(WorkerEvent::Finished {
                outputs_created: 0,
                failed_operations: items.len().saturating_mul(methods.len()).max(1),
                cancelled: false,
            });
            return;
        }
    };
    if let Err(error) = std::fs::create_dir_all(&settings.output_directory) {
        let message = format!(
            "Could not create output folder '{}': {error}",
            settings.output_directory.display()
        );
        send_global_error(&sender, &mut history, &job_id, &message);
        let failed_operations = items.len().saturating_mul(methods.len());
        finish_history(
            &sender,
            &mut history,
            &job_id,
            0,
            failed_operations,
        );
        let _ = sender.send(WorkerEvent::Finished {
            outputs_created: 0,
            failed_operations,
            cancelled: false,
        });
        return;
    }

    // Local executables are created inside the worker thread. PDFium is
    // therefore never sent across thread boundaries.
    let (renderer, renderer_error) = resolve_pdfium(&settings);
    let (tesseract, tesseract_error) = resolve_tesseract(&settings);

    let total_units = items.len().saturating_mul(methods.len()).max(1);
    let mut completed_units = 0usize;
    let mut outputs_created = 0usize;
    let mut skipped_completed = 0usize;
    let completed_checkpoints = if resume {
        match history.as_ref() {
            Some(store) => items.iter().enumerate().map(|(idx, _)| {
                store.completed_methods_for_file(&job_id, idx + 1)
                    .unwrap_or_default()
            }).collect::<Vec<_>>(),
            None => vec![Vec::new(); items.len()],
        }
    } else {
        vec![Vec::new(); items.len()]
    };
    let mut failed_operations = 0usize;

    for (file_index, item) in items.iter().enumerate() {
        if cancel_requested.load(Ordering::Acquire) {
            break;
        }
        let one_based_file_index = file_index + 1;
        let completed_for_file = completed_checkpoints.get(file_index).cloned().unwrap_or_default();
        let mut valid_completed_methods = Vec::new();
        let mut pending_methods = Vec::new();
        for method in methods.iter().copied() {
            let checkpoint_name = match method {
                ConversionMethod::BilingualTable => "Color_Table",
                ConversionMethod::WordConversion => "Color_Source",
            };
            if completed_for_file.iter().any(|saved| saved == checkpoint_name) {
                let checkpoint_path = history.as_ref().and_then(|store| {
                    store.completed_output_for_method(&job_id, one_based_file_index, method).ok().flatten()
                });
                let checkpoint_valid = checkpoint_path.as_ref().is_some_and(|path| path.is_file());
                if checkpoint_valid {
                    valid_completed_methods.push(method);
                    if let Some(output_path) = checkpoint_path {
                        let _ = sender.send(WorkerEvent::OutputCreated {
                            input_name: item.display_name.clone(),
                            method,
                            output_path,
                        });
                    }
                } else {
                    pending_methods.push(method);
                    if let Some(store) = history.as_mut() {
                        let _ = store.record_method_finished(
                            &job_id, one_based_file_index, method, "Interrupted", None,
                        );
                    }
                }
            } else {
                pending_methods.push(method);
            }
        }
        skipped_completed += valid_completed_methods.len();
        completed_units += valid_completed_methods.len();
        if pending_methods.is_empty() {
            record_file_finished(
                &sender,
                &mut history,
                &job_id,
                one_based_file_index,
                "Completed",
            );
            send_status_progress(&sender, completed_units, total_units,
                format!("Retained all completed outputs for {}", item.display_name));
            continue;
        }
        let _ = sender.send(WorkerEvent::FileStarted {
            file_index: one_based_file_index,
            file_count: items.len(),
            input_name: item.display_name.clone(),
        });
        record_file_started(
            &sender,
            &mut history,
            &job_id,
            one_based_file_index,
            &item.display_name,
        );

        let failures_before_file = failed_operations;

        send_status_progress(&sender, completed_units, total_units,
            format!("Inspecting PDF and extracting page data: {}", item.display_name));
        let store = match PageLayoutStore::from_pdf_with_progress(&item.path, |page, total| {
            send_activity_progress(&sender,
                (completed_units as f32 + 0.15 * page as f32 / total.max(1) as f32) / total_units as f32,
                format!("Extracting page {page} of {total}: {}", item.display_name));
        }) {
            Ok(store) => store,
            Err(error) => {
                failed_operations += methods.len();
                let message = format!("PDF inspection failed: {error:#}");
                send_file_error(
                    &sender,
                    &mut history,
                    &job_id,
                    one_based_file_index,
                    &item.display_name,
                    None,
                    &message,
                );
                record_file_finished(
                    &sender,
                    &mut history,
                    &job_id,
                    one_based_file_index,
                    "Failed",
                );
                completed_units += methods.len();
                send_progress(
                    &sender,
                    completed_units,
                    total_units,
                    &item.display_name,
                );
                continue;
            }
        };

        if has_ocr_candidates(&store) {
            let Some(renderer) = renderer.as_ref() else {
                failed_operations += methods.len();
                let message = renderer_error.clone().unwrap_or_else(|| {
                    "This PDF contains pages that need OCR, but no compatible bundled or configured PDFium DLL could be loaded.".to_string()
                });
                send_file_error(
                    &sender,
                    &mut history,
                    &job_id,
                    one_based_file_index,
                    &item.display_name,
                    None,
                    &message,
                );
                record_file_finished(
                    &sender,
                    &mut history,
                    &job_id,
                    one_based_file_index,
                    "Failed",
                );
                completed_units += methods.len();
                send_progress(
                    &sender,
                    completed_units,
                    total_units,
                    &item.display_name,
                );
                continue;
            };

            let Some(tesseract) = tesseract.as_ref() else {
                failed_operations += methods.len();
                let message = tesseract_error.clone().unwrap_or_else(|| {
                    "This PDF contains pages that need OCR, but no usable bundled or configured Tesseract runtime was detected.".to_string()
                });
                send_file_error(
                    &sender,
                    &mut history,
                    &job_id,
                    one_based_file_index,
                    &item.display_name,
                    None,
                    &message,
                );
                record_file_finished(
                    &sender,
                    &mut history,
                    &job_id,
                    one_based_file_index,
                    "Failed",
                );
                completed_units += methods.len();
                send_progress(
                    &sender,
                    completed_units,
                    total_units,
                    &item.display_name,
                );
                continue;
            };

            send_status_progress(
                &sender,
                completed_units,
                total_units,
                format!("Running OCR on candidate pages in {}", item.display_name),
            );

            match store.run_ocr_with_progress(
                renderer, tesseract, &item.path, None, &settings.ocr_languages,
                PdfRenderOptions::default(),
                |page, total| send_activity_progress(&sender,
                    (completed_units as f32 + 0.15 + 0.25 * page as f32 / total.max(1) as f32) / total_units as f32,
                    format!("OCR page {page} of {total}: {}", item.display_name)),
            ) {
                Ok(summary) => {
                    if summary.ocr_failed_page_count > 0 {
                        let message = format!(
                            "OCR completed on {} page(s); {} page(s) contain visible OCR warning placeholders.",
                            summary.ocr_completed_page_count,
                            summary.ocr_failed_page_count
                        );
                        let _ = sender.send(WorkerEvent::Warning {
                            input_name: item.display_name.clone(),
                            message: message.clone(),
                        });
                        record_history_event(
                            &sender,
                            &mut history,
                            &job_id,
                            Some(one_based_file_index),
                            "warning",
                            None,
                            &message,
                        );
                    }
                }
                Err(error) => {
                    failed_operations += methods.len();
                    let message = format!("OCR setup or document OCR failed: {error:#}");
                    send_file_error(
                        &sender,
                        &mut history,
                        &job_id,
                        one_based_file_index,
                        &item.display_name,
                        None,
                        &message,
                    );
                    record_file_finished(
                        &sender,
                        &mut history,
                        &job_id,
                        one_based_file_index,
                        "Failed",
                    );
                    completed_units += methods.len();
                    send_progress(
                        &sender,
                        completed_units,
                        total_units,
                        &item.display_name,
                    );
                    continue;
                }
            }
        }

        // Text pages get positions from PDFium, which reads far more PDFs than
        // the built-in extractor.
        if let Some(renderer) = renderer.as_ref() {
            if let Err(error) = store.apply_text_layer(renderer, &item.path, None) {
                let _ = sender.send(WorkerEvent::Warning {
                    input_name: item.display_name.clone(),
                    message: format!("Page layout could not be preserved for text pages: {error:#}"),
                });
            }
        }

        for method in &pending_methods {
            if cancel_requested.load(Ordering::Acquire) {
                break;
            }
            let method_directory = method_output_directory(
                &settings.output_directory,
                &job_id,
                *method,
            );
            if let Err(error) = std::fs::create_dir_all(&method_directory) {
                failed_operations += 1;
                let message = format!(
                    "Could not create the {} output folder '{}': {error}",
                    method.label(),
                    method_directory.display()
                );
                let _ = sender.send(WorkerEvent::Error {
                    input_name: Some(item.display_name.clone()),
                    method: Some(*method),
                    message: message.clone(),
                });
                record_history_event(
                    &sender,
                    &mut history,
                    &job_id,
                    Some(one_based_file_index),
                    "error",
                    Some(*method),
                    &message,
                );
                completed_units += 1;
                send_progress(
                    &sender,
                    completed_units,
                    total_units,
                    &item.display_name,
                );
                continue;
            }

            record_method_started(
                &sender, &mut history, &job_id, one_based_file_index, *method,
            );

            const MAX_CONVERSION_ATTEMPTS: usize = 2;
            let mut conversion_result = None;

            for attempt in 1..=MAX_CONVERSION_ATTEMPTS {
                let output_path = unique_output_path(
                    &method_directory,
                    &item.display_name,
                    *method,
                );

                send_status_progress(&sender, completed_units, total_units,
                    format!("Writing {} .doc pages for {}", method.label(), item.display_name));
                match generate_word_document_with_progress(&store, *method, &output_path, |page, total| {
                    send_activity_progress(&sender,
                        (completed_units as f32 + 0.4 + 0.5 * page as f32 / total.max(1) as f32) / total_units as f32,
                        format!("Writing {} .doc page {page} of {total}: {}", method.label(), item.display_name));
                }) {
                    Ok(report) => {
                        conversion_result = Some(Ok(report));
                        break;
                    }
                    Err(error) if attempt < MAX_CONVERSION_ATTEMPTS => {
                        let message = format!(
                            "{} conversion attempt {attempt} failed; retrying once: {error:#}",
                            method.label()
                        );
                        let _ = sender.send(WorkerEvent::Warning {
                            input_name: item.display_name.clone(),
                            message: message.clone(),
                        });
                        record_history_event(
                            &sender,
                            &mut history,
                            &job_id,
                            Some(one_based_file_index),
                            "retry",
                            Some(*method),
                            &message,
                        );
                    }
                    Err(error) => {
                        conversion_result = Some(Err(error));
                    }
                }
            }

            match conversion_result.expect("conversion loop always records a result") {
                Ok(report) => {
                    outputs_created += 1;
                    let mut notes = report.docx_report.page_warnings.clone();
                    if *method == ConversionMethod::WordConversion && report.docx_report.image_assets_not_embedded > 0 {
                        notes.push(format!("{} image(s) could not be embedded and are missing from the output.", report.docx_report.image_assets_not_embedded));
                    }
                    if report.docx_report.invalid_xml_characters_replaced > 0 {
                        notes.push(format!("{} character(s) not allowed in Word files were replaced.", report.docx_report.invalid_xml_characters_replaced));
                    }
                    if !notes.is_empty() {
                        let message = format!("{}: {}", method.label(), notes.join(" | "));
                        let _ = sender.send(WorkerEvent::Warning { input_name: item.display_name.clone(), message: message.clone() });
                        record_history_event(&sender, &mut history, &job_id, Some(one_based_file_index), "warning", Some(*method), &message);
                    }
                    let final_path = report.output_path;
                    if let Some(store) = history.as_mut() {
                        if let Err(error) = store.record_completed_method_output(
                            &job_id, one_based_file_index, &item.display_name, *method, &final_path,
                        ) {
                            send_history_warning(&sender, format!(
                                "Could not atomically save the completed output checkpoint: {error:#}"
                            ));
                        }
                    }
                    // Publish the output event only after its durable checkpoint
                    // commits. A restarted worker can re-emit that checkpoint.
                    let _ = sender.send(WorkerEvent::OutputCreated {
                        input_name: item.display_name.clone(),
                        method: *method,
                        output_path: final_path,
                    });
                }
                Err(error) => {
                    failed_operations += 1;
                    let message = format!(
                        "{} output failed after {MAX_CONVERSION_ATTEMPTS} attempts: {error:#}",
                        method.label()
                    );
                    let _ = sender.send(WorkerEvent::Error {
                        input_name: Some(item.display_name.clone()),
                        method: Some(*method),
                        message: message.clone(),
                    });
                    record_history_event(
                        &sender,
                        &mut history,
                        &job_id,
                        Some(one_based_file_index),
                        "error",
                        Some(*method),
                        &message,
                    );
                    record_method_finished(
                        &sender, &mut history, &job_id, one_based_file_index,
                        *method, "Failed", None,
                    );
                }
            }

            completed_units += 1;
            send_progress(
                &sender,
                completed_units,
                total_units,
                &item.display_name,
            );
        }

        let file_cancelled = cancel_requested.load(Ordering::Acquire);
        let file_status = if file_cancelled {
            "Cancelled"
        } else if failed_operations > failures_before_file {
            "CompletedWithErrors"
        } else {
            "Completed"
        };
        record_file_finished(
            &sender,
            &mut history,
            &job_id,
            one_based_file_index,
            file_status,
        );
        if file_cancelled {
            break;
        }
    }

    outputs_created += skipped_completed;
    let cancelled = cancel_requested.load(Ordering::Acquire);
    if cancelled {
        let message = "Cancellation requested; the worker stopped at a safe checkpoint.";
        record_history_event(&sender, &mut history, &job_id, None, "cancelled", None, message);
        if let Some(store) = history.as_mut() {
            if let Err(error) = store.cancel_job(&job_id, outputs_created, failed_operations) {
                send_history_warning(&sender, format!("Could not mark job as cancelled in history: {error:#}"));
            }
        }
    } else {
        finish_history(
            &sender,
            &mut history,
            &job_id,
            outputs_created,
            failed_operations,
        );
    }
    let _ = sender.send(WorkerEvent::Finished {
        outputs_created,
        failed_operations,
        cancelled,
    });
}

fn resolve_pdfium(settings: &AppSettings) -> (Option<PdfiumRenderer>, Option<String>) {
    let bundled = std::env::current_exe().ok()
        .and_then(|path| path.parent().map(|directory| directory.join("pdfium.dll")))
        .filter(|path| path.is_file());
    let mut candidates = Vec::new();
    if let Some(path) = settings.pdfium_library_path.as_ref() { candidates.push(path.clone()); }
    if let Some(path) = bundled {
        if !candidates.contains(&path) { candidates.push(path); }
    }
    let mut last_error = None;
    for path in candidates {
        match PdfiumRenderer::from_library_path(&path) {
            Ok(renderer) => return (Some(renderer), None),
            Err(error) => last_error = Some(format!("PDFium DLL '{}' could not be loaded: {error:#}", path.display())),
        }
    }
    (None, last_error)
}

fn resolve_tesseract(settings: &AppSettings) -> (Option<TesseractEngine>, Option<String>) {
    let configured = settings.tesseract_executable_path.as_deref()
        .and_then(|path| TesseractEngine::from_executable(path).ok());
    if let Some(engine) = configured.as_ref() {
        if engine.missing_languages(&settings.ocr_languages).is_empty() {
            return (configured, None);
        }
    }

    // A previous settings file may point at a system Tesseract that lacks the
    // selected models. Prefer the app-local portable runtime before giving up.
    let bundled_path = std::env::current_exe().ok()
        .and_then(|path| path.parent().map(|directory| directory.join("tesseract").join("tesseract.exe")));
    if let Some(path) = bundled_path.filter(|path| path.is_file()) {
        if let Ok(engine) = TesseractEngine::from_executable(&path) {
            if engine.missing_languages(&settings.ocr_languages).is_empty() {
                return (Some(engine), None);
            }
        }
    }

    match TesseractEngine::discover() {
        Ok(Some(engine)) => (Some(engine), None),
        Ok(None) => configured.map(|engine| (Some(engine), None))
            .unwrap_or((None, None)),
        Err(error) => configured.map(|engine| (Some(engine), None))
            .unwrap_or((None, Some(format!("Tesseract discovery failed: {error:#}")))),
    }
}

fn page_kind_needs_ocr(kind: PageContentKind) -> bool {
    matches!(
        kind,
        PageContentKind::ImageBasedCandidate
            | PageContentKind::MixedContent
            | PageContentKind::NoExtractableText
            | PageContentKind::Uncertain
    )
}

fn has_ocr_candidates(store: &PageLayoutStore) -> bool {
    store
        .inspection()
        .pages
        .iter()
        .any(|page| page_kind_needs_ocr(page.content_kind))
}

fn send_progress(
    sender: &mpsc::Sender<WorkerEvent>,
    completed_units: usize,
    total_units: usize,
    input_name: &str,
) {
    send_status_progress(
        sender,
        completed_units,
        total_units,
        format!("Processed {input_name}"),
    );
}

fn send_status_progress(
    sender: &mpsc::Sender<WorkerEvent>,
    completed_units: usize,
    total_units: usize,
    message: String,
) {
    let _ = sender.send(WorkerEvent::Progress {
        completed_units,
        total_units,
        message,
    });
}

fn send_activity_progress(sender: &mpsc::Sender<WorkerEvent>, progress: f32, message: String) {
    let _ = sender.send(WorkerEvent::ActivityProgress { progress: progress.clamp(0.0, 1.0), message });
}

/// Creates the job-specific folder for one selected conversion method.
/// The job ID is reduced to a filesystem-safe path component; arbitrary caller
/// input can never introduce parent-directory traversal.
fn method_output_directory(
    output_root: &Path,
    job_id: &str,
    method: ConversionMethod,
) -> PathBuf {
    let safe_job_id = job_id
        .chars()
        .filter(|character| character.is_ascii_alphanumeric() || matches!(*character, '-' | '_'))
        .collect::<String>();
    let job_component = if safe_job_id.is_empty() {
        "unknown-job"
    } else {
        safe_job_id.as_str()
    };
    let method_component = match method {
        ConversionMethod::BilingualTable => "Bilingual Table",
        ConversionMethod::WordConversion => "Word Conversion",
    };

    output_root
        .join(format!("Job_{job_component}"))
        .join(method_component)
}

fn unique_output_path(
    output_directory: &Path,
    input_display_name: &str,
    method: ConversionMethod,
) -> PathBuf {
    let suggested = suggested_word_path(output_directory, input_display_name, method);
    if !suggested.exists() {
        return suggested;
    }

    let stem = suggested
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("converted-document");
    for suffix in 2..10_000u32 {
        let candidate = output_directory.join(format!("{stem}_{suffix}.doc"));
        if !candidate.exists() {
            return candidate;
        }
    }

    output_directory.join(format!(
        "{stem}_{}.doc",
        uuid::Uuid::new_v4()
    ))
}

fn record_file_started(
    sender: &mpsc::Sender<WorkerEvent>,
    history: &mut Option<JobHistoryStore>,
    job_id: &str,
    file_index: usize,
    input_name: &str,
) {
    if let Some(store) = history.as_mut() {
        if let Err(error) = store.record_file_started(job_id, file_index, input_name) {
            send_history_warning(sender, format!("Could not update file history: {error:#}"));
        }
    }
}

fn record_file_finished(
    sender: &mpsc::Sender<WorkerEvent>,
    history: &mut Option<JobHistoryStore>,
    job_id: &str,
    file_index: usize,
    status: &str,
) {
    if let Some(store) = history.as_mut() {
        if let Err(error) = store.record_file_finished(job_id, file_index, status) {
            send_history_warning(sender, format!("Could not update file history: {error:#}"));
        }
    }
}

fn record_method_started(
    sender: &mpsc::Sender<WorkerEvent>,
    history: &mut Option<JobHistoryStore>,
    job_id: &str,
    file_index: usize,
    method: ConversionMethod,
) {
    if let Some(store) = history.as_mut() {
        if let Err(error) = store.record_method_started(job_id, file_index, method) {
            send_history_warning(sender, format!("Could not save conversion checkpoint: {error:#}"));
        }
    }
}

fn record_method_finished(
    sender: &mpsc::Sender<WorkerEvent>,
    history: &mut Option<JobHistoryStore>,
    job_id: &str,
    file_index: usize,
    method: ConversionMethod,
    status: &str,
    output_path: Option<&Path>,
) {
    if let Some(store) = history.as_mut() {
        if let Err(error) = store.record_method_finished(
            job_id, file_index, method, status, output_path,
        ) {
            send_history_warning(sender, format!("Could not finish conversion checkpoint: {error:#}"));
        }
    }
}

fn record_history_event(
    sender: &mpsc::Sender<WorkerEvent>,
    history: &mut Option<JobHistoryStore>,
    job_id: &str,
    file_index: Option<usize>,
    event_type: &str,
    method: Option<ConversionMethod>,
    message: &str,
) {
    if let Some(store) = history.as_mut() {
        if let Err(error) = store.record_event(
            job_id,
            file_index,
            event_type,
            method,
            message,
        ) {
            send_history_warning(sender, format!("Could not save job event history: {error:#}"));
        }
    }
}

fn send_file_error(
    sender: &mpsc::Sender<WorkerEvent>,
    history: &mut Option<JobHistoryStore>,
    job_id: &str,
    file_index: usize,
    input_name: &str,
    method: Option<ConversionMethod>,
    message: &str,
) {
    let _ = sender.send(WorkerEvent::Error {
        input_name: Some(input_name.to_string()),
        method,
        message: message.to_string(),
    });
    record_history_event(
        sender,
        history,
        job_id,
        Some(file_index),
        "error",
        method,
        message,
    );
}

fn send_global_error(
    sender: &mpsc::Sender<WorkerEvent>,
    history: &mut Option<JobHistoryStore>,
    job_id: &str,
    message: &str,
) {
    let _ = sender.send(WorkerEvent::Error {
        input_name: None,
        method: None,
        message: message.to_string(),
    });
    record_history_event(
        sender,
        history,
        job_id,
        None,
        "error",
        None,
        message,
    );
}

fn finish_history(
    sender: &mpsc::Sender<WorkerEvent>,
    history: &mut Option<JobHistoryStore>,
    job_id: &str,
    outputs_created: usize,
    failed_operations: usize,
) {
    if let Some(store) = history.as_mut() {
        if let Err(error) = store.finish_job(job_id, outputs_created, failed_operations) {
            send_history_warning(sender, format!("Could not finish job history: {error:#}"));
        }
    }
}

fn send_history_warning(sender: &mpsc::Sender<WorkerEvent>, message: String) {
    let _ = sender.send(WorkerEvent::Warning {
        input_name: "Job History".to_string(),
        message,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FailingWriter;
    impl Write for FailingWriter {
        fn write(&mut self, _buffer: &[u8]) -> io::Result<usize> {
            Err(io::Error::new(io::ErrorKind::BrokenPipe, "closed control pipe"))
        }
        fn flush(&mut self) -> io::Result<()> { Ok(()) }
    }

    #[test]
    fn cancellation_command_reports_a_broken_control_pipe() {
        let result = send_cancel_command(&mut FailingWriter);
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::BrokenPipe);
    }

    #[test]
    fn unexpected_worker_exit_restarts_only_within_the_bounded_policy() {
        assert!(should_restart_worker(false, false, false, 0));
        assert!(should_restart_worker(false, false, false, 1));
        assert!(!should_restart_worker(false, false, false, MAX_WORKER_PROCESS_RESTARTS));
        assert!(!should_restart_worker(true, false, false, 0));
        assert!(!should_restart_worker(false, true, false, 0));
        assert!(!should_restart_worker(false, false, true, 0));
    }

    #[test]
    fn worker_process_request_round_trips_through_json() {
        let request = WorkerProcessRequest {
            job_id: "worker-protocol-test".to_string(),
            mode: AppMode::Standalone,
            items: vec![JobItem {
                path: PathBuf::from("input/sample.pdf"),
                display_name: "sample.pdf".to_string(),
                sha256: Some("test-hash".to_string()),
                source_kind: "PDF".to_string(),
                archive_path: None,
            }],
            methods: vec![ConversionMethod::WordConversion],
            settings: AppSettings::default(),
            resume: false,
        };
        let encoded = serde_json::to_string(&request).unwrap();
        let decoded: WorkerProcessRequest = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.job_id, request.job_id);
        assert_eq!(decoded.items.len(), 1);
        assert_eq!(decoded.items[0].path, request.items[0].path);
        assert_eq!(decoded.methods, request.methods);
    }

    #[test]
    fn worker_events_are_json_line_serializable() {
        let event = WorkerEvent::Finished {
            outputs_created: 2,
            failed_operations: 1,
            cancelled: false,
        };
        let encoded = serde_json::to_string(&event).unwrap();
        let decoded: WorkerEvent = serde_json::from_str(&encoded).unwrap();
        match decoded {
            WorkerEvent::Finished { outputs_created, failed_operations, cancelled } => {
                assert_eq!(outputs_created, 2);
                assert_eq!(failed_operations, 1);
                assert!(!cancelled);
            }
            _ => panic!("Expected Finished event"),
        }
    }

    #[test]
    fn candidate_page_detection_includes_only_ocr_relevant_classes() {
        assert!(page_kind_needs_ocr(PageContentKind::ImageBasedCandidate));
        assert!(page_kind_needs_ocr(PageContentKind::MixedContent));
        assert!(page_kind_needs_ocr(PageContentKind::NoExtractableText));
        assert!(page_kind_needs_ocr(PageContentKind::Uncertain));
        assert!(!page_kind_needs_ocr(PageContentKind::DigitalText));
    }

    #[test]
    fn lan_mode_is_rejected_instead_of_running_locally() {
        let settings = AppSettings::default();
        let result = WorkerHandle::spawn(
            "lan-job".to_string(),
            AppMode::Lan,
            Vec::new(),
            Vec::new(),
            settings,
        );
        assert!(result.is_err());
    }

    #[test]
    fn outputs_are_separated_by_job_and_conversion_method() {
        let root = Path::new("output");
        let table = method_output_directory(
            root,
            "job-123",
            ConversionMethod::BilingualTable,
        );
        let source = method_output_directory(
            root,
            "job-123",
            ConversionMethod::WordConversion,
        );

        assert_eq!(table, PathBuf::from("output/Job_job-123/Bilingual Table"));
        assert_eq!(source, PathBuf::from("output/Job_job-123/Word Conversion"));
        assert_ne!(table, source);
        assert_ne!(
            table,
            method_output_directory(
                root,
                "job-456",
                ConversionMethod::BilingualTable,
            )
        );
    }

    #[test]
    fn job_id_cannot_escape_the_output_root() {
        let path = method_output_directory(
            Path::new("output"),
            "../../outside",
            ConversionMethod::BilingualTable,
        );
        assert_eq!(
            path,
            PathBuf::from("output/Job_outside/Bilingual Table")
        );
    }

    #[test]
    fn unique_output_path_adds_a_suffix_when_a_file_already_exists() {
        let folder = std::env::temp_dir().join(format!(
            "pdf-worker-output-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&folder).unwrap();

        let first = unique_output_path(
            &folder,
            "report.pdf",
            ConversionMethod::BilingualTable,
        );
        std::fs::write(&first, b"existing").unwrap();

        let second = unique_output_path(
            &folder,
            "report.pdf",
            ConversionMethod::BilingualTable,
        );
        assert_ne!(first, second);
        assert!(second.file_name().unwrap().to_string_lossy().contains("_2"));

        std::fs::remove_dir_all(folder).unwrap();
    }
}

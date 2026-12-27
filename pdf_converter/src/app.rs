use crate::{
    core::models::{AppMode, ConversionMethod, JobItem, SubmissionItem},
    conversion::legacy_doc_exporter::LegacyDocExporter,
    engine::{ocr::TesseractEngine, pdf_renderer::PdfiumRenderer},
    gui,
    gui::settings::SettingsAction,
    intake::archive_manager::{ArchivePasswordRequest, ArchivePasswords, SkippedArchives},
    storage::{
        history::{JobHistoryEntry, JobHistoryEvent, JobHistoryStore},
        settings::AppSettings,
    },
    worker::{WorkerEvent, WorkerHandle},
};
use eframe::egui;
use std::{fs::File, path::PathBuf, sync::mpsc::{self, Receiver, Sender, TryRecvError}, thread, time::Duration};
use zeroize::Zeroizing;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stage { Welcome, LanSetup, Files, Methods, Processing, Results }

pub struct PdfConverterApp {
    stage: Stage,
    mode: Option<AppMode>,
    lan_role: gui::lan_setup::LanRole,
    lan_host_address: String,
    lan_pairing_code: Zeroizing<String>,
    lan_reconnect_job_id: String,
    lan_hosts: Vec<crate::lan::LanHostAdvertisement>,
    lan_host_status: String,
    lan_host_running: bool,
    lan_host_stop: Option<Sender<()>>,
    lan_host_events: Option<Receiver<String>>,
    lan_client_result: Option<Receiver<Result<Vec<PathBuf>, String>>>,
    selected_items: Vec<SubmissionItem>,
    items: Vec<JobItem>,
    _archive_workspace: Option<tempfile::TempDir>,
    archive_passwords: ArchivePasswords,
    skipped_archives: SkippedArchives,
    password_request: Option<ArchivePasswordRequest>,
    password_input: Zeroizing<String>,
    methods: Vec<ConversionMethod>,
    status: String,
    job_id: Option<String>,

    settings: AppSettings,
    settings_open: bool,
    settings_status: String,
    settings_pdfium_path: String,
    settings_tesseract_path: String,
    settings_libreoffice_path: String,
    settings_output_directory: String,
    settings_languages: String,
    language_download_receiver: Option<Receiver<Result<(PathBuf, Vec<String>), String>>>,
    pdfium_renderer: Option<PdfiumRenderer>,
    tesseract_engine: Option<TesseractEngine>,
    legacy_doc_exporter: Option<LegacyDocExporter>,
    worker: Option<WorkerHandle>,
    worker_progress: f32,
    output_paths: Vec<PathBuf>,
    worker_messages: Vec<String>,
    worker_output_count: usize,
    worker_failure_count: usize,
    file_runs: Vec<gui::processing::FileRun>,
    current_file: usize,

    history_open: bool,
    history_status: String,
    history_entries: Vec<JobHistoryEntry>,
    history_selected_job_id: Option<String>,
    history_events: Vec<JobHistoryEvent>,
    _history_session_lock: Option<File>,
}

impl PdfConverterApp {
    pub fn new() -> Self {
        let (mut settings, mut settings_status) = match AppSettings::load() {
            Ok(settings) => (settings, "Settings loaded.".to_string()),
            Err(error) => (
                AppSettings::default(),
                format!("Could not load saved settings; defaults are active: {error:#}"),
            ),
        };

        let bundled_pdfium = std::env::current_exe().ok()
            .and_then(|path| path.parent().map(|directory| directory.join("pdfium.dll")))
            .filter(|path| path.is_file());
        let mut pdfium_candidates = Vec::new();
        if let Some(path) = settings.pdfium_library_path.clone() {
            pdfium_candidates.push(path);
        }
        if let Some(path) = bundled_pdfium {
            if !pdfium_candidates.contains(&path) { pdfium_candidates.push(path); }
        }
        let mut pdfium_renderer = None;
        let mut resolved_pdfium_path = None;
        let mut pdfium_error = None;
        for path in pdfium_candidates {
            match PdfiumRenderer::from_library_path(&path) {
                Ok(renderer) => {
                    pdfium_renderer = Some(renderer);
                    resolved_pdfium_path = Some(path);
                    break;
                }
                Err(error) => pdfium_error = Some(format!("PDFium DLL '{}' could not be loaded: {error:#}", path.display())),
            }
        }
        if let Some(path) = resolved_pdfium_path.as_ref() {
            settings.pdfium_library_path = Some(path.clone());
            settings_status = format!("PDFium runtime loaded: {}", path.display());
        } else if let Some(error) = pdfium_error {
            settings_status = error;
        }
        let configured_pdfium = resolved_pdfium_path.clone().or(settings.pdfium_library_path.clone());

        let mut tesseract_engine = None;
        if let Some(path) = settings.tesseract_executable_path.as_deref() {
            match TesseractEngine::from_executable(path) {
                Ok(engine) => tesseract_engine = Some(engine),
                Err(error) => {
                    settings_status = format!("Saved Tesseract executable could not be loaded: {error:#}");
                }
            }
        }
        let needs_ocr_fallback = tesseract_engine.as_ref().map_or(true, |engine| {
            !engine.missing_languages(&settings.ocr_languages).is_empty()
        });
        if needs_ocr_fallback {
            let bundled_tesseract = std::env::current_exe().ok()
                .and_then(|path| path.parent().map(|directory| directory.join("tesseract").join("tesseract.exe")))
                .filter(|path| path.is_file());
            if let Some(path) = bundled_tesseract {
                if let Ok(engine) = TesseractEngine::from_executable(&path) {
                    if engine.missing_languages(&settings.ocr_languages).is_empty() {
                        tesseract_engine = Some(engine);
                    }
                }
            }
        }
        if tesseract_engine.is_none() {
            if let Ok(Some(engine)) = TesseractEngine::discover() {
                tesseract_engine = Some(engine);
            }
        }

        let settings_pdfium_path = configured_pdfium.as_ref()
            .map(|path| path.display().to_string()).unwrap_or_default();
        let settings_tesseract_path = tesseract_engine
            .as_ref()
            .map(|engine| engine.executable().display().to_string())
            .or_else(|| settings.tesseract_executable_path.as_ref().map(|path| path.display().to_string()))
            .unwrap_or_default();
        // DOCX export is native. Do not probe for or require an office suite.
        let legacy_doc_exporter = None;
        let settings_libreoffice_path = String::new();
        let settings_output_directory = settings.output_directory.display().to_string();
        let settings_languages = settings.ocr_languages.join(", ");

        let (history_entries, history_status, history_session_lock) =
            match JobHistoryStore::open_default() {
                Ok(mut history) => {
                    let mut session_lock = None;
                    let mut status = match crate::storage::history::acquire_history_session_lock(
                        history.path(),
                    ) {
                        Ok(Some(lock)) => {
                            session_lock = Some(lock);
                            match history.recover_interrupted_jobs() {
                                Ok(0) => "Local job history loaded.".to_string(),
                                Ok(count) => format!(
                                    "Local job history loaded; {count} unfinished job(s) marked Interrupted."
                                ),
                                Err(error) => format!(
                                    "Could not recover interrupted history jobs: {error:#}"
                                ),
                            }
                        }
                        Ok(None) => "Another application instance holds the history lock; unfinished jobs were left unchanged.".to_string(),
                        Err(error) => format!(
                            "Could not acquire history recovery lock; unfinished jobs were left unchanged: {error:#}"
                        ),
                    };
                    let entries = match history.list_recent_jobs(50) {
                        Ok(entries) => entries,
                        Err(error) => {
                            status = format!("Could not load recent job history: {error:#}");
                            Vec::new()
                        }
                    };
                    (entries, status, session_lock)
                }
                Err(error) => (
                    Vec::new(),
                    format!("Local job history is unavailable: {error:#}"),
                    None,
                ),
            };

        Self {
            stage: Stage::Welcome,
            mode: Some(AppMode::Standalone),
            lan_role: gui::lan_setup::LanRole::Client,
            lan_host_address: String::new(),
            lan_pairing_code: Zeroizing::new(String::new()),
            lan_reconnect_job_id: String::new(),
            lan_hosts: Vec::new(),
            lan_host_status: String::new(),
            lan_host_running: false,
            lan_host_stop: None,
            lan_host_events: None,
            lan_client_result: None,
            selected_items: vec![],
            items: vec![],
            _archive_workspace: None,
            archive_passwords: ArchivePasswords::new(),
            skipped_archives: SkippedArchives::new(),
            password_request: None,
            password_input: Zeroizing::new(String::new()),
            methods: vec![],
            status: "Ready".into(),
            job_id: None,

            settings,
            settings_open: false,
            settings_status,
            settings_pdfium_path,
            settings_tesseract_path,
            settings_libreoffice_path,
            settings_output_directory,
            settings_languages,
            language_download_receiver: None,
            pdfium_renderer,
            tesseract_engine,
            legacy_doc_exporter,
            worker: None,
            worker_progress: 0.0,
            output_paths: Vec::new(),
            worker_messages: Vec::new(),
            worker_output_count: 0,
            worker_failure_count: 0,
            file_runs: Vec::new(),
            current_file: 0,

            history_open: false,
            history_status,
            history_entries,
            history_selected_job_id: None,
            history_events: Vec::new(),
            _history_session_lock: history_session_lock,
        }
    }

    /// Primary buttons, fixed at the bottom-right of every screen.
    fn footer_actions(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let next = |ui: &mut egui::Ui, enabled: bool| ui.add_enabled(enabled, gui::theme::primary("Continue")).clicked();
        match self.stage {
            Stage::Welcome => {
                if next(ui, self.mode.is_some()) {
                    self.stage = if self.mode == Some(AppMode::Lan) { Stage::LanSetup } else { Stage::Files };
                }
            }
            Stage::LanSetup => {
                let client = self.lan_role == gui::lan_setup::LanRole::Client;
                let ready = self.lan_pairing_code.trim().len() >= 8 && !self.lan_host_address.trim().is_empty();
                if client && next(ui, ready) { self.stage = Stage::Files; }
            }
            Stage::Files => {
                if next(ui, !self.selected_items.is_empty()) { self.stage = Stage::Methods; }
            }
            Stage::Methods => {
                if next(ui, !self.methods.is_empty() && !self.selected_items.is_empty()) { self.start_job(); }
            }
            Stage::Processing => {
                if let Some(worker) = self.worker.as_ref() {
                    if ui.button("Cancel job").clicked() {
                        worker.cancel();
                        self.status = "Cancellation requested. The current step will finish first.".into();
                    }
                }
            }
            Stage::Results => {
                if ui.add(gui::theme::primary("Start new run")).clicked() { self.start_new_run(); }
                if ui.button("Close").clicked() { ctx.send_viewport_cmd(egui::ViewportCommand::Close); }
            }
        }
    }

    fn go_back(&mut self) {
        self.stage = match self.stage {
            Stage::Welcome => Stage::Welcome,
            Stage::LanSetup => Stage::Welcome,
            Stage::Files => if self.mode == Some(AppMode::Lan) { Stage::LanSetup } else { Stage::Welcome },
            Stage::Methods => Stage::Files,
            Stage::Processing => Stage::Methods,
            Stage::Results => Stage::Welcome,
        };
    }

    fn start_lan_host(&mut self) {
        if self.lan_host_running { return; }
        if self.lan_pairing_code.trim().len() < 8 {
            self.lan_host_status = "Pairing code must contain at least 8 characters.".into();
            return;
        }
        let pairing = self.lan_pairing_code.as_str().to_owned();
        let settings = self.settings.clone();
        let (stop_tx, stop_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        thread::Builder::new().name("pdf-converter-lan-host".into()).spawn(move || {
            match crate::lan::recover_pending_host_jobs(&settings) {
                Ok(0) => {}
                Ok(count) => { let _ = event_tx.send(format!(
                    "Recovered {count} fully uploaded LAN job(s). Open Job History to resume interrupted host conversions."
                )); }
                Err(error) => { let _ = event_tx.send(format!(
                    "LAN recovery warning: retained uploads could not all be reconciled with job history: {error:#}"
                )); }
            }
            let host = match crate::lan::LanHost::bind(("0.0.0.0", crate::lan::LAN_TCP_PORT), std::env::var("COMPUTERNAME").unwrap_or_else(|_| "PDF Converter Host".into()), pairing) {
                Ok(host) => host,
                Err(error) => { let _ = event_tx.send(format!("Host startup failed: {error:#}")); return; }
            };
            let _ = event_tx.send(format!("LAN host active on TCP port {}. Share the pairing code with your client.", host.advertisement().port));
            loop {
                match stop_rx.try_recv() {
                    Ok(()) | Err(mpsc::TryRecvError::Disconnected) => break,
                    Err(mpsc::TryRecvError::Empty) => {}
                }
                match host.accept_request(Duration::from_millis(500)) {
                    Ok(crate::lan::LanRequest::Job(job)) => {
                        let id = job.manifest.job_id.clone();
                        let _ = event_tx.send(format!("Received job {id}; processing on host."));
                        match crate::lan::process_received_job(job, settings.clone()) {
                            Ok(manifest) => { let _ = event_tx.send(format!("Job {id} completed; {} output(s) retained and sent when the client connection was available.", manifest.files.len())); }
                            Err(error) => { let _ = event_tx.send(format!("Job {id}: {error:#}. Any completed output remains retained on the host if conversion reached the result stage.")); }
                        }
                    }
                    Ok(crate::lan::LanRequest::ResultsDownloaded { job_id }) => {
                        let _ = event_tx.send(format!("Client retrieved results for job {job_id}."));
                    }
                    Err(error) if error.to_string().contains("Timed out waiting") => {}
                    Err(error) => { let _ = event_tx.send(format!("LAN request warning: {error:#}")); }
                }
            }
            let _ = event_tx.send("LAN host stopped.".into());
        }).expect("LAN host thread could not be started");
        self.lan_host_stop = Some(stop_tx);
        self.lan_host_events = Some(event_rx);
        self.lan_host_running = true;
        self.lan_host_status = "Starting LAN host…".into();
    }

    fn reconnect_lan_results(&mut self) {
        if self.lan_client_result.is_some() {
            self.status = "A LAN transfer is already running.".into();
            return;
        }
        let address = self.lan_host_address.trim().to_string();
        let pairing = self.lan_pairing_code.as_str().to_owned();
        let job_id = self.lan_reconnect_job_id.trim().to_string();
        if address.is_empty() || pairing.trim().len() < 8 || job_id.is_empty() {
            self.status = "Enter the host address, pairing code and job ID.".into();
            return;
        }
        let destination = PathBuf::from(self.settings_output_directory.trim());
        let worker_job_id = job_id.clone();
        let (sender, receiver) = mpsc::channel();
        thread::Builder::new().name("pdf-converter-lan-reconnect".into()).spawn(move || {
            let result = crate::lan::download_results(&address, &pairing, &worker_job_id, &destination)
                .map_err(|error| format!("{error:#}"));
            let _ = sender.send(result);
        }).expect("LAN reconnect task could not be started");
        self.job_id = Some(job_id);
        self.lan_client_result = Some(receiver);
        self.status = "Reconnecting to the host and retrieving retained results…".into();
        self.stage = Stage::Processing;
    }

    fn stop_lan_host(&mut self) {
        if let Some(stop) = self.lan_host_stop.as_ref() { let _ = stop.send(()); }
        self.lan_host_status = "Stop requested. Any active conversion will finish before the host shuts down.".into();
    }

    fn poll_lan(&mut self) {
        let mut host_messages = Vec::new();
        if let Some(events) = self.lan_host_events.as_ref() {
            loop {
                match events.try_recv() {
                    Ok(message) => host_messages.push(message),
                    Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => break,
                }
            }
        }
        for message in host_messages {
            self.lan_host_status = message;
            if self.lan_host_status == "LAN host stopped." || self.lan_host_status.starts_with("Host startup failed:") {
                self.lan_host_running = false;
                self.lan_host_stop = None;
            }
        }

        let client_result = self.lan_client_result.as_ref().map(|receiver| receiver.try_recv());
        match client_result {
            Some(Ok(result)) => {
                self.lan_client_result = None;
                match result {
                    Ok(paths) => {
                        // The host does not report per-file times to clients.
                        for file in &mut self.file_runs { file.outputs = self.methods.clone(); }
                        self.output_paths = paths;
                        self.worker_output_count = self.output_paths.len();
                        self.worker_failure_count = 0;
                        self.worker_progress = 1.0;
                        self.status = format!("LAN conversion completed: {} output file(s) received.", self.output_paths.len());
                        self.stage = Stage::Results;
                    }
                    Err(error) => {
                        self.worker_failure_count = 1;
                        self.status = format!("LAN job {}: {error}. The job ID is available for reconnect retrieval.", self.job_id.as_deref().unwrap_or("unknown"));
                        self.stage = Stage::Results;
                    }
                }
            }
            Some(Err(TryRecvError::Disconnected)) => {
                self.lan_client_result = None;
                self.status = "LAN client task stopped unexpectedly. Use the saved job ID to reconnect if the host completed the job.".into();
                self.stage = Stage::Results;
            }
            Some(Err(TryRecvError::Empty)) | None => {}
        }
    }

    fn start_job(&mut self) {
        if self.language_download_receiver.is_some() {
            self.status = "Wait for the OCR language download to finish before starting conversion.".into();
            return;
        }
        if self.selected_items.is_empty() {
            self.status = "Select at least one PDF, folder or ZIP archive.".into();
            return;
        }
        if self.methods.is_empty() {
            self.status = "Select at least one conversion method.".into();
            return;
        }
        if self.settings_output_directory.trim().is_empty() {
            self.status = "Choose an output folder in Settings before starting conversion.".into();
            self.settings_open = true;
            return;
        }

        let discovery = crate::intake::selection::discover_pdfs(
            &self.selected_items,
            &self.archive_passwords,
            &self.skipped_archives,
        );

        let (pdfs, warnings, archive_workspace) = match discovery {
            Ok(result) => result,
            Err(request) => {
                if request.password_rejected {
                    self.archive_passwords.remove(&request.archive_label);
                    self.password_input.clear();
                    self.status = "The password was not accepted. Please try again.".into();
                } else {
                    self.status = "A password is required to continue extracting this archive.".into();
                }
                self.password_request = Some(request);
                self._archive_workspace = None;
                self.items.clear();
                return;
            }
        };

        self.password_request = None;
        self.items = pdfs;
        self._archive_workspace = archive_workspace;

        if self.items.is_empty() {
            self._archive_workspace = None;
            self.status = if warnings.is_empty() {
                "No processable PDF files were found in the selected items.".into()
            } else {
                warnings.join(" | ")
            };
            return;
        }

        self.status = if warnings.is_empty() {
            format!("{} unique PDF file(s) queued.", self.items.len())
        } else {
            format!(
                "{} unique PDF file(s) queued. Warnings: {}",
                self.items.len(),
                warnings.join(" | ")
            )
        };
        let output = std::path::PathBuf::from(self.settings_output_directory.trim());
        let counter = crate::storage::settings::settings_file_path()
            .map(|path| path.with_file_name("job_counter.txt"));
        let number = match counter.and_then(|path| Ok(crate::core::job_number::next(&path, &output)?)) {
            Ok(number) => number,
            Err(error) => {
                self.status = format!("Could not create the next job number: {error:#}");
                return;
            }
        };
        let computer = (self.mode == Some(AppMode::Lan))
            .then(|| std::env::var("COMPUTERNAME").unwrap_or_default());
        self.job_id = Some(crate::core::job_number::identifier(number, computer.as_deref()));
        self.lan_reconnect_job_id = self.job_id.clone().unwrap_or_default();
        self.file_runs = self.items.iter().map(|item| gui::processing::FileRun::new(item.display_name.clone())).collect();
        self.output_paths.clear();
        self.worker_messages.clear();
        self.worker_progress = 0.0;
        self.worker_output_count = 0;
        self.worker_failure_count = 0;

        let mut worker_settings = self.settings.clone();
        worker_settings.output_directory = PathBuf::from(self.settings_output_directory.trim());
        worker_settings.pdfium_library_path = non_empty_path(&self.settings_pdfium_path);
        worker_settings.tesseract_executable_path = non_empty_path(&self.settings_tesseract_path);
        worker_settings.libreoffice_executable_path = None;
        worker_settings.ocr_languages = parse_language_codes(&self.settings_languages);

        if self.mode == Some(AppMode::Lan) && self.lan_role == gui::lan_setup::LanRole::Client {
            if self.lan_host_address.trim().is_empty() || self.lan_pairing_code.trim().len() < 8 {
                self.status = "Enter a LAN host address and a valid pairing code.".into();
                self.stage = Stage::Methods;
                return;
            }
            let address = self.lan_host_address.trim().to_string();
            let pairing = self.lan_pairing_code.as_str().to_owned();
            let job_id = self.job_id.clone().unwrap_or_default();
            let paths = self.items.iter().map(|item| item.path.clone()).collect::<Vec<_>>();
            let methods = self.methods.iter().map(|method| match method {
                ConversionMethod::BilingualTable => "Color_Table".to_string(),
                ConversionMethod::WordConversion => "Color_Source".to_string(),
            }).collect::<Vec<_>>();
            let destination = worker_settings.output_directory.clone();
            let (sender, receiver) = mpsc::channel();
            thread::Builder::new().name("pdf-converter-lan-client".into()).spawn(move || {
                let result = crate::lan::submit_job_and_receive_results(&address, &pairing, job_id, &paths, &methods, &destination)
                    .map_err(|error| format!("{error:#}"));
                let _ = sender.send(result);
            }).expect("LAN client task could not be started");
            self.lan_client_result = Some(receiver);
            self.status = format!("Uploading PDFs to the LAN host. Job ID: {}. Keep this ID to reconnect if the connection drops.", self.job_id.as_deref().unwrap_or("unknown"));
            self.stage = Stage::Processing;
            return;
        }

        match WorkerHandle::spawn(
            self.job_id.clone().unwrap_or_default(),
            self.mode.unwrap_or(AppMode::Standalone),
            self.items.clone(),
            self.methods.clone(),
            worker_settings,
        ) {
            Ok(worker) => {
                self.worker = Some(worker);
                self.status = format!(
                    "Background worker started. Processing {} PDF file(s) in FIFO order.",
                    self.items.len()
                );
                self.stage = Stage::Processing;
            }
            Err(error) => {
                self.status = format!("Could not start the conversion worker: {error:#}");
                self.stage = Stage::Methods;
            }
        }
    }

    fn poll_worker(&mut self) {
        let mut events = Vec::new();
        let mut worker_disconnected = false;
        if let Some(worker) = self.worker.as_ref() {
            loop {
                match worker.try_recv() {
                    Ok(event) => events.push(event),
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        worker_disconnected = true;
                        break;
                    }
                }
            }
        }

        let mut finished = false;
        for event in events {
            match event {
                WorkerEvent::FileStarted {
                    file_index,
                    file_count,
                    input_name,
                } => {
                    self.file_runs.iter_mut().for_each(|file| file.stop());
                    self.current_file = file_index.saturating_sub(1);
                    if let Some(file) = self.file_runs.get_mut(self.current_file) {
                        file.started = Some(std::time::Instant::now());
                    }
                    self.status = format!(
                        "Processing file {file_index} of {file_count}: {input_name}"
                    );
                }
                WorkerEvent::Progress {
                    completed_units,
                    total_units,
                    message,
                } => {
                    let completed_progress = if total_units == 0 {
                        0.0
                    } else {
                        (completed_units as f32 / total_units as f32).clamp(0.0, 1.0)
                    };
                    self.worker_progress = self.worker_progress.max(completed_progress);
                    self.status = message;
                }
                WorkerEvent::ActivityProgress { progress, message } => {
                    self.worker_progress = self.worker_progress.max(progress.clamp(0.0, 1.0));
                    self.status = message;
                }
                WorkerEvent::OutputCreated {
                    input_name,
                    method,
                    output_path,
                } => {
                    let index = match self.file_runs.get(self.current_file) {
                        Some(file) if file.name == input_name => Some(self.current_file),
                        _ => self.file_runs.iter().position(|file| file.name == input_name),
                    };
                    if let Some(file) = index.and_then(|index| self.file_runs.get_mut(index)) {
                        file.outputs.push(method);
                    }
                    if !self.output_paths.contains(&output_path) {
                        self.output_paths.push(output_path.clone());
                    }
                    self.status = format!(
                        "{} output created for {}: {}",
                        method.label(),
                        input_name,
                        output_path.display()
                    );
                }
                WorkerEvent::Warning {
                    input_name,
                    message,
                } => {
                    let summary = format!("{input_name}: {message}");
                    self.worker_messages.push(summary.clone());
                    self.status = summary;
                }
                WorkerEvent::Error {
                    input_name,
                    method,
                    message,
                } => {
                    if let Some(name) = input_name.as_ref() {
                        for file in self.file_runs.iter_mut().filter(|file| &file.name == name) { file.failed = true; }
                    }
                    let prefix = match (input_name, method) {
                        (Some(name), Some(method)) => format!("{} — {}: ", name, method.label()),
                        (Some(name), None) => format!("{name}: "),
                        (None, Some(method)) => format!("{}: ", method.label()),
                        (None, None) => String::new(),
                    };
                    let summary = format!("{prefix}{message}");
                    self.worker_messages.push(summary.clone());
                    self.status = summary;
                }
                WorkerEvent::Finished {
                    outputs_created,
                    failed_operations,
                    cancelled,
                } => {
                    self.worker_output_count = outputs_created;
                    self.worker_failure_count = failed_operations;
                    if cancelled {
                        self.status = "Job cancelled. Completed outputs have been kept.".into();
                    }
                    finished = true;
                }
            }
        }

        if worker_disconnected && !finished {
            self.worker_failure_count += 1;
            self.worker_messages.push(
                "The background worker stopped unexpectedly before reporting completion.".into()
            );
            finished = true;
        }

        if finished {
            if self.mode == Some(AppMode::Lan) {
                if let Some(job_id) = self.job_id.as_deref() {
                    if !self.output_paths.is_empty() {
                        if let Err(error) = crate::lan::persist_results(job_id, &self.output_paths) {
                            self.worker_messages.push(format!(
                                "LAN recovery completed, but durable result retention failed: {error:#}"
                            ));
                        }
                    }
                }
            }
            self.file_runs.iter_mut().for_each(|file| file.stop());
            self.worker_progress = 1.0;
            self.worker = None;
            if !self.status.starts_with("Job cancelled.") {
                self.status = format!(
                    "Conversion finished: {} output file(s) created, {} failed operation(s).",
                    self.worker_output_count,
                    self.worker_failure_count
                );
            }
            self.stage = Stage::Results;
        }
    }

    fn submit_archive_password(&mut self, request: &ArchivePasswordRequest) {
        let password = std::mem::take(&mut *self.password_input);
        self.archive_passwords.insert(
            request.archive_label.clone(),
            Zeroizing::new(password),
        );
        self.password_request = None;
        self.start_job();
    }

    fn skip_protected_archive(&mut self, request: &ArchivePasswordRequest) {
        self.archive_passwords.remove(&request.archive_label);
        self.skipped_archives.insert(request.archive_label.clone());
        self.password_input.clear();
        self.password_request = None;
        self.start_job();
    }

    fn cancel_password_prompt(&mut self) {
        self.password_input.clear();
        self.archive_passwords.clear();
        self.skipped_archives.clear();
        self.password_request = None;
        self.status = "ZIP password request cancelled. No conversion was started.".into();
    }

    /// Starts a clean wizard session without changing persisted settings
    /// or touching any previously completed output/history.
    fn start_new_run(&mut self) {
        self.selected_items.clear();
        self.items.clear();
        self.lan_client_result = None;
        self._archive_workspace = None;
        self.archive_passwords.clear();
        self.skipped_archives.clear();
        self.password_request = None;
        self.password_input.clear();
        self.methods.clear();
        self.job_id = None;
        self.worker = None;
        self.worker_progress = 0.0;
        self.output_paths.clear();
        self.worker_messages.clear();
        self.worker_output_count = 0;
        self.worker_failure_count = 0;
        self.file_runs.clear();
        self.status = "Ready for a new run.".into();
        self.stage = Stage::Files;
    }

    fn save_settings(&mut self) {
        let output = self.settings_output_directory.trim();
        if output.is_empty() {
            self.settings_status = "Choose an output folder before saving.".into();
            return;
        }

        let output_path = PathBuf::from(output);
        if output_path.exists() && !output_path.is_dir() {
            self.settings_status = "The selected output location is a file, not a folder.".into();
            return;
        }

        let languages = self.settings_languages
            .split(',')
            .map(str::trim)
            .filter(|language| !language.is_empty())
             .map(|language| language.replace('-', "_").to_ascii_lowercase())
            .filter(|language| language.len() <= 16 && language.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'))
            .collect::<Vec<_>>();

        self.settings.output_directory = output_path;
        self.settings.ocr_languages = if languages.is_empty() {
            vec!["eng".to_string()]
        } else {
            languages
        };

        if !self.settings_tesseract_path.trim().is_empty() {
            self.settings.tesseract_executable_path =
                Some(PathBuf::from(self.settings_tesseract_path.trim()));
        }
        if !self.settings_pdfium_path.trim().is_empty() {
            self.settings.pdfium_library_path =
                Some(PathBuf::from(self.settings_pdfium_path.trim()));
        }

        // The legacy LibreOffice setting is retained only for backward-compatible
        // settings deserialization. It is deliberately ignored by native DOCX export.
        self.settings.libreoffice_executable_path = None;
        self.legacy_doc_exporter = None;

        match self.settings.save() {
            Ok(path) => {
                self.settings_status = format!("Settings saved to {}.", path.display());
            }
            Err(error) => {
                self.settings_status = format!("Could not save settings: {error:#}");
            }
        }
    }

    fn apply_settings_action(&mut self, action: SettingsAction, ctx: &egui::Context) {
        match action {
            SettingsAction::ValidatePdfium(path) => {
                if self.pdfium_renderer.is_some() {
                    self.settings_status = "A PDFium library is already loaded. Restart the application to change it.".into();
                    return;
                }
                match PdfiumRenderer::from_library_path(&path) {
                    Ok(renderer) => {
                        self.settings_pdfium_path = path.display().to_string();
                        self.settings.pdfium_library_path = Some(path);
                        self.pdfium_renderer = Some(renderer);
                        self.settings_status = "PDFium loaded successfully.".into();
                        self.save_settings();
                    }
                    Err(error) => {
                        self.settings_status = format!("PDFium validation failed: {error:#}");
                    }
                }
            }
            SettingsAction::ValidateTesseract(path) => {
                let result = if let Some(path) = path {
                    TesseractEngine::from_executable(&path)
                } else {
                    TesseractEngine::discover()
                        .and_then(|engine| engine.ok_or_else(|| anyhow::anyhow!("Tesseract was not found in the standard Windows locations or PATH.")))
                };

                match result {
                    Ok(engine) => {
                        self.settings_tesseract_path = engine.executable().display().to_string();
                        self.settings.tesseract_executable_path = Some(engine.executable().to_path_buf());
                        let languages = engine.available_languages().iter().cloned().collect::<Vec<_>>().join(", ");
                        self.tesseract_engine = Some(engine);
                        self.settings_status = format!("Tesseract validated. Installed language packs: {languages}");
                        self.save_settings();
                    }
                    Err(error) => {
                        self.tesseract_engine = None;
                        self.settings_status = format!("Tesseract validation failed: {error:#}");
                    }
                }
            }
            SettingsAction::DownloadLanguagePacks(languages) => {
                if self.language_download_receiver.is_some() {
                    self.settings_status = "An OCR language download is already running.".into();
                    return;
                }
                let executable = self.tesseract_engine.as_ref()
                    .map(|engine| engine.executable().to_path_buf())
                    .or_else(|| self.settings.tesseract_executable_path.clone());
                let (sender, receiver) = mpsc::channel();
                let repaint_context = ctx.clone();
                self.language_download_receiver = Some(receiver);
                self.settings_status = format!("Downloading OCR models: {}. This may take a few minutes.", languages.join(", "));
                thread::spawn(move || {
                    let result = (|| -> anyhow::Result<(PathBuf, Vec<String>)> {
                        let engine = if let Some(path) = executable {
                            TesseractEngine::from_executable(&path)?
                        } else {
                            TesseractEngine::discover()?
                                .ok_or_else(|| anyhow::anyhow!("Tesseract was not found."))?
                        };
                        let directory = engine.download_language_models(&languages)?;
                        Ok((directory, languages))
                    })().map_err(|error| format!("{error:#}"));
                    let _ = sender.send(result);
                    repaint_context.request_repaint();
                });
            }
            SettingsAction::Save => self.save_settings(),
        }
    }

    fn poll_language_download(&mut self) {
        let completed = match self.language_download_receiver.as_ref() {
            Some(receiver) => match receiver.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Err("The OCR language download worker stopped unexpectedly.".into())),
            },
            None => None,
        };
        let Some(result) = completed else { return; };
        self.language_download_receiver = None;
        match result {
            Ok((directory, languages)) => {
                self.settings.ocr_languages = languages.clone();
                self.settings_languages = languages.join(", ");
                let executable = self.tesseract_engine.as_ref()
                    .map(|engine| engine.executable().to_path_buf())
                    .or_else(|| self.settings.tesseract_executable_path.clone());
                let engine_result = if let Some(path) = executable {
                    TesseractEngine::from_executable(&path)
                } else {
                    TesseractEngine::discover()
                        .and_then(|engine| engine.ok_or_else(|| anyhow::anyhow!("Tesseract was not found after model download.")))
                };
                match engine_result {
                    Ok(engine) => {
                        let missing = engine.missing_languages(&languages);
                        if !missing.is_empty() {
                            self.settings_status = format!("Downloaded model files, but Tesseract still cannot load: {}", missing.join(", "));
                            return;
                        }
                        self.settings_tesseract_path = engine.executable().display().to_string();
                        self.settings.tesseract_executable_path = Some(engine.executable().to_path_buf());
                        self.tesseract_engine = Some(engine);
                        self.save_settings();
                        self.settings_status = format!("Installed OCR models: {}. Saved under {}.", languages.join(", "), directory.display());
                    }
                    Err(error) => {
                        self.settings_status = format!("Models were downloaded to {}, but Tesseract could not reload them: {error:#}", directory.display());
                    }
                }
            }
            Err(error) => self.settings_status = format!("OCR language download failed: {error}"),
        }
    }

    fn show_settings(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let action = gui::settings::show(
            ui,
            &self.settings,
            self.pdfium_renderer.is_some(),
            self.tesseract_engine.as_ref(),
            self.legacy_doc_exporter.as_ref(),
            &mut self.settings_pdfium_path,
            &mut self.settings_tesseract_path,
            &mut self.settings_libreoffice_path,
            &mut self.settings_output_directory,
            &mut self.settings_languages,
            self.language_download_receiver.is_some(),
            &self.settings_status,
        );

        if let Some(action) = action {
            self.apply_settings_action(action, ctx);
        }
    }

    fn resume_job(&mut self, job_id: &str) {
        if self.worker.is_some() {
            self.history_status = "A conversion is already running. Wait for it to finish before resuming another job.".into();
            return;
        }
        let resume = match JobHistoryStore::open_default().and_then(|history| history.load_resume_data(job_id)) {
            Ok(data) => data,
            Err(error) => {
                self.history_status = format!("This job cannot be resumed: {error:#}");
                return;
            }
        };
        let settings = resume.settings.clone();
        self.job_id = Some(resume.job_id.clone());
        self.mode = Some(resume.mode);
        self._archive_workspace = resume.archive_workspace;
        self.items = resume.items;
        self.methods = resume.methods;
        self.output_paths = resume.completed.iter().map(|entry| entry.output_path.clone()).collect();
        self.worker_output_count = self.output_paths.len();
        self.worker_failure_count = 0;
        self.worker_messages.clear();
        self.worker_progress = 0.0;
        self.selected_items.clear();
        self.archive_passwords.clear();
        self.skipped_archives.clear();
        self.settings = settings.clone();
        self.settings_output_directory = settings.output_directory.display().to_string();
        self.settings_pdfium_path = settings.pdfium_library_path.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
        self.settings_tesseract_path = settings.tesseract_executable_path.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
        self.settings_libreoffice_path = settings.libreoffice_executable_path.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
        self.settings_languages = settings.ocr_languages.join(", ");
        let worker_result = if resume.mode == AppMode::Lan {
            WorkerHandle::spawn_lan_host_job_resuming(
                resume.job_id.clone(), self.items.clone(), self.methods.clone(), settings,
            )
        } else {
            WorkerHandle::spawn_resuming(
                resume.job_id.clone(), resume.mode, self.items.clone(), self.methods.clone(), settings,
            )
        };
        match worker_result {
            Ok(worker) => {
                self.worker = Some(worker);
                self.status = format!("Resuming job {} from saved conversion checkpoints.", resume.job_id);
                self.history_status = "Job resumed. Existing completed outputs are retained.".into();
                self.history_open = false;
                self.stage = Stage::Processing;
                self.refresh_job_history();
            }
            Err(error) => {
                self.history_status = format!("Could not launch resumed job: {error:#}");
                if let Ok(mut history) = JobHistoryStore::open_default() {
                    let _ = history.finish_job(job_id, self.output_paths.len(), 1);
                }
            }
        }
    }

    fn refresh_job_history(&mut self) {
        match JobHistoryStore::open_default() {
            Ok(history) => {
                match history.list_recent_jobs(100) {
                    Ok(entries) => {
                        self.history_entries = entries;
                        self.history_status = format!(
                            "{} saved job record(s).",
                            self.history_entries.len()
                        );
                    }
                    Err(error) => {
                        self.history_status = format!("Could not refresh job history: {error:#}");
                    }
                }
                self.refresh_selected_history_events();
            }
            Err(error) => {
                self.history_status = format!("Job history is unavailable: {error:#}");
            }
        }
    }

    fn refresh_selected_history_events(&mut self) {
        let Some(job_id) = self.history_selected_job_id.as_deref() else {
            self.history_events.clear();
            return;
        };
        match JobHistoryStore::open_default() {
            Ok(history) => match history.list_job_events(job_id) {
                Ok(events) => self.history_events = events,
                Err(error) => {
                    self.history_events.clear();
                    self.history_status = format!("Could not load selected job details: {error:#}");
                }
            },
            Err(error) => {
                self.history_events.clear();
                self.history_status = format!("Job history is unavailable: {error:#}");
            }
        }
    }

    fn delete_history_record(&mut self, job_id: &str) {
        match JobHistoryStore::open_default() {
            Ok(mut history) => match history.delete_job_record(job_id) {
                Ok(true) => {
                    if self.history_selected_job_id.as_deref() == Some(job_id) {
                        self.history_selected_job_id = None;
                        self.history_events.clear();
                    }
                    self.history_status =
                        "History record deleted. Generated files were left untouched.".into();
                    match history.list_recent_jobs(100) {
                        Ok(entries) => self.history_entries = entries,
                        Err(error) => {
                            self.history_status =
                                format!("Record deleted, but history refresh failed: {error:#}");
                        }
                    }
                }
                Ok(false) => {
                    self.history_status = "That history record no longer exists.".into();
                    self.refresh_job_history();
                }
                Err(error) => {
                    self.history_status = format!("Could not delete history record: {error:#}");
                }
            },
            Err(error) => {
                self.history_status = format!("Job history is unavailable: {error:#}");
            }
        }
    }

    fn show_job_history(&mut self, ui: &mut egui::Ui) {
        let action = gui::history::show(
            ui,
            &self.history_entries,
            self.history_selected_job_id.as_deref(),
            &self.history_events,
            &self.history_status,
        );

        match action {
            Some(gui::history::HistoryAction::Refresh) => self.refresh_job_history(),
            Some(gui::history::HistoryAction::Resume(job_id)) => self.resume_job(&job_id),
            Some(gui::history::HistoryAction::Select(job_id)) => {
                self.history_selected_job_id = Some(job_id);
                self.refresh_selected_history_events();
            }
            Some(gui::history::HistoryAction::Delete(job_id)) => {
                self.delete_history_record(&job_id);
            }
            None => {}
        }
    }

    fn show_password_prompt(&mut self, ctx: &egui::Context) {
        let Some(request) = self.password_request.clone() else {
            return;
        };

        let mut action = PasswordPromptAction::None;
        egui::Window::new("ZIP password required")
            .id(egui::Id::new("zip-password-prompt"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_min_width(430.0);
                ui.label("This archive contains password-protected content.");
                ui.add_space(8.0);
                ui.label(egui::RichText::new(&request.archive_label).strong());
                ui.label(format!("Protected item: {}", request.entry_name));
                ui.add_space(8.0);

                if request.password_rejected {
                    ui.colored_label(
                        egui::Color32::from_rgb(240, 110, 100),
                        "That password was incorrect. Please try again.",
                    );
                }

                ui.label("Enter the archive password:");
                let response = ui.add(
                    egui::TextEdit::singleline(&mut *self.password_input)
                        .password(true)
                        .desired_width(f32::INFINITY),
                );
                if response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)) {
                    if !self.password_input.is_empty() {
                        action = PasswordPromptAction::Unlock;
                    }
                }

                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if ui.add_enabled(
                        !self.password_input.is_empty(),
                        egui::Button::new("Unlock archive"),
                    ).clicked() {
                        action = PasswordPromptAction::Unlock;
                    }
                    if ui.button("Skip protected archive").clicked() {
                        action = PasswordPromptAction::Skip;
                    }
                    if ui.button("Cancel").clicked() {
                        action = PasswordPromptAction::Cancel;
                    }
                });

                ui.add_space(6.0);
                ui.label(
                    egui::RichText::new(
                        "Passwords are held temporarily in memory only. They are not saved to job history or logs.",
                    ).small().color(egui::Color32::GRAY),
                );
            });

        match action {
            PasswordPromptAction::Unlock => self.submit_archive_password(&request),
            PasswordPromptAction::Skip => self.skip_protected_archive(&request),
            PasswordPromptAction::Cancel => self.cancel_password_prompt(),
            PasswordPromptAction::None => {}
        }
    }
}

fn non_empty_path(value: &str) -> Option<PathBuf> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(PathBuf::from(trimmed))
    }
}

fn parse_language_codes(value: &str) -> Vec<String> {
    let languages = value
        .split(',')
        .map(str::trim)
        .filter(|language| {
            !language.is_empty()
                && language.len() <= 16
                && language.bytes().all(|byte| {
                    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-'
                })
        })
        .map(str::to_string)
        .collect::<Vec<_>>();

    if languages.is_empty() {
        vec!["eng".to_string()]
    } else {
        languages
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PasswordPromptAction {
    None,
    Unlock,
    Skip,
    Cancel,
}

impl eframe::App for PdfConverterApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_worker();
        self.poll_lan();
        self.poll_language_download();
        gui::theme::apply(ctx);
        // Worker events arrive without user input, so keep redrawing while busy.
        if self.worker.is_some() || self.lan_client_result.is_some() || self.lan_host_running || self.language_download_receiver.is_some() {
            ctx.request_repaint_after(Duration::from_millis(200));
        }

        let bar = egui::Frame::new().fill(gui::theme::BG).inner_margin(egui::Margin::symmetric(24, 12));
        egui::TopBottomPanel::top("header").frame(bar).show(ctx, |ui| {
            let row = ui.horizontal(|ui| {
                let (mark, _) = ui.allocate_exact_size(egui::vec2(26.0, 26.0), egui::Sense::hover());
                let line = egui::Stroke::new(1.5, gui::theme::TEXT);
                for offset in [0.0, 7.0] {
                    let square = egui::Rect::from_min_size(mark.min + egui::vec2(offset, offset), egui::vec2(18.0, 18.0));
                    ui.painter().rect_stroke(square, 0.0, line, egui::StrokeKind::Inside);
                }
                ui.label(gui::theme::heading("PDF to Word").size(16.0).color(gui::theme::ACCENT).extra_letter_spacing(4.0));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let item = |ui: &mut egui::Ui, text: &str| {
                        let label = gui::theme::caps(text, 11.0, gui::theme::MUTED);
                        ui.add(egui::Button::new(label).frame(false)).clicked()
                    };
                    if item(ui, "Settings") { self.settings_open = true; self.history_open = false; }
                    if item(ui, "History") {
                        self.history_open = true;
                        self.settings_open = false;
                        self.refresh_job_history();
                    }
                });
            }).response.rect;
            // Steps sit in the middle of the bar, or below it in narrow windows.
            let steps_width = 410.0;
            if row.width() >= 1100.0 {
                let centre = egui::Rect::from_center_size(row.center(), egui::vec2(steps_width, 20.0));
                ui.scope_builder(egui::UiBuilder::new().max_rect(centre), |ui| gui::navigation::progress(ui, self.stage));
                ui.add_space(4.0);
            } else {
                ui.horizontal(|ui| {
                    ui.add_space(((row.width() - steps_width) / 2.0).max(0.0));
                    gui::navigation::progress(ui, self.stage);
                });
                ui.add_space(8.0);
            }
        });

        let page_open = self.settings_open || self.history_open;
        let back_allowed = matches!(self.stage, Stage::LanSetup | Stage::Files | Stage::Methods)
            && !(self.stage == Stage::LanSetup && self.lan_host_running)
            && self.password_request.is_none();
        let foot = egui::Frame::new().fill(gui::theme::BG).inner_margin(egui::Margin::symmetric(24, 10));
        egui::TopBottomPanel::bottom("footer").frame(foot).show(ctx, |ui| {
            ui.horizontal(|ui| {
                if !page_open && back_allowed && ui.button("Back").clicked() { self.go_back(); }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if page_open {
                        let label = if self.worker.is_some() { "Return to conversion" } else { "Close" };
                        if ui.add(gui::theme::primary(label)).clicked() {
                            self.settings_open = false;
                            self.history_open = false;
                        }
                    } else {
                        self.footer_actions(ui, ctx);
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        if self.stage != Stage::Processing {
                            ui.add(egui::Label::new(egui::RichText::new(&self.status).small().color(gui::theme::MUTED)).truncate());
                        }
                    });
                });
            });
        });

        let body = egui::Frame::new().fill(gui::theme::BG).inner_margin(egui::Margin::same(24));
        egui::CentralPanel::default().frame(body).show(ctx, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            if self.settings_open {
                self.show_settings(ui, ctx);
                return;
            }
            if self.history_open {
                self.show_job_history(ui);
                return;
            }
            let mut next_stage = None;

            match self.stage {
                Stage::Welcome => gui::welcome::show(ui, &mut self.mode),
                Stage::LanSetup => {
                    match gui::lan_setup::show(
                        ui,
                        &mut self.lan_role,
                        &mut self.lan_host_address,
                        &mut self.lan_pairing_code,
                        &mut self.lan_hosts,
                        &self.lan_host_status,
                        self.lan_host_running,
                        &mut self.status,
                        &mut self.lan_reconnect_job_id,
                    ) {
                        gui::lan_setup::LanSetupAction::StartHost => self.start_lan_host(),
                        gui::lan_setup::LanSetupAction::StopHost => self.stop_lan_host(),
                        gui::lan_setup::LanSetupAction::ReconnectResults => self.reconnect_lan_results(),
                        gui::lan_setup::LanSetupAction::ContinueAsClient => next_stage = Some(Stage::Files),
                        gui::lan_setup::LanSetupAction::None => {}
                    }
                }
                Stage::Files => gui::file_selection::show(ui, &mut self.selected_items, &mut self.status),
                Stage::Methods => gui::conversion_selection::show(ui, &mut self.methods, &mut self.settings_languages),
                Stage::Processing => gui::processing::show(ui, &self.file_runs, &self.status, self.worker_progress),
                Stage::Results => gui::results::show(ui, &self.file_runs, &self.worker_messages, &self.settings_output_directory, &mut self.status),
            }

            if let Some(stage) = next_stage {
                self.stage = stage;
            }

            });
        });

        self.show_password_prompt(ctx);

        let dropped: Vec<_> = ctx.input(|input| {
            input.raw.dropped_files.iter().filter_map(|file| file.path.clone()).collect()
        });
        if !dropped.is_empty() && matches!(self.stage, Stage::Files) && !page_open {
            for path in dropped {
                if let Err(error) =
                    crate::intake::selection::add_path(&mut self.selected_items, &path)
                {
                    self.status = error.to_string();
                }
            }
        }
    }
}

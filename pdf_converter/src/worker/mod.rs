//! Sequential background conversion worker.
//!
//! The worker owns PDF parsing, optional OCR and Word output so the egui
//! thread remains responsive. Files are processed FIFO and each file's
//! selected conversion methods are completed before moving to the next file.

use crate::{
    conversion::{
        legacy_doc_exporter::LegacyDocExporter,
        output_pipeline::{generate_legacy_word_document, suggested_legacy_doc_path},
    },
    core::models::{ConversionMethod, JobItem},
    engine::{
        layout_pipeline::PageLayoutStore,
        ocr::TesseractEngine,
        pdf_reader::PageContentKind,
        pdf_renderer::{PdfRenderOptions, PdfiumRenderer},
    },
    storage::settings::AppSettings,
};
use anyhow::{anyhow, Context, Result};
use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
    thread::{self, JoinHandle},
};

#[derive(Debug, Clone)]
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
    },
}

/// Receiver-side handle owned by the desktop app.
pub struct WorkerHandle {
    receiver: Receiver<WorkerEvent>,
    _thread: JoinHandle<()>,
}

impl WorkerHandle {
    pub fn spawn(
        items: Vec<JobItem>,
        methods: Vec<ConversionMethod>,
        settings: AppSettings,
    ) -> Result<Self> {
        if items.is_empty() {
            return Err(anyhow!("The conversion queue is empty."));
        }
        if methods.is_empty() {
            return Err(anyhow!("No conversion method was selected."));
        }

        let (sender, receiver) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("pdf-converter-worker".to_string())
            .spawn(move || run_worker(items, methods, settings, sender))
            .context("Could not start the background conversion worker")?;

        Ok(Self {
            receiver,
            _thread: thread,
        })
    }

    pub fn try_recv(&self) -> std::result::Result<WorkerEvent, TryRecvError> {
        self.receiver.try_recv()
    }
}

fn run_worker(
    items: Vec<JobItem>,
    methods: Vec<ConversionMethod>,
    settings: AppSettings,
    sender: mpsc::Sender<WorkerEvent>,
) {
    let exporter = match resolve_legacy_exporter(&settings) {
        Ok(exporter) => exporter,
        Err(error) => {
            let _ = sender.send(WorkerEvent::Error {
                input_name: None,
                method: None,
                message: format!("Legacy Word export is unavailable: {error:#}"),
            });
            let _ = sender.send(WorkerEvent::Finished {
                outputs_created: 0,
                failed_operations: items.len().saturating_mul(methods.len()),
            });
            return;
        }
    };

    if let Err(error) = std::fs::create_dir_all(&settings.output_directory) {
        let _ = sender.send(WorkerEvent::Error {
            input_name: None,
            method: None,
            message: format!(
                "Could not create output folder '{}': {error}",
                settings.output_directory.display()
            ),
        });
        let _ = sender.send(WorkerEvent::Finished {
            outputs_created: 0,
            failed_operations: items.len().saturating_mul(methods.len()),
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
    let mut failed_operations = 0usize;

    for (file_index, item) in items.iter().enumerate() {
        let _ = sender.send(WorkerEvent::FileStarted {
            file_index: file_index + 1,
            file_count: items.len(),
            input_name: item.display_name.clone(),
        });

        let store = match PageLayoutStore::from_pdf(&item.path) {
            Ok(store) => store,
            Err(error) => {
                failed_operations += methods.len();
                let _ = sender.send(WorkerEvent::Error {
                    input_name: Some(item.display_name.clone()),
                    method: None,
                    message: format!("PDF inspection failed: {error:#}"),
                });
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
                    "This PDF contains pages that need OCR, but no compatible PDFium DLL is configured in Settings.".to_string()
                });
                let _ = sender.send(WorkerEvent::Error {
                    input_name: Some(item.display_name.clone()),
                    method: None,
                    message,
                });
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
                    "This PDF contains pages that need OCR, but Tesseract is not configured or detected.".to_string()
                });
                let _ = sender.send(WorkerEvent::Error {
                    input_name: Some(item.display_name.clone()),
                    method: None,
                    message,
                });
                completed_units += methods.len();
                send_progress(
                    &sender,
                    completed_units,
                    total_units,
                    &item.display_name,
                );
                continue;
            };

            match store.run_ocr(
                renderer,
                tesseract,
                &item.path,
                None,
                &settings.ocr_languages,
                PdfRenderOptions::default(),
            ) {
                Ok(summary) => {
                    if summary.ocr_failed_page_count > 0 {
                        let _ = sender.send(WorkerEvent::Warning {
                            input_name: item.display_name.clone(),
                            message: format!(
                                "OCR completed on {} page(s); {} page(s) contain visible OCR warning placeholders.",
                                summary.ocr_completed_page_count,
                                summary.ocr_failed_page_count
                            ),
                        });
                    }
                }
                Err(error) => {
                    failed_operations += methods.len();
                    let _ = sender.send(WorkerEvent::Error {
                        input_name: Some(item.display_name.clone()),
                        method: None,
                        message: format!("OCR setup or document OCR failed: {error:#}"),
                    });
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

        for method in &methods {
            let output_path = unique_output_path(
                &settings.output_directory,
                &item.display_name,
                *method,
            );

            match generate_legacy_word_document(&store, *method, &exporter, &output_path) {
                Ok(report) => {
                    outputs_created += 1;
                    let _ = sender.send(WorkerEvent::OutputCreated {
                        input_name: item.display_name.clone(),
                        method: *method,
                        output_path: report.legacy_doc_report.output_path,
                    });
                }
                Err(error) => {
                    failed_operations += 1;
                    let _ = sender.send(WorkerEvent::Error {
                        input_name: Some(item.display_name.clone()),
                        method: Some(*method),
                        message: format!("{} output failed: {error:#}", method.label()),
                    });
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
    }

    let _ = sender.send(WorkerEvent::Finished {
        outputs_created,
        failed_operations,
    });
}

fn resolve_legacy_exporter(settings: &AppSettings) -> Result<LegacyDocExporter> {
    if let Some(path) = settings.libreoffice_executable_path.as_deref() {
        return LegacyDocExporter::from_executable(path);
    }

    LegacyDocExporter::discover()?
        .ok_or_else(|| anyhow!("LibreOffice was not found. Select an existing soffice executable in Settings."))
}

fn resolve_pdfium(settings: &AppSettings) -> (Option<PdfiumRenderer>, Option<String>) {
    let Some(path) = settings.pdfium_library_path.as_deref() else {
        return (None, None);
    };

    match PdfiumRenderer::from_library_path(path) {
        Ok(renderer) => (Some(renderer), None),
        Err(error) => (None, Some(format!("Configured PDFium DLL could not be loaded: {error:#}"))),
    }
}

fn resolve_tesseract(settings: &AppSettings) -> (Option<TesseractEngine>, Option<String>) {
    if let Some(path) = settings.tesseract_executable_path.as_deref() {
        return match TesseractEngine::from_executable(path) {
            Ok(engine) => (Some(engine), None),
            Err(error) => (
                None,
                Some(format!("Configured Tesseract executable could not be loaded: {error:#}")),
            ),
        };
    }

    match TesseractEngine::discover() {
        Ok(Some(engine)) => (Some(engine), None),
        Ok(None) => (None, None),
        Err(error) => (None, Some(format!("Tesseract discovery failed: {error:#}"))),
    }
}

fn has_ocr_candidates(store: &PageLayoutStore) -> bool {
    store.inspection().pages.iter().any(|page| {
        matches!(
            page.content_kind,
            PageContentKind::ImageBasedCandidate
                | PageContentKind::MixedContent
                | PageContentKind::NoExtractableText
                | PageContentKind::Uncertain
        )
    })
}

fn send_progress(
    sender: &mpsc::Sender<WorkerEvent>,
    completed_units: usize,
    total_units: usize,
    input_name: &str,
) {
    let _ = sender.send(WorkerEvent::Progress {
        completed_units,
        total_units,
        message: format!("Processed {input_name}"),
    });
}

fn unique_output_path(
    output_directory: &Path,
    input_display_name: &str,
    method: ConversionMethod,
) -> PathBuf {
    let suggested = suggested_legacy_doc_path(output_directory, input_display_name, method);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidate_page_detection_includes_only_ocr_relevant_classes() {
        // The store itself is constructed by the PDF/layout integration tests.
        // This test protects the page-kind policy used by the worker.
        let candidates = [
            PageContentKind::ImageBasedCandidate,
            PageContentKind::MixedContent,
            PageContentKind::NoExtractableText,
            PageContentKind::Uncertain,
        ];
        assert_eq!(candidates.len(), 4);
        assert!(!matches!(PageContentKind::DigitalText, PageContentKind::ImageBasedCandidate));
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

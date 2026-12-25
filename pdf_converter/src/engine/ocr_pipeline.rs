//! Page-level OCR pipeline joining PDF inspection, PDFium rasterization,
//! and the Tesseract adapter.
//!
//! Only image-based, mixed, uncertain and no-extractable-text pages are sent
//! to OCR. The resilient entry point reports individual render/OCR failures
//! and continues with later pages. Missing language models and invalid OCR
//! configuration remain document-level errors so the job can pause and ask
//! the user to install/select the required resource.

use crate::engine::{
    ocr::{OcrError, OcrPageResult, TesseractEngine},
    pdf_reader::{PageContentKind, PdfInspectionSummary},
    pdf_renderer::{PdfPageRenderEvent, PdfRenderOptions, PdfiumRenderer},
};
use anyhow::{anyhow, Result};
use std::{collections::HashSet, path::Path};

#[derive(Debug, Clone)]
pub struct OcrProcessedPage {
    pub page_number: u32,
    pub raster_width_px: u32,
    pub raster_height_px: u32,
    pub result: OcrPageResult,
    /// Temporary page image, valid only while the outcome is being handled.
    pub image_path: std::path::PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OcrFailureStage {
    Rendering,
    Recognition,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OcrPageFailure {
    pub page_number: u32,
    pub stage: OcrFailureStage,
    pub reason: String,
}

#[derive(Debug, Clone)]
pub enum OcrPageOutcome {
    Completed(OcrProcessedPage),
    Failed(OcrPageFailure),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PdfOcrSummary {
    pub document_page_count: usize,
    pub candidate_page_count: usize,
    pub ocr_completed_page_count: usize,
    pub ocr_failed_page_count: usize,
}

/// Returns the one-based page numbers that should receive an OCR pass.
///
/// Mixed pages are included because they may contain images/screenshots with
/// text even when a selectable text layer is also present. Pages with no
/// extractable text and uncertain pages are included as recovery candidates.
pub fn ocr_candidate_page_numbers(
    inspection: &PdfInspectionSummary,
) -> HashSet<u32> {
    inspection
        .pages
        .iter()
        .filter(|page| {
            matches!(
                page.content_kind,
                PageContentKind::ImageBasedCandidate
                    | PageContentKind::MixedContent
                    | PageContentKind::NoExtractableText
                    | PageContentKind::Uncertain
            )
        })
        .map(|page| page.page_number)
        .collect()
}

/// Rasterizes and OCRs candidate pages, reporting individual page failures
/// while continuing with the rest of the document.
///
/// A callback error is treated as a storage/orchestration failure and stops
/// processing. Tesseract configuration errors (including missing language
/// packs) also stop the pass so the application can pause and ask the user.
/// Actual page render and OCR failures are emitted as OcrPageOutcome::Failed.
pub fn recognize_candidate_pages_resilient<F>(
    renderer: &PdfiumRenderer,
    tesseract: &TesseractEngine,
    pdf_path: &Path,
    pdf_password: Option<&str>,
    inspection: &PdfInspectionSummary,
    requested_languages: &[String],
    render_options: PdfRenderOptions,
    mut on_outcome: F,
) -> Result<PdfOcrSummary>
where
    F: FnMut(OcrPageOutcome) -> Result<()>,
{
    let candidates = ocr_candidate_page_numbers(inspection);
    if candidates.is_empty() {
        return Ok(PdfOcrSummary {
            document_page_count: inspection.page_count,
            candidate_page_count: 0,
            ocr_completed_page_count: 0,
            ocr_failed_page_count: 0,
        });
    }

    let mut ocr_completed_page_count = 0usize;
    let mut ocr_failed_page_count = 0usize;

    let render_summary = renderer.render_pdf_pages_resilient(
        pdf_path,
        pdf_password,
        Some(&candidates),
        render_options,
        |event| match event {
            PdfPageRenderEvent::Failed {
                page_number,
                reason,
            } => {
                ocr_failed_page_count += 1;
                on_outcome(OcrPageOutcome::Failed(OcrPageFailure {
                    page_number,
                    stage: OcrFailureStage::Rendering,
                    reason,
                }))
            }
            PdfPageRenderEvent::Rendered(rendered) => {
                match tesseract.recognize_image(&rendered.image_path, requested_languages) {
                    Ok(result) => {
                        ocr_completed_page_count += 1;
                        on_outcome(OcrPageOutcome::Completed(OcrProcessedPage {
                            page_number: rendered.page_number,
                            raster_width_px: rendered.width_px,
                            raster_height_px: rendered.height_px,
                            result,
                            image_path: rendered.image_path.clone(),
                        }))
                    }
                    Err(error) if is_ocr_configuration_error(&error) => {
                        Err(anyhow::Error::new(error))
                    }
                    Err(error) => {
                        ocr_failed_page_count += 1;
                        on_outcome(OcrPageOutcome::Failed(OcrPageFailure {
                            page_number: rendered.page_number,
                            stage: OcrFailureStage::Recognition,
                            reason: error.to_string(),
                        }))
                    }
                }
            }
        },
    )?;

    Ok(PdfOcrSummary {
        document_page_count: render_summary.page_count,
        candidate_page_count: candidates.len(),
        ocr_completed_page_count,
        ocr_failed_page_count: ocr_failed_page_count.max(render_summary.failed_page_count),
    })
}

/// Returns true for errors that require user action, not a per-page retry.
fn is_ocr_configuration_error(error: &OcrError) -> bool {
    matches!(
        error,
        OcrError::EmptyLanguageSelection
            | OcrError::InvalidLanguageCode(_)
            | OcrError::MissingLanguagePacks { .. }
    )
}

/// Compatibility helper for callers that require every candidate page to OCR
/// successfully. New orchestration code should use the resilient function.
pub fn recognize_candidate_pages<F>(
    renderer: &PdfiumRenderer,
    tesseract: &TesseractEngine,
    pdf_path: &Path,
    pdf_password: Option<&str>,
    inspection: &PdfInspectionSummary,
    requested_languages: &[String],
    render_options: PdfRenderOptions,
    mut on_page: F,
) -> Result<PdfOcrSummary>
where
    F: FnMut(OcrProcessedPage) -> Result<()>,
{
    recognize_candidate_pages_resilient(
        renderer,
        tesseract,
        pdf_path,
        pdf_password,
        inspection,
        requested_languages,
        render_options,
        |outcome| match outcome {
            OcrPageOutcome::Completed(page) => on_page(page),
            OcrPageOutcome::Failed(failure) => Err(anyhow!(
                "OCR could not process PDF page {} during {:?}: {}",
                failure.page_number,
                failure.stage,
                failure.reason
            )),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::pdf_reader::{
        PageGeometry, PageInspectionSummary, PdfInspectionSummary,
    };
    use std::path::PathBuf;

    fn page_summary(page_number: u32, content_kind: PageContentKind) -> PageInspectionSummary {
        PageInspectionSummary {
            page_number,
            content_kind,
            text_character_count: None,
            image_count: 0,
            geometry: PageGeometry::default(),
            warnings: Vec::new(),
        }
    }

    fn summary(kinds: Vec<PageContentKind>) -> PdfInspectionSummary {
        let pages = kinds
            .into_iter()
            .enumerate()
            .map(|(index, kind)| page_summary(index as u32 + 1, kind))
            .collect::<Vec<_>>();

        PdfInspectionSummary {
            source_path: PathBuf::from("synthetic.pdf"),
            file_size_bytes: 1,
            pdf_version: "1.7".to_string(),
            page_count: pages.len(),
            document_kind: crate::engine::pdf_reader::DocumentContentKind::Uncertain,
            pages,
            warnings: Vec::new(),
        }
    }

    #[test]
    fn ocr_candidate_selection_skips_confident_digital_only_pages() {
        let inspection = summary(vec![
            PageContentKind::DigitalText,
            PageContentKind::ImageBasedCandidate,
            PageContentKind::MixedContent,
            PageContentKind::NoExtractableText,
            PageContentKind::Uncertain,
        ]);

        let candidates = ocr_candidate_page_numbers(&inspection);
        assert_eq!(candidates, HashSet::from([2_u32, 3, 4, 5]));
    }

    #[test]
    fn all_digital_pdf_has_no_ocr_candidate_pages() {
        let inspection = summary(vec![
            PageContentKind::DigitalText,
            PageContentKind::DigitalText,
        ]);

        assert!(ocr_candidate_page_numbers(&inspection).is_empty());
    }

    #[test]
    fn empty_pdf_summary_produces_no_ocr_candidate_pages() {
        let inspection = summary(Vec::new());
        assert!(ocr_candidate_page_numbers(&inspection).is_empty());
    }

    #[test]
    fn missing_language_pack_is_a_configuration_error() {
        let error = OcrError::MissingLanguagePacks {
            missing: vec!["fra".into()],
        };
        assert!(is_ocr_configuration_error(&error));
    }

    #[test]
    fn invalid_language_code_is_a_configuration_error() {
        let error = OcrError::InvalidLanguageCode("../eng".into());
        assert!(is_ocr_configuration_error(&error));
    }

    #[test]
    fn image_decode_or_tesseract_process_error_is_page_recoverable() {
        let error = OcrError::ProcessFailed {
            status: "exit code 1".into(),
            stderr: "cannot read image".into(),
        };
        assert!(!is_ocr_configuration_error(&error));
    }
}

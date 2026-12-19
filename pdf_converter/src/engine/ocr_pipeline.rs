//! Page-level OCR pipeline joining PDF page inspection, PDFium rasterization,
//! and the Tesseract adapter.
//!
//! The caller first runs the lopdf PDF inspector, which identifies pages that
//! are not confidently digital-text-only. This module rasterizes only those
//! pages, in PDF order, and OCRs each temporary page image immediately. OCR
//! output is returned to the caller one page at a time so it can be merged into
//! the shared document model without keeping every page image in memory.

use crate::engine::{
    ocr::{OcrError, OcrPageResult, TesseractEngine},
    pdf_reader::{PageContentKind, PdfInspectionSummary},
    pdf_renderer::{PdfRenderOptions, PdfiumRenderer},
};
use anyhow::Result;
use std::{collections::HashSet, path::Path};

#[derive(Debug, Clone)]
pub struct OcrProcessedPage {
    pub page_number: u32,
    pub raster_width_px: u32,
    pub raster_height_px: u32,
    pub result: OcrPageResult,
}

#[derive(Debug, Clone, Default)]
pub struct PdfOcrSummary {
    pub document_page_count: usize,
    pub candidate_page_count: usize,
    pub ocr_completed_page_count: usize,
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

/// Rasterizes and OCRs all candidate pages from an already-inspected PDF.
///
/// requested_languages must contain installed Tesseract model codes such as
/// eng. Missing models are returned as a typed OcrError; this pipeline never
/// downloads or installs them. The application can pause and request user
/// permission for a separate language-pack installation workflow.
///
/// OCR word coordinates are in raster-pixel space. A later document-layout
/// stage must map them back to PDF page coordinates using the rendered image
/// dimensions and the PDF page geometry.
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
    let candidates = ocr_candidate_page_numbers(inspection);

    let render_summary = renderer.render_pdf_pages(
        pdf_path,
        pdf_password,
        Some(&candidates),
        render_options,
        |rendered| {
            let result = tesseract
                .recognize_image(&rendered.image_path, requested_languages)
                .map_err(|error: OcrError| anyhow::Error::new(error))?;

            on_page(OcrProcessedPage {
                page_number: rendered.page_number,
                raster_width_px: rendered.width_px,
                raster_height_px: rendered.height_px,
                result,
            })
        },
    )?;

    Ok(PdfOcrSummary {
        document_page_count: render_summary.page_count,
        candidate_page_count: candidates.len(),
        ocr_completed_page_count: render_summary.rendered_page_count,
    })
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
}

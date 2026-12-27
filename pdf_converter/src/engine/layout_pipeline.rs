//! Disk-backed, page-at-a-time bridge between PDF inspection, OCR and the
//! shared document-layout model.
//!
//! The PDF is inspected once. Each PageLayoutModel is written to a temporary
//! JSON page spool immediately, then released. OCR later reopens only the page
//! being enriched, saves it again and moves to the next page. This prevents a
//! large PDF's extracted text and OCR results from accumulating in RAM.

use crate::engine::{
    document_model::{DocumentLayoutModel, PageLayoutModel},
    ocr::TesseractEngine,
    ocr_pipeline::{
        recognize_candidate_pages_resilient, OcrPageOutcome, PdfOcrSummary,
    },
    pdf_reader::{inspect_pdf_with_progress, PdfInspectionSummary},
    pdf_renderer::{PdfRenderOptions, PdfiumRenderer},
};
use anyhow::{bail, Context, Result};
use std::{
    fs::File,
    io::{BufReader, BufWriter, Write},
    path::{Path, PathBuf},
};
use tempfile::TempDir;

pub struct PageLayoutStore {
    workspace: TempDir,
    document: DocumentLayoutModel,
    inspection: PdfInspectionSummary,
    page_numbers: Vec<u32>,
}

impl PageLayoutStore {
    /// Parses a PDF and immediately spools each page model to disk.
    pub fn from_pdf(pdf_path: &Path) -> Result<Self> {
        Self::from_pdf_with_progress(pdf_path, |_, _| {})
    }

    pub fn from_pdf_with_progress<P>(pdf_path: &Path, mut on_progress: P) -> Result<Self>
    where
        P: FnMut(usize, usize),
    {
        let workspace = tempfile::Builder::new()
            .prefix("pdf-converter-layout-")
            .tempdir()
            .context("Could not create temporary page-layout workspace")?;
        let workspace_path = workspace.path().to_path_buf();
        let mut page_numbers = Vec::new();

        let inspection = inspect_pdf_with_progress(pdf_path, |extracted_page| {
            let page_number = extracted_page.page_number;
            let model = PageLayoutModel::from_extracted_page(extracted_page);
            write_page_model(&workspace_path, &model)?;
            page_numbers.push(page_number);
            Ok(())
        }, |completed, total| on_progress(completed, total))?;

        let document = DocumentLayoutModel::from_inspection(&inspection);

        Ok(Self {
            workspace,
            document,
            inspection,
            page_numbers,
        })
    }

    pub fn document(&self) -> &DocumentLayoutModel {
        &self.document
    }

    pub fn inspection(&self) -> &PdfInspectionSummary {
        &self.inspection
    }

    pub fn page_numbers(&self) -> &[u32] {
        &self.page_numbers
    }

    pub fn workspace_path(&self) -> &Path {
        self.workspace.path()
    }

    /// Loads one page only. The caller should drop it before loading another
    /// page when running on memory-constrained computers.
    pub fn load_page(&self, page_number: u32) -> Result<PageLayoutModel> {
        if !self.page_numbers.contains(&page_number) {
            bail!("PDF page {page_number} is not present in this layout store.");
        }

        let path = self.page_path(page_number);
        let file = File::open(&path)
            .with_context(|| format!("Could not open page layout spool '{}'", path.display()))?;
        serde_json::from_reader(BufReader::new(file))
            .with_context(|| format!("Could not deserialize layout data for page {page_number}"))
    }

    /// Replaces the spooled model for one page.
    pub fn save_page(&self, page: &PageLayoutModel) -> Result<()> {
        if !self.page_numbers.contains(&page.page_number) {
            bail!("Cannot save page {} because it is not part of this PDF.", page.page_number);
        }

        write_page_model(self.workspace.path(), page)
    }

    /// Iterates through pages in source PDF order while holding only one
    /// deserialized PageLayoutModel at a time.
    pub fn for_each_page<F>(&self, mut on_page: F) -> Result<()>
    where
        F: FnMut(PageLayoutModel) -> Result<()>,
    {
        for page_number in &self.page_numbers {
            on_page(self.load_page(*page_number)?)?;
        }
        Ok(())
    }

    /// Enriches candidate pages using PDFium + Tesseract.
    ///
    /// Individual page render/recognition failures are recorded in the page
    /// model with a visible placeholder, and later pages continue processing.
    /// Missing language packs or invalid language settings remain errors so
    /// the application can pause and request the user's permission.
    pub fn run_ocr(
        &self,
        renderer: &PdfiumRenderer,
        tesseract: &TesseractEngine,
        pdf_path: &Path,
        pdf_password: Option<&str>,
        requested_languages: &[String],
        render_options: PdfRenderOptions,
    ) -> Result<PdfOcrSummary> {
        self.run_ocr_with_progress(renderer, tesseract, pdf_path, pdf_password,
            requested_languages, render_options, |_, _| {})
    }

    pub fn run_ocr_with_progress<P>(
        &self,
        renderer: &PdfiumRenderer,
        tesseract: &TesseractEngine,
        pdf_path: &Path,
        pdf_password: Option<&str>,
        requested_languages: &[String],
        render_options: PdfRenderOptions,
        mut on_progress: P,
    ) -> Result<PdfOcrSummary>
    where
        P: FnMut(usize, usize),
    {
        let total = self.inspection.pages.iter().filter(|page| matches!(
            page.content_kind,
            crate::engine::pdf_reader::PageContentKind::ImageBasedCandidate
                | crate::engine::pdf_reader::PageContentKind::MixedContent
                | crate::engine::pdf_reader::PageContentKind::NoExtractableText
                | crate::engine::pdf_reader::PageContentKind::Uncertain
        )).count();
        let mut completed = 0usize;
        recognize_candidate_pages_resilient(
            renderer, tesseract, pdf_path, pdf_password, &self.inspection,
            requested_languages, render_options,
            |outcome| {
                let result = match outcome {
                    OcrPageOutcome::Completed(page) => {
                        let mut model = self.load_page(page.page_number)?;
                        // Only pages without their own text are rebuilt from the picture.
                        if model.text_blocks.iter().all(|block| block.spans.iter().all(|span| span.text.trim().is_empty())) {
                            let box_points = model.geometry.crop_box.or(model.geometry.media_box);
                            if let Some([left, bottom, right, top]) = box_points {
                                let turned = matches!(model.geometry.rotation_degrees, Some(90 | 270 | -90 | -270));
                                let width = if turned { top - bottom } else { right - left };
                                match crate::engine::scan_layer::build(&page.image_path, &page.result.words, f64::from(width).abs()) {
                                    Ok(layer) => model.scan = Some(layer),
                                    Err(error) => model.warnings.push(format!("Page layout could not be preserved: {error:#}")),
                                }
                            }
                        }
                        model.append_ocr_result(&page.result, page.raster_width_px, page.raster_height_px);
                        self.save_page(&model)
                    }
                    OcrPageOutcome::Failed(failure) => {
                        let mut model = self.load_page(failure.page_number)?;
                        model.add_ocr_failure_placeholder(&format!("{:?}: {}", failure.stage, failure.reason));
                        self.save_page(&model)
                    }
                };
                completed += 1;
                on_progress(completed, total);
                result
            },
        )
    }

    /// Gives pages that contain their own text the same picture-backed layout
    /// as scanned pages, using PDFium's character positions.
    pub fn apply_text_layer(
        &self,
        renderer: &PdfiumRenderer,
        pdf_path: &Path,
        pdf_password: Option<&str>,
    ) -> Result<()> {
        use crate::engine::pdf_reader::PageContentKind;
        let kinds = self.inspection.pages.iter()
            .filter(|page| matches!(page.content_kind, PageContentKind::DigitalText | PageContentKind::MixedContent))
            .map(|page| (page.page_number, page.content_kind.clone()))
            .collect::<std::collections::HashMap<_, _>>();
        if kinds.is_empty() {
            return Ok(());
        }
        // These pages need no OCR, so a lower resolution keeps files small.
        let options = PdfRenderOptions { target_dpi: 150, ..PdfRenderOptions::default() };
        let mut words = crate::engine::text_layer::read_words(renderer, pdf_path, pdf_password, options)?;
        words.retain(|number, list| kinds.contains_key(number) && !list.is_empty());
        let selected = words.keys().copied().collect::<std::collections::HashSet<_>>();
        renderer.render_pdf_pages_resilient(pdf_path, pdf_password, Some(&selected), options, |event| {
            let crate::engine::pdf_renderer::PdfPageRenderEvent::Rendered(page) = event else {
                return Ok(());
            };
            let Some(list) = words.get(&page.page_number) else { return Ok(()) };
            let mut model = self.load_page(page.page_number)?;
            // Text inside pictures is only known to OCR: keep the OCR layout
            // when it read far more than the text layer holds.
            let recognised = model.scan.as_ref()
                .map_or(0, |scan| scan.lines.iter().map(|line| line.text.split_whitespace().count()).sum());
            if recognised * 2 > list.len() * 3 {
                return Ok(());
            }
            let box_points = model.geometry.crop_box.or(model.geometry.media_box);
            let Some([left, bottom, right, top]) = box_points else { return Ok(()) };
            let turned = matches!(model.geometry.rotation_degrees, Some(90 | 270 | -90 | -270));
            let width = if turned { top - bottom } else { right - left };
            let layer = crate::engine::scan_layer::build(&page.image_path, list, f64::from(width).abs())?;
            if kinds.get(&page.page_number) == Some(&PageContentKind::DigitalText) {
                model.replace_text_with_lines(&layer.lines);
            }
            model.scan = Some(layer);
            self.save_page(&model)
        })?;
        Ok(())
    }

    fn page_path(&self, page_number: u32) -> PathBuf {
        self.workspace
            .path()
            .join(format!("page_{page_number:08}.json"))
    }
}

fn write_page_model(workspace: &Path, page: &PageLayoutModel) -> Result<()> {
    let path = workspace.join(format!("page_{:08}.json", page.page_number));
    let file = File::create(&path)
        .with_context(|| format!("Could not create page-layout spool '{}'", path.display()))?;
    let mut writer = BufWriter::new(file);
    serde_json::to_writer(&mut writer, page)
        .with_context(|| format!("Could not serialize layout data for page {}", page.page_number))?;
    writer.flush()
        .with_context(|| format!("Could not flush page-layout spool '{}'", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::{dictionary, Document, Object, Stream};
    use std::fs;
    use std::env;

    fn create_blank_pdf() -> PathBuf {
        let path = env::temp_dir().join(format!(
            "pdf-converter-layout-store-{}.pdf",
            uuid::Uuid::new_v4()
        ));

        let mut document = Document::with_version("1.5");
        let pages_id = document.new_object_id();
        let content_id = document.add_object(Stream::new(dictionary! {}, Vec::new()));
        let page_id = document.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_id,
            "Resources" => dictionary! {},
        });
        let pages = dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1,
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
        };
        document.objects.insert(pages_id, Object::Dictionary(pages));
        let catalog_id = document.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        document.trailer.set("Root", catalog_id);
        document.save(&path).unwrap();
        path
    }

    #[test]
    fn creates_disk_backed_page_spool_and_reads_pages_sequentially() {
        let pdf_path = create_blank_pdf();
        let store = PageLayoutStore::from_pdf(&pdf_path).unwrap();

        assert_eq!(store.document().metadata.page_count, 1);
        assert_eq!(store.page_numbers(), &[1]);
        assert!(store.workspace_path().exists());

        let page = store.load_page(1).unwrap();
        assert_eq!(page.page_number, 1);
        assert_eq!(page.content_kind, crate::engine::pdf_reader::PageContentKind::NoExtractableText);

        fs::remove_file(pdf_path).unwrap();
    }

    #[test]
    fn rejects_a_page_number_not_in_the_store() {
        let pdf_path = create_blank_pdf();
        let store = PageLayoutStore::from_pdf(&pdf_path).unwrap();

        assert!(store.load_page(2).is_err());

        fs::remove_file(pdf_path).unwrap();
    }

    #[test]
    fn page_spool_is_removed_when_store_is_dropped() {
        let pdf_path = create_blank_pdf();
        let workspace_path;

        {
            let store = PageLayoutStore::from_pdf(&pdf_path).unwrap();
            workspace_path = store.workspace_path().to_path_buf();
            assert!(workspace_path.exists());
            assert!(store.page_path(1).is_file());
        }

        assert!(!workspace_path.exists());
        fs::remove_file(pdf_path).unwrap();
    }
}

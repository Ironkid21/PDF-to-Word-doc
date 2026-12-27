//! Optional PDFium rasterization backend.
//!
//! pdfium-render does not bundle the native library. The portable Windows
//! package places a compatible pdfium.dll beside the executable; a configured
//! user-supplied DLL remains supported.
//!
//! The renderer opens a PDF once, rasterizes one page at a time to a temporary
//! PNG, invokes the supplied callback while that page image exists, and then
//! removes the PNG before moving to the next page.

use anyhow::{anyhow, Context, Result};
use pdfium_render::prelude::{PdfRenderConfig, Pdfium};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Copy)]
pub struct PdfRenderOptions {
    /// Resolution wanted for OCR. Small print needs about 300 DPI.
    pub target_dpi: u32,
    /// Upper bound for rendered width and height.
    pub maximum_width_px: i32,
    pub maximum_height_px: i32,
}

/// Bounds one temporary raster (about 100 MB as RGBA).
const MAX_RENDER_PIXELS: f64 = 24_000_000.0;

impl Default for PdfRenderOptions {
    fn default() -> Self {
        Self { target_dpi: 300, maximum_width_px: 6000, maximum_height_px: 6000 }
    }
}

impl PdfRenderOptions {
    fn validate(self) -> Result<Self> {
        // These bounds constrain the temporary raster image, not the size of
        // the source PDF. They help keep peak memory predictable on 8 GB PCs.
        if !(72..=600).contains(&self.target_dpi) {
            return Err(anyhow!("PDF render resolution must be between 72 and 600 DPI."));
        }
        if !(400..=6000).contains(&self.maximum_width_px) {
            return Err(anyhow!("PDF maximum render width must be between 400 and 6000 pixels."));
        }
        if !(400..=6000).contains(&self.maximum_height_px) {
            return Err(anyhow!("PDF maximum render height must be between 400 and 6000 pixels."));
        }
        Ok(self)
    }

    /// Pixel width for one page: the target DPI, reduced only as far as the
    /// size limits require. Tall and wide pages keep as much detail as fits.
    fn render_width(&self, width_points: f32, height_points: f32) -> i32 {
        let width = f64::from(width_points).max(1.0);
        let height = f64::from(height_points).max(1.0);
        let scale = (f64::from(self.target_dpi) / 72.0)
            .min(f64::from(self.maximum_width_px) / width)
            .min(f64::from(self.maximum_height_px) / height)
            .min((MAX_RENDER_PIXELS / (width * height)).sqrt());
        ((width * scale).floor() as i32).max(1)
    }

    pub(crate) fn config_for(&self, width_points: f32, height_points: f32) -> PdfRenderConfig {
        PdfRenderConfig::new()
            .set_target_width(self.render_width(width_points, height_points))
            .set_maximum_width(self.maximum_width_px)
            .set_maximum_height(self.maximum_height_px)
            .render_annotations(true)
            .render_form_data(true)
    }
}

#[derive(Debug, Clone)]
pub struct RenderedPdfPage {
    /// One-based PDF page number.
    pub page_number: u32,
    /// Temporary PNG path. Valid only while the page callback is executing.
    pub image_path: PathBuf,
    pub width_px: u32,
    pub height_px: u32,
}

#[derive(Debug, Clone)]
pub struct PdfRenderSummary {
    pub page_count: usize,
    pub selected_page_count: usize,
    pub rendered_page_count: usize,
    pub failed_page_count: usize,
}

#[derive(Debug, Clone)]
pub enum PdfPageRenderEvent {
    Rendered(RenderedPdfPage),
    Failed {
        page_number: u32,
        reason: String,
    },
}

/// Holds the single process-wide Pdfium binding for this application instance.
///
/// Pdfium itself does not guarantee thread safety. The thread_safe feature
/// serializes access internally; this application still processes documents
/// sequentially and should construct only one renderer per process.
pub struct PdfiumRenderer {
    pdfium: Pdfium,
    library_path: PathBuf,
}

impl PdfiumRenderer {
    /// Bind to a Pdfium DLL that the user has already selected or configured.
    /// This is intentionally explicit: no download or installation is performed.
    pub fn from_library_path(library_path: &Path) -> Result<Self> {
        if !library_path.is_file() {
            return Err(anyhow!(
                "The selected PDFium library does not exist: {}",
                library_path.display()
            ));
        }

        #[cfg(target_os = "windows")]
        if !library_path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("dll"))
        {
            return Err(anyhow!(
                "On Windows, select a PDFium DLL file (pdfium.dll)."
            ));
        }

        let bindings = Pdfium::bind_to_library(library_path)
            .with_context(|| {
                format!(
                    "Could not load the selected PDFium library '{}'. Check that it is a compatible 64-bit Windows PDFium DLL and that its required runtime components are available.",
                    library_path.display()
                )
            })?;

        Ok(Self {
            pdfium: Pdfium::new(bindings),
            library_path: library_path.to_path_buf(),
        })
    }

    pub fn library_path(&self) -> &Path {
        &self.library_path
    }

    /// Renders each PDF page sequentially, invoking on_page while its PNG
    /// is available. The PDF is opened once and is not loaded again per page.
    ///
    /// The callback is the intended OCR handoff. For each page, it can pass
    /// image_path to Tesseract and consume its text/word-box result. The image
    /// is removed after the callback returns.
    ///
    /// The callback should run on a worker thread because PDFium rendering and
    /// Tesseract process execution are blocking operations.
    pub fn render_pdf_pages<F>(
        &self,
        pdf_path: &Path,
        password: Option<&str>,
        selected_page_numbers: Option<&HashSet<u32>>,
        options: PdfRenderOptions,
        mut on_page: F,
    ) -> Result<PdfRenderSummary>
    where
        F: FnMut(RenderedPdfPage) -> Result<()>,
    {
        if !pdf_path.is_file() {
            return Err(anyhow!("PDF file does not exist: {}", pdf_path.display()));
        }
        let options = options.validate()?;

        let document = self
            .pdfium
            .load_pdf_from_file(pdf_path, password)
            .with_context(|| {
                format!(
                    "PDFium could not open '{}'. The PDF may be damaged or password-protected.",
                    pdf_path.display()
                )
            })?;

        let page_count = usize::try_from(document.pages().len())
            .context("PDFium reported a page count outside the supported range")?;
        let workspace = tempfile::Builder::new()
            .prefix("pdf-converter-render-")
            .tempdir()
            .context("Could not create the temporary PDF render workspace")?;

        let mut selected_page_count = 0usize;
        let mut rendered_page_count = 0usize;

        for (index, page) in document.pages().iter().enumerate() {
            let page_number = u32::try_from(index + 1)
                .context("PDF page number exceeded the supported range")?;
            if !should_render_page(page_number, selected_page_numbers)
            {
                continue;
            }

            selected_page_count += 1;
            let image_path = workspace
                .path()
                .join(format!("page_{page_number:08}.png"));

            let image = page
                .render_with_config(&options.config_for(page.width().value, page.height().value))
                .with_context(|| format!("Could not render PDF page {page_number}"))?
                .as_image()
                .with_context(|| format!("Could not convert PDF page {page_number} to an image"))?;

            let width_px = image.width();
            let height_px = image.height();

            image
                .save(&image_path)
                .with_context(|| format!("Could not save temporary image for PDF page {page_number}"))?;

            on_page(RenderedPdfPage {
                page_number,
                image_path: image_path.clone(),
                width_px,
                height_px,
            })?;

            fs::remove_file(&image_path).with_context(|| {
                format!(
                    "Could not remove temporary raster image for PDF page {page_number}"
                )
            })?;
            rendered_page_count += 1;
        }

        // The workspace is intentionally dropped here. Page images are
        // short-lived OCR inputs, not persistent user outputs.
        drop(workspace);

        Ok(PdfRenderSummary {
            page_count,
            selected_page_count,
            rendered_page_count,
            failed_page_count: 0,
        })
    }

    /// Rasterizes the selected pages sequentially but reports a page-level
    /// render failure through the callback and continues with the next page.
    ///
    /// Opening the PDF, invalid render settings, workspace creation and
    /// callback/storage failures remain document-level errors. Individual
    /// page render/save failures are recoverable and do not discard later pages.
    pub(crate) fn open<'a>(&'a self, path: &Path, password: Option<&'a str>) -> Result<pdfium_render::prelude::PdfDocument<'a>> {
        self.pdfium.load_pdf_from_file(path, password).context("PDFium could not open the PDF")
    }

    pub fn render_pdf_pages_resilient<F>(
        &self,
        pdf_path: &Path,
        password: Option<&str>,
        selected_page_numbers: Option<&HashSet<u32>>,
        options: PdfRenderOptions,
        mut on_event: F,
    ) -> Result<PdfRenderSummary>
    where
        F: FnMut(PdfPageRenderEvent) -> Result<()>,
    {
        if !pdf_path.is_file() {
            return Err(anyhow!("PDF file does not exist: {}", pdf_path.display()));
        }
        let options = options.validate()?;

        let document = self
            .pdfium
            .load_pdf_from_file(pdf_path, password)
            .with_context(|| {
                format!(
                    "PDFium could not open '{}'. The PDF may be damaged or password-protected.",
                    pdf_path.display()
                )
            })?;

        let page_count = usize::try_from(document.pages().len())
            .context("PDFium reported a page count outside the supported range")?;
        let workspace = tempfile::Builder::new()
            .prefix("pdf-converter-render-")
            .tempdir()
            .context("Could not create the temporary PDF render workspace")?;

        let mut selected_page_count = 0usize;
        let mut rendered_page_count = 0usize;
        let mut failed_page_count = 0usize;

        for (index, page) in document.pages().iter().enumerate() {
            let page_number = u32::try_from(index + 1)
                .context("PDF page number exceeded the supported range")?;
            if !should_render_page(page_number, selected_page_numbers) {
                continue;
            }
            selected_page_count += 1;

            let image_path = workspace
                .path()
                .join(format!("page_{page_number:08}.png"));

            let render_result = page
                .render_with_config(&options.config_for(page.width().value, page.height().value))
                .with_context(|| format!("Could not render PDF page {page_number}"))
                .and_then(|render| {
                    render
                        .as_image()
                        .with_context(|| format!("Could not convert PDF page {page_number} to an image"))
                });

            let image = match render_result {
                Ok(image) => image,
                Err(error) => {
                    failed_page_count += 1;
                    on_event(PdfPageRenderEvent::Failed {
                        page_number,
                        reason: format!("{error:#}"),
                    })?;
                    continue;
                }
            };

            let width_px = image.width();
            let height_px = image.height();

            if let Err(error) = image.save(&image_path) {
                let _ = fs::remove_file(&image_path);
                failed_page_count += 1;
                on_event(PdfPageRenderEvent::Failed {
                    page_number,
                    reason: format!(
                        "Could not save temporary raster image for PDF page {page_number}: {error}"
                    ),
                })?;
                continue;
            }

            let callback_result = on_event(PdfPageRenderEvent::Rendered(RenderedPdfPage {
                page_number,
                image_path: image_path.clone(),
                width_px,
                height_px,
            }));

            let cleanup_result = fs::remove_file(&image_path)
                .with_context(|| format!("Could not remove temporary raster image for PDF page {page_number}"));

            callback_result?;
            cleanup_result?;
            rendered_page_count += 1;
        }

        drop(workspace);

        Ok(PdfRenderSummary {
            page_count,
            selected_page_count,
            rendered_page_count,
            failed_page_count,
        })
    }
}

fn should_render_page(page_number: u32, selected: Option<&HashSet<u32>>) -> bool {
    selected.is_none_or(|pages| pages.contains(&page_number))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_render_resolution_is_bounded_for_desktop_memory() {
        let options = PdfRenderOptions::default().validate().unwrap();
        assert_eq!(options.target_dpi, 300);
        assert!(options.maximum_width_px <= 6000);
        assert!(options.maximum_height_px <= 6000);
    }

    #[test]
    fn tall_and_wide_pages_keep_readable_resolution() {
        let options = PdfRenderOptions::default();
        assert_eq!(options.render_width(595.0, 842.0), 2479);
        // A tall leaflet was previously squeezed to about 920 pixels wide.
        assert!(options.render_width(828.0, 2880.0) >= 1700);
        assert!(options.render_width(2352.0, 575.0) >= 5900);
    }

    #[test]
    fn rejects_extreme_render_dimensions() {
        let options = PdfRenderOptions {
            target_dpi: 20_000,
            maximum_width_px: 20_000,
            maximum_height_px: 20_000,
        };
        assert!(options.validate().is_err());
    }

    #[test]
    fn selected_page_filter_only_accepts_explicit_page_numbers() {
        let selected = HashSet::from([2_u32, 5_u32]);
        assert!(should_render_page(2, Some(&selected)));
        assert!(!should_render_page(1, Some(&selected)));
        assert!(!should_render_page(3, Some(&selected)));
        assert!(should_render_page(1, None));
    }

    #[test]
    fn reports_missing_user_selected_pdfium_library() {
        let path = std::env::temp_dir()
            .join(format!("missing-pdfium-{}.dll", uuid::Uuid::new_v4()));
        assert!(PdfiumRenderer::from_library_path(&path).is_err());
    }
}

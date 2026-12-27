//! Shared intermediate document-layout model for both Word conversion paths.
//!
//! The model is deliberately page-oriented. A conversion worker can construct
//! one PageLayoutModel, append its OCR results, write that page to a document
//! generator or a temporary page spool, and then release it before continuing.
//! This avoids forcing an entire long PDF and all its OCR images into RAM.

use crate::engine::{
    ocr::{OcrPageResult, OcrWordBox},
    pdf_reader::{ExtractedPage, PageContentKind, PageGeometry, PdfInspectionSummary},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

pub const DOCUMENT_MODEL_SCHEMA_VERSION: u16 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CoordinateSpace {
    PdfPoints,
    RasterPixels,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LayoutRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub coordinate_space: CoordinateSpace,
}

impl LayoutRect {
    pub fn right(self) -> f64 {
        self.x + self.width
    }

    pub fn bottom(self) -> f64 {
        self.y + self.height
    }

    pub fn union(self, other: Self) -> Option<Self> {
        if self.coordinate_space != other.coordinate_space {
            return None;
        }

        let left = self.x.min(other.x);
        let top = self.y.min(other.y);
        let right = self.right().max(other.right());
        let bottom = self.bottom().max(other.bottom());

        Some(Self {
            x: left,
            y: top,
            width: right - left,
            height: bottom - top,
            coordinate_space: self.coordinate_space,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RgbColor {
    pub red: u8,
    pub green: u8,
    pub blue: u8,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TextStyle {
    pub font_family: Option<String>,
    pub font_size_points: Option<f32>,
    pub color: Option<RgbColor>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikethrough: bool,
    pub superscript: bool,
    pub subscript: bool,
    pub language: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TextOrigin {
    PdfTextLayer,
    Ocr,
    UserPlaceholder,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TextBlockKind {
    Paragraph,
    Heading,
    ListItem,
    Caption,
    Header,
    Footer,
    Footnote,
    TextBox,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextSpan {
    pub text: String,
    pub style: TextStyle,
}

/// Position of one encoded PDF character after ToUnicode decoding.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GlyphPosition {
    /// Index of the source positioned line before paragraph reconstruction.
    pub source_line_index: u32,
    /// Index within the encoded source string, not a Unicode scalar index.
    pub glyph_index: u32,
    /// Decoded text for this PDF character code.
    pub text: String,
    /// Start point in PDF user space.
    pub x: f64,
    pub y: f64,
    /// Signed horizontal advance in PDF user-space points.
    pub advance_x: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextBlock {
    pub block_id: u64,
    pub kind: TextBlockKind,
    pub origin: TextOrigin,
    pub spans: Vec<TextSpan>,
    pub bounds: Option<LayoutRect>,
    /// Increasing page-local reading-order index; not a source line number.
    pub reading_order: u32,
    pub column_index: Option<u16>,
    /// Mean OCR confidence for an OCR-generated block, if available.
    pub confidence: Option<f32>,
}

impl TextBlock {
    pub fn plain_text(&self) -> String {
        self.spans.iter().map(|span| span.text.as_str()).collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImageOrigin {
    EmbeddedPdfImage,
    RenderedPageFallback,
    GeneratedPlaceholder,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImageElement {
    /// Unique page-local image instance, not the underlying PDF image XObject.
    pub image_id: u64,
    pub origin: ImageOrigin,
    pub width_pixels: Option<u32>,
    pub height_pixels: Option<u32>,
    pub color_space: Option<String>,
    pub bits_per_component: Option<u8>,
    /// Optional path into a job-managed image asset store.
    pub asset_reference: Option<String>,
    /// Original JPEG bytes for a supported embedded PDF image. Kept page-local
    /// in the disk-backed layout spool and released with that page model.
    #[serde(default)]
    pub encoded_jpeg: Option<Vec<u8>>,
    /// Original PDF XObject identity shared by all of its invocation instances.
    #[serde(default)]
    pub pdf_object_id: Option<(u32, u16)>,
    /// Whether this specific invocation has a safe axis-aligned page rectangle.
    #[serde(default)]
    pub placement_supported: bool,
    pub bounds: Option<LayoutRect>,
    /// Source page content-stream invocation order.
    pub reading_order: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TableCell {
    pub row: u32,
    pub column: u32,
    pub row_span: u16,
    pub column_span: u16,
    pub text: Vec<TextSpan>,
    pub bounds: Option<LayoutRect>,
    pub background: Option<RgbColor>,
    pub vertical_alignment: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TableElement {
    pub table_id: u64,
    pub bounds: Option<LayoutRect>,
    pub row_count: u32,
    pub column_count: u32,
    pub cells: Vec<TableCell>,
    pub reading_order: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ColumnRegion {
    pub column_index: u16,
    pub bounds: LayoutRect,
    pub reading_order: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PageLayoutModel {
    pub page_number: u32,
    pub content_kind: PageContentKind,
    pub geometry: PageGeometry,
    pub text_blocks: Vec<TextBlock>,
    /// Per-character PDF positions retained independently of paragraph grouping.
    #[serde(default)]
    pub glyph_positions: Vec<GlyphPosition>,
    /// Maps each original positioned-text line index to its reconstructed paragraph block ID.
    /// Entries remain page-local and are serialized with the page spool.
    #[serde(default)]
    pub glyph_line_block_ids: Vec<u64>,
    pub images: Vec<ImageElement>,
    pub tables: Vec<TableElement>,
    pub columns: Vec<ColumnRegion>,
    pub warnings: Vec<String>,
    /// Raster dimensions from the most recent OCR pass, used to map native
    /// PDF-point anchors into the same coordinate space as OCR boxes.
    #[serde(default)]
    pub raster_dimensions: Option<(u32, u32)>,
    /// Picture-backed layout for scanned pages (Color_Source only).
    #[serde(default)]
    pub scan: Option<crate::engine::scan_layer::ScanLayer>,
    /// Writing systems observed in OCR text.
    #[serde(default)]
    pub detected_scripts: Vec<String>,
    /// Reliably inferred ISO 639-3 languages for OCR lines when multiple
    /// language models were selected and the line contains enough evidence.
    #[serde(default)]
    pub detected_languages: Vec<String>,
    next_block_id: u64,
    next_image_id: u64,
}

impl PageLayoutModel {
    /// Creates the first-pass page model from the PDF reader result.
    ///
    /// Supported PDF text operators now provide line-origin anchors and font
    /// height. Glyph widths, character-level styles and unsupported transforms
    /// remain unknown rather than being estimated as measured geometry.
    pub fn from_extracted_page(page: ExtractedPage) -> Self {
        let mut model = Self {
            page_number: page.page_number,
            content_kind: page.content_kind,
            geometry: page.geometry,
            text_blocks: Vec::new(),
            glyph_positions: Vec::new(),
            glyph_line_block_ids: Vec::new(),
            images: Vec::new(),
            tables: Vec::new(),
            columns: Vec::new(),
            warnings: page.warnings,
            scan: None,
            raster_dimensions: None,
            detected_scripts: Vec::new(),
            detected_languages: Vec::new(),
            next_block_id: 1,
            next_image_id: 1,
        };

        match page.positioned_text {
            Some(lines) if !lines.is_empty() => {
                model.add_positioned_pdf_text(&lines);
                crate::engine::layout_reconstruction::reconstruct_positioned_pdf_layout(&mut model);
            },
            _ => {
                if let Some(text) = page.extracted_text {
                    model.add_pdf_text(&text);
                }
            }
        }

        for image in page.images {
            let image_id = model.next_image_id;
            model.next_image_id = model.next_image_id.saturating_add(1);
            model.images.push(ImageElement {
                image_id,
                origin: ImageOrigin::EmbeddedPdfImage,
                width_pixels: u32::try_from(image.width).ok(),
                height_pixels: u32::try_from(image.height).ok(),
                color_space: image.color_space,
                bits_per_component: u8::try_from(image.bits_per_component.unwrap_or_default()).ok(),
                asset_reference: None,
                encoded_jpeg: image.encoded_jpeg,
                pdf_object_id: image.object_id,
                placement_supported: image.placement_supported,
                bounds: image.placement_pdf_points.map(|rect| LayoutRect {
                    x: rect[0],
                    y: rect[1],
                    width: rect[2] - rect[0],
                    height: rect[3] - rect[1],
                    coordinate_space: CoordinateSpace::PdfPoints,
                }),
                reading_order: image.reading_order,
            });
        }

        model
    }

    /// Adds selectable PDF text as ordered fallback paragraphs.
    ///
    /// Text is not translated, corrected, or normalized. Empty visual lines
    /// are skipped, while every non-empty line remains in the original order.
    pub fn add_pdf_text(&mut self, text: &str) {
        for line in text.lines() {
            if line.trim().is_empty() {
                continue;
            }
            let reading_order = u32::try_from(self.text_blocks.len()).unwrap_or(u32::MAX);
            self.text_blocks.push(TextBlock {
                block_id: self.next_block_id,
                kind: TextBlockKind::Unknown,
                origin: TextOrigin::PdfTextLayer,
                spans: vec![TextSpan {
                    text: line.to_string(),
                    style: TextStyle::default(),
                }],
                bounds: None,
                reading_order,
                column_index: None,
                confidence: None,
            });
            self.next_block_id = self.next_block_id.saturating_add(1);
        }
    }

    /// Adds selectable PDF text with line-origin anchors in PDF user space.
    ///
    /// The current extraction phase knows each line's baseline origin, font
    /// height and supported DeviceGray/RGB/CMYK fill colour, and measured advances for supported simple fonts. Unsupported font metrics
    /// leave width unset and retain a zero-width anchor.
    fn add_positioned_pdf_text(
        &mut self,
        lines: &[crate::engine::positioned_text::PositionedTextLine],
    ) {
        for line in lines {
            if line.text.is_empty() {
                continue;
            }
            let reading_order = u32::try_from(self.text_blocks.len()).unwrap_or(u32::MAX);
            self.glyph_line_block_ids.push(self.next_block_id);
            self.glyph_positions.extend(line.glyphs.iter().enumerate().map(|(index, glyph)| {
                GlyphPosition {
                    source_line_index: reading_order,
                    glyph_index: u32::try_from(index).unwrap_or(u32::MAX),
                    text: glyph.text.clone(),
                    x: glyph.x,
                    y: glyph.y,
                    advance_x: glyph.advance_x,
                }
            }));
            let height = f64::from(line.font_size_points.max(0.0));
            self.text_blocks.push(TextBlock {
                block_id: self.next_block_id,
                kind: TextBlockKind::Unknown,
                origin: TextOrigin::PdfTextLayer,
                spans: vec![TextSpan {
                    text: line.text.clone(),
                    style: TextStyle {
                        font_size_points: Some(line.font_size_points),
                        color: line.color_rgb.map(|[red, green, blue]| RgbColor { red, green, blue }),
                        font_family: line.font_family.clone(),
                        bold: line.bold,
                        italic: line.italic,
                        ..TextStyle::default()
                    },
                }],
                bounds: Some(LayoutRect {
                    x: line.x,
                    y: line.y - height,
                    width: line.width_points.unwrap_or(0.0),
                    height,
                    coordinate_space: CoordinateSpace::PdfPoints,
                }),
                reading_order,
                column_index: None,
                confidence: None,
            });
            self.next_block_id = self.next_block_id.saturating_add(1);
        }
    }

    /// Adds OCR lines with raster-pixel bounding boxes.
    ///
    /// OCR is appended only when an equivalent line is not already present in
    /// the PDF text layer. Duplicate matching is conservative and used only
    /// for suppression: the original text is never replaced by normalized text.
    pub fn append_ocr_result(
        &mut self,
        result: &OcrPageResult,
        raster_width_px: u32,
        raster_height_px: u32,
    ) -> OcrMergeSummary {
        if raster_width_px > 0 && raster_height_px > 0 {
            self.raster_dimensions = Some((raster_width_px, raster_height_px));
        }
        for script in &result.detected_scripts {
            if !self.detected_scripts.contains(script) {
                self.detected_scripts.push(script.clone());
            }
        }
        let existing_pdf_blocks = self
            .text_blocks
            .iter()
            .filter(|block| block.origin == TextOrigin::PdfTextLayer)
            .cloned()
            .collect::<Vec<_>>();
        let existing_keys = existing_pdf_blocks
            .iter()
            .map(|block| duplicate_key(&block.plain_text()))
            .collect::<HashSet<_>>();
        let can_compare_spatially = self.geometry.rotation_degrees
            .is_some_and(|rotation| rotation.rem_euclid(360) == 0)
            && self.geometry.crop_box.or(self.geometry.media_box).is_some();

        let mut words_by_line = BTreeMap::<(u32, u32, u32, u32), Vec<_>>::new();
        for word in &result.words {
            words_by_line
                .entry((
                    word.page_number,
                    word.block_number,
                    word.paragraph_number,
                    word.line_number,
                ))
                .or_default()
                .push(word);
        }

        let mut summary = OcrMergeSummary::default();
        for mut words in words_by_line.into_values() {
            if words.is_empty() {
                continue;
            }

            // Tesseract TSV rows are usually emitted in word order, but keep
            // the model deterministic if an engine/version returns them out
            // of sequence. Use the left coordinate as a stable tie-breaker.
            words.sort_by_key(|word| (word.word_number, word.left));

            let text = words
                .iter()
                .map(|word| word.text.as_str())
                .collect::<Vec<_>>()
                .join(" ");

            if text.trim().is_empty() {
                continue;
            }

            let key = duplicate_key(&text);
            let left = words.iter().map(|word| word.left).min().unwrap_or_default();
            let top = words.iter().map(|word| word.top).min().unwrap_or_default();
            let right = words
                .iter()
                .map(|word| word.left.saturating_add(word.width))
                .max()
                .unwrap_or_default();
            let bottom = words
                .iter()
                .map(|word| word.top.saturating_add(word.height))
                .max()
                .unwrap_or_default();

            let confidence = words.iter().map(|word| word.confidence).sum::<f32>()
                / words.len() as f32;

            let raster_bounds = if raster_width_px > 0 && raster_height_px > 0 {
                Some(LayoutRect {
                    x: f64::from(left),
                    y: f64::from(top),
                    width: f64::from(right.saturating_sub(left)),
                    height: f64::from(bottom.saturating_sub(top)),
                    coordinate_space: CoordinateSpace::RasterPixels,
                })
            } else {
                summary.invalid_raster_dimensions += 1;
                None
            };

            let exact_duplicate = existing_pdf_blocks.iter().any(|block| {
                if duplicate_key(&block.plain_text()) != key {
                    return false;
                }
                match (can_compare_spatially, raster_bounds, block.bounds) {
                    (true, Some(ocr_bounds), Some(pdf_bounds)) => {
                        pdf_rect_to_raster_pixels(
                            pdf_bounds,
                            self.geometry.crop_box.or(self.geometry.media_box),
                            (raster_width_px, raster_height_px),
                        )
                        .map(|native_bounds| intersection_over_area(native_bounds, ocr_bounds) >= 0.60)
                        // If a supported transform cannot be established, retain
                        // the historical exact-text fallback rather than guess.
                        .unwrap_or(true)
                    }
                    _ => true,
                }
            });
            let spatial_duplicate = can_compare_spatially && raster_bounds.is_some_and(|bounds| {
                existing_pdf_blocks.iter().any(|block| {
                    block_text_covers_ocr_line(&block.plain_text(), &text)
                        && block.bounds.is_some_and(|pdf_bounds| {
                            pdf_rect_to_raster_pixels(
                                pdf_bounds,
                                self.geometry.crop_box.or(self.geometry.media_box),
                                (raster_width_px, raster_height_px),
                            )
                            .is_some_and(|native_bounds| {
                                intersection_over_area(native_bounds, bounds) >= 0.60
                            })
                        })
                })
            });
            if exact_duplicate || spatial_duplicate {
                summary.duplicate_lines_suppressed += 1;
                continue;
            }

            // Avoid adding the exact same OCR line twice if a malformed or
            // unusual TSV stream repeats a line inside the same OCR result.
            if !summary.seen_ocr_lines.insert(key) {
                summary.duplicate_lines_suppressed += 1;
                continue;
            }

            let line_language = if result.languages.len() == 1 {
                Some(result.languages[0].clone())
            } else {
                detect_ocr_language(&text, &result.languages)
            };
            if result.languages.len() > 1 {
                if let Some(language) = line_language.as_ref() {
                    if !self.detected_languages.contains(language) {
                        self.detected_languages.push(language.clone());
                    }
                }
            }

            let reading_order = u32::try_from(self.text_blocks.len()).unwrap_or(u32::MAX);
            self.text_blocks.push(TextBlock {
                block_id: self.next_block_id,
                kind: TextBlockKind::Unknown,
                origin: TextOrigin::Ocr,
                spans: vec![TextSpan {
                    text,
                    style: TextStyle {
                        language: line_language,
                        ..TextStyle::default()
                    },
                }],
                bounds: raster_bounds,
                reading_order,
                column_index: None,
                confidence: Some(confidence),
            });
            self.next_block_id = self.next_block_id.saturating_add(1);
            summary.ocr_lines_added += 1;
        }

        let mut inferred_table = None;
        if raster_width_px > 0 && raster_height_px > 0 {
            inferred_table = infer_ocr_table(
                &result.words,
                result.languages.as_slice(),
                self.geometry.rotation_degrees,
                self.geometry.crop_box.or(self.geometry.media_box),
                (raster_width_px, raster_height_px),
                self.next_block_id,
            ).filter(|(_, row_keys)| {
                !row_keys.iter().any(|key| existing_keys.contains(key))
            });
            if let Some((_, table_row_keys)) = inferred_table.as_ref() {
                self.text_blocks.retain(|block| {
                    block.origin != TextOrigin::Ocr
                        || !table_row_keys.contains(&duplicate_key(&block.plain_text()))
                });
                self.next_block_id = self.next_block_id.saturating_add(1);
                self.warnings.push(
                    "A tabular OCR region was reconstructed from repeated word-column alignment; verify its row and column boundaries.".into()
                );
            }
        }

        self.rebuild_ocr_spatial_reading_order();
        self.reconstruct_ocr_paragraphs();
        if let Some((mut table, _)) = inferred_table {
            let table_top = table.bounds
                .filter(|bounds| bounds.coordinate_space == CoordinateSpace::PdfPoints)
                .map(|bounds| bounds.y + bounds.height);
            let insertion_order = table_top.and_then(|top| {
                self.text_blocks.iter().position(|block| {
                    block.bounds.is_some_and(|bounds| {
                        bounds.coordinate_space == CoordinateSpace::PdfPoints
                            && bounds.y + bounds.height < top
                    })
                })
            }).unwrap_or(self.text_blocks.len());
            table.reading_order = u32::try_from(insertion_order).unwrap_or(u32::MAX);
            self.tables.push(table);
        }

        if summary.duplicate_lines_suppressed > 0 {
            self.warnings.push(format!(
                "{} OCR line(s) were suppressed because the same text was already available from the PDF text layer or appeared more than once in the OCR result.",
                summary.duplicate_lines_suppressed
            ));
        }

        if !result.warnings.is_empty() {
            self.warnings.extend(result.warnings.iter().cloned());
        }

        summary
    }

    /// Reorders positioned OCR lines in a conservative, column-aware pass.
    ///
    /// Unpositioned PDF text blocks keep their original order and remain ahead
    /// of OCR recovery text. OCR lines are grouped by their left-edge alignment;
    /// within each inferred column they are ordered top-to-bottom. This is a
    /// heuristic, not a full PDF glyph-layout engine, and only applies to
    /// blocks whose bounds share raster-pixel coordinates.
    fn rebuild_ocr_spatial_reading_order(&mut self) {
        let can_merge_pdf_and_ocr = self.geometry.rotation_degrees.is_some_and(|rotation| rotation.rem_euclid(360) == 0)
            && self.raster_dimensions.is_some()
            && self.geometry.crop_box.or(self.geometry.media_box).is_some_and(|page| {
                page.iter().all(|value| value.is_finite())
                    && page[2] > page[0] && page[3] > page[1]
            });

        let mut unpositioned = Vec::new();
        let mut positioned: Vec<(TextBlock, LayoutRect)> = Vec::new();
        let raster_dimensions = self.raster_dimensions;
        let page_bounds = self.geometry.crop_box.or(self.geometry.media_box);

        for block in self.text_blocks.iter().cloned() {
            let Some(bounds) = block.bounds else {
                unpositioned.push(block);
                continue;
            };

            match bounds.coordinate_space {
                CoordinateSpace::RasterPixels if block.origin == TextOrigin::Ocr => {
                    positioned.push((block, bounds));
                }
                CoordinateSpace::PdfPoints if block.origin == TextOrigin::PdfTextLayer && can_merge_pdf_and_ocr => {
                    let (raster_width, raster_height) = raster_dimensions.unwrap();
                    let page = page_bounds.unwrap();
                    let page_width = page[2] - page[0];
                    let page_height = page[3] - page[1];
                    let scale_x = f64::from(raster_width) / page_width;
                    let scale_y = f64::from(raster_height) / page_height;
                    let mapped = LayoutRect {
                        x: (bounds.x - page[0]) * scale_x,
                        y: (page[3] - (bounds.y + bounds.height)) * scale_y,
                        width: (bounds.width * scale_x).max(0.0),
                        height: (bounds.height * scale_y).max(0.0),
                        coordinate_space: CoordinateSpace::RasterPixels,
                    };
                    if [mapped.x, mapped.y, mapped.width, mapped.height].iter().all(|v| v.is_finite()) {
                        positioned.push((block, mapped));
                    } else {
                        unpositioned.push(block);
                    }
                }
                _ => unpositioned.push(block),
            }
        }

        // Convert OCR bounds before either the short-page early return or
        // the multi-block ordering path. The sort rectangles remain in raster
        // space, while the stored model bounds become PDF points.
        if can_merge_pdf_and_ocr {
            if let (Some(page), Some(dimensions)) = (page_bounds, raster_dimensions) {
                for block in &mut unpositioned {
                    if block.origin == TextOrigin::Ocr {
                        if let Some(bounds) = block.bounds {
                            if bounds.coordinate_space == CoordinateSpace::RasterPixels {
                                block.bounds = raster_rect_to_pdf_points(bounds, page, dimensions);
                            }
                        }
                    }
                }
                for (block, _) in &mut positioned {
                    if block.origin == TextOrigin::Ocr {
                        if let Some(bounds) = block.bounds {
                            if bounds.coordinate_space == CoordinateSpace::RasterPixels {
                                block.bounds = raster_rect_to_pdf_points(bounds, page, dimensions);
                            }
                        }
                    }
                }
            }
        }

        if positioned.len() < 2 {
            self.text_blocks = unpositioned.into_iter().chain(positioned.into_iter().map(|(block, _)| block)).collect();
            for (index, block) in self.text_blocks.iter_mut().enumerate() {
                block.reading_order = u32::try_from(index).unwrap_or(u32::MAX);
            }
            return;
        }

        let mut heights = positioned.iter()
            .map(|(_, bounds)| bounds.height)
            .filter(|height| height.is_finite() && *height > 0.0)
            .collect::<Vec<_>>();
        heights.sort_by(f64::total_cmp);
        let median_height = heights.get(heights.len() / 2).copied().unwrap_or(10.0);
        let column_gap_threshold = (median_height * 3.0).max(18.0);

        positioned.sort_by(|a, b| {
            a.1.x.total_cmp(&b.1.x).then_with(|| a.1.y.total_cmp(&b.1.y))
        });

        let mut columns: Vec<Vec<(TextBlock, LayoutRect)>> = Vec::new();
        let mut column_right_edges: Vec<f64> = Vec::new();
        for item in positioned {
            let bounds = item.1;
            let selected = column_right_edges.iter().position(|right_edge| {
                (bounds.x - *right_edge).abs() <= column_gap_threshold || bounds.x <= *right_edge
            });
            if let Some(index) = selected {
                column_right_edges[index] = column_right_edges[index].max(bounds.x);
                columns[index].push(item);
            } else {
                column_right_edges.push(bounds.x);
                columns.push(vec![item]);
            }
        }

        self.columns.clear();
        let mut ordered_positioned = Vec::new();
        for (column_index, mut column) in columns.into_iter().enumerate() {
            column.sort_by(|a, b| {
                a.1.y.total_cmp(&b.1.y).then_with(|| a.1.x.total_cmp(&b.1.x))
            });
            let mut region: Option<LayoutRect> = None;
            for (mut block, sort_bounds) in column {
                block.column_index = Some(u16::try_from(column_index).unwrap_or(u16::MAX));
                region = match region {
                    Some(current) => current.union(sort_bounds),
                    None => Some(sort_bounds),
                };
                ordered_positioned.push(block);
            }
            if let Some(region) = region {
                let pdf_region = match (can_merge_pdf_and_ocr, page_bounds, raster_dimensions) {
                    (true, Some(page), Some((width, height))) if width > 0 && height > 0 => {
                        let scale_x = f64::from(width) / (page[2] - page[0]);
                        let scale_y = f64::from(height) / (page[3] - page[1]);
                        LayoutRect {
                            x: page[0] + region.x / scale_x,
                            y: page[1] + (f64::from(height) - region.y - region.height) / scale_y,
                            width: region.width / scale_x,
                            height: region.height / scale_y,
                            coordinate_space: CoordinateSpace::PdfPoints,
                        }
                    }
                    _ => region,
                };
                self.columns.push(ColumnRegion {
                    column_index: u16::try_from(column_index).unwrap_or(u16::MAX),
                    bounds: pdf_region,
                    reading_order: u32::try_from(column_index).unwrap_or(u32::MAX),
                });
            }
        }

        unpositioned.extend(ordered_positioned);

        for (index, block) in unpositioned.iter_mut().enumerate() {
            block.reading_order = u32::try_from(index).unwrap_or(u32::MAX);
        }
        self.text_blocks = unpositioned;
    }

    /// Joins adjacent OCR lines into conservative editable paragraphs after
    /// spatial ordering. Lines must share a column, have aligned left edges,
    /// and have a normal line-to-line vertical gap; larger gaps start a new
    /// paragraph. Native PDF blocks are never merged with OCR blocks.
    fn reconstruct_ocr_paragraphs(&mut self) {
        let mut reconstructed = Vec::<TextBlock>::with_capacity(self.text_blocks.len());
        for mut block in self.text_blocks.drain(..) {
            let can_join = reconstructed.last().is_some_and(|previous| {
                previous.origin == TextOrigin::Ocr
                    && block.origin == TextOrigin::Ocr
                    && previous.column_index == block.column_index
                    && previous.bounds.zip(block.bounds).is_some_and(|(a, b)| {
                        if a.coordinate_space != b.coordinate_space
                            || ![a.x, a.y, a.width, a.height, b.x, b.y, b.width, b.height]
                                .iter().all(|value| value.is_finite())
                        {
                            return false;
                        }
                        let line_height = a.height.max(b.height).max(1.0);
                        let vertical_gap = match a.coordinate_space {
                            CoordinateSpace::PdfPoints => a.y - (b.y + b.height),
                            CoordinateSpace::RasterPixels => b.y - (a.y + a.height),
                        };
                        (vertical_gap >= -line_height * 0.5)
                            && (vertical_gap <= line_height * 1.5)
                            && (a.x - b.x).abs() <= (line_height * 2.0).max(24.0)
                    })
            });

            if can_join {
                if let Some(previous) = reconstructed.last_mut() {
                    if let Some(first) = block.spans.first_mut() {
                        first.text.insert(0, ' ');
                    }
                    previous.spans.extend(block.spans);
                    previous.bounds = match (previous.bounds, block.bounds) {
                        (Some(a), Some(b)) => a.union(b),
                        (a, b) => a.or(b),
                    };
                    previous.kind = TextBlockKind::Paragraph;
                    previous.confidence = match (previous.confidence, block.confidence) {
                        (Some(a), Some(b)) => Some((a + b) / 2.0),
                        (a, b) => a.or(b),
                    };
                    continue;
                }
            }
            block.kind = TextBlockKind::Paragraph;
            reconstructed.push(block);
        }

        for (index, block) in reconstructed.iter_mut().enumerate() {
            block.reading_order = u32::try_from(index).unwrap_or(u32::MAX);
        }
        self.text_blocks = reconstructed;
    }

    /// Keeps a failed OCR page visibly represented in the editable output.
    /// The original page remains in the model at its original page number.
    /// Rebuilds the page's paragraphs from positioned lines, so the sentence
    /// table follows complete paragraphs in the PDF's reading order.
    pub fn replace_text_with_lines(&mut self, lines: &[crate::engine::scan_layer::ScanLine]) {
        // Keeps bold, italic and colour; near-white text would vanish on the
        // table's white page, so it stays black there.
        let spans_of = |line: &crate::engine::scan_layer::ScanLine| -> Vec<TextSpan> {
            if line.runs.is_empty() {
                return vec![TextSpan { text: line.text.clone(), style: TextStyle::default() }];
            }
            line.runs.iter().map(|(text, style)| {
                let [red, green, blue] = style.color;
                let light = u32::from(red) + u32::from(green) + u32::from(blue) > 600;
                TextSpan {
                    text: text.clone(),
                    style: TextStyle {
                        color: (!light).then_some(RgbColor { red, green, blue }),
                        bold: style.bold,
                        italic: style.italic,
                        ..TextStyle::default()
                    },
                }
            }).collect()
        };
        let mut paragraphs: Vec<(Vec<TextSpan>, &crate::engine::scan_layer::ScanLine)> = Vec::new();
        for line in lines {
            match paragraphs.last_mut() {
                Some((text, last))
                    if line.y - last.y > 0.0
                        && line.y - last.y <= last.height * 1.8
                        && line.x < last.x + last.width
                        && line.x + line.width > last.x
                        && (0.75..=1.33).contains(&(line.height / last.height.max(0.1))) =>
                {
                    text.push(TextSpan { text: " ".to_string(), style: TextStyle::default() });
                    text.extend(spans_of(line));
                    *last = line;
                }
                _ => paragraphs.push((spans_of(line), line)),
            }
        }
        self.text_blocks = paragraphs.into_iter().enumerate().map(|(index, (text, _))| TextBlock {
            block_id: index as u64 + 1,
            kind: TextBlockKind::Paragraph,
            origin: TextOrigin::PdfTextLayer,
            spans: text,
            bounds: None,
            reading_order: index as u32,
            column_index: None,
            confidence: None,
        }).collect();
    }

    pub fn add_ocr_failure_placeholder(&mut self, reason: &str) {
        let reading_order = u32::try_from(self.text_blocks.len()).unwrap_or(u32::MAX);
        self.text_blocks.push(TextBlock {
            block_id: self.next_block_id,
            kind: TextBlockKind::Unknown,
            origin: TextOrigin::UserPlaceholder,
            spans: vec![TextSpan {
                text: format!(
                    "[OCR WARNING — page {} could not be converted to editable text.]",
                    self.page_number
                ),
                style: TextStyle::default(),
            }],
            bounds: None,
            reading_order,
            column_index: None,
            confidence: None,
        });
        self.next_block_id = self.next_block_id.saturating_add(1);
        self.warnings.push(format!(
            "OCR failed on page {}: {}",
            self.page_number,
            reason.replace('\r', " ").replace('\n', " ").trim()
        ));
    }

    pub fn all_plain_text(&self) -> String {
        let mut blocks = self.text_blocks.iter().collect::<Vec<_>>();
        blocks.sort_by_key(|block| block.reading_order);
        blocks
            .into_iter()
            .map(TextBlock::plain_text)
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OcrMergeSummary {
    pub ocr_lines_added: usize,
    pub duplicate_lines_suppressed: usize,
    pub invalid_raster_dimensions: usize,
    seen_ocr_lines: HashSet<String>,
}

/// Maps a top-left-origin OCR raster rectangle into PDF user-space points.
fn raster_rect_to_pdf_points(
    bounds: LayoutRect,
    page_bounds: [f64; 4],
    raster_dimensions: (u32, u32),
) -> Option<LayoutRect> {
    let (raster_width, raster_height) = raster_dimensions;
    if bounds.coordinate_space != CoordinateSpace::RasterPixels
        || raster_width == 0
        || raster_height == 0
        || ![bounds.x, bounds.y, bounds.width, bounds.height].iter().all(|value| value.is_finite())
        || bounds.width < 0.0
        || bounds.height < 0.0
        || !page_bounds.iter().all(|value| value.is_finite())
        || page_bounds[2] <= page_bounds[0]
        || page_bounds[3] <= page_bounds[1]
    {
        return None;
    }

    let scale_x = (page_bounds[2] - page_bounds[0]) / f64::from(raster_width);
    let scale_y = (page_bounds[3] - page_bounds[1]) / f64::from(raster_height);
    let mapped = LayoutRect {
        x: page_bounds[0] + bounds.x * scale_x,
        y: page_bounds[3] - (bounds.y + bounds.height) * scale_y,
        width: bounds.width * scale_x,
        height: bounds.height * scale_y,
        coordinate_space: CoordinateSpace::PdfPoints,
    };
    [mapped.x, mapped.y, mapped.width, mapped.height]
        .iter()
        .all(|value| value.is_finite())
        .then_some(mapped)
}

/// Identifies a language only when the local trigram model reports a
/// reliable result and that language is among the OCR models the user chose.
/// Short lines and out-of-selection guesses deliberately remain unlabelled.
fn detect_ocr_language(text: &str, requested_languages: &[String]) -> Option<String> {
    let alphabetic_count = text.chars().filter(|character| character.is_alphabetic()).count();
    if alphabetic_count < 20 || requested_languages.is_empty() {
        return None;
    }
    let info = whatlang::detect(text)?;
    if !info.is_reliable() || info.confidence() < 0.80 {
        return None;
    }

    let detected = info.lang().code();
    let is_requested = requested_languages.iter().any(|requested| {
        let normalized = match requested.as_str() {
            "chi_sim" | "chi_tra" => "cmn",
            "fas" | "per" => "pes",
            _ => requested.as_str(),
        };
        normalized.eq_ignore_ascii_case(detected)
    });
    is_requested.then(|| detected.to_string())
}

/// Conservatively infers a simple OCR table when at least three text rows
/// have the same number of cells and stable column start positions. It does
/// not infer borders, merged cells, or irregular layouts.
fn infer_ocr_table(
    words: &[OcrWordBox],
    languages: &[String],
    rotation_degrees: Option<i64>,
    page_bounds: Option<[f64; 4]>,
    raster_dimensions: (u32, u32),
    table_id: u64,
) -> Option<(TableElement, HashSet<String>)> {
    if !rotation_degrees.is_some_and(|rotation| rotation.rem_euclid(360) == 0)
        || raster_dimensions.0 == 0 || raster_dimensions.1 == 0
    {
        return None;
    }

    let mut heights = words.iter().map(|word| word.height)
        .filter(|height| *height > 0)
        .collect::<Vec<_>>();
    heights.sort_unstable();
    let median_height = *heights.get(heights.len() / 2)? as i32;
    let gap_threshold = (median_height * 3 / 2).max(8);

    let mut grouped = BTreeMap::<(u32, u32, u32, u32), Vec<&OcrWordBox>>::new();
    for word in words {
        if word.left < 0 || word.top < 0 || word.width <= 0 || word.height <= 0 {
            continue;
        }
        grouped.entry((word.page_number, word.block_number, word.paragraph_number, word.line_number))
            .or_default().push(word);
    }

    let mut rows = Vec::<(String, Vec<Vec<&OcrWordBox>>)>::new();
    for mut line_words in grouped.into_values() {
        line_words.sort_by_key(|word| (word.left, word.word_number));
        if line_words.len() < 2 {
            continue;
        }
        let mut cells = Vec::<Vec<&OcrWordBox>>::new();
        for word in line_words {
            let starts_new_cell = cells.last().and_then(|cell| cell.last())
                .is_some_and(|previous| word.left.saturating_sub(previous.left.saturating_add(previous.width)) > gap_threshold);
            if starts_new_cell || cells.is_empty() {
                cells.push(vec![word]);
            } else if let Some(cell) = cells.last_mut() {
                cell.push(word);
            }
        }
        if cells.len() >= 2 {
            let row_text = cells.iter()
                .map(|cell| cell.iter().map(|word| word.text.as_str()).collect::<Vec<_>>().join(" "))
                .collect::<Vec<_>>().join(" ");
            rows.push((row_text, cells));
        }
    }

    if rows.len() < 3 {
        return None;
    }
    let column_count = rows[0].1.len();
    if column_count < 2 || rows.iter().any(|(_, cells)| cells.len() != column_count) {
        return None;
    }

    // Candidate rows must form a coherent top-to-bottom sequence. This
    // prevents unrelated aligned text blocks far apart on a page from being
    // promoted into one table.
    let row_tops = rows.iter().map(|(_, cells)| {
        cells.iter().flatten().map(|word| word.top).min().unwrap_or_default()
    }).collect::<Vec<_>>();
    if row_tops.windows(2).any(|pair| {
        let distance = pair[1].saturating_sub(pair[0]);
        distance <= 0 || distance > median_height.saturating_mul(8)
    }) {
        return None;
    }

    let tolerance = f64::from(gap_threshold * 2);
    for column in 0..column_count {
        let starts = rows.iter().map(|(_, cells)| f64::from(cells[column][0].left)).collect::<Vec<_>>();
        let mean = starts.iter().sum::<f64>() / starts.len() as f64;
        if starts.iter().any(|start| (start - mean).abs() > tolerance) {
            return None;
        }
    }

    let mut cells = Vec::new();
    let mut table_bounds: Option<LayoutRect> = None;
    let mut row_keys = HashSet::new();
    for (row_index, (row_text, row_cells)) in rows.iter().enumerate() {
        row_keys.insert(duplicate_key(row_text));
        for (column_index, words_in_cell) in row_cells.iter().enumerate() {
            let left = words_in_cell.iter().map(|word| word.left).min()?;
            let top = words_in_cell.iter().map(|word| word.top).min()?;
            let right = words_in_cell.iter().map(|word| word.left.saturating_add(word.width)).max()?;
            let bottom = words_in_cell.iter().map(|word| word.top.saturating_add(word.height)).max()?;
            let raster_rect = LayoutRect {
                x: f64::from(left),
                y: f64::from(top),
                width: f64::from(right.saturating_sub(left)),
                height: f64::from(bottom.saturating_sub(top)),
                coordinate_space: CoordinateSpace::RasterPixels,
            };
            let cell_bounds = page_bounds
                .and_then(|page| raster_rect_to_pdf_points(raster_rect, page, raster_dimensions))
                .unwrap_or(raster_rect);
            table_bounds = match table_bounds {
                Some(bounds) => bounds.union(cell_bounds),
                None => Some(cell_bounds),
            };

            let cell_text = words_in_cell.iter().map(|word| word.text.as_str()).collect::<Vec<_>>().join(" ");
            let cell_language = if languages.len() == 1 {
                Some(languages[0].clone())
            } else {
                detect_ocr_language(&cell_text, languages)
            };
            cells.push(TableCell {
                row: u32::try_from(row_index).ok()?,
                column: u32::try_from(column_index).ok()?,
                row_span: 1,
                column_span: 1,
                text: vec![TextSpan {
                    text: cell_text,
                    style: TextStyle { language: cell_language, ..TextStyle::default() },
                }],
                bounds: Some(cell_bounds),
                background: None,
                vertical_alignment: None,
            });
        }
    }

    Some((TableElement {
        table_id,
        bounds: table_bounds,
        row_count: u32::try_from(rows.len()).ok()?,
        column_count: u32::try_from(column_count).ok()?,
        cells,
        reading_order: 0,
    }, row_keys))
}

/// Converts a PDF user-space rectangle into the top-left-origin raster
/// coordinate system used by Tesseract.
fn pdf_rect_to_raster_pixels(
    bounds: LayoutRect,
    page_bounds: Option<[f64; 4]>,
    raster_dimensions: (u32, u32),
) -> Option<LayoutRect> {
    let page = page_bounds?;
    let (width, height) = raster_dimensions;
    if bounds.coordinate_space != CoordinateSpace::PdfPoints
        || width == 0 || height == 0
        || ![bounds.x, bounds.y, bounds.width, bounds.height].iter().all(|v| v.is_finite())
        || bounds.width < 0.0 || bounds.height < 0.0
        || !page.iter().all(|v| v.is_finite())
        || page[2] <= page[0] || page[3] <= page[1]
    {
        return None;
    }
    let scale_x = f64::from(width) / (page[2] - page[0]);
    let scale_y = f64::from(height) / (page[3] - page[1]);
    let mapped = LayoutRect {
        x: (bounds.x - page[0]) * scale_x,
        y: (page[3] - (bounds.y + bounds.height)) * scale_y,
        width: bounds.width * scale_x,
        height: bounds.height * scale_y,
        coordinate_space: CoordinateSpace::RasterPixels,
    };
    [mapped.x, mapped.y, mapped.width, mapped.height]
        .iter().all(|v| v.is_finite()).then_some(mapped)
}

/// Returns the proportion of OCR tokens represented in the native text.
/// Partial overlap is accepted only with matching page geometry, preventing
/// common words elsewhere on the page from suppressing unrelated OCR lines.
fn block_text_covers_ocr_line(native: &str, ocr: &str) -> bool {
    let native = duplicate_key(native);
    let ocr = duplicate_key(ocr);
    if native.is_empty() || ocr.is_empty() {
        return false;
    }
    if native == ocr {
        return true;
    }
    let native_tokens = native.split_whitespace().collect::<HashSet<_>>();
    let ocr_tokens = ocr.split_whitespace().collect::<Vec<_>>();
    if ocr_tokens.is_empty() {
        return false;
    }
    let matched = ocr_tokens.iter().filter(|token| native_tokens.contains(*token)).count();
    matched as f64 / ocr_tokens.len() as f64 >= 0.80
}

fn intersection_over_area(first: LayoutRect, second: LayoutRect) -> f64 {
    if first.coordinate_space != second.coordinate_space {
        return 0.0;
    }
    let left = first.x.max(second.x);
    let top = first.y.max(second.y);
    let right = first.right().min(second.right());
    let bottom = first.bottom().min(second.bottom());
    let intersection = (right - left).max(0.0) * (bottom - top).max(0.0);
    let area = second.width.max(0.0) * second.height.max(0.0);
    if area <= f64::EPSILON { 0.0 } else { intersection / area }
}

fn duplicate_key(text: &str) -> String {
    // Normalize case and whitespace only. Removing punctuation or symbols can
    // merge distinct source content (for example, "C++" and "C", or "A-B"
    // and "AB"). Duplicate suppression must be conservative because a false
    // match would silently discard OCR text from the editable output.
    text.split_whitespace()
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocumentMetadata {
    pub source_file_name: String,
    pub source_file_size_bytes: u64,
    pub pdf_version: String,
    pub page_count: usize,
    pub content_kind: crate::engine::pdf_reader::DocumentContentKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocumentLayoutModel {
    pub schema_version: u16,
    pub metadata: DocumentMetadata,
}

impl DocumentLayoutModel {
    pub fn from_inspection(summary: &PdfInspectionSummary) -> Self {
        Self {
            schema_version: DOCUMENT_MODEL_SCHEMA_VERSION,
            metadata: DocumentMetadata {
                source_file_name: summary.source_path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("document.pdf")
                    .to_string(),
                source_file_size_bytes: summary.file_size_bytes,
                pdf_version: summary.pdf_version.clone(),
                page_count: summary.page_count,
                content_kind: summary.document_kind,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::ocr::OcrWordBox;
    use crate::engine::pdf_reader::{PdfImageInfo};
    use std::path::PathBuf;

    fn pdf_page(text: Option<&str>, kind: PageContentKind) -> ExtractedPage {
        ExtractedPage {
            page_number: 1,
            content_kind: kind,
            extracted_text: text.map(str::to_string),
            positioned_text: None,
            geometry: PageGeometry {
                media_box: Some([0.0, 0.0, 595.0, 842.0]),
                crop_box: Some([0.0, 0.0, 595.0, 842.0]),
                rotation_degrees: Some(0),
            },
            images: vec![PdfImageInfo {
                width: 100,
                height: 80,
                color_space: Some("DeviceRGB".into()),
                bits_per_component: Some(8),
                filters: vec!["DCTDecode".into()],
                object_id: None,
                placement_pdf_points: None,
                placement_supported: false,
                reading_order: 0,
                encoded_jpeg: None,
            }],
            warnings: Vec::new(),
        }
    }

    fn ocr_result(words: Vec<OcrWordBox>) -> OcrPageResult {
        OcrPageResult {
            text: words.iter().map(|word| word.text.as_str()).collect::<Vec<_>>().join(" "),
            words,
            languages: vec!["eng".into()],
            detected_scripts: vec!["Latin".into()],
            engine_version: "Tesseract 5".into(),
            warnings: Vec::new(),
        }
    }

    fn word(text: &str, line: u32, word_num: u32, left: i32, top: i32) -> OcrWordBox {
        OcrWordBox {
            style: None,
            page_number: 1,
            block_number: 1,
            paragraph_number: 1,
            line_number: line,
            word_number: word_num,
            left,
            top,
            width: 20,
            height: 10,
            confidence: 95.0,
            text: text.to_string(),
        }
    }

    #[test]
    fn creates_pdf_text_blocks_in_original_line_order() {
        let page = PageLayoutModel::from_extracted_page(pdf_page(
            Some("First line\nSecond line\n\nThird line"),
            PageContentKind::DigitalText,
        ));

        assert_eq!(page.text_blocks.len(), 3);
        assert_eq!(page.text_blocks[0].origin, TextOrigin::PdfTextLayer);
        assert_eq!(
            page.all_plain_text(),
            "First line\nSecond line\nThird line"
        );
    }

    #[test]
    fn keeps_image_inventory_and_geometry_without_inventing_image_positions() {
        let page = PageLayoutModel::from_extracted_page(pdf_page(
            Some("Caption"),
            PageContentKind::MixedContent,
        ));

        assert_eq!(page.images.len(), 1);
        assert_eq!(page.images[0].width_pixels, Some(100));
        assert_eq!(page.images[0].height_pixels, Some(80));
        assert!(page.images[0].bounds.is_none());
        assert_eq!(page.geometry.media_box, Some([0.0, 0.0, 595.0, 842.0]));
    }

    #[test]
    fn appends_ocr_text_with_pdf_point_bounds_and_language() {
        let mut page = PageLayoutModel::from_extracted_page(pdf_page(
            Some("Existing selectable text"),
            PageContentKind::MixedContent,
        ));
        let result = ocr_result(vec![
            word("Scanned", 1, 1, 10, 20),
            word("sentence.", 1, 2, 35, 20),
        ]);

        let merged = page.append_ocr_result(&result, 1200, 1600);
        assert_eq!(merged.ocr_lines_added, 1);
        assert_eq!(merged.duplicate_lines_suppressed, 0);

        let ocr_block = page.text_blocks.iter()
            .find(|block| block.origin == TextOrigin::Ocr)
            .unwrap();
        assert_eq!(ocr_block.plain_text(), "Scanned sentence.");
        let bounds = ocr_block.bounds.unwrap();
        assert_eq!(bounds.coordinate_space, CoordinateSpace::PdfPoints);
        assert!((bounds.x - 10.0 * 595.0 / 1200.0).abs() < 1e-9);
        assert!((bounds.width - 45.0 * 595.0 / 1200.0).abs() < 1e-9);
        assert!((bounds.y - (842.0 - 30.0 * 842.0 / 1600.0)).abs() < 1e-9);
        assert_eq!(ocr_block.spans[0].style.language.as_deref(), Some("eng"));
    }

    #[test]
    fn rotated_page_keeps_ocr_bounds_in_raster_space() {
        let mut source = pdf_page(None, PageContentKind::ImageBasedCandidate);
        source.geometry.rotation_degrees = Some(90);
        let mut page = PageLayoutModel::from_extracted_page(source);
        page.append_ocr_result(&ocr_result(vec![word("Rotated", 1, 1, 10, 20)]), 1200, 1600);

        let bounds = page.text_blocks[0].bounds.unwrap();
        assert_eq!(bounds.coordinate_space, CoordinateSpace::RasterPixels);
        assert_eq!(bounds.x, 10.0);
        assert_eq!(bounds.y, 20.0);
    }

    #[test]
    fn groups_neighbouring_ocr_lines_into_paragraphs_but_keeps_large_gaps() {
        let mut page = PageLayoutModel::from_extracted_page(pdf_page(
            None,
            PageContentKind::ImageBasedCandidate,
        ));
        let result = ocr_result(vec![
            word("First", 1, 1, 40, 20), word("line", 1, 2, 70, 20),
            word("continues", 2, 1, 40, 35), word("here", 2, 2, 95, 35),
            word("New", 3, 1, 40, 100), word("paragraph", 3, 2, 70, 100),
        ]);
        page.append_ocr_result(&result, 1200, 1600);
        assert_eq!(page.text_blocks.len(), 2);
        assert_eq!(page.text_blocks[0].plain_text(), "First line continues here");
        assert_eq!(page.text_blocks[0].kind, TextBlockKind::Paragraph);
        assert_eq!(page.text_blocks[1].plain_text(), "New paragraph");
    }

    #[test]
    fn detects_regular_multicolumn_ocr_rows_as_an_editable_table() {
        let words = vec![
            word("Name", 1, 1, 10, 10), word("Role", 1, 2, 180, 10),
            word("Alice", 2, 1, 10, 35), word("Designer", 2, 2, 180, 35),
            word("Bob", 3, 1, 10, 60), word("Engineer", 3, 2, 180, 60),
        ];
        let (table, row_keys) = infer_ocr_table(
            &words, &["eng".into()], Some(0), Some([0.0, 0.0, 595.0, 842.0]),
            (1200, 1600), 7,
        ).unwrap();
        assert_eq!(table.row_count, 3);
        assert_eq!(table.column_count, 2);
        assert_eq!(table.cells.len(), 6);
        assert_eq!(table.cells[0].text[0].text, "Name");
        assert_eq!(table.cells[1].text[0].text, "Role");
        assert_eq!(row_keys.len(), 3);
    }

    #[test]
    fn appends_inferred_ocr_table_without_duplicating_its_source_lines() {
        let mut page = PageLayoutModel::from_extracted_page(pdf_page(
            None,
            PageContentKind::ImageBasedCandidate,
        ));
        page.text_blocks.push(TextBlock {
            block_id: 99,
            kind: TextBlockKind::Paragraph,
            origin: TextOrigin::PdfTextLayer,
            spans: vec![TextSpan { text: "Text below the table".into(), style: TextStyle::default() }],
            bounds: Some(LayoutRect {
                x: 72.0, y: 400.0, width: 150.0, height: 12.0,
                coordinate_space: CoordinateSpace::PdfPoints,
            }),
            reading_order: 0,
            column_index: None,
            confidence: None,
        });
        let result = ocr_result(vec![
            word("Name", 1, 1, 10, 10), word("Role", 1, 2, 180, 10),
            word("Alice", 2, 1, 10, 35), word("Designer", 2, 2, 180, 35),
            word("Bob", 3, 1, 10, 60), word("Engineer", 3, 2, 180, 60),
        ]);
        page.append_ocr_result(&result, 1200, 1600);
        assert_eq!(page.tables.len(), 1);
        assert_eq!(page.tables[0].row_count, 3);
        assert_eq!(page.tables[0].column_count, 2);
        assert!(page.tables[0].reading_order <= page.text_blocks[0].reading_order);
        assert!(page.text_blocks.iter().all(|block| block.origin != TextOrigin::Ocr));
    }

    #[test]
    fn does_not_infer_a_table_from_inconsistent_column_alignment() {
        let words = vec![
            word("Name", 1, 1, 10, 10), word("Role", 1, 2, 180, 10),
            word("Alice", 2, 1, 10, 35), word("Designer", 2, 2, 180, 35),
            word("Bob", 3, 1, 10, 60), word("Engineer", 3, 2, 350, 60),
        ];
        assert!(infer_ocr_table(
            &words, &["eng".into()], Some(0), Some([0.0, 0.0, 595.0, 842.0]),
            (1200, 1600), 7,
        ).is_none());
    }

    #[test]
    fn identifies_reliable_ocr_language_only_from_selected_models() {
        let languages = vec!["eng".to_string(), "fra".to_string()];
        let english = "This is a sufficiently long English sentence with common words.";
        let french = "Ceci est une phrase française suffisamment longue pour identifier la langue.";
        assert_eq!(detect_ocr_language(english, &languages).as_deref(), Some("eng"));
        assert_eq!(detect_ocr_language(french, &languages).as_deref(), Some("fra"));
        assert_eq!(detect_ocr_language("Hello there", &languages), None);
        assert_eq!(
            detect_ocr_language(english, &["deu".to_string()]),
            None,
            "a detector result outside the user's selected OCR models must not be assigned"
        );
    }

    #[test]
    fn applies_reliable_detected_language_to_ocr_block_and_page_metadata() {
        let mut page = PageLayoutModel::from_extracted_page(pdf_page(
            None,
            PageContentKind::ImageBasedCandidate,
        ));
        let sentence = "Ceci est une longue phrase française avec plusieurs mots courants et une grammaire française très reconnaissable.";
        let words = sentence.split_whitespace().enumerate()
            .map(|(index, token)| word(token, 1, index as u32 + 1, index as i32 * 30, 20))
            .collect::<Vec<_>>();
        let mut result = ocr_result(words);
        result.languages = vec!["eng".into(), "fra".into()];
        page.append_ocr_result(&result, 1200, 1600);

        let block = page.text_blocks.iter()
            .find(|block| block.origin == TextOrigin::Ocr)
            .unwrap();
        assert_eq!(block.spans[0].style.language.as_deref(), Some("fra"));
        assert_eq!(page.detected_languages, vec!["fra".to_string()]);
    }

    #[test]
    fn retains_detected_scripts_at_page_level() {
        let mut page = PageLayoutModel::from_extracted_page(pdf_page(
            None,
            PageContentKind::ImageBasedCandidate,
        ));
        let mut result = ocr_result(vec![word("Vanakkam", 1, 1, 10, 20)]);
        result.detected_scripts = vec!["Latin".into(), "Tamil".into()];
        page.append_ocr_result(&result, 1200, 1600);
        assert_eq!(page.detected_scripts, vec!["Latin".to_string(), "Tamil".to_string()]);
    }

    #[test]
    fn does_not_assign_one_language_to_multilingual_ocr_output() {
        let mut page = PageLayoutModel::from_extracted_page(pdf_page(
            None,
            PageContentKind::ImageBasedCandidate,
        ));
        let mut result = ocr_result(vec![word("Bonjour", 1, 1, 10, 20)]);
        result.languages = vec!["eng".into(), "fra".into()];
        page.append_ocr_result(&result, 1200, 1600);
        let block = page.text_blocks.iter().find(|block| block.origin == TextOrigin::Ocr).unwrap();
        assert_eq!(block.spans[0].style.language, None);
    }

    #[test]
    fn suppresses_exact_ocr_duplicate_when_native_geometry_is_unavailable() {
        let mut page = PageLayoutModel::from_extracted_page(pdf_page(
            Some("Repeated heading"),
            PageContentKind::MixedContent,
        ));
        let merged = page.append_ocr_result(
            &ocr_result(vec![word("Repeated", 1, 1, 10, 20), word("heading", 1, 2, 35, 20)]),
            1200, 1600,
        );
        assert_eq!(merged.ocr_lines_added, 0);
        assert_eq!(merged.duplicate_lines_suppressed, 1);
        assert_eq!(page.text_blocks.len(), 1);
    }

    #[test]
    fn suppresses_partially_duplicated_ocr_when_native_text_overlaps_spatially() {
        let mut page = PageLayoutModel::from_extracted_page(pdf_page(None, PageContentKind::MixedContent));
        page.text_blocks.push(TextBlock {
            block_id: 99,
            kind: TextBlockKind::Unknown,
            origin: TextOrigin::PdfTextLayer,
            spans: vec![TextSpan { text: "Scanned sentence. Extra".into(), style: TextStyle::default() }],
            bounds: Some(LayoutRect {
                x: 4.95, y: 826.21, width: 23.0, height: 5.5,
                coordinate_space: CoordinateSpace::PdfPoints,
            }),
            reading_order: 0,
            column_index: None,
            confidence: None,
        });
        let merged = page.append_ocr_result(
            &ocr_result(vec![word("Scanned", 1, 1, 10, 20), word("sentence.", 1, 2, 35, 20)]),
            1200, 1600,
        );
        assert_eq!(merged.ocr_lines_added, 0);
        assert_eq!(merged.duplicate_lines_suppressed, 1);
    }

    #[test]
    fn retains_exact_matching_text_when_native_and_ocr_geometry_do_not_overlap() {
        let mut page = PageLayoutModel::from_extracted_page(pdf_page(
            None,
            PageContentKind::MixedContent,
        ));
        page.text_blocks.push(TextBlock {
            block_id: 99,
            kind: TextBlockKind::Unknown,
            origin: TextOrigin::PdfTextLayer,
            spans: vec![TextSpan { text: "Repeated heading".into(), style: TextStyle::default() }],
            bounds: Some(LayoutRect {
                x: 300.0, y: 400.0, width: 100.0, height: 20.0,
                coordinate_space: CoordinateSpace::PdfPoints,
            }),
            reading_order: 0,
            column_index: None,
            confidence: None,
        });
        let merged = page.append_ocr_result(
            &ocr_result(vec![word("Repeated", 1, 1, 10, 20), word("heading", 1, 2, 35, 20)]),
            1200, 1600,
        );
        assert_eq!(merged.ocr_lines_added, 1);
        assert_eq!(merged.duplicate_lines_suppressed, 0);
    }

    #[test]
    fn does_not_suppress_partial_text_match_without_spatial_overlap() {
        let mut page = PageLayoutModel::from_extracted_page(pdf_page(None, PageContentKind::MixedContent));
        page.text_blocks.push(TextBlock {
            block_id: 99,
            kind: TextBlockKind::Unknown,
            origin: TextOrigin::PdfTextLayer,
            spans: vec![TextSpan { text: "Scanned sentence. Extra".into(), style: TextStyle::default() }],
            bounds: Some(LayoutRect {
                x: 300.0, y: 400.0, width: 100.0, height: 20.0,
                coordinate_space: CoordinateSpace::PdfPoints,
            }),
            reading_order: 0,
            column_index: None,
            confidence: None,
        });
        let merged = page.append_ocr_result(
            &ocr_result(vec![word("Scanned", 1, 1, 10, 20), word("sentence.", 1, 2, 35, 20)]),
            1200, 1600,
        );
        assert_eq!(merged.ocr_lines_added, 1);
        assert_eq!(merged.duplicate_lines_suppressed, 0);
    }

    #[test]
    fn spatial_reading_order_reads_down_first_column_then_second_column() {
        let mut page = PageLayoutModel::from_extracted_page(pdf_page(
            None,
            PageContentKind::ImageBasedCandidate,
        ));
        // Deliberately supply OCR lines in row-major order. A two-column page
        // should be reconstructed column-major for normal reading flow.
        let result = ocr_result(vec![
            word("Left", 1, 1, 40, 20),
            word("TopRight", 2, 1, 420, 20),
            word("BottomLeft", 3, 1, 40, 60),
            word("BottomRight", 4, 1, 420, 60),
        ]);
        page.append_ocr_result(&result, 1200, 1600);

        assert_eq!(
            page.all_plain_text(),
            "Left\nBottomLeft\nTopRight\nBottomRight"
        );
        assert_eq!(page.columns.len(), 2);
        assert_eq!(page.text_blocks[0].column_index, Some(0));
        assert_eq!(page.text_blocks[2].column_index, Some(1));
    }

    #[test]
    fn rotated_ocr_page_keeps_column_regions_in_raster_space() {
        let mut source = pdf_page(None, PageContentKind::ImageBasedCandidate);
        source.geometry.rotation_degrees = Some(90);
        let mut page = PageLayoutModel::from_extracted_page(source);
        page.append_ocr_result(
            &ocr_result(vec![
                word("LeftTop", 1, 1, 40, 20),
                word("RightTop", 2, 1, 420, 20),
                word("LeftBottom", 3, 1, 40, 60),
                word("RightBottom", 4, 1, 420, 60),
            ]),
            1200, 1600,
        );
        assert_eq!(page.columns.len(), 2);
        assert!(page.columns.iter().all(|column| {
            column.bounds.coordinate_space == CoordinateSpace::RasterPixels
        }));
        assert!(page.text_blocks.iter().all(|block| {
            block.bounds.is_none_or(|bounds| bounds.coordinate_space == CoordinateSpace::RasterPixels)
        }));
    }

    #[test]
    fn interleaves_positioned_pdf_text_and_ocr_using_page_geometry() {
        let mut source = pdf_page(None, PageContentKind::MixedContent);
        source.positioned_text = Some(vec![
            crate::engine::positioned_text::PositionedTextLine {
                text: "Native heading".into(),
                x: 72.0,
                y: 760.0,
                font_size_points: 12.0,
                color_rgb: None,
                font_family: None,
                bold: false,
                italic: false,
                width_points: None,
                glyphs: Vec::new(),
            },
            crate::engine::positioned_text::PositionedTextLine {
                text: "Native footer".into(),
                x: 72.0,
                y: 100.0,
                font_size_points: 12.0,
                color_rgb: None,
                font_family: None,
                bold: false,
                italic: false,
                width_points: None,
                glyphs: Vec::new(),
            },
        ]);
        let mut page = PageLayoutModel::from_extracted_page(source);
        let result = ocr_result(vec![
            word("Scanned", 1, 1, 150, 300),
            word("caption", 1, 2, 220, 300),
        ]);
        page.append_ocr_result(&result, 1200, 1600);

        let order = page.all_plain_text();
        assert!(order.find("Native heading").unwrap() < order.find("Scanned caption").unwrap());
        assert!(order.find("Scanned caption").unwrap() < order.find("Native footer").unwrap());
        assert_eq!(page.text_blocks.len(), 3);
        assert_eq!(page.text_blocks[0].origin, TextOrigin::PdfTextLayer);
        assert_eq!(page.text_blocks[1].origin, TextOrigin::Ocr);
        assert_eq!(page.text_blocks[2].origin, TextOrigin::PdfTextLayer);
    }

    #[test]
    fn spatial_order_keeps_unpositioned_pdf_text_before_ocr_recovery() {
        let mut page = PageLayoutModel::from_extracted_page(pdf_page(
            Some("Selectable text"),
            PageContentKind::MixedContent,
        ));
        let result = ocr_result(vec![
            word("Right", 1, 1, 420, 20),
            word("Left", 2, 1, 40, 20),
        ]);
        page.append_ocr_result(&result, 1200, 1600);
        assert_eq!(
            page.all_plain_text(),
            "Selectable text\nLeft\nRight"
        );
        assert_eq!(page.text_blocks[0].column_index, None);
    }

    #[test]
    fn suppresses_ocr_lines_already_present_in_pdf_text_layer() {
        let mut page = PageLayoutModel::from_extracted_page(pdf_page(
            Some("Invoice Number 12345"),
            PageContentKind::MixedContent,
        ));
        let result = ocr_result(vec![
            word("invoice", 1, 1, 10, 10),
            word("number", 1, 2, 80, 10),
            word("12345", 1, 3, 150, 10),
            word("new", 2, 1, 10, 40),
            word("line", 2, 2, 50, 40),
        ]);

        let merged = page.append_ocr_result(&result, 1200, 1600);
        assert_eq!(merged.duplicate_lines_suppressed, 1);
        assert_eq!(merged.ocr_lines_added, 1);
        assert!(page.all_plain_text().contains("Invoice Number 12345"));
        assert!(page.all_plain_text().contains("new line"));
    }

    #[test]
    fn preserves_a_visible_placeholder_when_ocr_fails() {
        let mut page = PageLayoutModel::from_extracted_page(pdf_page(
            None,
            PageContentKind::ImageBasedCandidate,
        ));
        page.add_ocr_failure_placeholder("Tesseract could not read the image.");

        assert!(page.all_plain_text().contains("OCR WARNING"));
        assert_eq!(page.text_blocks[0].origin, TextOrigin::UserPlaceholder);
        assert!(page.warnings[0].contains("page 1"));
    }

    #[test]
    fn duplicate_matching_normalizes_case_and_whitespace() {
        assert_eq!(
            duplicate_key("  Invoice   Number 12345 "),
            duplicate_key("invoice number 12345")
        );
    }

    #[test]
    fn duplicate_matching_preserves_meaningful_punctuation_and_symbols() {
        assert_ne!(duplicate_key("C++"), duplicate_key("C"));
        assert_ne!(duplicate_key("A-B"), duplicate_key("AB"));
        assert_ne!(duplicate_key("Invoice #123"), duplicate_key("Invoice 123"));
        assert_ne!(duplicate_key("—"), duplicate_key("•"));
    }

    #[test]
    fn ocr_words_are_sorted_by_word_number_before_line_assembly() {
        let mut page = PageLayoutModel::from_extracted_page(pdf_page(
            None,
            PageContentKind::ImageBasedCandidate,
        ));
        let result = ocr_result(vec![
            word("world", 1, 2, 45, 20),
            word("Hello", 1, 1, 10, 20),
        ]);

        let merged = page.append_ocr_result(&result, 1200, 1600);
        assert_eq!(merged.ocr_lines_added, 1);
        assert_eq!(page.text_blocks[0].plain_text(), "Hello world");
    }

    #[test]
    fn maps_ocr_raster_rectangles_back_to_pdf_points() {
        let raster = LayoutRect {
            x: 100.0,
            y: 200.0,
            width: 200.0,
            height: 100.0,
            coordinate_space: CoordinateSpace::RasterPixels,
        };
        let mapped = raster_rect_to_pdf_points(raster, [10.0, 20.0, 610.0, 820.0], (1200, 1600))
            .unwrap();

        assert_eq!(mapped.coordinate_space, CoordinateSpace::PdfPoints);
        assert!((mapped.x - 60.0).abs() < 1e-9);
        assert!((mapped.y - 670.0).abs() < 1e-9);
        assert!((mapped.width - 100.0).abs() < 1e-9);
        assert!((mapped.height - 50.0).abs() < 1e-9);
    }

    #[test]
    fn rejects_invalid_ocr_raster_or_page_geometry() {
        let raster = LayoutRect {
            x: 0.0,
            y: 0.0,
            width: 10.0,
            height: 10.0,
            coordinate_space: CoordinateSpace::RasterPixels,
        };
        assert!(raster_rect_to_pdf_points(raster, [0.0, 0.0, 0.0, 842.0], (1200, 1600)).is_none());
        assert!(raster_rect_to_pdf_points(raster, [0.0, 0.0, 595.0, 842.0], (0, 1600)).is_none());
    }

    #[test]
    fn rejects_union_of_bounds_from_different_coordinate_spaces() {
        let pdf = LayoutRect {
            x: 0.0,
            y: 0.0,
            width: 10.0,
            height: 10.0,
            coordinate_space: CoordinateSpace::PdfPoints,
        };
        let raster = LayoutRect {
            coordinate_space: CoordinateSpace::RasterPixels,
            ..pdf
        };
        assert!(pdf.union(raster).is_none());
    }

    #[test]
    fn document_metadata_is_built_from_pdf_inspection() {
        let summary = PdfInspectionSummary {
            source_path: PathBuf::from("sample.pdf"),
            file_size_bytes: 1024,
            pdf_version: "1.7".into(),
            page_count: 4,
            document_kind: crate::engine::pdf_reader::DocumentContentKind::Mixed,
            pages: Vec::new(),
            warnings: Vec::new(),
        };

        let model = DocumentLayoutModel::from_inspection(&summary);
        assert_eq!(model.schema_version, DOCUMENT_MODEL_SCHEMA_VERSION);
        assert_eq!(model.metadata.source_file_name, "sample.pdf");
        assert_eq!(model.metadata.page_count, 4);
    }
    #[test]
    fn uses_pdf_line_anchors_and_font_size_when_available() {
        let mut source = pdf_page(None, PageContentKind::DigitalText);
        source.positioned_text = Some(vec![
            crate::engine::positioned_text::PositionedTextLine {
                text: "Positioned source".to_string(),
                x: 72.0,
                y: 720.0,
                font_size_points: 12.0,
                color_rgb: None,
                font_family: Some("Arial".to_string()),
                bold: true,
                italic: true,
                width_points: Some(96.0),
                glyphs: vec![
                    crate::engine::positioned_text::PositionedTextGlyph {
                        text: "P".into(), x: 72.0, y: 720.0, advance_x: 6.0,
                    },
                    crate::engine::positioned_text::PositionedTextGlyph {
                        text: "o".into(), x: 78.0, y: 720.0, advance_x: 6.5,
                    },
                ],
            },
        ]);

        let page = PageLayoutModel::from_extracted_page(source);
        assert_eq!(page.text_blocks.len(), 1);
        let block = &page.text_blocks[0];
        assert_eq!(block.plain_text(), "Positioned source");
        assert_eq!(block.bounds.unwrap().coordinate_space, CoordinateSpace::PdfPoints);
        assert_eq!(block.bounds.unwrap().x, 72.0);
        assert_eq!(block.bounds.unwrap().y, 708.0);
        assert_eq!(block.bounds.unwrap().width, 96.0);
        assert_eq!(block.spans[0].style.font_size_points, Some(12.0));
        assert_eq!(block.spans[0].style.font_family.as_deref(), Some("Arial"));
        assert!(block.spans[0].style.bold);
        assert!(block.spans[0].style.italic);
        assert_eq!(page.glyph_positions.len(), 2);
        assert_eq!(page.glyph_positions[0].source_line_index, 0);
        assert_eq!(page.glyph_positions[0].text, "P");
        assert_eq!(page.glyph_positions[0].x, 72.0);
        assert_eq!(page.glyph_positions[1].x, 78.0);
        assert_eq!(page.glyph_positions[1].advance_x, 6.5);
    }

}

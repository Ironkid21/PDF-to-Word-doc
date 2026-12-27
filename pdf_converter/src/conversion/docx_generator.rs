//! Streaming OOXML DOCX generators.
//!
//! Word's DOCX format is an OPC ZIP package. This module writes the small
//! package parts directly and streams word/document.xml through ZipWriter.
//! It loads one PageLayoutModel at a time from PageLayoutStore and does not
//! build a document-wide DOCX object tree in memory.
//!
//! DOCX is the currently supported final Word format. Native binary Word 97–2003
//! .doc output is a separate, not-yet-implemented format requirement.

use crate::engine::{
    document_model::{GlyphPosition, PageLayoutModel, TableElement, TextBlock, TextBlockKind, TextSpan, TextStyle},
    layout_pipeline::PageLayoutStore,
};
use anyhow::{anyhow, Context, Result};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
};
use tempfile::{NamedTempFile, TempDir};
use zip::{
    write::SimpleFileOptions,
    CompressionMethod, ZipArchive, ZipWriter,
};

const CONTENT_TYPES_XML: &[u8] = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Default Extension="jpg" ContentType="image/jpeg"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>"#;

const ROOT_RELS_XML: &[u8] = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#;

const DOCUMENT_XML_START: &[u8] = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture">
<w:body>"#;

const DOCUMENT_XML_END: &[u8] = br#"</w:body></w:document>"#;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DocxGenerationReport {
    pub page_count: usize,
    pub paragraph_count: usize,
    pub table_count: usize,
    pub sentence_row_count: usize,
    pub image_assets_embedded: usize,
    pub image_assets_not_embedded: usize,
    pub image_assets_positioned: usize,
    pub image_assets_inline_fallback: usize,
    pub merged_table_cells_not_reconstructed: usize,
    pub invalid_xml_characters_replaced: usize,
    pub warning_count: usize,
    pub page_warnings: Vec<String>,
}

impl DocxGenerationReport {
    pub fn has_unreconstructed_elements(&self) -> bool {
        self.image_assets_not_embedded > 0
            || self.merged_table_cells_not_reconstructed > 0
            || self.warning_count > 0
            || self.invalid_xml_characters_replaced > 0
    }
}

/// Creates a single-column sentence-by-sentence Word table.
///
/// The page model and the spans for one page are the largest in-memory
/// document-specific objects held by this function. After writing that page's
/// sentence rows to the output ZIP stream, the page model and page spans are
/// released before the next page is loaded.
pub fn generate_bilingual_table_docx(
    store: &PageLayoutStore,
    output_path: &Path,
) -> Result<DocxGenerationReport> {
    generate_bilingual_table_docx_with_progress(store, output_path, |_, _| {})
}

pub fn generate_bilingual_table_docx_with_progress<F>(
    store: &PageLayoutStore,
    output_path: &Path,
    mut on_progress: F,
) -> Result<DocxGenerationReport>
where
    F: FnMut(usize, usize),
{
    ensure_docx_path(output_path)?;

    let mut report = DocxGenerationReport {
        page_count: store.document().metadata.page_count,
        ..DocxGenerationReport::default()
    };

    let total_pages = report.page_count;
    write_streaming_package(output_path, |writer| {
        writer.write_all(DOCUMENT_XML_START)?;

        write_table_start(writer)?;
        let mut any_sentence = false;
        let mut completed_pages = 0usize;

        store.for_each_page(|page| {
            report.image_assets_not_embedded += page.images.len();
            report.warning_count += page.warnings.len();

            collect_page_warnings(&mut report, &page);
            for segment in page_segments_for_sentence_table(&page) {
                super::sentence_splitter::for_each_styled_sentence(&segment, |sentence| {
                    write_table_row(writer, &sentence, &mut report)?;
                    report.sentence_row_count += 1;
                    report.paragraph_count += 1;
                    any_sentence = true;
                    Ok::<(), anyhow::Error>(())
                })?;
            }
            completed_pages += 1;
            on_progress(completed_pages, total_pages);
            Ok(())
        })?;

        if !any_sentence {
            write_table_row(
                writer,
                &[TextSpan {
                    text: "[No extractable text was found in this PDF.]".to_string(),
                    style: TextStyle::default(),
                }],
                &mut report,
            )?;
            report.paragraph_count = 1;
        }

        write_table_end(writer)?;
        write_default_section_properties(writer)?;
        writer.write_all(DOCUMENT_XML_END)?;
        report.table_count = 1;
        Ok(())
    })?;

    validate_docx_package(output_path)?;
    Ok(report)
}

/// Creates an editable page-based Word document.
///
/// One page model is loaded and written at a time. Each source page becomes a
/// Word section with source page dimensions and orientation where available.
/// Text blocks and populated table models are written as editable Word
/// paragraphs and tables. Elements that the current PDF extraction stage has
/// not recovered (such as image bytes or precise positions) are not invented.
pub fn generate_word_conversion_docx(
    store: &PageLayoutStore,
    output_path: &Path,
) -> Result<DocxGenerationReport> {
    generate_word_conversion_docx_with_progress(store, output_path, |_, _| {})
}

pub fn generate_word_conversion_docx_with_progress<F>(
    store: &PageLayoutStore,
    output_path: &Path,
    mut on_progress: F,
) -> Result<DocxGenerationReport>
where
    F: FnMut(usize, usize),
{
    ensure_docx_path(output_path)?;

    let mut report = DocxGenerationReport {
        page_count: store.document().metadata.page_count,
        ..DocxGenerationReport::default()
    };

    write_streaming_package(output_path, |writer| {
        writer.write_all(DOCUMENT_XML_START)?;
        let page_numbers = store.page_numbers();
        // Keep unique image payloads on disk while the document XML is written.
        // A dense PDF can contain hundreds of large images; retaining every JPEG
        // Vec until the ZIP is finished would defeat page-at-a-time processing.
        let image_workspace = TempDir::new().context("Could not create temporary image spool")?;
        let mut embedded_images: Vec<(String, PathBuf)> = Vec::new();
        let mut image_relationships: BTreeMap<(u32, u16), String> = BTreeMap::new();
        let mut next_drawing_id = 1u64;

        for (page_index, page_number) in page_numbers.iter().enumerate() {
            let page = store.load_page(*page_number)?;
            if let Some(scan) = page.scan.as_ref() {
                let relationship_id = format!("rIdImage{}", embedded_images.len() + 1);
                let image_path = image_workspace.path().join(format!("image{}.jpg", embedded_images.len() + 1));
                fs::write(&image_path, &scan.jpeg)?;
                embedded_images.push((relationship_id.clone(), image_path));
                report.image_assets_embedded += 1;
                report.image_assets_positioned += 1;
                // Word limits a page side to 22 inches; scale larger scans to fit.
                let fit = (1584.0 / scan.width_points.max(scan.height_points)).min(1.0);
                let (page_width, page_height) = (scan.width_points * fit, scan.height_points * fit);
                let mut picture = Vec::new();
                write_anchored_jpeg(&mut picture, &relationship_id, next_drawing_id, 0.0, 0.0, page_width, page_height)?;
                next_drawing_id += 1;
                let section = scan_section(page_width, page_height);
                let last_page = page_index + 1 == page_numbers.len();
                report.paragraph_count += write_scan_page(
                    writer, &String::from_utf8(picture)?, &scan.lines, fit, page_height,
                    if last_page { "" } else { &section },
                )?;
                if last_page {
                    writer.write_all(section.as_bytes())?;
                }
                report.warning_count += page.warnings.len();
                collect_page_warnings(&mut report, &page);
                on_progress(page_index + 1, page_numbers.len());
                continue;
            }
            let mut blocks = page.text_blocks.iter().collect::<Vec<_>>();
            blocks.sort_by_key(|block| block.reading_order);
            let mut tables = page.tables.iter().collect::<Vec<_>>();
            tables.sort_by_key(|table| table.reading_order);
            let mut next_table_index = 0usize;
            let page_left = page.geometry.crop_box.or(page.geometry.media_box)
                .map(|bounds| bounds[0]);
            let page_top = page.geometry.crop_box.or(page.geometry.media_box)
                .map(|bounds| bounds[3]);
            let mut previous_position: Option<(Option<u16>, f64)> = None;
            let mut glyphs_by_block: BTreeMap<u64, Vec<&GlyphPosition>> = BTreeMap::new();
            for glyph in &page.glyph_positions {
                if let Some(block_id) = page.glyph_line_block_ids.get(glyph.source_line_index as usize) {
                    if *block_id != 0 {
                        glyphs_by_block.entry(*block_id).or_default().push(glyph);
                    }
                }
            }
            for glyphs in glyphs_by_block.values_mut() {
                glyphs.sort_by_key(|glyph| (glyph.source_line_index, glyph.glyph_index));
            }

            for block in blocks {
                while next_table_index < tables.len()
                    && tables[next_table_index].reading_order <= block.reading_order
                {
                    write_model_table(writer, tables[next_table_index], &mut report)?;
                    report.table_count += 1;
                    next_table_index += 1;
                }

                let block_left = block.column_index
                    .and_then(|index| page.columns.get(usize::from(index)))
                    .map(|column| column.bounds.x)
                    .or(page_left);
                let starts_next_column = page.columns.len() >= 2
                    && previous_position.is_some_and(|(previous_column, _)| {
                        previous_column.is_some()
                            && block.column_index.is_some()
                            && previous_column != block.column_index
                    });
                if starts_next_column {
                    write_column_break(writer)?;
                }
                let positioned_glyphs = glyphs_by_block.get(&block.block_id);
                let wrote_glyph_lines = if let Some(glyphs) = positioned_glyphs {
                    write_glyph_positioned_lines(
                        writer, block, glyphs, page_left, page_top,
                        &mut previous_position, &mut report,
                    )?
                } else {
                    false
                };
                if !wrote_glyph_lines {
                    write_layout_paragraph(
                        writer, block, block_left, page_top,
                        &mut previous_position, &mut report,
                    )?;
                }
                report.paragraph_count += if wrote_glyph_lines {
                    positioned_glyphs.map(|glyphs| glyphs.iter().map(|glyph| glyph.source_line_index).collect::<std::collections::BTreeSet<_>>().len()).unwrap_or(1)
                } else {
                    1
                };
            }

            while next_table_index < tables.len() {
                write_model_table(writer, tables[next_table_index], &mut report)?;
                report.table_count += 1;
                next_table_index += 1;
            }

            for image in &page.images {
                let existing_relationship = image.pdf_object_id
                    .and_then(|object_id| image_relationships.get(&object_id).cloned());
                let relationship_id = if let Some(existing) = existing_relationship {
                    Some(existing)
                } else if let Some(bytes) = image.encoded_jpeg.as_ref() {
                    let relationship_id = format!("rIdImage{}", embedded_images.len() + 1);
                    let image_path = image_workspace.path().join(format!("image{}.jpg", embedded_images.len() + 1));
                    fs::write(&image_path, bytes).with_context(|| format!("Could not spool embedded PDF image to '{}'", image_path.display()))?;
                    embedded_images.push((relationship_id.clone(), image_path));
                    report.image_assets_embedded += 1;
                    if let Some(object_id) = image.pdf_object_id {
                        image_relationships.insert(object_id, relationship_id.clone());
                    }
                    Some(relationship_id)
                } else {
                    None
                };

                if let Some(relationship_id) = relationship_id {
                    let bounds = image.bounds.filter(|bounds| {
                        image.placement_supported
                            && bounds.coordinate_space == crate::engine::document_model::CoordinateSpace::PdfPoints
                            && bounds.x.is_finite() && bounds.y.is_finite()
                            && bounds.width.is_finite() && bounds.height.is_finite()
                            && bounds.width > 0.0 && bounds.height > 0.0
                    });
                    let drawing_id = next_drawing_id;
                    next_drawing_id = next_drawing_id.saturating_add(1);
                    if let (Some(bounds), Some(left), Some(top)) = (bounds, page_left, page_top) {
                        write_anchored_jpeg(
                            writer, &relationship_id, drawing_id,
                            bounds.x - left,
                            top - (bounds.y + bounds.height),
                            bounds.width, bounds.height,
                        )?;
                        report.image_assets_positioned += 1;
                    } else {
                        write_inline_jpeg(writer, &relationship_id, drawing_id, image.width_pixels.unwrap_or(1), image.height_pixels.unwrap_or(1))?;
                        report.image_assets_inline_fallback += 1;
                        if !image.placement_supported {
                            report.warning_count += 1;
                        }
                    }
                } else {
                    report.image_assets_not_embedded += 1;
                }
            }
            report.warning_count += page.warnings.len();
            collect_page_warnings(&mut report, &page);

            let is_last_page = page_index + 1 == page_numbers.len();
            if is_last_page {
                write_page_section_properties(writer, &page, false)?;
            } else {
                // An empty paragraph carrying sectPr closes this page's Word
                // section and starts the next page with the next source page's
                // dimensions/orientation. The XML section break is required
                // for documents with mixed page sizes or orientations.
                write_page_section_break(writer, &page)?;
            }

            if page.text_blocks.is_empty() && page.tables.is_empty() {
                write_paragraph(writer, &[], &mut report)?;
                report.paragraph_count += 1;
            }
            on_progress(page_index + 1, page_numbers.len());
        }

        if page_numbers.is_empty() {
            write_paragraph(writer, &[], &mut report)?;
            report.paragraph_count = 1;
            write_default_section_properties(writer)?;
        }

        writer.write_all(DOCUMENT_XML_END)?;
        if !embedded_images.is_empty() {
            writer.start_file("word/_rels/document.xml.rels", SimpleFileOptions::default().compression_method(CompressionMethod::Deflated))?;
            writer.write_all(br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#)?;
            for (index, (relationship_id, _image_path)) in embedded_images.iter().enumerate() {
                let filename = format!("image{}.jpg", index + 1);
                write!(writer, r#"<Relationship Id="{relationship_id}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/{filename}"/>"#)?;
            }
            writer.write_all(b"</Relationships>")?;
            for (index, (_relationship_id, image_path)) in embedded_images.iter().enumerate() {
                writer.start_file(format!("word/media/image{}.jpg", index + 1), SimpleFileOptions::default().compression_method(CompressionMethod::Stored))?;
                let mut image_file = File::open(image_path).with_context(|| format!("Could not reopen spooled PDF image '{}'", image_path.display()))?;
                io::copy(&mut image_file, writer).with_context(|| format!("Could not stream PDF image '{}' into the DOCX package", image_path.display()))?;
            }
        }
        Ok(())
    })?;

    validate_docx_package(output_path)?;
    Ok(report)
}


fn write_inline_jpeg<W: Write>(writer: &mut W, relationship_id: &str, image_id: u64, width_px: u32, height_px: u32) -> Result<()> {
    // Fallback for images whose PDF transform cannot be represented safely.
    let cx = u64::from(width_px.max(1)).saturating_mul(9525).min(5_486_400);
    let cy = u64::from(height_px.max(1)).saturating_mul(9525).min(7_315_200);
    write!(writer, r#"<w:p><w:r><w:drawing><wp:inline distT="0" distB="0" distL="0" distR="0"><wp:extent cx="{cx}" cy="{cy}"/><wp:docPr id="{image_id}" name="Embedded PDF image {image_id}"/><wp:cNvGraphicFramePr/><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic><pic:nvPicPr><pic:cNvPr id="{image_id}" name="Embedded PDF image {image_id}"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="{relationship_id}"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#)?;
    Ok(())
}

/// Writes a floating image at its page-relative PDF position. PDF points are
/// converted to EMUs (12,700 EMUs per point) without raster resampling. Images
/// are placed behind editable text because the current model does not retain
/// the original cross-type paint order.
fn write_anchored_jpeg<W: Write>(
    writer: &mut W,
    relationship_id: &str,
    image_id: u64,
    x_points: f64,
    top_points: f64,
    width_points: f64,
    height_points: f64,
) -> Result<()> {
    if [x_points, top_points, width_points, height_points].iter().any(|v| !v.is_finite())
        || width_points <= 0.0 || height_points <= 0.0
    {
        return Err(anyhow!("The PDF image placement rectangle is invalid."));
    }
    const EMU_PER_POINT: f64 = 12_700.0;
    let x = (x_points.max(0.0) * EMU_PER_POINT).round().clamp(0.0, 9_000_000_000.0) as u64;
    let y = (top_points.max(0.0) * EMU_PER_POINT).round().clamp(0.0, 9_000_000_000.0) as u64;
    let cx = (width_points * EMU_PER_POINT).round().clamp(1.0, 9_000_000_000.0) as u64;
    let cy = (height_points * EMU_PER_POINT).round().clamp(1.0, 9_000_000_000.0) as u64;
    write!(writer, r#"<w:p><w:r><w:drawing><wp:anchor distT="0" distB="0" distL="0" distR="0" simplePos="0" relativeHeight="{image_id}" behindDoc="1" locked="0" layoutInCell="1" allowOverlap="1"><wp:simplePos x="0" y="0"/><wp:positionH relativeFrom="page"><wp:posOffset>{x}</wp:posOffset></wp:positionH><wp:positionV relativeFrom="page"><wp:posOffset>{y}</wp:posOffset></wp:positionV><wp:extent cx="{cx}" cy="{cy}"/><wp:effectExtent l="0" t="0" r="0" b="0"/><wp:wrapNone/><wp:docPr id="{image_id}" name="PDF image {image_id}"/><wp:cNvGraphicFramePr/><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic><pic:nvPicPr><pic:cNvPr id="{image_id}" name="image{image_id}.jpg"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="{relationship_id}"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:anchor></w:drawing></w:r></w:p>"#)?;
    Ok(())
}

/// Text runs that sentences must not cross: each reconstructed paragraph and
/// table cell. Unreconstructed lines are still joined so that a wrapped
/// sentence stays in one row.
fn page_segments_for_sentence_table(page: &PageLayoutModel) -> Vec<Vec<TextSpan>> {
    let mut blocks = page.text_blocks.iter().collect::<Vec<_>>();
    blocks.sort_by_key(|block| block.reading_order);
    let mut tables = page.tables.iter().collect::<Vec<_>>();
    tables.sort_by_key(|table| table.reading_order);
    let mut tables = tables.into_iter().peekable();

    fn flush(current: &mut Vec<TextSpan>, segments: &mut Vec<Vec<TextSpan>>) {
        if !current.is_empty() {
            segments.push(std::mem::take(current));
        }
    }
    fn push_table(table: &TableElement, segments: &mut Vec<Vec<TextSpan>>) {
        let mut cells = table.cells.iter().collect::<Vec<_>>();
        cells.sort_by_key(|cell| (cell.row, cell.column));
        segments.extend(cells.into_iter().filter(|cell| !cell.text.is_empty()).map(|cell| cell.text.clone()));
    }

    let mut segments = Vec::new();
    let mut current: Vec<TextSpan> = Vec::new();
    for block in blocks {
        while let Some(table) = tables.next_if(|table| table.reading_order <= block.reading_order) {
            flush(&mut current, &mut segments);
            push_table(table, &mut segments);
        }
        if block.spans.is_empty() {
            continue;
        }
        let is_paragraph = block.kind == TextBlockKind::Paragraph;
        if is_paragraph {
            flush(&mut current, &mut segments);
        }
        if !current.is_empty() {
            current.push(TextSpan { text: " ".to_string(), style: TextStyle::default() });
        }
        current.extend(block.spans.iter().cloned());
        if is_paragraph {
            flush(&mut current, &mut segments);
        }
    }
    flush(&mut current, &mut segments);
    for table in tables {
        push_table(table, &mut segments);
    }
    segments
}

/// Keeps a bounded list of page warnings so the worker can show them.
fn collect_page_warnings(report: &mut DocxGenerationReport, page: &PageLayoutModel) {
    for warning in &page.warnings {
        if report.page_warnings.len() >= 20 {
            break;
        }
        report.page_warnings.push(format!("Page {}: {warning}", page.page_number));
    }
}

fn write_streaming_package<F>(output_path: &Path, write_document: F) -> Result<()>
where
    F: FnOnce(&mut ZipWriter<NamedTempFile>) -> Result<()>,
{
    ensure_docx_path(output_path)?;
    let parent = output_path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let temporary = NamedTempFile::new_in(parent)
        .with_context(|| format!("Could not create temporary DOCX in '{}'", parent.display()))?;
    let mut zip = ZipWriter::new(temporary);
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated);

    zip.start_file("[Content_Types].xml", options)?;
    zip.write_all(CONTENT_TYPES_XML)?;

    zip.start_file("_rels/.rels", options)?;
    zip.write_all(ROOT_RELS_XML)?;

    zip.start_file("word/document.xml", options)?;
    write_document(&mut zip)?;

    let temporary = zip.finish()
        .context("Could not finish the streaming DOCX package")?;
    // Validate the complete temporary package before publishing it. If ZIP
    // integrity or required OOXML parts fail, the destination remains absent.
    validate_docx_package(temporary.path())?;
    temporary
        .persist_noclobber(output_path)
        .map_err(|error| {
            anyhow!(
                "Could not move the validated temporary DOCX into '{}': {}",
                output_path.display(),
                error.error
            )
        })?;
    Ok(())
}

fn ensure_docx_path(path: &Path) -> Result<()> {
    if path.extension().and_then(|extension| extension.to_str())
        .is_none_or(|extension| !extension.eq_ignore_ascii_case("docx"))
    {
        return Err(anyhow!(
            "The intermediate Word generator requires a .docx output path. Legacy .doc export is a separate step."
        ));
    }

    if let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("Could not create output directory '{}'", parent.display()))?;
    }
    if path.exists() {
        return Err(anyhow!(
            "The DOCX output already exists; it will not be overwritten: {}",
            path.display()
        ));
    }
    Ok(())
}

/// Writes paragraphs using measured PDF-point anchors only. OCR pixel
/// coordinates and unpositioned fallback text keep the ordinary paragraph path.
fn write_layout_paragraph<W: Write>(
    writer: &mut W,
    block: &TextBlock,
    page_left: Option<f64>,
    page_top: Option<f64>,
    previous_position: &mut Option<(Option<u16>, f64)>,
    report: &mut DocxGenerationReport,
) -> Result<()> {
    let Some(bounds) = block.bounds.filter(|bounds| {
        bounds.coordinate_space == crate::engine::document_model::CoordinateSpace::PdfPoints
            && bounds.x.is_finite() && bounds.y.is_finite()
            && bounds.height.is_finite() && bounds.height >= 0.0
    }) else {
        *previous_position = None;
        return write_paragraph(writer, &block.spans, report);
    };
    let (Some(page_left), Some(page_top)) = (page_left, page_top) else {
        *previous_position = None;
        return write_paragraph(writer, &block.spans, report);
    };
    if !page_left.is_finite() || !page_top.is_finite() {
        *previous_position = None;
        return write_paragraph(writer, &block.spans, report);
    }

    let top = page_top - (bounds.y + bounds.height);
    let bottom = page_top - bounds.y;
    let indent = (bounds.x - page_left).max(0.0);
    // With no preceding paragraph in this column, preserve the first
    // paragraph's distance from the top of the PDF page. This also handles
    // the first paragraph after a column transition.
    let before = previous_position
        .filter(|(column, _)| *column == block.column_index)
        .map(|(_, previous_bottom)| (top - previous_bottom).max(0.0))
        .unwrap_or_else(|| top.max(0.0));
    *previous_position = Some((block.column_index, bottom));

    let indent = (indent * 20.0).round().clamp(0.0, 31680.0) as u32;
    let before = (before * 20.0).round().clamp(0.0, 31680.0) as u32;
    writer.write_all(b"<w:p>")?;
    if indent > 0 || before > 0 {
        writer.write_all(b"<w:pPr>")?;
        if indent > 0 {
            write!(writer, "<w:ind w:left=\"{indent}\"/>")?;
        }
        if before > 0 {
            write!(writer, "<w:spacing w:before=\"{before}\"/>")?;
        }
        writer.write_all(b"</w:pPr>")?;
    }
    for span in &block.spans {
        if !span.text.is_empty() {
            write_run(writer, span, report)?;
        }
    }
    writer.write_all(b"</w:p>")?;
    Ok(())
}

/// Writes one editable Word paragraph per original PDF source line, using
/// measured glyph start positions as explicit tab stops. Unsupported or
/// inconsistent glyph geometry returns false so the caller can use its
/// conservative paragraph fallback.
fn write_glyph_positioned_lines<W: Write>(
    writer: &mut W,
    block: &TextBlock,
    glyphs: &[&GlyphPosition],
    page_left: Option<f64>,
    page_top: Option<f64>,
    previous_position: &mut Option<(Option<u16>, f64)>,
    report: &mut DocxGenerationReport,
) -> Result<bool> {
    let (Some(page_left), Some(page_top)) = (page_left, page_top) else {
        return Ok(false);
    };
    if !page_left.is_finite() || !page_top.is_finite() || glyphs.is_empty() {
        return Ok(false);
    }

    let mut lines: BTreeMap<u32, Vec<&GlyphPosition>> = BTreeMap::new();
    for glyph in glyphs {
        if !glyph.x.is_finite() || !glyph.y.is_finite()
            || !glyph.advance_x.is_finite() || glyph.advance_x < 0.0
            || glyph.text.is_empty()
        {
            return Ok(false);
        }
        lines.entry(glyph.source_line_index).or_default().push(glyph);
    }

    let source_styles = block.spans.iter()
        .filter(|span| span.text != " ")
        .map(|span| span.style.clone())
        .collect::<Vec<_>>();
    if source_styles.len() != lines.len() {
        return Ok(false);
    }

    for line_glyphs in lines.values_mut() {
        line_glyphs.sort_by_key(|glyph| glyph.glyph_index);
        if line_glyphs.is_empty() {
            return Ok(false);
        }
        let baseline = line_glyphs[0].y;
        if line_glyphs.iter().any(|glyph| (glyph.y - baseline).abs() > 0.75)
            || line_glyphs.windows(2).any(|pair| pair[1].x + 0.01 < pair[0].x)
        {
            return Ok(false);
        }
    }

    let mut previous_bottom: Option<f64> = None;
    for (line_index, (_source_line, line_glyphs)) in lines.into_iter().enumerate() {
        let baseline = line_glyphs[0].y;
        let first_x = line_glyphs[0].x;
        let top = page_top - baseline;
        let before = previous_bottom
            .map(|bottom| (top - bottom).max(0.0))
            .unwrap_or_else(|| top.max(0.0));
        previous_bottom = Some(top + source_styles[line_index].font_size_points.unwrap_or(10.0) as f64);

        let indent = ((first_x - page_left).max(0.0) * 20.0).round().clamp(0.0, 31680.0) as u32;
        let before_twips = (before * 20.0).round().clamp(0.0, 31680.0) as u32;
        writer.write_all(b"<w:p><w:pPr>")?;
        let style = &source_styles[line_index];
        // Keep adjacent glyphs in one run so words stay searchable and
        // editable; tab only across a measurable horizontal gap.
        let gap_limit = f64::from(style.font_size_points.unwrap_or(10.0)) * 0.15;
        let mut segments: Vec<(f64, String)> = Vec::new();
        let mut previous_end = f64::NEG_INFINITY;
        for glyph in &line_glyphs {
            match segments.last_mut() {
                Some((_, text)) if glyph.x - previous_end <= gap_limit => text.push_str(&glyph.text),
                _ => segments.push((glyph.x, glyph.text.clone())),
            }
            previous_end = glyph.x + glyph.advance_x;
        }
        if segments.len() > 1 {
            writer.write_all(b"<w:tabs>")?;
            for (x, _) in segments.iter().skip(1) {
                let position = ((x - page_left).max(0.0) * 20.0)
                    .round().clamp(1.0, 31680.0) as u32;
                write!(writer, "<w:tab w:val=\"left\" w:pos=\"{position}\"/>")?;
            }
            writer.write_all(b"</w:tabs>")?;
        }
        if indent > 0 {
            write!(writer, "<w:ind w:left=\"{indent}\"/>")?;
        }
        if before_twips > 0 {
            write!(writer, "<w:spacing w:before=\"{before_twips}\"/>")?;
        }
        writer.write_all(b"</w:pPr>")?;

        for (segment_index, (_, text)) in segments.into_iter().enumerate() {
            if segment_index > 0 {
                writer.write_all(b"<w:r><w:tab/></w:r>")?;
            }
            write_run(writer, &TextSpan { text, style: style.clone() }, report)?;
        }
        writer.write_all(b"</w:p>")?;
    }
    *previous_position = Some((block.column_index, page_top - glyphs.iter().map(|glyph| glyph.y).fold(f64::NEG_INFINITY, f64::max)));
    Ok(true)
}

/// Starts the next detected PDF column without allowing Word to flow
/// trailing content from the previous column into it.
fn write_column_break<W: Write>(writer: &mut W) -> Result<()> {
    writer.write_all(br#"<w:p><w:r><w:br w:type="column"/></w:r></w:p>"#)?;
    Ok(())
}

fn write_paragraph<W: Write>(
    writer: &mut W,
    spans: &[TextSpan],
    report: &mut DocxGenerationReport,
) -> Result<()> {
    writer.write_all(b"<w:p>")?;
    for span in spans {
        if span.text.is_empty() {
            continue;
        }
        write_run(writer, span, report)?;
    }
    writer.write_all(b"</w:p>")?;
    Ok(())
}

fn write_run<W: Write>(
    writer: &mut W,
    span: &TextSpan,
    report: &mut DocxGenerationReport,
) -> Result<()> {
    let style = &span.style;
    writer.write_all(b"<w:r>")?;

    let has_properties = style.bold
        || style.italic
        || style.underline
        || style.strikethrough
        || style.superscript
        || style.subscript
        || style.font_size_points.is_some()
        || style.color.is_some()
        || style.font_family.is_some()
        || style.language.as_deref().and_then(word_locale_code).is_some();

    if has_properties {
        writer.write_all(b"<w:rPr>")?;

        if style.bold {
            writer.write_all(b"<w:b/>")?;
        }
        if style.italic {
            writer.write_all(b"<w:i/>")?;
        }
        if style.underline {
            writer.write_all(b"<w:u w:val=\"single\"/>")?;
        }
        if style.strikethrough {
            writer.write_all(b"<w:strike/>")?;
        }
        if let Some(size) = style.font_size_points {
            if size.is_finite() && size > 0.0 {
                let half_points = (size * 2.0).round().clamp(1.0, 3276.0) as u32;
                write!(writer, "<w:sz w:val=\"{half_points}\"/>")?;
                write!(writer, "<w:szCs w:val=\"{half_points}\"/>")?;
            }
        }
        if let Some(color) = style.color {
            write!(
                writer,
                "<w:color w:val=\"{:02X}{:02X}{:02X}\"/>",
                color.red,
                color.green,
                color.blue
            )?;
        }
        if let Some(font) = style.font_family.as_deref() {
            let (font, replaced) = xml_escape(font);
            report.invalid_xml_characters_replaced += replaced;
            write!(
                writer,
                "<w:rFonts w:ascii=\"{font}\" w:hAnsi=\"{font}\" w:eastAsia=\"{font}\" w:cs=\"{font}\"/>"
            )?;
        }
        if style.superscript {
            writer.write_all(b"<w:vertAlign w:val=\"superscript\"/>")?;
        } else if style.subscript {
            writer.write_all(b"<w:vertAlign w:val=\"subscript\"/>")?;
        }
        if let Some(language) = style.language.as_deref().and_then(word_locale_code) {
            let (language, replaced) = xml_escape(&language);
            report.invalid_xml_characters_replaced += replaced;
            write!(writer, "<w:lang w:val=\"{language}\"/>")?;
        }
        writer.write_all(b"</w:rPr>")?;
    }

    let (text, replaced) = xml_escape(&span.text);
    report.invalid_xml_characters_replaced += replaced;
    write!(writer, "<w:t xml:space=\"preserve\">{text}</w:t>")?;
    writer.write_all(b"</w:r>")?;
    Ok(())
}

/// Tesseract model labels (eng, fra, chi_sim) are not Word proofing locales.
/// Keep actual locale-like tags, normalizing underscore to the XML locale form.
fn word_locale_code(value: &str) -> Option<String> {
    let normalized = value.trim().replace('_', "-");
    let mut parts = normalized.split('-');
    let language = parts.next()?;
    let region = parts.next()?;

    if language.len() < 2
        || language.len() > 3
        || region.is_empty()
        || region.len() > 8
        || !language.chars().all(|character| character.is_ascii_alphabetic())
        || !region.chars().all(|character| character.is_ascii_alphanumeric())
        || parts.next().is_some()
    {
        return None;
    }

    Some(format!(
        "{}-{}",
        language.to_ascii_lowercase(),
        region.to_ascii_uppercase()
    ))
}

fn xml_escape(value: &str) -> (String, usize) {
    let mut escaped = String::with_capacity(value.len());
    let mut replaced = 0usize;

    for character in value.chars() {
        if !is_valid_xml10_character(character) {
            escaped.push('\u{FFFD}');
            replaced += 1;
            continue;
        }

        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            _ => escaped.push(character),
        }
    }

    (escaped, replaced)
}

fn is_valid_xml10_character(character: char) -> bool {
    matches!(
        character as u32,
        0x9 | 0xA | 0xD
            | 0x20..=0xD7FF
            | 0xE000..=0xFFFD
            | 0x10000..=0x10FFFF
    )
}

fn write_table_start<W: Write>(writer: &mut W) -> Result<()> {
    writer.write_all(
        br#"<w:tbl>
<w:tblPr>
<w:tblW w:w="0" w:type="auto"/>
<w:tblLayout w:type="autofit"/>
<w:tblBorders>
<w:top w:val="single" w:sz="4" w:space="0" w:color="auto"/>
<w:left w:val="single" w:sz="4" w:space="0" w:color="auto"/>
<w:bottom w:val="single" w:sz="4" w:space="0" w:color="auto"/>
<w:right w:val="single" w:sz="4" w:space="0" w:color="auto"/>
<w:insideH w:val="single" w:sz="4" w:space="0" w:color="auto"/>
<w:insideV w:val="single" w:sz="4" w:space="0" w:color="auto"/>
</w:tblBorders>
</w:tblPr>
<w:tblGrid><w:gridCol w:w="9000"/></w:tblGrid>"#,
    )?;
    Ok(())
}

fn write_table_row<W: Write>(
    writer: &mut W,
    spans: &[TextSpan],
    report: &mut DocxGenerationReport,
) -> Result<()> {
    writer.write_all(br#"<w:tr><w:tc><w:tcPr><w:tcW w:w="0" w:type="auto"/></w:tcPr>"#)?;
    write_paragraph(writer, spans, report)?;
    writer.write_all(b"</w:tc></w:tr>")?;
    Ok(())
}

fn write_table_end<W: Write>(writer: &mut W) -> Result<()> {
    // The .doc export drops a table that no paragraph follows.
    writer.write_all(b"</w:tbl><w:p/>")?;
    Ok(())
}

/// Rejects malformed table geometry before table XML is written.
fn validate_table_model(model: &TableElement) -> Result<()> {
    if model.row_count == 0 || model.column_count == 0 {
        return Err(anyhow!("A table element must contain at least one row and one column."));
    }
    let mut occupied = std::collections::HashSet::new();
    for cell in &model.cells {
        let row_span = u32::from(cell.row_span);
        let column_span = u32::from(cell.column_span);
        if row_span == 0 || column_span == 0 {
            return Err(anyhow!("A table cell has a zero-sized row or column span."));
        }
        let row_end = cell.row.checked_add(row_span)
            .ok_or_else(|| anyhow!("A table cell row span overflows its row index."))?;
        let column_end = cell.column.checked_add(column_span)
            .ok_or_else(|| anyhow!("A table cell column span overflows its column index."))?;
        if row_end > model.row_count || column_end > model.column_count {
            return Err(anyhow!("A table cell extends beyond the declared table dimensions."));
        }
        for row in cell.row..row_end {
            for column in cell.column..column_end {
                if !occupied.insert((row, column)) {
                    return Err(anyhow!("Table cells overlap at row {}, column {}.", row, column));
                }
            }
        }
    }
    Ok(())
}

fn write_model_table<W: Write>(
    writer: &mut W,
    model: &TableElement,
    report: &mut DocxGenerationReport,
) -> Result<()> {
    validate_table_model(model)?;
    let mut rows_by_index: BTreeMap<u32, Vec<&crate::engine::document_model::TableCell>> =
        BTreeMap::new();
    for cell in &model.cells {
        rows_by_index.entry(cell.row).or_default().push(cell);
        if cell.row_span > 1 {
            report.merged_table_cells_not_reconstructed += 1;
        }
    }

    writer.write_all(br#"<w:tbl><w:tblPr><w:tblW w:w="0" w:type="auto"/><w:tblLayout w:type="autofit"/></w:tblPr>"#)?;
    writer.write_all(b"<w:tblGrid>")?;
    for _ in 0..model.column_count.max(1) {
        writer.write_all(br#"<w:gridCol w:w="2400"/>"#)?;
    }
    writer.write_all(b"</w:tblGrid>")?;

    for row_index in 0..model.row_count {
        writer.write_all(b"<w:tr>")?;
        let mut row_cells = rows_by_index.remove(&row_index).unwrap_or_default();
        row_cells.sort_by_key(|cell| cell.column);
        let mut next_column = 0u32;

        for cell in row_cells {
            while next_column < cell.column {
                write_empty_table_cell(writer)?;
                next_column += 1;
            }

            writer.write_all(b"<w:tc><w:tcPr>")?;
            if cell.column_span > 1 {
                write!(
                    writer,
                    "<w:gridSpan w:val=\"{}\"/>",
                    cell.column_span
                )?;
            }
            if let Some(background) = cell.background {
                write!(
                    writer,
                    "<w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"{:02X}{:02X}{:02X}\"/>",
                    background.red,
                    background.green,
                    background.blue
                )?;
            }
            if let Some(alignment) = cell.vertical_alignment.as_deref() {
                let alignment = match alignment.to_ascii_lowercase().as_str() {
                    "center" | "middle" => Some("center"),
                    "bottom" => Some("bottom"),
                    "top" => Some("top"),
                    _ => None,
                };
                if let Some(alignment) = alignment {
                    write!(writer, "<w:vAlign w:val=\"{alignment}\"/>")?;
                }
            }
            writer.write_all(b"</w:tcPr>")?;
            write_paragraph(writer, &cell.text, report)?;
            writer.write_all(b"</w:tc>")?;
            next_column = cell.column.saturating_add(u32::from(cell.column_span.max(1)));
        }

        while next_column < model.column_count {
            write_empty_table_cell(writer)?;
            next_column += 1;
        }

        if next_column == 0 {
            write_empty_table_cell(writer)?;
        }
        writer.write_all(b"</w:tr>")?;
    }

    if model.row_count == 0 {
        return Err(anyhow!("A table element with no rows cannot be exported."));
    }
    // The .doc export drops a table that no paragraph follows.
    writer.write_all(b"</w:tbl><w:p/>")?;
    Ok(())
}

fn write_empty_table_cell<W: Write>(writer: &mut W) -> Result<()> {
    writer.write_all(br#"<w:tc><w:tcPr><w:tcW w:w="0" w:type="auto"/></w:tcPr><w:p/></w:tc>"#)?;
    Ok(())
}

fn page_size_twips(page: &PageLayoutModel) -> (u32, u32, &'static str) {
    let dimensions = page.geometry.crop_box.or(page.geometry.media_box);
    let Some([left, bottom, right, top]) = dimensions else {
        return (11906, 16838, "portrait"); // A4 fallback
    };

    let mut width_points = (right - left).abs();
    let mut height_points = (top - bottom).abs();
    if !width_points.is_finite()
        || !height_points.is_finite()
        || width_points <= 0.0
        || height_points <= 0.0
    {
        return (11906, 16838, "portrait");
    }

    if page.geometry.rotation_degrees.unwrap_or(0).rem_euclid(180) == 90 {
        std::mem::swap(&mut width_points, &mut height_points);
    }

    // PDF points are 1/72 inch; Word section size uses twips (1/1440 inch).
    let width = (width_points * 20.0).round().clamp(1.0, f64::from(u32::MAX)) as u32;
    let height = (height_points * 20.0).round().clamp(1.0, f64::from(u32::MAX)) as u32;
    let orientation = if width > height { "landscape" } else { "portrait" };
    (width, height, orientation)
}

type ScanLine = crate::engine::scan_layer::ScanLine;

/// Groups recognised lines that sit side by side into one row, top to bottom.
fn rows(lines: &[ScanLine]) -> Vec<Vec<&ScanLine>> {
    let mut sorted = lines.iter().collect::<Vec<_>>();
    sorted.sort_by(|a, b| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)));
    let mut rows: Vec<Vec<&ScanLine>> = Vec::new();
    for line in sorted {
        match rows.last_mut() {
            Some(row) if line.y - row[0].y < row[0].height.min(line.height) * 0.75 => row.push(line),
            _ => rows.push(vec![line]),
        }
    }
    for row in &mut rows {
        row.sort_by(|a, b| a.x.total_cmp(&b.x));
    }
    rows
}

fn line_size(line: &ScanLine, fit: f64) -> f64 {
    // Average advance widths, in ems, for the default Word font.
    let ems: f64 = line.text.chars().map(|c| match c {
        ' ' | '.' | ',' | ':' | ';' | 'i' | 'l' | 'I' | '|' | '!' | '\'' => 0.27,
        'A'..='Z' | 'm' | 'w' => 0.66,
        c if c.is_ascii() => 0.52,
        _ => 0.8,
    }).sum::<f64>().max(0.27);
    (line.height * fit * 0.95).min(line.width * fit / ems).clamp(3.0, 96.0)
}

/// Writes a scanned page as ordinary paragraphs: exact line heights give the
/// vertical position and tab stops the horizontal one. Floating text boxes are
/// avoided because export time grows steeply with their number.
/// `section` is attached to the last paragraph to end the page.
fn write_scan_page<W: Write>(
    writer: &mut W,
    picture: &str,
    lines: &[ScanLine],
    fit: f64,
    page_height: f64,
    section: &str,
) -> Result<usize> {
    let picture_run = picture.strip_prefix("<w:p>").and_then(|value| value.strip_suffix("</w:p>")).unwrap_or(picture);
    let rows = rows(lines);
    let limit = ((page_height - 4.0).max(2.0) * 20.0) as i64;
    let tops = rows.iter()
        .map(|row| ((row[0].y * fit * 20.0).round() as i64).clamp(20, limit))
        .collect::<Vec<_>>();
    let exact = |height: i64| format!(r#"<w:spacing w:before="0" w:after="0" w:line="{}" w:lineRule="exact"/>"#, height.max(20));
    let first = tops.first().copied().unwrap_or(20);
    let own_section = if rows.is_empty() { section } else { "" };
    write!(writer, "<w:p><w:pPr>{}{own_section}</w:pPr>{picture_run}</w:p>", exact(first))?;
    for (index, row) in rows.iter().enumerate() {
        let natural = (row.iter().map(|line| line.height).fold(0.0, f64::max) * fit * 25.0).round() as i64;
        let pitch = match tops.get(index + 1) {
            Some(next) => next - tops[index],
            None => natural.min(limit - tops[index]),
        }.max(20);
        // The line itself stays text-sized; any larger gap goes after it,
        // otherwise the text would sink to the bottom of the gap.
        let height = pitch.min(natural).max(20);
        // A tab cannot move backwards, so text that overlaps its neighbour is
        // joined to it instead of being placed on a tab of its own.
        let mut segments: Vec<(f64, f64, Vec<&ScanLine>)> = Vec::new();
        for line in row {
            match segments.last_mut() {
                Some(last) if line.x < last.1 => {
                    last.1 = last.1.max(line.x + line.width);
                    last.2.push(line);
                }
                _ => segments.push((line.x, line.x + line.width, vec![line])),
            }
        }
        let tabs = segments.iter()
            .map(|segment| format!(r#"<w:tab w:val="left" w:pos="{}"/>"#, (segment.0 * fit * 20.0).round() as i64))
            .collect::<String>();
        let ending = if index + 1 == rows.len() { section } else { "" };
        // The wide negative indent stops a line wrapping and pushing the rest down.
        write!(
            writer,
            r#"<w:p><w:pPr><w:tabs>{tabs}</w:tabs><w:spacing w:before="0" w:after="{}" w:line="{height}" w:lineRule="exact"/><w:ind w:right="-14400"/>{ending}</w:pPr>"#,
            pitch - height,
        )?;
        for (_, _, parts) in segments {
            writer.write_all(b"<w:r><w:tab/></w:r>")?;
            for (index, line) in parts.iter().enumerate() {
                if index > 0 {
                    writer.write_all(br#"<w:r><w:t xml:space="preserve"> </w:t></w:r>"#)?;
                }
                // Keep glyphs inside the fixed line so they are not clipped.
                let limit = height as f64 / 20.0 / 1.05;
                if line.runs.is_empty() {
                    // Recognised text: estimate a size that fits its box.
                    let size = (line_size(line, fit) * 0.95).min(limit).max(1.0);
                    write_positioned_run(writer, &line.text, line.color, size, false, false)?;
                } else {
                    for (text, style) in &line.runs {
                        let size = (f64::from(style.size_points) * fit).min(limit).max(1.0);
                        write_positioned_run(writer, text, style.color, size, style.bold, style.italic)?;
                    }
                }
            }
        }
        writer.write_all(b"</w:p>")?;
    }
    Ok(rows.len())
}

fn write_positioned_run<W: Write>(writer: &mut W, text: &str, color: [u8; 3], size: f64, bold: bool, italic: bool) -> Result<()> {
    let half_points = (size * 2.0).round().max(2.0) as i64;
    let text: String = text.chars()
        .filter(|c| !c.is_control())
        .map(|c| match c { '&' => "&amp;".into(), '<' => "&lt;".into(), '>' => "&gt;".into(), other => other.to_string() })
        .collect();
    let [red, green, blue] = color;
    let weight = if bold { "<w:b/>" } else { "" };
    let slant = if italic { "<w:i/>" } else { "" };
    write!(
        writer,
        r#"<w:r><w:rPr>{weight}{slant}<w:color w:val="{red:02X}{green:02X}{blue:02X}"/><w:sz w:val="{half_points}"/><w:szCs w:val="{half_points}"/></w:rPr><w:t xml:space="preserve">{text}</w:t></w:r>"#,
    )?;
    Ok(())
}

fn scan_section(width_points: f64, height_points: f64) -> String {
    let width = (width_points * 20.0).round() as i64;
    let height = (height_points * 20.0).round() as i64;
    let orientation = if width > height { "landscape" } else { "portrait" };
    format!(
        r#"<w:sectPr><w:pgSz w:w="{width}" w:h="{height}" w:orient="{orientation}"/><w:pgMar w:top="0" w:right="0" w:bottom="0" w:left="0" w:header="0" w:footer="0" w:gutter="0"/></w:sectPr>"#
    )
}

fn write_page_section_properties<W: Write>(
    writer: &mut W,
    page: &PageLayoutModel,
    include_next_page_type: bool,
) -> Result<()> {
    writer.write_all(b"<w:sectPr>")?;
    if include_next_page_type {
        writer.write_all(br#"<w:type w:val="nextPage"/>"#)?;
    }
    let (width, height, orientation) = page_size_twips(page);
    write!(
        writer,
        "<w:pgSz w:w=\"{width}\" w:h=\"{height}\" w:orient=\"{orientation}\"/>"
    )?;
    if page.columns.len() >= 2 {
        let column_count = page.columns.len().min(45);
        write!(writer, "<w:cols w:num=\"{column_count}\"/>")?;
    }
    let has_positioned_pdf_text = page.text_blocks.iter().any(|block| {
        block.bounds.is_some_and(|bounds| {
            bounds.coordinate_space == crate::engine::document_model::CoordinateSpace::PdfPoints
                && bounds.x.is_finite()
                && bounds.y.is_finite()
                && bounds.width.is_finite()
                && bounds.height.is_finite()
        })
    });
    if has_positioned_pdf_text {
        // Paragraph indents and spacing are measured from the PDF page edge.
        // Zero Word margins prevent adding an extra inch to those coordinates.
        writer.write_all(
            br#"<w:pgMar w:top="0" w:right="0" w:bottom="0" w:left="0" w:header="0" w:footer="0" w:gutter="0"/>"#,
        )?;
    } else {
        writer.write_all(
            br#"<w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/>"#,
        )?;
    }
    writer.write_all(b"</w:sectPr>")?;
    Ok(())
}

fn write_page_section_break<W: Write>(writer: &mut W, page: &PageLayoutModel) -> Result<()> {
    writer.write_all(b"<w:p><w:pPr>")?;
    write_page_section_properties(writer, page, true)?;
    writer.write_all(b"</w:pPr></w:p>")?;
    Ok(())
}

fn write_default_section_properties<W: Write>(writer: &mut W) -> Result<()> {
    writer.write_all(br#"<w:sectPr><w:pgSz w:w="11906" w:h="16838" w:orient="portrait"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/></w:sectPr>"#)?;
    Ok(())
}

/// Performs a package integrity check after generation.
pub fn validate_docx_package(path: &Path) -> Result<()> {
    if !path.is_file() {
        return Err(anyhow!("The generated DOCX file does not exist."));
    }
    let file = File::open(path)
        .with_context(|| format!("Could not open generated DOCX '{}'", path.display()))?;
    let mut archive = ZipArchive::new(file)
        .context("The generated Word document is not a valid ZIP/OOXML package")?;

    for required in [
        "[Content_Types].xml",
        "_rels/.rels",
        "word/document.xml",
    ] {
        archive
            .by_name(required)
            .with_context(|| format!("The generated Word package is missing '{required}'"))?;
    }

    // Read every ZIP member through the decoder to verify its CRC and stream
    // integrity without materializing media parts or document XML in memory.
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .with_context(|| format!("Could not read Word package entry {index}"))?;
        io::copy(&mut entry, &mut io::sink())
            .with_context(|| format!("Word package entry '{}' failed integrity validation", entry.name()))?;
    }

    Ok(())
}

pub fn generate_and_validate_bilingual_table_docx(
    store: &PageLayoutStore,
    output_path: &Path,
) -> Result<DocxGenerationReport> {
    generate_bilingual_table_docx(store, output_path)
}

pub fn generate_and_validate_bilingual_table_docx_with_progress<F>(
    store: &PageLayoutStore, output_path: &Path, on_progress: F,
) -> Result<DocxGenerationReport>
where F: FnMut(usize, usize) {
    generate_bilingual_table_docx_with_progress(store, output_path, on_progress)
}

pub fn generate_and_validate_word_conversion_docx(
    store: &PageLayoutStore,
    output_path: &Path,
) -> Result<DocxGenerationReport> {
    generate_word_conversion_docx(store, output_path)
}

pub fn generate_and_validate_word_conversion_docx_with_progress<F>(
    store: &PageLayoutStore, output_path: &Path, on_progress: F,
) -> Result<DocxGenerationReport>
where F: FnMut(usize, usize) {
    generate_word_conversion_docx_with_progress(store, output_path, on_progress)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{
        document_model::PageLayoutModel,
        pdf_reader::{ExtractedPage, PageContentKind, PageGeometry},
    };
    use std::{io::Read, path::PathBuf};
    use uuid::Uuid;

    fn make_store_pdf(text: &str) -> PathBuf {
        use lopdf::{content::{Content, Operation}, dictionary, Document, Object};

        let path = std::env::temp_dir().join(format!("stream-docx-{}.pdf", Uuid::new_v4()));
        let mut document = Document::with_version("1.5");
        let pages_id = document.new_object_id();
        let font_id = document.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Courier",
        });
        let mut fonts = lopdf::Dictionary::new();
        fonts.set("F1", font_id);
        let resources_id = document.add_object(dictionary! {"Font" => fonts});

        let operations = vec![
            Operation::new("BT", vec![]),
            Operation::new("Tf", vec!["F1".into(), 12.into()]),
            Operation::new("Td", vec![72.into(), 720.into()]),
            Operation::new("Tj", vec![Object::string_literal(text)]),
            Operation::new("ET", vec![]),
        ];
        let content_id = document.add_object(lopdf::Stream::new(
            dictionary! {},
            Content { operations }.encode().unwrap(),
        ));
        let page_id = document.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_id,
            "Resources" => resources_id,
        });
        let pages = dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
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

    fn output_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("{}-{}.docx", name, Uuid::new_v4()))
    }

    fn document_xml(path: &Path) -> String {
        let file = File::open(path).unwrap();
        let mut zip = ZipArchive::new(file).unwrap();
        let mut xml = String::new();
        zip.by_name("word/document.xml")
            .unwrap()
            .read_to_string(&mut xml)
            .unwrap();
        xml
    }

    #[test]
    fn package_validation_rejects_a_corrupted_zip_member_before_output_is_published() {
        let path = output_path("corrupt-package");
        let mut zip = ZipWriter::new(File::create(&path).unwrap());
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zip.start_file("[Content_Types].xml", options).unwrap();
        zip.write_all(b"<Types/>").unwrap();
        zip.start_file("_rels/.rels", options).unwrap();
        zip.write_all(b"<Relationships/>").unwrap();
        zip.start_file("word/document.xml", options).unwrap();
        zip.write_all(b"integrity-marker-document-content").unwrap();
        zip.finish().unwrap();

        let mut bytes = std::fs::read(&path).unwrap();
        let marker = b"integrity-marker-document-content";
        let offset = bytes.windows(marker.len()).position(|window| window == marker).unwrap();
        bytes[offset] ^= 0x01;
        std::fs::write(&path, bytes).unwrap();

        assert!(validate_docx_package(&path).is_err());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn word_conversion_embeds_supported_pdf_jpeg_and_relationship() {
        use lopdf::{content::{Content, Operation}, dictionary, Document, Object, Stream};
        let pdf_path = std::env::temp_dir().join(format!("image-docx-{}.pdf", Uuid::new_v4()));
        let jpeg_bytes = vec![0xFF, 0xD8, 0x31, 0x32, 0xFF, 0xD9];
        let mut document = Document::with_version("1.5");
        let pages_id = document.new_object_id();
        let image_id = document.add_object(Stream::new(dictionary! {
            "Type" => "XObject", "Subtype" => "Image",
            "Width" => 2, "Height" => 3, "ColorSpace" => "DeviceRGB",
            "BitsPerComponent" => 8, "Filter" => "DCTDecode",
        }, jpeg_bytes.clone()));
        let resources_id = document.add_object(dictionary! {
            "XObject" => dictionary! { "Im1" => image_id },
        });
        let content_id = document.add_object(Stream::new(dictionary! {}, Content {
            operations: vec![
                Operation::new("q", vec![]),
                Operation::new("cm", vec![2.into(), 0.into(), 0.into(), 3.into(), 10.into(), 20.into()]),
                Operation::new("Do", vec![Object::Name(b"Im1".to_vec())]),
                Operation::new("Q", vec![]),
                Operation::new("q", vec![]),
                Operation::new("cm", vec![2.into(), 0.into(), 0.into(), 3.into(), 40.into(), 50.into()]),
                Operation::new("Do", vec![Object::Name(b"Im1".to_vec())]),
                Operation::new("Q", vec![]),
            ],
        }.encode().unwrap()));
        let page_id = document.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages_id,
            "Contents" => content_id, "Resources" => resources_id,
        });
        document.objects.insert(pages_id, Object::Dictionary(dictionary! {
            "Type" => "Pages", "Kids" => vec![page_id.into()], "Count" => 1,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        }));
        let catalog_id = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        document.trailer.set("Root", catalog_id);
        document.save(&pdf_path).unwrap();

        let store = PageLayoutStore::from_pdf(&pdf_path).unwrap();
        let output = output_path("word-image");
        let report = generate_and_validate_word_conversion_docx(&store, &output).unwrap();
        assert_eq!(report.image_assets_embedded, 1);
        assert_eq!(report.image_assets_not_embedded, 0);
        assert_eq!(report.image_assets_positioned, 2);
        assert_eq!(report.image_assets_inline_fallback, 0);

        let file = File::open(&output).unwrap();
        let mut archive = ZipArchive::new(file).unwrap();
        let mut media = Vec::new();
        archive.by_name("word/media/image1.jpg").unwrap().read_to_end(&mut media).unwrap();
        assert_eq!(media, jpeg_bytes);
        let mut relationships = String::new();
        archive.by_name("word/_rels/document.xml.rels").unwrap().read_to_string(&mut relationships).unwrap();
        assert!(relationships.contains("rIdImage1"));
        let mut xml = String::new();
        archive.by_name("word/document.xml").unwrap().read_to_string(&mut xml).unwrap();
        assert!(xml.contains(r#"r:embed="rIdImage1""#));
        assert_eq!(xml.matches("<wp:anchor").count(), 2);
        assert_eq!(xml.matches("r:embed=\"rIdImage1\"").count(), 2);
        assert!(xml.contains("<wp:positionH relativeFrom=\"page\"><wp:posOffset>127000</wp:posOffset>"));
        // First invocation: (792 - (20 + 3)) * 12,700 EMUs from page top.
        assert!(xml.contains("<wp:positionV relativeFrom=\"page\"><wp:posOffset>9766300</wp:posOffset>"));
        // Second invocation is a separate drawing with its own page-relative origin.
        assert!(xml.contains("<wp:positionH relativeFrom=\"page\"><wp:posOffset>508000</wp:posOffset>"));
        assert!(xml.contains("<wp:positionV relativeFrom=\"page\"><wp:posOffset>9385300</wp:posOffset>"));
        assert_eq!(archive.file_names().filter(|name| name.starts_with("word/media/")).count(), 1);

        std::fs::remove_file(pdf_path).unwrap();
        std::fs::remove_file(output).unwrap();
    }

    #[test]
    fn bilingual_table_streams_sentence_rows_into_editable_docx() {
        let pdf_path = make_store_pdf("First sentence. Second sentence. Value 3.14.");
        let store = PageLayoutStore::from_pdf(&pdf_path).unwrap();
        let output = output_path("bilingual-table");

        let report = generate_and_validate_bilingual_table_docx(&store, &output).unwrap();
        assert_eq!(report.table_count, 1);
        assert_eq!(report.sentence_row_count, 3);
        assert!(output.is_file());

        let xml = document_xml(&output);
        assert_eq!(xml.matches("<w:tr>").count(), 3);
        assert!(xml.contains("First sentence."));
        assert!(xml.contains("Second sentence."));
        assert!(xml.contains("Value 3.14."));

        std::fs::remove_file(pdf_path).unwrap();
        std::fs::remove_file(output).unwrap();
    }

    #[test]
    fn word_conversion_streams_editable_paragraphs_and_page_size() {
        let pdf_path = make_store_pdf("This document can be edited.");
        let store = PageLayoutStore::from_pdf(&pdf_path).unwrap();
        let output = output_path("word-conversion");

        let report = generate_and_validate_word_conversion_docx(&store, &output).unwrap();
        assert_eq!(report.page_count, 1);
        assert_eq!(report.paragraph_count, 1);
        let xml = document_xml(&output);
        assert!(xml.contains("<w:pgSz"));
        assert!(xml.contains("This document can be edited."));
        validate_docx_package(&output).unwrap();

        std::fs::remove_file(pdf_path).unwrap();
        std::fs::remove_file(output).unwrap();
    }

    #[test]
    fn positioned_paragraph_writes_pdf_indent_and_vertical_spacing() {
        use crate::engine::document_model::{
            CoordinateSpace, LayoutRect, TextBlock, TextBlockKind, TextOrigin, TextSpan, TextStyle,
        };
        let block = TextBlock {
            block_id: 1,
            kind: TextBlockKind::Paragraph,
            origin: TextOrigin::PdfTextLayer,
            spans: vec![TextSpan { text: "Positioned text".into(), style: TextStyle::default() }],
            bounds: Some(LayoutRect {
                x: 100.0, y: 680.0, width: 0.0, height: 12.0,
                coordinate_space: CoordinateSpace::PdfPoints,
            }),
            reading_order: 0,
            column_index: None,
            confidence: None,
        };
        let mut xml = Vec::new();
        let mut previous = Some((None, 80.0));
        write_layout_paragraph(
            &mut xml, &block, Some(0.0), Some(792.0), &mut previous,
            &mut DocxGenerationReport::default(),
        ).unwrap();
        let xml = String::from_utf8(xml).unwrap();
        assert!(xml.contains("<w:ind w:left=\"2000\"/>"));
        assert!(xml.contains("<w:spacing w:before=\"400\"/>"));
        assert!(xml.contains("Positioned text"));
    }

    #[test]
    fn glyph_positions_emit_editable_runs_with_measured_tab_stops() {
        use crate::engine::document_model::{
            GlyphPosition, TextBlock, TextBlockKind, TextOrigin, TextSpan, TextStyle,
        };
        let block = TextBlock {
            block_id: 7,
            kind: TextBlockKind::Paragraph,
            origin: TextOrigin::PdfTextLayer,
            spans: vec![
                TextSpan { text: "AB".into(), style: TextStyle::default() },
                TextSpan { text: " ".into(), style: TextStyle::default() },
                TextSpan { text: "CD".into(), style: TextStyle::default() },
            ],
            bounds: None,
            reading_order: 0,
            column_index: None,
            confidence: None,
        };
        let glyphs = vec![
            GlyphPosition { source_line_index: 0, glyph_index: 0, text: "A".into(), x: 72.0, y: 720.0, advance_x: 5.0 },
            GlyphPosition { source_line_index: 0, glyph_index: 1, text: "B".into(), x: 80.0, y: 720.0, advance_x: 5.0 },
            GlyphPosition { source_line_index: 1, glyph_index: 0, text: "C".into(), x: 72.0, y: 706.0, advance_x: 5.0 },
            GlyphPosition { source_line_index: 1, glyph_index: 1, text: "D".into(), x: 88.0, y: 706.0, advance_x: 5.0 },
        ];
        let refs = glyphs.iter().collect::<Vec<_>>();
        let mut xml = Vec::new();
        let mut previous = None;
        let wrote = write_glyph_positioned_lines(
            &mut xml, &block, &refs, Some(0.0), Some(792.0), &mut previous,
            &mut DocxGenerationReport::default(),
        ).unwrap();
        assert!(wrote);
        let xml = String::from_utf8(xml).unwrap();
        assert_eq!(xml.matches("<w:p>").count(), 2);
        assert_eq!(xml.matches("<w:tab/>").count(), 2);
        assert!(xml.contains("<w:tab w:val=\"left\" w:pos=\"1600\"/>"));
        assert!(xml.contains("<w:tab w:val=\"left\" w:pos=\"1760\"/>"));
        assert!(xml.contains("<w:t xml:space=\"preserve\">A</w:t>"));
        assert!(xml.contains("<w:t xml:space=\"preserve\">D</w:t>"));
    }

    #[test]
    fn touching_glyphs_stay_in_one_editable_word() {
        let block = TextBlock {
            block_id: 1, kind: TextBlockKind::Paragraph, origin: crate::engine::document_model::TextOrigin::PdfTextLayer,
            spans: vec![TextSpan { text: "Word".into(), style: TextStyle::default() }],
            bounds: None, reading_order: 0, column_index: None, confidence: None,
        };
        let glyphs = "Word".chars().enumerate().map(|(index, character)| GlyphPosition {
            source_line_index: 0, glyph_index: index as u32, text: character.to_string(),
            x: 72.0 + 6.0 * index as f64, y: 720.0, advance_x: 6.0,
        }).collect::<Vec<_>>();
        let mut xml = Vec::new();
        assert!(write_glyph_positioned_lines(
            &mut xml, &block, &glyphs.iter().collect::<Vec<_>>(), Some(0.0), Some(792.0),
            &mut None, &mut DocxGenerationReport::default(),
        ).unwrap());
        let xml = String::from_utf8(xml).unwrap();
        assert!(xml.contains(">Word</w:t>"));
        assert!(!xml.contains("<w:tab"));
    }

    #[test]
    fn sentence_table_segments_keep_table_cells_and_paragraph_boundaries() {
        let mut page = PageLayoutModel::from_extracted_page(crate::engine::pdf_reader::ExtractedPage {
            page_number: 1, content_kind: crate::engine::pdf_reader::PageContentKind::DigitalText,
            extracted_text: Some("Heading".into()), positioned_text: None,
            geometry: crate::engine::pdf_reader::PageGeometry { media_box: None, crop_box: None, rotation_degrees: Some(0) },
            images: Vec::new(), warnings: Vec::new(),
        });
        page.text_blocks[0].kind = TextBlockKind::Paragraph;
        page.tables.push(TableElement {
            table_id: 9, bounds: None, row_count: 1, column_count: 1, reading_order: 1,
            cells: vec![crate::engine::document_model::TableCell {
                row: 0, column: 0, row_span: 1, column_span: 1,
                text: vec![TextSpan { text: "42".into(), style: TextStyle::default() }],
                bounds: None, background: None, vertical_alignment: None,
            }],
        });
        let text = page_segments_for_sentence_table(&page).iter()
            .map(|segment| segment.iter().map(|span| span.text.as_str()).collect::<String>())
            .collect::<Vec<_>>();
        assert_eq!(text, vec!["Heading", "42"]);
    }

    #[test]
    fn scanned_lines_become_rows_without_floating_boxes() {
        let line = |x: f64, y: f64| crate::engine::scan_layer::ScanLine {
            text: "word".into(), x, y, width: 100.0, height: 10.0, color: [0, 0, 0], runs: Vec::new(),
        };
        let lines = [line(300.0, 11.0), line(10.0, 10.0), line(10.0, 40.0)];
        assert_eq!(rows(&lines).iter().map(Vec::len).collect::<Vec<_>>(), vec![2, 1]);
        let mut xml = Vec::new();
        write_scan_page(&mut xml, "<w:p><w:r/></w:p>", &lines, 1.0, 800.0, "").unwrap();
        let xml = String::from_utf8(xml).unwrap();
        assert!(!xml.contains("framePr"));
        assert!(xml.contains(r#"w:pos="6000""#));
    }

    #[test]
    fn every_table_is_followed_by_a_paragraph() {
        let source = include_str!("docx_generator.rs");
        let closing = concat!("</w:", "tbl>");
        for (index, _) in source.match_indices(&format!("write_all(b\"{closing}")) {
            assert!(source[index..].contains(&format!("{closing}<w:p/>")));
        }
    }

    #[test]
    fn column_break_emits_word_column_break_control() {
        let mut xml = Vec::new();
        write_column_break(&mut xml).unwrap();
        assert_eq!(
            String::from_utf8(xml).unwrap(),
            r#"<w:p><w:r><w:br w:type="column"/></w:r></w:p>"#
        );
    }

    #[test]
    fn first_positioned_paragraph_preserves_distance_from_page_top() {
        use crate::engine::document_model::{
            CoordinateSpace, LayoutRect, TextBlock, TextBlockKind, TextOrigin, TextSpan, TextStyle,
        };
        let block = TextBlock {
            block_id: 3,
            kind: TextBlockKind::Paragraph,
            origin: TextOrigin::PdfTextLayer,
            spans: vec![TextSpan { text: "Top-positioned text".into(), style: TextStyle::default() }],
            bounds: Some(LayoutRect {
                x: 72.0, y: 680.0, width: 0.0, height: 12.0,
                coordinate_space: CoordinateSpace::PdfPoints,
            }),
            reading_order: 0,
            column_index: None,
            confidence: None,
        };
        let mut xml = Vec::new();
        let mut previous = None;
        write_layout_paragraph(
            &mut xml, &block, Some(0.0), Some(792.0), &mut previous,
            &mut DocxGenerationReport::default(),
        ).unwrap();
        let xml = String::from_utf8(xml).unwrap();
        // The first baseline is 100 PDF points below the page top.
        assert!(xml.contains(r#"<w:spacing w:before="2000"/>"#));
    }

    #[test]
    fn raster_pixel_bounds_fall_back_without_pdf_positioning() {
        use crate::engine::document_model::{
            CoordinateSpace, LayoutRect, TextBlock, TextBlockKind, TextOrigin, TextSpan, TextStyle,
        };
        let block = TextBlock {
            block_id: 2,
            kind: TextBlockKind::Paragraph,
            origin: TextOrigin::Ocr,
            spans: vec![TextSpan { text: "OCR text".into(), style: TextStyle::default() }],
            bounds: Some(LayoutRect {
                x: 20.0, y: 30.0, width: 100.0, height: 12.0,
                coordinate_space: CoordinateSpace::RasterPixels,
            }),
            reading_order: 0,
            column_index: None,
            confidence: Some(0.9),
        };
        let mut xml = Vec::new();
        let mut previous = None;
        write_layout_paragraph(
            &mut xml, &block, Some(0.0), Some(792.0), &mut previous,
            &mut DocxGenerationReport::default(),
        ).unwrap();
        let xml = String::from_utf8(xml).unwrap();
        assert!(xml.starts_with("<w:p><w:r>"));
        assert!(!xml.contains("<w:ind"));
        assert!(!xml.contains("<w:spacing"));
    }

    #[test]
    fn table_model_validation_rejects_invalid_dimensions_and_overlaps() {
        use crate::engine::document_model::TableCell;
        let cell = |row, column| TableCell {
            row, column, row_span: 1, column_span: 1,
            text: Vec::new(), bounds: None, background: None,
            vertical_alignment: None,
        };
        let mut model = TableElement {
            table_id: 1, bounds: None, row_count: 2, column_count: 2,
            cells: vec![cell(0, 0)], reading_order: 0,
        };
        assert!(validate_table_model(&model).is_ok());
        model.cells.push(cell(0, 0));
        assert!(validate_table_model(&model).is_err());
        model.cells = vec![cell(2, 0)];
        assert!(validate_table_model(&model).is_err());
    }

    fn generator_rejects_a_doc_extension_instead_of_renaming_docx() {
        let path = std::env::temp_dir().join("not-a-real-doc.doc");
        assert!(ensure_docx_path(&path).is_err());
    }

    #[test]
    fn page_size_conversion_accounts_for_rotated_pages() {
        let page = PageLayoutModel::from_extracted_page(ExtractedPage {
            page_number: 1,
            content_kind: PageContentKind::DigitalText,
            extracted_text: None,
            positioned_text: None,
            geometry: PageGeometry {
                media_box: Some([0.0, 0.0, 612.0, 792.0]),
                crop_box: Some([0.0, 0.0, 612.0, 792.0]),
                rotation_degrees: Some(90),
            },
            images: Vec::new(),
            warnings: Vec::new(),
        });

        let (width, height, orientation) = page_size_twips(&page);
        assert!(width > height);
        assert_eq!(orientation, "landscape");
    }

    #[test]
    fn xml_escaping_replaces_invalid_controls_and_escapes_markup() {
        let (escaped, replaced) = xml_escape("A&B <C> \u{0001}");
        assert_eq!(escaped, "A&amp;B &lt;C&gt; \u{FFFD}");
        assert_eq!(replaced, 1);
    }

    #[test]
    fn word_locale_rejects_tesseract_model_codes_and_accepts_bcp47_like_tags() {
        assert_eq!(word_locale_code("eng"), None);
        assert_eq!(word_locale_code("en_GB"), Some("en-GB".into()));
        assert_eq!(word_locale_code("fr-FR"), Some("fr-FR".into()));
    }

    #[test]
    fn bilingual_writer_reports_page_level_progress() {
        let input = make_store_pdf("Progress test sentence.");
        let store = PageLayoutStore::from_pdf(&input).unwrap();
        let output = output_path("bilingual-progress");
        let mut last = None;
        generate_bilingual_table_docx_with_progress(&store, &output, |completed, total| {
            last = Some((completed, total));
        }).unwrap();
        assert_eq!(last, Some((1, 1)));
        std::fs::remove_file(input).unwrap();
        std::fs::remove_file(output).unwrap();
    }

    #[test]
    fn word_conversion_writer_reports_page_level_progress() {
        let input = make_store_pdf("Progress test sentence.");
        let store = PageLayoutStore::from_pdf(&input).unwrap();
        let output = output_path("word-progress");
        let mut last = None;
        generate_word_conversion_docx_with_progress(&store, &output, |completed, total| {
            last = Some((completed, total));
        }).unwrap();
        assert_eq!(last, Some((1, 1)));
        std::fs::remove_file(input).unwrap();
        std::fs::remove_file(output).unwrap();
    }
}

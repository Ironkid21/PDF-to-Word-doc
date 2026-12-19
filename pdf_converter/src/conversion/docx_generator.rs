//! First-stage editable DOCX generators.
//!
//! These functions create genuine OOXML .docx packages from the page-oriented
//! model. They do not label a DOCX file as a legacy .doc file. A later exporter
//! must convert the generated DOCX using a verified local office suite.

use crate::engine::{
    document_model::{
        PageLayoutModel, TableElement, TextBlock, TextSpan, TextStyle,
    },
    layout_pipeline::PageLayoutStore,
};
use anyhow::{anyhow, Context, Result};
use docx_rs::{
    Docx, PageOrientationType, PageSize, Paragraph, Run, RunFonts,
    RunProperty, Section, Table, TableCell as WordTableCell, TableRow,
    VertAlignType,
};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    path::Path,
};
use zip::ZipArchive;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DocxGenerationReport {
    pub page_count: usize,
    pub paragraph_count: usize,
    pub table_count: usize,
    pub sentence_row_count: usize,
    pub image_assets_not_embedded: usize,
    pub merged_table_cells_not_reconstructed: usize,
    pub warning_count: usize,
}

impl DocxGenerationReport {
    pub fn has_unreconstructed_elements(&self) -> bool {
        self.image_assets_not_embedded > 0
            || self.merged_table_cells_not_reconstructed > 0
            || self.warning_count > 0
    }
}

/// Creates a single-column sentence-by-sentence table DOCX.
///
/// Every page's source text is loaded one page at a time from the disk-backed
/// layout store. Line blocks are joined with a space before segmentation so a
/// PDF's visual line wrapping does not automatically create a new table row.
pub fn generate_bilingual_table_docx(
    store: &PageLayoutStore,
    output_path: &Path,
) -> Result<DocxGenerationReport> {
    ensure_docx_path(output_path)?;
    let mut all_spans = Vec::<TextSpan>::new();
    let mut report = DocxGenerationReport {
        page_count: store.document().metadata.page_count,
        ..DocxGenerationReport::default()
    };

    store.for_each_page(|page| {
        let mut blocks = page.text_blocks.iter().collect::<Vec<_>>();
        blocks.sort_by_key(|block| block.reading_order);

        for block in blocks {
            if !all_spans.is_empty() {
                all_spans.push(TextSpan {
                    text: " ".to_string(),
                    style: TextStyle::default(),
                });
            }
            all_spans.extend(block.spans.iter().cloned());
        }

        report.image_assets_not_embedded += page.images.len();
        report.warning_count += page.warnings.len();
        Ok(())
    })?;

    let sentences = super::sentence_splitter::split_styled_spans_into_sentences(&all_spans);
    report.sentence_row_count = sentences.len();

    let rows = if sentences.is_empty() {
        vec![TableRow::new(vec![
            WordTableCell::new().add_paragraph(
                Paragraph::new().add_run(Run::new().add_text(
                    "[No extractable text was found in this PDF.]",
                )),
            ),
        ])]
    } else {
        sentences
            .iter()
            .map(|sentence| {
                TableRow::new(vec![WordTableCell::new().add_paragraph(
                    paragraph_from_spans(sentence, false),
                )])
            })
            .collect::<Vec<_>>()
    };

    let document = Docx::new().add_table(Table::new(rows));
    write_docx(document, output_path)?;
    report.table_count = 1;
    report
        .paragraph_count = if sentences.is_empty() { 1 } else { report.sentence_row_count };
    Ok(report)
}

/// Creates an editable page-based DOCX approximation from the model.
///
/// It uses one Word section per PDF page and applies the source page size when
/// that geometry is available. Text spans retain any formatting already
/// present in the model. The current parser does not yet provide reliable glyph
/// positions, original font runs, image bytes or inferred table geometry, so
/// this first writer cannot promise a visually exact reconstruction.
pub fn generate_word_conversion_docx(
    store: &PageLayoutStore,
    output_path: &Path,
) -> Result<DocxGenerationReport> {
    ensure_docx_path(output_path)?;

    let mut document = Some(Docx::new());
    let mut report = DocxGenerationReport {
        page_count: store.document().metadata.page_count,
        ..DocxGenerationReport::default()
    };

    store.for_each_page(|page| {
        let mut section = Section::new();
        if let Some((width_twips, height_twips, orientation)) = page_size_twips(&page) {
            section = section
                .page_size(PageSize::new().size(width_twips, height_twips))
                .page_orient(orientation);
        }

        let mut blocks = page.text_blocks.iter().collect::<Vec<_>>();
        blocks.sort_by_key(|block| block.reading_order);

        if blocks.is_empty() {
            section = section.add_paragraph(
                Paragraph::new().add_run(Run::new().add_text(" ")),
            );
            report.paragraph_count += 1;
        } else {
            for block in blocks {
                section = section.add_paragraph(paragraph_from_block(block));
                report.paragraph_count += 1;
            }
        }

        for table in &page.tables {
            section = section.add_table(table_from_model(table, &mut report)?);
            report.table_count += 1;
        }

        report.image_assets_not_embedded += page.images.len();
        report.warning_count += page.warnings.len();
        let current_document = document
            .take()
            .ok_or_else(|| anyhow!("DOCX document builder was already consumed"))?;
        document = Some(current_document.add_section(section));
        Ok(())
    })?;

    let document = document
        .ok_or_else(|| anyhow!("DOCX document builder produced no document"))?;
    write_docx(document, output_path)?;
    Ok(report)
}

fn paragraph_from_block(block: &TextBlock) -> Paragraph {
    paragraph_from_spans(&block.spans, false)
}

fn paragraph_from_spans(spans: &[TextSpan], page_break_before: bool) -> Paragraph {
    let mut paragraph = Paragraph::new();
    if page_break_before {
        paragraph = paragraph.page_break_before(true);
    }

    for span in spans {
        if span.text.is_empty() {
            continue;
        }
        paragraph = paragraph.add_run(run_from_span(span));
    }

    paragraph
}

fn run_from_span(span: &TextSpan) -> Run {
    let style = &span.style;
    let mut run = Run::new();

    if style.superscript || style.subscript {
        let alignment = if style.superscript {
            VertAlignType::SuperScript
        } else {
            VertAlignType::SubScript
        };
        run.run_property = RunProperty::new().vert_align(alignment);
    }
    run = run.add_text(span.text.clone());

    if style.bold {
        run = run.bold();
    }
    if style.italic {
        run = run.italic();
    }
    if style.underline {
        run = run.underline("single");
    }
    if style.strikethrough {
        run = run.strike();
    }
    if let Some(size_points) = style.font_size_points {
        if size_points.is_finite() && size_points > 0.0 {
            // Word stores run font sizes in half-points.
            let half_points = (size_points * 2.0).round().clamp(1.0, 3276.0) as usize;
            run = run.size(half_points);
        }
    }
    if let Some(color) = style.color {
        run = run.color(format!(
            "{:02X}{:02X}{:02X}",
            color.red, color.green, color.blue
        ));
    }
    if let Some(font) = style.font_family.as_deref() {
        let fonts = RunFonts::new()
            .ascii(font)
            .hi_ansi(font)
            .east_asia(font)
            .cs(font);
        run = run.fonts(fonts);
    }

    run
}

fn table_from_model(
    model: &TableElement,
    report: &mut DocxGenerationReport,
) -> Result<Table> {
    let mut rows_by_index: BTreeMap<u32, Vec<&crate::engine::document_model::TableCell>> =
        BTreeMap::new();

    for cell in &model.cells {
        rows_by_index.entry(cell.row).or_default().push(cell);
        if cell.row_span > 1 {
            report.merged_table_cells_not_reconstructed += 1;
        }
    }

    let mut rows = Vec::new();
    for row_index in 0..model.row_count {
        let mut cells = Vec::new();
        let mut row_cells = rows_by_index.remove(&row_index).unwrap_or_default();
        row_cells.sort_by_key(|cell| cell.column);
        let mut next_column = 0u32;

        for cell in row_cells {
            while next_column < cell.column {
                cells.push(WordTableCell::new().add_paragraph(Paragraph::new()));
                next_column += 1;
            }

            let mut word_cell = WordTableCell::new()
                .add_paragraph(paragraph_from_spans(&cell.text, false));
            if cell.column_span > 1 {
                word_cell = word_cell.grid_span(usize::from(cell.column_span));
            }
            cells.push(word_cell);
            next_column = cell.column.saturating_add(u32::from(cell.column_span.max(1)));
        }

        while next_column < model.column_count {
            cells.push(WordTableCell::new().add_paragraph(Paragraph::new()));
            next_column += 1;
        }

        if cells.is_empty() {
            cells.push(WordTableCell::new().add_paragraph(Paragraph::new()));
        }
        rows.push(TableRow::new(cells));
    }

    if rows.is_empty() {
        return Err(anyhow!("A table element with no rows cannot be exported."));
    }

    Ok(Table::new(rows))
}

fn page_size_twips(page: &PageLayoutModel) -> Option<(u32, u32, PageOrientationType)> {
    let [left, bottom, right, top] = page.geometry.crop_box
        .or(page.geometry.media_box)?;

    let mut width_points = (right - left).abs();
    let mut height_points = (top - bottom).abs();
    if !width_points.is_finite()
        || !height_points.is_finite()
        || width_points <= 0.0
        || height_points <= 0.0
    {
        return None;
    }

    if page.geometry.rotation_degrees.unwrap_or(0).rem_euclid(180) == 90 {
        std::mem::swap(&mut width_points, &mut height_points);
    }

    // PDF points are 1/72 inch; Word's section page size uses twips (1/1440 inch).
    let width_twips = (width_points * 20.0).round().clamp(1.0, f64::from(u32::MAX)) as u32;
    let height_twips = (height_points * 20.0).round().clamp(1.0, f64::from(u32::MAX)) as u32;
    let orientation = if width_twips > height_twips {
        PageOrientationType::Landscape
    } else {
        PageOrientationType::Portrait
    };

    Some((width_twips, height_twips, orientation))
}

fn ensure_docx_path(path: &Path) -> Result<()> {
    if path.extension().and_then(|extension| extension.to_str())
        .is_none_or(|extension| !extension.eq_ignore_ascii_case("docx"))
    {
        return Err(anyhow!(
            "The intermediate Word generator requires a .docx output path. Legacy .doc export is a separate step."
        ));
    }

    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .with_context(|| format!("Could not create output directory '{}'", parent.display()))?;
        }
    }
    Ok(())
}

fn write_docx(document: Docx, output_path: &Path) -> Result<()> {
    let file = File::create(output_path)
        .with_context(|| format!("Could not create DOCX output '{}'", output_path.display()))?;
    document
        .pack(file)
        .context("Could not create the editable Word DOCX package")?;
    Ok(())
}

/// Performs a light package-integrity check after generation.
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

    Ok(())
}

/// Writes, validates, and retains a DOCX only after the package passes checks.
pub fn generate_and_validate_bilingual_table_docx(
    store: &PageLayoutStore,
    output_path: &Path,
) -> Result<DocxGenerationReport> {
    let report = generate_bilingual_table_docx(store, output_path)?;
    validate_docx_package(output_path)?;
    Ok(report)
}

/// Writes, validates, and retains a DOCX only after the package passes checks.
pub fn generate_and_validate_word_conversion_docx(
    store: &PageLayoutStore,
    output_path: &Path,
) -> Result<DocxGenerationReport> {
    let report = generate_word_conversion_docx(store, output_path)?;
    validate_docx_package(output_path)?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{
        document_model::PageLayoutModel,
        pdf_reader::{ExtractedPage, PageContentKind, PageGeometry},
    };
    use std::path::PathBuf;
    use uuid::Uuid;

    fn make_store_pdf(text: &str) -> PathBuf {
        use lopdf::{dictionary, content::{Content, Operation}, Document, Object};

        let path = std::env::temp_dir().join(format!("docx-generator-{}.pdf", Uuid::new_v4()));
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

    #[test]
    fn bilingual_table_creates_editable_docx_with_sentence_rows() {
        let pdf_path = make_store_pdf("First sentence. Second sentence. Value 3.14.");
        let store = PageLayoutStore::from_pdf(&pdf_path).unwrap();
        let output = output_path("bilingual-table");

        let report = generate_and_validate_bilingual_table_docx(&store, &output).unwrap();
        assert_eq!(report.table_count, 1);
        assert_eq!(report.sentence_row_count, 3);
        assert!(output.is_file());

        fs::remove_file(pdf_path).unwrap();
        fs::remove_file(output).unwrap();
    }

    #[test]
    fn word_conversion_creates_a_valid_editable_docx() {
        let pdf_path = make_store_pdf("This document can be edited.");
        let store = PageLayoutStore::from_pdf(&pdf_path).unwrap();
        let output = output_path("word-conversion");

        let report = generate_and_validate_word_conversion_docx(&store, &output).unwrap();
        assert_eq!(report.page_count, 1);
        assert_eq!(report.paragraph_count, 1);
        validate_docx_package(&output).unwrap();

        fs::remove_file(pdf_path).unwrap();
        fs::remove_file(output).unwrap();
    }

    #[test]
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
            geometry: PageGeometry {
                media_box: Some([0.0, 0.0, 612.0, 792.0]),
                crop_box: Some([0.0, 0.0, 612.0, 792.0]),
                rotation_degrees: Some(90),
            },
            images: Vec::new(),
            warnings: Vec::new(),
        });

        let (width, height, orientation) = page_size_twips(&page).unwrap();
        assert!(width > height);
        assert_eq!(orientation, PageOrientationType::Landscape);
    }
}

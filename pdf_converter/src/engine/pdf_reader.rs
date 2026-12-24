//! First-pass, page-at-a-time PDF inspection using lopdf.
//!
//! This module extracts a page's selectable text, page geometry and image
//! XObject metadata. It does not render the page or perform OCR. The callback
//! receives each page's content immediately so the caller can hand it to the
//! next pipeline stage without retaining all page text in memory.

use anyhow::{anyhow, Context, Result};
use lopdf::{Document, Object, ObjectId};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

/// Maximum decompressed PDF page-content/font data used by one text extraction.
/// This is a per-page safety bound, not an input PDF file-size limit.
pub const MAX_PAGE_DECOMPRESSED_BYTES: usize = 32 * 1024 * 1024;
/// Maximum encoded JPEG payload retained for a single image on one page.
pub const MAX_EMBEDDED_JPEG_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PageContentKind {
    /// Selectable text was found and no image XObject was found.
    DigitalText,
    /// An image XObject was found but no selectable text was found.
    /// This is an OCR candidate, not proof that the page is a scan.
    ImageBasedCandidate,
    /// Both selectable text and one or more image XObjects were found.
    MixedContent,
    /// Neither selectable text nor image XObjects were found.
    /// The page may be blank or contain vector-only content.
    NoExtractableText,
    /// Text or image inspection failed, so the page could not be classified.
    Uncertain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DocumentContentKind {
    Digital,
    ScannedCandidate,
    Mixed,
    Uncertain,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct PageGeometry {
    /// PDF user-space coordinates: [left, bottom, right, top].
    pub media_box: Option<[f64; 4]>,
    pub crop_box: Option<[f64; 4]>,
    /// Raw clockwise page rotation from the PDF page tree, in degrees.
    pub rotation_degrees: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PdfImageInfo {
    pub width: i64,
    pub height: i64,
    pub color_space: Option<String>,
    pub bits_per_component: Option<i64>,
    pub filters: Vec<String>,
    /// Indirect object identity used to match content-stream Do operators.
    #[serde(default)]
    pub object_id: Option<(u32, u16)>,
    /// Axis-aligned image bounds in PDF user-space points, when safely resolved.
    #[serde(default)]
    pub placement_pdf_points: Option<[f64; 4]>,
    /// False when a referenced image was found but its transform could not be represented safely.
    #[serde(default)]
    pub placement_supported: bool,
    /// Content-stream order for this XObject invocation.
    #[serde(default)]
    pub reading_order: u32,
    /// Original JPEG stream bytes when the image uses DCTDecode. Other PDF
    /// image encodings are left metadata-only until their colour/predictor
    /// decoding can be performed without changing source pixels.
    #[serde(default)]
    pub encoded_jpeg: Option<Vec<u8>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractedPage {
    pub page_number: u32,
    pub content_kind: PageContentKind,
    /// None means extraction failed; Some("") means extraction succeeded
    /// but no selectable text was found.
    pub extracted_text: Option<String>,
    /// Positioned line-level text when the page uses supported text operators.
    /// None means the established text-only fallback must be used.
    pub positioned_text: Option<Vec<crate::engine::positioned_text::PositionedTextLine>>,
    pub geometry: PageGeometry,
    pub images: Vec<PdfImageInfo>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PageInspectionSummary {
    pub page_number: u32,
    pub content_kind: PageContentKind,
    pub text_character_count: Option<usize>,
    pub image_count: usize,
    pub geometry: PageGeometry,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PdfInspectionSummary {
    pub source_path: PathBuf,
    pub file_size_bytes: u64,
    pub pdf_version: String,
    pub page_count: usize,
    pub document_kind: DocumentContentKind,
    pub pages: Vec<PageInspectionSummary>,
    pub warnings: Vec<String>,
}

/// Loads one PDF and visits its pages in PDF page-tree order.
///
/// The callback receives one page at a time. It can write the text into a
/// temporary document model or pass it to the next conversion stage. The
/// inspection summary deliberately stores counts/metadata, not page text.
///
/// No OCR is performed here. Image-only pages are marked as OCR candidates;
/// vector-only/empty pages are left uncertain rather than incorrectly called
/// scanned pages.
pub fn inspect_pdf<F>(path: &Path, on_page: F) -> Result<PdfInspectionSummary>
where
    F: FnMut(ExtractedPage) -> Result<()>,
{
    inspect_pdf_with_progress(path, on_page, |_, _| {})
}

pub fn inspect_pdf_with_progress<F, P>(path: &Path, mut on_page: F, mut on_progress: P) -> Result<PdfInspectionSummary>
where
    F: FnMut(ExtractedPage) -> Result<()>,
    P: FnMut(usize, usize),
{
    if !path.is_file() {
        return Err(anyhow!("PDF file does not exist or is not a file: {}", path.display()));
    }

    let metadata = fs::metadata(path)
        .with_context(|| format!("Could not read PDF file metadata: {}", path.display()))?;
    let document = Document::load(path)
        .with_context(|| {
            format!(
                "Could not open PDF '{}'. The file may be damaged, unsupported or password-protected.",
                path.display()
            )
        })?;

    let page_map = document.get_pages();
    if page_map.is_empty() {
        return Err(anyhow!("The PDF contains no readable pages: {}", path.display()));
    }

    let mut page_summaries = Vec::with_capacity(page_map.len());
    let mut document_warnings = Vec::new();

    let total_pages = page_map.len();
    for (page_index, (page_number, page_id)) in page_map.into_iter().enumerate() {
        let mut page_warnings = Vec::new();

        let extracted_text = match document.extract_text_with_limit(
            &[page_number],
            MAX_PAGE_DECOMPRESSED_BYTES,
        ) {
            Ok(text) => Some(text),
            Err(error) => {
                page_warnings.push(format!(
                    "Text extraction failed on page {page_number}: {error}"
                ));
                None
            }
        };

        // A broken text layer extracts as gibberish, so read the page with OCR.
        let extracted_text = if has_undecodable_font(&document, page_id) {
            page_warnings.push(format!(
                "Page {page_number} has a font whose text cannot be decoded; its text layer was ignored and the page is read with OCR."
            ));
            None
        } else {
            extracted_text
        };

        let geometry = inspect_page_geometry(&document, page_id, &mut page_warnings);
        let image_invocations = inspect_image_invocations(
            &document,
            page_id,
            geometry.rotation_degrees,
            &mut page_warnings,
        );
        let images = match document.get_page_images(page_id) {
            Ok(images) => {
                let mut output = Vec::new();
                let mut fallback_order = 0u32;
                for image in images {
                    let filters = image.filters.unwrap_or_default();
                    let encoded_jpeg = if filters.iter().any(|filter| filter == "DCTDecode")
                        && image.content.len() <= MAX_EMBEDDED_JPEG_BYTES
                    {
                        Some(image.content.to_vec())
                    } else {
                        None
                    };
                    if filters.iter().any(|filter| filter == "DCTDecode")
                        && image.content.len() > MAX_EMBEDDED_JPEG_BYTES
                    {
                        page_warnings.push(format!(
                            "An embedded JPEG on page {page_number} exceeded the {} MiB extraction limit and was not copied.",
                            MAX_EMBEDDED_JPEG_BYTES / (1024 * 1024)
                        ));
                    }
                    let object_id = image.id;
                    let mut placements = image_invocations.get(&object_id).cloned().unwrap_or_default();
                    if placements.is_empty() {
                        // Retain one conservative inline instance when this image
                        // could not be resolved in the page content stream.
                        placements.push((u32::MAX - fallback_order, None));
                        fallback_order = fallback_order.saturating_add(1);
                    }
                    let mut first_instance = true;
                    for (reading_order, placement) in placements {
                        let placement_pdf_points = placement;
                        let placement_supported = placement_pdf_points.is_some();
                        if !first_instance {
                            page_warnings.push(format!(
                                "PDF image XObject {:?} is reused on page {page_number}; an additional invocation is retained as a separate image instance.",
                                object_id
                            ));
                        }
                        output.push(PdfImageInfo {
                            width: image.width,
                            height: image.height,
                            color_space: image.color_space.clone(),
                            bits_per_component: image.bits_per_component,
                            filters: filters.clone(),
                            object_id: Some(object_id),
                            placement_pdf_points,
                            placement_supported,
                            // Keep the JPEG payload once per source XObject. Later
                            // invocations refer to the same object ID and reuse its
                            // relationship during DOCX package generation.
                            encoded_jpeg: if first_instance { encoded_jpeg.clone() } else { None },
                            reading_order,
                        });
                        first_instance = false;
                    }
                }
                output
            }
            Err(error) => {
                page_warnings.push(format!(
                    "Image inspection failed on page {page_number}: {error}"
                ));
                Vec::new()
            }
        };
        let mut images = images;
        images.sort_by_key(|image| image.reading_order);

        let positioned_text = if extracted_text.as_deref().is_some_and(|text| !text.trim().is_empty())
            && geometry.rotation_degrees.unwrap_or(0).rem_euclid(360) == 0
        {
            match crate::engine::positioned_text::extract_positioned_text(
                &document,
                page_id,
                MAX_PAGE_DECOMPRESSED_BYTES,
            ) {
                Ok(lines) => {
                    let positioned_plain = lines.iter().map(|line| line.text.as_str()).collect::<Vec<_>>().join("\n");
                    let fallback_plain = extracted_text.as_deref().unwrap_or_default();
                    let normalize = |value: &str| value.split_whitespace().collect::<Vec<_>>().join(" ");
                    if normalize(&positioned_plain) == normalize(fallback_plain) {
                        Some(lines)
                    } else {
                        page_warnings.push("Position-aware extraction did not match the standard text extraction; retained the standard text-only fallback.".to_string());
                        None
                    }
                }
                Err(error) => {
                    page_warnings.push(format!("Position-aware extraction was unavailable; retained standard text extraction: {error}"));
                    None
                }
            }
        } else if extracted_text.as_deref().is_some_and(|text| !text.trim().is_empty())
            && geometry.rotation_degrees.unwrap_or(0).rem_euclid(360) != 0
        {
            page_warnings.push("Position-aware extraction is deferred for rotated PDF pages; retained standard text extraction.".to_string());
            None
        } else {
            None
        };
        let content_kind = classify_page(extracted_text.as_deref(), images.len());

        let text_character_count = extracted_text
            .as_ref()
            .map(|text| text.chars().count());

        let summary = PageInspectionSummary {
            page_number,
            content_kind,
            text_character_count,
            image_count: images.len(),
            geometry: geometry.clone(),
            warnings: page_warnings.clone(),
        };

        on_page(ExtractedPage {
            page_number,
            content_kind,
            extracted_text,
            positioned_text,
            geometry,
            images,
            warnings: page_warnings,
        })?;

        if !summary.warnings.is_empty() {
            document_warnings.extend(
                summary.warnings.iter().map(|warning| {
                    format!("Page {}: {warning}", summary.page_number)
                }),
            );
        }
        page_summaries.push(summary);
        on_progress(page_index + 1, total_pages);
    }

    let document_kind = classify_document(&page_summaries);
    let pdf_version = document.version.clone();

    Ok(PdfInspectionSummary {
        source_path: path.to_path_buf(),
        file_size_bytes: metadata.len(),
        pdf_version,
        page_count: page_summaries.len(),
        document_kind,
        pages: page_summaries,
        warnings: document_warnings,
    })
}


/// Resolves image XObject invocations from the page content stream. The
/// resulting rectangles are conservative axis-aligned bounds in PDF points.
/// Rotated, sheared, malformed or unresolved invocations are omitted so the
/// DOCX writer can retain its documented fallback instead of guessing.
/// Returns each image XObject's ordered invocation rectangles. A missing
/// rectangle is preserved as an explicit inline-fallback instance rather than
/// dropping a repeated placement or pretending its coordinates are known.
fn inspect_image_invocations(
    document: &Document,
    page_id: ObjectId,
    rotation_degrees: Option<i64>,
    warnings: &mut Vec<String>,
) -> HashMap<ObjectId, Vec<(u32, Option<[f64; 4]>)>> {
    if rotation_degrees.unwrap_or(0).rem_euclid(360) != 0 {
        warnings.push("Exact image placement is deferred for rotated PDF pages; image invocations use the inline fallback.".into());
        return HashMap::new();
    }

    let mut resources = lopdf::Dictionary::new();
    match document.get_page_resources(page_id) {
        Ok((direct, referenced)) => {
            if let Some(value) = direct {
                resources = value.clone();
            } else if let Some(resource_id) = referenced.first() {
                if let Ok(value) = document.get_dictionary(*resource_id) {
                    resources = value.clone();
                }
            }
        }
        Err(error) => warnings.push(format!("Image placement resources could not be resolved: {error}")),
    }

    let content_bytes = match document.get_page_content_with_limit(page_id, MAX_PAGE_DECOMPRESSED_BYTES) {
        Ok(bytes) => bytes,
        Err(error) => {
            warnings.push(format!("Image placement content could not be decoded within the page limit: {error}"));
            return HashMap::new();
        }
    };

    let mut result = HashMap::new();
    let mut next_reading_order = 0u32;
    let mut visited_forms = HashSet::new();
    let mut budget = MAX_PAGE_DECOMPRESSED_BYTES;
    walk_xobject_content(
        document,
        &content_bytes,
        &resources,
        [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        0,
        &mut visited_forms,
        &mut budget,
        &mut next_reading_order,
        &mut result,
        warnings,
    );
    result
}

/// Walks page and Form XObject content with cumulative transforms. Recursion,
/// decompressed bytes and operator count are bounded to keep hostile PDFs from
/// consuming unbounded memory or CPU on low-memory machines.
fn walk_xobject_content(
    document: &Document,
    bytes: &[u8],
    resources: &lopdf::Dictionary,
    initial_ctm: [f64; 6],
    depth: usize,
    visited_forms: &mut HashSet<ObjectId>,
    remaining_bytes: &mut usize,
    next_reading_order: &mut u32,
    output: &mut HashMap<ObjectId, Vec<(u32, Option<[f64; 4]>)>>,
    warnings: &mut Vec<String>,
) {
    const MAX_FORM_DEPTH: usize = 16;
    const MAX_OPERATIONS: usize = 100_000;
    if depth > MAX_FORM_DEPTH || bytes.len() > *remaining_bytes {
        warnings.push("Nested Form XObject traversal exceeded its safety limit; unresolved images use the inline fallback.".into());
        return;
    }
    *remaining_bytes -= bytes.len();

    let content = match lopdf::content::Content::decode(bytes) {
        Ok(content) => content,
        Err(error) => {
            warnings.push(format!("An XObject content stream could not be decoded: {error}"));
            return;
        }
    };
    if content.operations.len() > MAX_OPERATIONS {
        warnings.push("An XObject content stream exceeded the operator safety limit.".into());
        return;
    }

    let mut xobjects: HashMap<Vec<u8>, ObjectId> = HashMap::new();
    collect_page_xobjects(document, resources, &mut xobjects);
    let mut ctm = initial_ctm;
    let mut stack = Vec::new();

    for operation in content.operations {
        match operation.operator.as_str() {
            "q" => stack.push(ctm),
            "Q" => {
                if let Some(saved) = stack.pop() {
                    ctm = saved;
                } else {
                    warnings.push("Unbalanced PDF graphics-state restore encountered while reading image placement.".into());
                }
            }
            "cm" if operation.operands.len() == 6 => {
                let values = operation.operands.iter()
                    .map(lopdf::Object::as_float_f64)
                    .collect::<lopdf::Result<Vec<_>>>();
                match values {
                    Ok(v) if v.iter().all(|value| value.is_finite()) => {
                        ctm = multiply_pdf_matrices(ctm, [v[0], v[1], v[2], v[3], v[4], v[5]]);
                    }
                    _ => {
                        ctm = [f64::NAN; 6];
                        warnings.push("A malformed PDF cm transform prevented exact image placement.".into());
                    }
                }
            }
            "cm" => {
                ctm = [f64::NAN; 6];
                warnings.push("A PDF cm operator with an invalid operand count prevented exact image placement.".into());
            }
            "Do" if operation.operands.len() == 1 => {
                let Ok(name) = operation.operands[0].as_name() else { continue };
                let Some(object_id) = xobjects.get(name).copied() else { continue };
                let Ok(object) = document.get_object(object_id) else { continue };
                let Ok(stream) = object.as_stream() else { continue };
                let subtype = stream.dict.get(b"Subtype").and_then(Object::as_name).unwrap_or_default();
                if subtype == b"Image" {
                    output.entry(object_id).or_default().push((
                        *next_reading_order,
                        transform_unit_square(ctm),
                    ));
                    *next_reading_order = next_reading_order.saturating_add(1);
                } else if subtype == b"Form" {
                    if !visited_forms.insert(object_id) {
                        warnings.push("A cyclic or repeated Form XObject reference was skipped during nested image traversal.".into());
                        continue;
                    }
                    let form_bytes = match stream.decompressed_content() {
                        Ok(value) => value,
                        Err(error) => {
                            warnings.push(format!("A Form XObject content stream could not be decompressed: {error}"));
                            visited_forms.remove(&object_id);
                            continue;
                        }
                    };
                    let form_matrix = match stream.dict.get(b"Matrix") {
                        Ok(Object::Array(values)) if values.len() == 6 => {
                            let parsed = values.iter().map(Object::as_float_f64).collect::<lopdf::Result<Vec<_>>>();
                            match parsed {
                                Ok(v) if v.iter().all(|value| value.is_finite()) =>
                                    [v[0], v[1], v[2], v[3], v[4], v[5]],
                                _ => [f64::NAN; 6],
                            }
                        }
                        Ok(_) => [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
                        Err(_) => [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
                    };
                    let mut form_resources = resources.clone();
                    if let Ok(value) = stream.dict.get(b"Resources") {
                        match value {
                            Object::Dictionary(dictionary) => form_resources = dictionary.clone(),
                            Object::Reference(id) => {
                                if let Ok(dictionary) = document.get_dictionary(*id) {
                                    form_resources = dictionary.clone();
                                }
                            }
                            _ => warnings.push("A Form XObject had malformed resources; inherited resources were used.".into()),
                        }
                    }
                    walk_xobject_content(
                        document,
                        &form_bytes,
                        &form_resources,
                        multiply_pdf_matrices(ctm, form_matrix),
                        depth + 1,
                        visited_forms,
                        remaining_bytes,
                        next_reading_order,
                        output,
                        warnings,
                    );
                    visited_forms.remove(&object_id);
                }
            }
            _ => {}
        }
    }
    if !stack.is_empty() {
        warnings.push("Unbalanced PDF graphics-state save encountered while reading image placement.".into());
    }
}

fn collect_page_xobjects(
    document: &Document,
    resources: &lopdf::Dictionary,
    output: &mut HashMap<Vec<u8>, ObjectId>,
) {
    let Ok(xobjects) = resources.get(b"XObject") else { return };
    let xobjects = match xobjects {
        Object::Dictionary(dictionary) => Some(dictionary),
        Object::Reference(id) => document.get_dictionary(*id).ok(),
        _ => None,
    };
    let Some(xobjects) = xobjects else { return };
    for (name, value) in xobjects.iter() {
        if let Ok(id) = value.as_reference() {
            if document.get_object(id)
                .and_then(Object::as_stream)
                .and_then(|stream| stream.dict.get(b"Subtype"))
                .and_then(Object::as_name)
                .is_ok_and(|subtype| subtype == b"Image" || subtype == b"Form")
            {
                output.insert(name.clone(), id);
            }
        }
    }
}

/// Concatenates PDF affine matrices using the PDF content-stream convention.
fn multiply_pdf_matrices(left: [f64; 6], right: [f64; 6]) -> [f64; 6] {
    [
        left[0] * right[0] + left[2] * right[1],
        left[1] * right[0] + left[3] * right[1],
        left[0] * right[2] + left[2] * right[3],
        left[1] * right[2] + left[3] * right[3],
        left[0] * right[4] + left[2] * right[5] + left[4],
        left[1] * right[4] + left[3] * right[5] + left[5],
    ]
}

fn transform_unit_square(matrix: [f64; 6]) -> Option<[f64; 4]> {
    if matrix.iter().any(|value| !value.is_finite()) {
        return None;
    }
    // Word's page-relative anchor currently represents axis-aligned images.
    // Do not claim exact placement for rotation or shear.
    if matrix[1].abs() > 0.001 || matrix[2].abs() > 0.001
        || matrix[0] <= 0.0 || matrix[3] <= 0.0
    {
        return None;
    }
    let x1 = matrix[4];
    let y1 = matrix[5];
    let x2 = matrix[0] + matrix[4];
    let y2 = matrix[3] + matrix[5];
    let left = x1.min(x2);
    let bottom = y1.min(y2);
    let right = x1.max(x2);
    let top = y1.max(y2);
    if right - left <= 0.0 || top - bottom <= 0.0 {
        return None;
    }
    Some([left, bottom, right, top])
}

/// Identity-encoded composite fonts carry glyph numbers, not characters. They
/// are only readable through a usable ToUnicode map.
fn has_undecodable_font(document: &Document, page_id: lopdf::ObjectId) -> bool {
    let Ok(fonts) = document.get_page_fonts(page_id) else {
        return false;
    };
    fonts.values().any(|font| {
        let name = |key: &[u8]| font.get(key).and_then(lopdf::Object::as_name).ok();
        name(b"Subtype") == Some(b"Type0".as_slice())
            && matches!(name(b"Encoding"), Some(value) if value == b"Identity-H" || value == b"Identity-V")
            && !matches!(font.get_font_encoding(document), Ok(lopdf::Encoding::UnicodeMapEncoding(_)))
    })
}

fn classify_page(text: Option<&str>, image_count: usize) -> PageContentKind {
    match text {
        None => PageContentKind::Uncertain,
        Some(text) if text.trim().is_empty() => {
            if image_count > 0 {
                PageContentKind::ImageBasedCandidate
            } else {
                PageContentKind::NoExtractableText
            }
        }
        Some(_) if image_count > 0 => PageContentKind::MixedContent,
        Some(_) => PageContentKind::DigitalText,
    }
}

fn classify_document(pages: &[PageInspectionSummary]) -> DocumentContentKind {
    if pages.is_empty() {
        return DocumentContentKind::Uncertain;
    }

    if pages.iter().any(|page| page.content_kind == PageContentKind::MixedContent) {
        return DocumentContentKind::Mixed;
    }

    let digital = pages.iter().any(|page| page.content_kind == PageContentKind::DigitalText);
    let image_candidate = pages
        .iter()
        .any(|page| page.content_kind == PageContentKind::ImageBasedCandidate);

    match (digital, image_candidate) {
        (true, true) => DocumentContentKind::Mixed,
        (true, false)
            if pages.iter().all(|page| {
                matches!(
                    page.content_kind,
                    PageContentKind::DigitalText | PageContentKind::NoExtractableText
                )
            }) =>
        {
            DocumentContentKind::Digital
        }
        (false, true)
            if pages
                .iter()
                .all(|page| page.content_kind == PageContentKind::ImageBasedCandidate) =>
        {
            DocumentContentKind::ScannedCandidate
        }
        _ => DocumentContentKind::Uncertain,
    }
}

fn inspect_page_geometry(
    document: &Document,
    page_id: ObjectId,
    warnings: &mut Vec<String>,
) -> PageGeometry {
    let media_box = match inherited_page_attribute(document, page_id, b"MediaBox") {
        Ok(Some(object)) => match parse_rectangle(document, &object) {
            Ok(Some(rectangle)) => Some(rectangle),
            Ok(None) => {
                warnings.push("The page MediaBox is missing or malformed.".into());
                None
            }
            Err(error) => {
                warnings.push(format!("The page MediaBox could not be read: {error}"));
                None
            }
        },
        Ok(None) => {
            warnings.push("The page tree does not provide a MediaBox.".into());
            None
        }
        Err(error) => {
            warnings.push(format!("The page MediaBox could not be resolved: {error}"));
            None
        }
    };

    let crop_box = match inherited_page_attribute(document, page_id, b"CropBox") {
        Ok(Some(object)) => match parse_rectangle(document, &object) {
            Ok(Some(rectangle)) => Some(rectangle),
            Ok(None) => {
                warnings.push("The page CropBox is malformed; MediaBox will be used.".into());
                media_box
            }
            Err(error) => {
                warnings.push(format!(
                    "The page CropBox could not be read; MediaBox will be used: {error}"
                ));
                media_box
            }
        },
        Ok(None) => media_box,
        Err(error) => {
            warnings.push(format!(
                "The page CropBox could not be resolved; MediaBox will be used: {error}"
            ));
            media_box
        }
    };

    let rotation_degrees = match inherited_page_attribute(document, page_id, b"Rotate") {
        Ok(Some(object)) => match document.dereference(&object) {
            Ok((_, value)) => match value.as_i64() {
                Ok(rotation) => Some(rotation),
                Err(_) => {
                    warnings.push("The page rotation value is not an integer.".into());
                    None
                }
            },
            Err(error) => {
                warnings.push(format!("The page rotation value could not be resolved: {error}"));
                None
            }
        },
        Ok(None) => Some(0),
        Err(error) => {
            warnings.push(format!("The page rotation could not be resolved: {error}"));
            None
        }
    };

    PageGeometry {
        media_box,
        crop_box,
        rotation_degrees,
    }
}

/// Resolves an inheritable page-tree property without recursing indefinitely
/// if a malformed PDF contains a parent-reference cycle.
fn inherited_page_attribute(
    document: &Document,
    page_id: ObjectId,
    key: &[u8],
) -> lopdf::Result<Option<Object>> {
    let mut current = page_id;
    let mut visited = HashSet::new();

    loop {
        if !visited.insert(current) {
            return Err(lopdf::Error::ReferenceCycle(current));
        }

        let node = document.get_dictionary(current)?;
        if let Ok(value) = node.get(key) {
            match document.dereference(value) {
                Ok((_, Object::Null)) | Err(lopdf::Error::ObjectNotFound(_)) => {}
                Ok(_) => return Ok(Some(value.clone())),
                Err(error) => return Err(error),
            }
        }

        match node.get(b"Parent") {
            Err(_) | Ok(Object::Null) => return Ok(None),
            Ok(parent) => current = parent.as_reference()?,
        }
    }
}

fn parse_rectangle(document: &Document, object: &Object) -> Result<Option<[f64; 4]>> {
    let (_, resolved) = document.dereference(object)?;
    let Object::Array(values) = resolved else {
        return Ok(None);
    };
    if values.len() != 4 {
        return Ok(None);
    }

    let mut coordinates = [0.0_f64; 4];
    for (index, value) in values.iter().enumerate() {
        let (_, resolved_value) = document.dereference(value)?;
        coordinates[index] = resolved_value.as_float_f64()?;
    }
    Ok(Some(coordinates))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::{
        content::{Content, Operation},
        dictionary,
        Dictionary, Object, Stream,
    };
    use std::fs;

    fn build_test_pdf(path: &Path, include_text: bool, include_image: bool, rotation: i64) {
        let mut document = Document::with_version("1.5");
        let pages_id = document.new_object_id();

        let mut resources = Dictionary::new();
        if include_text {
            let font_id = document.add_object(dictionary! {
                "Type" => "Font",
                "Subtype" => "Type1",
                "BaseFont" => "Courier",
                "FirstChar" => 0,
                "Widths" => vec![600.into(); 256],
            });
            let mut fonts = Dictionary::new();
            fonts.set("F1", font_id);
            resources.set("Font", fonts);
        }

        if include_image {
            let image_id = document.add_object(Stream::new(
                dictionary! {
                    "Type" => "XObject",
                    "Subtype" => "Image",
                    "Width" => 2,
                    "Height" => 2,
                    "ColorSpace" => "DeviceRGB",
                    "BitsPerComponent" => 8,
                    "Filter" => "DCTDecode",
                },
                vec![0xFF, 0xD8, 0x11, 0x22, 0xFF, 0xD9],
            ));
            let mut xobjects = Dictionary::new();
            xobjects.set("Im1", image_id);
            resources.set("XObject", xobjects);
        }

        let resources_id = document.add_object(resources);
        let mut operations = Vec::new();

        if include_text {
            operations.extend([
                Operation::new("BT", vec![]),
                Operation::new("Tf", vec!["F1".into(), 12.into()]),
                Operation::new("Td", vec![72.into(), 720.into()]),
                Operation::new("Tj", vec![Object::string_literal("Hello PDF")]),
                Operation::new("ET", vec![]),
            ]);
        }

        if include_image {
            operations.extend([
                Operation::new("q", vec![]),
                Operation::new(
                    "cm",
                    vec![10.into(), 0.into(), 0.into(), 10.into(), 10.into(), 10.into()],
                ),
                Operation::new("Do", vec!["Im1".into()]),
                Operation::new("Q", vec![]),
            ]);
        }

        let content_id = document.add_object(Stream::new(
            dictionary! {},
            Content { operations }.encode().unwrap(),
        ));

        let page_id = document.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_id,
        });

        let pages = dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1,
            "Resources" => resources_id,
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            "Rotate" => rotation,
        };
        document.objects.insert(pages_id, Object::Dictionary(pages));

        let catalog_id = document.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        document.trailer.set("Root", catalog_id);
        document.save(path).unwrap();
    }

    fn temporary_pdf(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "pdf-converter-{label}-{}.pdf",
            uuid::Uuid::new_v4()
        ))
    }

    #[test]
    fn extracts_selectable_text_and_inherited_page_geometry() {
        let path = temporary_pdf("digital");
        build_test_pdf(&path, true, false, 90);

        let mut captured_text = String::new();
        let summary = inspect_pdf(&path, |page| {
            captured_text = page.extracted_text.unwrap_or_default();
            assert_eq!(page.content_kind, PageContentKind::DigitalText);
            Ok(())
        }).unwrap();

        assert!(captured_text.contains("Hello PDF"));
        assert_eq!(summary.page_count, 1);
        assert_eq!(summary.document_kind, DocumentContentKind::Digital);
        assert_eq!(summary.pages[0].geometry.media_box, Some([0.0, 0.0, 595.0, 842.0]));
        assert_eq!(summary.pages[0].geometry.crop_box, Some([0.0, 0.0, 595.0, 842.0]));
        assert_eq!(summary.pages[0].geometry.rotation_degrees, Some(90));

        fs::remove_file(path).unwrap();
    }

    #[test]
    fn identifies_an_image_only_page_as_an_ocr_candidate() {
        let path = temporary_pdf("image-only");
        build_test_pdf(&path, false, true, 90);

        let summary = inspect_pdf(&path, |page| {
            assert_eq!(page.content_kind, PageContentKind::ImageBasedCandidate);
            assert_eq!(page.images.len(), 1);
            assert_eq!(page.images[0].width, 2);
            assert_eq!(page.images[0].height, 2);
            assert_eq!(page.images[0].encoded_jpeg.as_deref(), Some(&[0xFF, 0xD8, 0x11, 0x22, 0xFF, 0xD9][..]));
            assert!(!page.images[0].placement_supported, "rotated pages must use the safe fallback");
            Ok(())
        }).unwrap();

        assert_eq!(summary.document_kind, DocumentContentKind::ScannedCandidate);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn identifies_a_page_with_text_and_an_image_as_mixed() {
        let path = temporary_pdf("mixed");
        build_test_pdf(&path, true, true, 90);

        let summary = inspect_pdf(&path, |page| {
            assert_eq!(page.content_kind, PageContentKind::MixedContent);
            assert!(page.extracted_text.unwrap_or_default().contains("Hello PDF"));
            Ok(())
        }).unwrap();

        assert_eq!(summary.document_kind, DocumentContentKind::Mixed);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn identity_font_without_unicode_map_is_not_trusted() {
        use lopdf::{dictionary, Object};
        let mut document = Document::with_version("1.5");
        let font = document.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type0", "BaseFont" => "NoMap", "Encoding" => "Identity-H",
        });
        let page = document.add_object(dictionary! {
            "Type" => "Page",
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => Object::Reference(font) } },
        });
        assert!(has_undecodable_font(&document, page));
    }

    #[test]
    fn missing_input_path_returns_a_clear_error() {
        let path = temporary_pdf("missing");
        let result = inspect_pdf(&path, |_| Ok(()));
        assert!(result.is_err());
    }
    #[test]
    fn extracts_pdf_text_line_origin_when_page_uses_supported_geometry() {
        let path = temporary_pdf("positioned");
        build_test_pdf(&path, true, false, 0);

        let mut positioned = None;
        let summary = inspect_pdf(&path, |page| {
            positioned = page.positioned_text;
            Ok(())
        }).unwrap();

        let lines = positioned.expect("supported horizontal text should have positions");
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "Hello PDF");
        assert_eq!(lines[0].x, 72.0);
        assert_eq!(lines[0].y, 720.0);
        assert_eq!(lines[0].font_size_points, 12.0);
        assert!(summary.warnings.is_empty());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn rotated_page_keeps_text_fallback_without_claiming_positions() {
        let path = temporary_pdf("rotated-position-fallback");
        build_test_pdf(&path, true, false, 90);

        let mut captured = None;
        inspect_pdf(&path, |page| {
            assert!(page.positioned_text.is_none());
            assert!(page.warnings.iter().any(|warning| warning.contains("rotated PDF pages")));
            captured = page.extracted_text;
            Ok(())
        }).unwrap();

        assert!(captured.unwrap_or_default().contains("Hello PDF"));
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn extracts_page_relative_image_placement_for_supported_transform() {
        let path = temporary_pdf("image-placement");
        build_test_pdf(&path, false, true, 0);

        let summary = inspect_pdf(&path, |page| {
            assert_eq!(page.images.len(), 1);
            assert!(page.images[0].placement_supported);
            assert_eq!(page.images[0].placement_pdf_points, Some([10.0, 10.0, 20.0, 20.0]));
            Ok(())
        }).unwrap();

        assert!(summary.pages[0].warnings.is_empty());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn records_repeated_image_xobject_invocations_in_content_order() {
        let mut document = Document::with_version("1.5");
        let pages_id = document.new_object_id();
        let image_id = document.add_object(Stream::new(dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => 2,
            "Height" => 3,
            "ColorSpace" => "DeviceRGB",
            "BitsPerComponent" => 8,
            "Filter" => "DCTDecode",
        }, vec![0xFF, 0xD8, 0x11, 0x22, 0xFF, 0xD9]));
        let resources = dictionary! {
            "XObject" => dictionary! { "Im1" => image_id },
        };
        let content_id = document.add_object(Stream::new(dictionary! {}, Content {
            operations: vec![
                Operation::new("q", vec![]),
                Operation::new("cm", vec![10.into(), 0.into(), 0.into(), 10.into(), 10.into(), 20.into()]),
                Operation::new("Do", vec![Object::Name(b"Im1".to_vec())]),
                Operation::new("Q", vec![]),
                Operation::new("q", vec![]),
                Operation::new("cm", vec![20.into(), 0.into(), 0.into(), 20.into(), 40.into(), 50.into()]),
                Operation::new("Do", vec![Object::Name(b"Im1".to_vec())]),
                Operation::new("Q", vec![]),
            ],
        }.encode().unwrap()));
        let page_id = document.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_id,
            "Resources" => resources,
        });
        document.objects.insert(pages_id, Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        }));

        let mut warnings = Vec::new();
        let placements = inspect_image_invocations(&document, page_id, Some(0), &mut warnings);
        assert_eq!(
            placements.get(&image_id),
            Some(&vec![
                (0, Some([10.0, 20.0, 20.0, 30.0])),
                (1, Some([40.0, 50.0, 60.0, 70.0])),
            ])
        );
        assert!(warnings.is_empty());
    }

    #[test]
    fn image_transform_rejects_rotation_and_shear() {
        assert_eq!(
            transform_unit_square([0.0, 1.0, -1.0, 0.0, 50.0, 60.0]),
            None
        );
        assert_eq!(
            transform_unit_square([1.0, 0.25, 0.0, 1.0, 0.0, 0.0]),
            None
        );
        assert_eq!(
            transform_unit_square([-10.0, 0.0, 0.0, 20.0, 5.0, 7.0]),
            None
        );
        assert_eq!(
            transform_unit_square([10.0, 0.0, 0.0, 20.0, 5.0, 7.0]),
            Some([5.0, 7.0, 15.0, 27.0])
        );
    }


    #[test]
    fn resolves_image_placement_inside_nested_form_xobject() {
        let mut document = Document::with_version("1.5");
        let pages_id = document.new_object_id();
        let image_id = document.add_object(Stream::new(dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => 2,
            "Height" => 2,
            "ColorSpace" => "DeviceRGB",
            "BitsPerComponent" => 8,
            "Filter" => "DCTDecode",
        }, vec![0xFF, 0xD8, 0x11, 0x22, 0xFF, 0xD9]));

        let form_resources = dictionary! {
            "XObject" => dictionary! { "ImNested" => image_id },
        };
        let form_id = document.add_object(Stream::new(dictionary! {
            "Type" => "XObject",
            "Subtype" => "Form",
            "BBox" => vec![0.into(), 0.into(), 100.into(), 100.into()],
            "Matrix" => vec![2.into(), 0.into(), 0.into(), 2.into(), 5.into(), 5.into()],
            "Resources" => form_resources,
        }, Content {
            operations: vec![
                Operation::new("q", vec![]),
                Operation::new("cm", vec![1.into(), 0.into(), 0.into(), 1.into(), 10.into(), 10.into()]),
                Operation::new("Do", vec![Object::Name(b"ImNested".to_vec())]),
                Operation::new("Q", vec![]),
            ],
        }.encode().unwrap()));

        let page_resources = dictionary! {
            "XObject" => dictionary! { "Fm1" => form_id },
        };
        let content_id = document.add_object(Stream::new(dictionary! {}, Content {
            operations: vec![
                Operation::new("q", vec![]),
                Operation::new("cm", vec![1.into(), 0.into(), 0.into(), 1.into(), 100.into(), 100.into()]),
                Operation::new("Do", vec![Object::Name(b"Fm1".to_vec())]),
                Operation::new("Q", vec![]),
            ],
        }.encode().unwrap()));
        let page_id = document.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_id,
            "Resources" => page_resources,
        });
        document.objects.insert(pages_id, Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        }));

        let mut warnings = Vec::new();
        let placements = inspect_image_invocations(&document, page_id, Some(0), &mut warnings);
        assert_eq!(
            placements.get(&image_id),
            Some(&vec![(0, Some([125.0, 125.0, 127.0, 127.0]))])
        );
        assert!(warnings.is_empty(), "{warnings:?}");
    }

}

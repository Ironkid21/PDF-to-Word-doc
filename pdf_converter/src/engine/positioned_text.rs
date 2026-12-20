//! Conservative extraction of selectable PDF text with line and glyph geometry.
//!
//! The extractor uses lopdf's font encodings (including ToUnicode CMaps) and
//! records decoded per-code positions with measured horizontal advances.
//! Unsupported font encodings and non-horizontal text matrices retain the
//! established text-only fallback instead of emitting guessed geometry.

use anyhow::{anyhow, Context, Result};
use lopdf::{content::Content, Document, Encoding, Object, ObjectId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PositionedTextGlyph {
    /// Unicode text decoded from one PDF character code (may contain multiple Unicode scalars).
    pub text: String,
    /// Start point in PDF user space.
    pub x: f64,
    pub y: f64,
    /// Signed horizontal advance in PDF user-space points.
    pub advance_x: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PositionedTextLine {
    pub text: String,
    /// PDF user-space coordinates, measured from the page's bottom-left origin.
    pub x: f64,
    /// Baseline origin in PDF user space.
    pub y: f64,
    /// Effective font height in PDF points.
    pub font_size_points: f32,
    /// DeviceGray, DeviceRGB or DeviceCMYK non-stroking text colour, converted to RGB.
    #[serde(default)]
    pub color_rgb: Option<[u8; 3]>,
    /// PDF BaseFont/PostScript name when present.
    #[serde(default)]
    pub font_family: Option<String>,
    /// Inferred only from explicit PDF font naming conventions.
    #[serde(default)]
    pub bold: bool,
    /// Inferred only from explicit PDF font naming conventions.
    #[serde(default)]
    pub italic: bool,
    #[serde(default)]
    pub width_points: Option<f64>,
    /// Per-character positions in source content-stream order.
    #[serde(default)]
    pub glyphs: Vec<PositionedTextGlyph>,
}

#[derive(Debug, Clone, Default)]
struct FontMetadata {
    family: Option<String>,
    bold: bool,
    italic: bool,
}

fn font_metadata(font: &lopdf::Dictionary) -> FontMetadata {
    let raw_name = font.get(b"BaseFont").ok()
        .and_then(|object| object.as_name().ok())
        .map(|name| String::from_utf8_lossy(name).into_owned());
    let family = raw_name.map(|name| {
        let stripped = name.rsplit_once('+')
            .filter(|(prefix, _)| prefix.len() == 6 && prefix.bytes().all(|b| b.is_ascii_uppercase()))
            .map(|(_, suffix)| suffix)
            .unwrap_or(&name);
        stripped.replace('-', " ")
    });
    let normalized = family.as_deref().unwrap_or_default().to_ascii_lowercase();
    FontMetadata {
        family,
        bold: ["bold", "black", "heavy", "demi", "semibold"].iter().any(|part| normalized.contains(part)),
        italic: normalized.contains("italic") || normalized.contains("oblique"),
    }
}

#[derive(Debug, Clone, Copy)]
struct TextState {
    /// Current text matrix (advanced by every text-showing operator).
    matrix: [f64; 6],
    /// Text line matrix (changed only by Tm, Td, TD and T*).
    line_matrix: [f64; 6],
    font_size: f64,
    leading: f64,
    fill_color: Option<[u8; 3]>,
    character_spacing: f64,
    word_spacing: f64,
    horizontal_scaling: f64,
}

impl Default for TextState {
    fn default() -> Self {
        Self { matrix: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], line_matrix: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], font_size: 0.0, leading: 0.0, fill_color: None, character_spacing: 0.0, word_spacing: 0.0, horizontal_scaling: 1.0 }
    }
}

impl TextState {
    /// Applies Td/TD/T* to the text line matrix, then resets the text matrix to it.
    fn translate_line(&mut self, tx: f64, ty: f64) {
        let [a, b, c, d, e, f] = self.line_matrix;
        self.line_matrix[4] = tx * a + ty * c + e;
        self.line_matrix[5] = tx * b + ty * d + f;
        self.matrix = self.line_matrix;
    }

    /// Applies a text-space horizontal displacement to the current text matrix only.
    fn advance_text(&mut self, tx: f64) {
        let [a, b, _, _, e, f] = self.matrix;
        self.matrix[4] = tx * a + e;
        self.matrix[5] = tx * b + f;
    }

    fn set_text_matrix(&mut self, matrix: [f64; 6]) {
        self.matrix = matrix;
        self.line_matrix = matrix;
    }

    fn line_height(&self) -> f64 {
        self.font_size * self.matrix[2].hypot(self.matrix[3])
    }

    fn horizontal_baseline(&self) -> bool {
        let [a, b, c, d, _, _] = self.matrix;
        a.is_finite() && b.is_finite() && c.is_finite() && d.is_finite()
            && b.abs() <= 1e-6 && c.abs() <= 1e-6
            && a.abs() > 1e-9 && d.abs() > 1e-9
    }
}

fn floats<const N: usize>(operands: &[Object]) -> Option<[f64; N]> {
    if operands.len() != N { return None; }
    let mut values = [0.0; N];
    for (value, operand) in values.iter_mut().zip(operands) {
        *value = operand.as_float_f64().ok()?;
    }
    Some(values)
}

/// Converts PDF DeviceGray, DeviceRGB and DeviceCMYK non-stroking colours to RGB.
fn parse_non_stroking_color(operator: &str, operands: &[Object]) -> Result<[u8; 3]> {
    let values = match operator {
        "g" => floats::<1>(operands).map(|v| v.to_vec()),
        "rg" => floats::<3>(operands).map(|v| v.to_vec()),
        "k" => floats::<4>(operands).map(|v| v.to_vec()),
        _ => None,
    }.ok_or_else(|| anyhow!("PDF {operator} colour operator has invalid operands"))?;
    if values.iter().any(|value| !value.is_finite() || !(0.0..=1.0).contains(value)) {
        return Err(anyhow!("PDF {operator} colour components must be finite values between 0 and 1"));
    }
    let rgb = match operator {
        "g" => [values[0], values[0], values[0]],
        "rg" => [values[0], values[1], values[2]],
        "k" => [
            (1.0 - values[0]) * (1.0 - values[3]),
            (1.0 - values[1]) * (1.0 - values[3]),
            (1.0 - values[2]) * (1.0 - values[3]),
        ],
        _ => unreachable!(),
    };
    Ok(rgb.map(|component| (component * 255.0).round() as u8))
}

#[derive(Debug, Clone)]
struct SimpleFontMetrics { widths: [Option<f64>; 256] }

#[derive(Debug, Clone)]
struct CidFontMetrics {
    widths: BTreeMap<u32, f64>,
    default_width: f64,
}

#[derive(Debug, Clone)]
enum FontMetrics {
    Simple(SimpleFontMetrics),
    IdentityH(CidFontMetrics),
}

fn simple_font_metrics(font: &lopdf::Dictionary, document: &Document) -> Option<SimpleFontMetrics> {
    let subtype = font.get(b"Subtype").ok()?.as_name().ok()?;
    if subtype != b"Type1" && subtype != b"TrueType" && subtype != b"MMType1" && subtype != b"Type3" { return None; }
    let first = usize::try_from(font.get(b"FirstChar").ok()?.as_i64().ok()?).ok()?;
    let widths = font.get_deref(b"Widths", document).ok()?.as_array().ok()?;
    let mut result = [None; 256];
    for (offset, object) in widths.iter().enumerate() {
        let code = first.checked_add(offset)?;
        if code > 255 { break; }
        let value = object.as_float_f64().ok()?;
        if !value.is_finite() || value < 0.0 { return None; }
        result[code] = Some(value);
    }
    if let Ok(descriptor) = font.get_deref(b"FontDescriptor", document).and_then(Object::as_dict) {
        if let Ok(missing) = descriptor.get(b"MissingWidth").and_then(Object::as_float_f64) {
            if missing.is_finite() && missing >= 0.0 {
                for width in &mut result { if width.is_none() { *width = Some(missing); } }
            }
        }
    }
    Some(SimpleFontMetrics { widths: result })
}

/// Supports the unambiguous Identity-H mapping where each two-byte character
/// code is the CID used by the single descendant CIDFont.
fn identity_h_cid_metrics(font: &lopdf::Dictionary, document: &Document) -> Option<CidFontMetrics> {
    if font.get(b"Subtype").ok()?.as_name().ok()? != b"Type0" { return None; }
    if font.get(b"Encoding").ok()?.as_name().ok()? != b"Identity-H" { return None; }
    // Require ToUnicode so the same two-byte codes used for CID metrics are
    // also decoded to trustworthy text by lopdf.
    font.get_deref(b"ToUnicode", document).ok()?.as_stream().ok()?;
    let descendants = font.get_deref(b"DescendantFonts", document).ok()?.as_array().ok()?;
    if descendants.len() != 1 { return None; }
    let (_, descendant) = document.dereference(&descendants[0]).ok()?;
    let cid_font = descendant.as_dict().ok()?;
    let subtype = cid_font.get(b"Subtype").ok()?.as_name().ok()?;
    if subtype != b"CIDFontType0" && subtype != b"CIDFontType2" { return None; }
    let default_width = match cid_font.get(b"DW").and_then(Object::as_float_f64) {
        Ok(value) if value.is_finite() && value >= 0.0 => value,
        Ok(_) => return None,
        Err(_) => 1000.0,
    };
    let mut widths = BTreeMap::new();
    if let Ok(array) = cid_font.get_deref(b"W", document).and_then(Object::as_array) {
        let mut index = 0;
        while index < array.len() {
            let first_cid = u32::try_from(array[index].as_i64().ok()?).ok()?;
            index += 1;
            let next = array.get(index)?;
            if let Ok(values) = next.as_array() {
                index += 1;
                for (offset, item) in values.iter().enumerate() {
                    let cid = first_cid.checked_add(offset as u32)?;
                    let width = item.as_float_f64().ok()?;
                    if !width.is_finite() || width < 0.0 { return None; }
                    widths.insert(cid, width);
                }
            } else {
                let last_cid = u32::try_from(next.as_i64().ok()?).ok()?;
                let width = array.get(index + 1)?.as_float_f64().ok()?;
                if last_cid < first_cid || !width.is_finite() || width < 0.0 { return None; }
                if last_cid - first_cid > 65_535 { return None; }
                for cid in first_cid..=last_cid { widths.insert(cid, width); }
                index += 2;
            }
        }
    }
    Some(CidFontMetrics { widths, default_width })
}

fn font_metrics(font: &lopdf::Dictionary, document: &Document) -> Option<FontMetrics> {
    simple_font_metrics(font, document).map(FontMetrics::Simple)
        .or_else(|| identity_h_cid_metrics(font, document).map(FontMetrics::IdentityH))
}

fn measure_string_advance(bytes: &[u8], metrics: &FontMetrics, state: TextState) -> Result<f64> {
    let mut advance = 0.0;
    match metrics {
        FontMetrics::Simple(simple) => {
            for code in bytes {
                let glyph = simple.widths[*code as usize].ok_or_else(|| anyhow!("PDF simple font width is unavailable"))?;
                advance += glyph * state.font_size / 1000.0 + state.character_spacing;
                if *code == 32 { advance += state.word_spacing; }
            }
        }
        FontMetrics::IdentityH(cid) => {
            if bytes.len() % 2 != 0 {
                return Err(anyhow!("Identity-H PDF text contains an incomplete two-byte character code"));
            }
            for pair in bytes.chunks_exact(2) {
                let code = u16::from_be_bytes([pair[0], pair[1]]) as u32;
                let glyph = cid.widths.get(&code).copied().unwrap_or(cid.default_width);
                advance += glyph * state.font_size / 1000.0 + state.character_spacing;
                if code == 32 { advance += state.word_spacing; }
            }
        }
    }
    Ok(advance * state.horizontal_scaling)
}

fn append_decoded(
    output: &mut String,
    encoding: &Encoding<'_>,
    metrics: &FontMetrics,
    state: &mut TextState,
    operands: &[Object],
    width: &mut f64,
    glyphs: &mut Vec<PositionedTextGlyph>,
) -> Result<()> {
    for operand in operands {
        match operand {
            Object::String(bytes, _) => {
                let code_width = match metrics {
                    FontMetrics::Simple(_) => 1,
                    FontMetrics::IdentityH(_) => 2,
                };
                if bytes.len() % code_width != 0 {
                    return Err(anyhow!("PDF text string ends with an incomplete encoded character"));
                }
                for code in bytes.chunks_exact(code_width) {
                    let mut decoded = String::new();
                    encoding.write_to_string(code, &mut decoded)?;
                    let advance = measure_string_advance(code, metrics, *state)?;
                    glyphs.push(PositionedTextGlyph {
                        text: decoded.clone(),
                        x: state.matrix[4],
                        y: state.matrix[5],
                        advance_x: advance * state.matrix[0],
                    });
                    output.push_str(&decoded);
                    *width += advance;
                    state.advance_text(advance);
                }
            },
            Object::Array(items) => {
                for item in items {
                    match item {
                        Object::String(_, _) => append_decoded(output, encoding, metrics, state, std::slice::from_ref(item), width, glyphs)?,
                        Object::Integer(value) => {
                            let adjustment = -(*value as f64) * state.font_size / 1000.0 * state.horizontal_scaling;
                            *width += adjustment;
                            state.advance_text(adjustment);
                        }
                        Object::Real(value) if value.is_finite() => {
                            let adjustment = -*value * state.font_size / 1000.0 * state.horizontal_scaling;
                            *width += adjustment;
                            state.advance_text(adjustment);
                        }
                        _ => return Err(anyhow!("Invalid PDF TJ array item")),
                    }
                }
            }
            Object::Integer(_) | Object::Real(_) => {}
            _ => return Err(anyhow!("Unsupported operand in PDF text-showing operator")),
        }
    }
    Ok(())
}

/// Extracts decoded text and its line origin for a single page.
///
/// The function is intentionally all-or-nothing: if a page uses an unsupported
/// font/operator or rotated text matrix, it returns an error so the caller can
/// keep lopdf's established text-only result without mixing partial geometry.
pub fn extract_positioned_text(
    document: &Document,
    page_id: ObjectId,
    max_decompressed_bytes: usize,
) -> Result<Vec<PositionedTextLine>> {
    let fonts = document.get_page_fonts(page_id)
        .context("Could not resolve PDF page fonts for positioned extraction")?;
    let mut encodings: BTreeMap<Vec<u8>, Encoding<'_>> = BTreeMap::new();
    for (name, font) in &fonts {
        let encoding = font.get_font_encoding_with_limit(document, max_decompressed_bytes)
            .with_context(|| format!("Could not decode PDF font '{}'", String::from_utf8_lossy(&name)))?;
        encodings.insert(name.clone(), encoding);
    }

    let content_bytes = document.get_page_content_with_limit(page_id, max_decompressed_bytes)
        .context("Could not read bounded PDF page content")?;
    let content = Content::decode(&content_bytes)
        .context("Could not decode PDF page content operators")?;

    let mut state = TextState::default();
    let mut active_encoding: Option<&Encoding<'_>> = None;
    let mut active_font: Option<FontMetadata> = None;
    let mut active_metrics: Option<FontMetrics> = None;
    let mut current_width = 0.0_f64;
    let mut current_glyphs = Vec::new();
    let mut lines = Vec::new();
    let mut current_text = String::new();
    let mut in_text_object = false;
    // PDF q/Q saves and restores the non-stroking colour as part of graphics state.
    let mut fill_color_stack: Vec<Option<[u8; 3]>> = Vec::new();
    let mut current_origin: Option<(f64, f64)> = None;

    let finish_line = |text: &mut String,
                       origin: &mut Option<(f64, f64)>,
                       lines: &mut Vec<PositionedTextLine>,
                       state: TextState,
                       active_font: Option<&FontMetadata>,
                       width: &mut f64,
                       glyphs: &mut Vec<PositionedTextGlyph>| {
        if !text.is_empty() {
            if let Some((x, y)) = *origin {
                lines.push(PositionedTextLine {
                    text: std::mem::take(text),
                    x,
                    y,
                    font_size_points: state.line_height().max(state.font_size).max(0.0) as f32,
                    color_rgb: state.fill_color,
                    font_family: active_font.and_then(|font| font.family.clone()),
                    bold: active_font.is_some_and(|font| font.bold),
                    italic: active_font.is_some_and(|font| font.italic),
                    width_points: Some(*width * state.matrix[0].abs()),
                    glyphs: std::mem::take(glyphs),
                });
            } else {
                text.clear();
            }
        }
        *origin = None;
        *width = 0.0;
        glyphs.clear();
    };

    for operation in &content.operations {
        match operation.operator.as_ref() {
            "BT" => {
                finish_line(&mut current_text, &mut current_origin, &mut lines, state, active_font.as_ref(), &mut current_width, &mut current_glyphs);
                let fill_color = state.fill_color;
                state = TextState::default();
                state.fill_color = fill_color;
                current_origin = None;
                in_text_object = true;
            }
            "ET" => {
                finish_line(&mut current_text, &mut current_origin, &mut lines, state, active_font.as_ref(), &mut current_width, &mut current_glyphs);
                in_text_object = false;
            }
            "Tf" => {
                if !current_text.is_empty() {
                    return Err(anyhow!("A PDF text line changes font mid-line; mixed-font spans are not yet supported"));
                }
                let font_name = operation.operands.first()
                    .ok_or_else(|| anyhow!("PDF Tf operator is missing its font name"))?
                    .as_name()
                    .context("PDF Tf font name is malformed")?;
                state.font_size = operation.operands.get(1)
                    .ok_or_else(|| anyhow!("PDF Tf operator is missing its font size"))?
                    .as_float_f64()
                    .context("PDF Tf font size is malformed")?;
                active_encoding = Some(encodings.get(font_name)
                    .ok_or_else(|| anyhow!("PDF text uses an unresolved font encoding"))?);
                let font = fonts.get(font_name)
                    .ok_or_else(|| anyhow!("PDF text uses an unresolved font dictionary"))?;
                active_font = Some(font_metadata(font));
                active_metrics = font_metrics(font, document);
            }
            "TL" => {
                state.leading = operation.operands.first()
                    .ok_or_else(|| anyhow!("PDF TL operator is missing its leading"))?
                    .as_float_f64()?;
            }
            "Tm" => {
                let matrix = floats::<6>(&operation.operands)
                    .ok_or_else(|| anyhow!("PDF Tm operator has invalid operands"))?;
                if !state.horizontal_baseline() && !current_text.is_empty() {
                    return Err(anyhow!("Rotated or skewed PDF text matrix is not yet position-safe"));
                }
                finish_line(&mut current_text, &mut current_origin, &mut lines, state, active_font.as_ref(), &mut current_width, &mut current_glyphs);
                state.set_text_matrix(matrix);
            }
            "Td" | "TD" => {
                let [tx, ty] = floats::<2>(&operation.operands)
                    .ok_or_else(|| anyhow!("PDF Td/TD operator has invalid operands"))?;
                if operation.operator == "TD" { state.leading = -ty; }
                state.translate_line(tx, ty);
                finish_line(&mut current_text, &mut current_origin, &mut lines, state, active_font.as_ref(), &mut current_width, &mut current_glyphs);
            }
            "T*" => {
                state.translate_line(0.0, -state.leading);
                finish_line(&mut current_text, &mut current_origin, &mut lines, state, active_font.as_ref(), &mut current_width, &mut current_glyphs);
            }
            "Tj" | "TJ" => {
                let encoding = active_encoding
                    .ok_or_else(|| anyhow!("PDF text is shown before a supported Tf font selection"))?;
                if !state.horizontal_baseline() {
                    return Err(anyhow!("Rotated or skewed PDF text matrix is not yet position-safe"));
                }
                if current_origin.is_none() {
                    current_origin = Some((state.matrix[4], state.matrix[5]));
                }
                append_decoded(&mut current_text, encoding, active_metrics.as_ref().ok_or_else(|| anyhow!("PDF font has no supported horizontal width metrics"))?, &mut state, &operation.operands, &mut current_width, &mut current_glyphs)?;
            }
            "'" => {
                state.translate_line(0.0, -state.leading);
                finish_line(&mut current_text, &mut current_origin, &mut lines, state, active_font.as_ref(), &mut current_width, &mut current_glyphs);
                let encoding = active_encoding
                    .ok_or_else(|| anyhow!("PDF quote operator has no active font encoding"))?;
                current_origin = Some((state.matrix[4], state.matrix[5]));
                append_decoded(&mut current_text, encoding, active_metrics.as_ref().ok_or_else(|| anyhow!("PDF font has no supported simple-font widths"))?, &mut state, &operation.operands, &mut current_width, &mut current_glyphs)?;
            }
            "\"" => {
                state.translate_line(0.0, -state.leading);
                finish_line(&mut current_text, &mut current_origin, &mut lines, state, active_font.as_ref(), &mut current_width, &mut current_glyphs);
                let encoding = active_encoding
                    .ok_or_else(|| anyhow!("PDF double-quote operator has no active font encoding"))?;
                state.word_spacing = operation.operands.get(0).ok_or_else(|| anyhow!("PDF double-quote operator is missing word spacing"))?.as_float_f64()?;
                state.character_spacing = operation.operands.get(1).ok_or_else(|| anyhow!("PDF double-quote operator is missing character spacing"))?.as_float_f64()?;
                let string = operation.operands.get(2)
                    .ok_or_else(|| anyhow!("PDF double-quote operator is missing its string"))?;
                current_origin = Some((state.matrix[4], state.matrix[5]));
                append_decoded(&mut current_text, encoding, active_metrics.as_ref().ok_or_else(|| anyhow!("PDF font has no supported simple-font widths"))?, &mut state, std::slice::from_ref(string), &mut current_width, &mut current_glyphs)?;
            }
            // Graphics-state transforms and text rise still affect placement and remain
            // unsupported. Horizontal scaling and character/word spacing are
            // modelled in the simple-font advance calculation.
            "cm" | "q" | "Q" | "Ts" if in_text_object => {
                return Err(anyhow!("PDF graphics transform or text rise affects positioned text"));
            }
            "cm" | "Ts" => {}
            "q" if !in_text_object => fill_color_stack.push(state.fill_color),
            "Q" if !in_text_object => {
                state.fill_color = fill_color_stack.pop()
                    .ok_or_else(|| anyhow!("PDF graphics-state restore has no matching save"))?;
            }
            // Custom colour spaces are not decoded yet. Clear the colour rather
            // than carrying a stale Device colour into the output.
            "cs" | "sc" | "scn" => {
                if !current_text.is_empty() {
                    return Err(anyhow!("A PDF text line uses an unsupported custom fill colour"));
                }
                state.fill_color = None;
            }
            // Non-stroking colour operators control the fill colour used by
            // ordinary PDF text rendering. A mid-line colour change is kept on
            // the conservative text-only path rather than mis-styling the line.
            "g" | "rg" | "k" => {
                if !current_text.is_empty() {
                    return Err(anyhow!("A PDF text line changes fill colour mid-line; exact styled spans are not yet supported"));
                }
                state.fill_color = Some(parse_non_stroking_color(
                    operation.operator.as_ref(),
                    &operation.operands,
                )?);
            }
            // PDF text-state operators that affect horizontal glyph advance.
            "Tz" => {
                let value = operation.operands.first().ok_or_else(|| anyhow!("PDF Tz is missing its value"))?.as_float_f64()?;
                if !value.is_finite() { return Err(anyhow!("PDF Tz is not finite")); }
                state.horizontal_scaling = value / 100.0;
            }
            "Tc" => state.character_spacing = operation.operands.first().ok_or_else(|| anyhow!("PDF Tc is missing its value"))?.as_float_f64()?,
            "Tw" => state.word_spacing = operation.operands.first().ok_or_else(|| anyhow!("PDF Tw is missing its value"))?.as_float_f64()?,
            _ => {}
        }
    }
    finish_line(&mut current_text, &mut current_origin, &mut lines, state, active_font.as_ref(), &mut current_width, &mut current_glyphs);
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_font_family_and_style_hints_from_subset_font_name() {
        let mut font = lopdf::Dictionary::new();
        font.set("Type", Object::Name(b"Font".to_vec()));
        font.set("BaseFont", Object::Name(b"ABCDEF+Arial-BoldItalic".to_vec()));
        let metadata = font_metadata(&font);
        assert_eq!(metadata.family.as_deref(), Some("Arial BoldItalic"));
        assert!(metadata.bold);
        assert!(metadata.italic);
    }

    #[test]
    fn does_not_infer_font_style_without_explicit_name_markers() {
        let mut font = lopdf::Dictionary::new();
        font.set("Type", Object::Name(b"Font".to_vec()));
        font.set("BaseFont", Object::Name(b"LiberationSans".to_vec()));
        let metadata = font_metadata(&font);
        assert_eq!(metadata.family.as_deref(), Some("LiberationSans"));
        assert!(!metadata.bold);
        assert!(!metadata.italic);
    }

    #[test]
    fn converts_device_gray_to_rgb() {
        let color = parse_non_stroking_color("g", &[Object::Real(0.5)]).unwrap();
        assert_eq!(color, [128, 128, 128]);
    }

    #[test]
    fn preserves_device_rgb_components() {
        let color = parse_non_stroking_color("rg", &[
            Object::Real(1.0), Object::Real(0.25), Object::Real(0.0),
        ]).unwrap();
        assert_eq!(color, [255, 64, 0]);
    }

    #[test]
    fn converts_device_cmyk_to_rgb() {
        let color = parse_non_stroking_color("k", &[
            Object::Real(0.0), Object::Real(1.0), Object::Real(1.0), Object::Real(0.0),
        ]).unwrap();
        assert_eq!(color, [255, 0, 0]);
    }

    #[test]
    fn rejects_out_of_range_color_components() {
        assert!(parse_non_stroking_color("g", &[Object::Real(1.5)]).is_err());
    }

    #[test]
    fn text_state_translation_respects_text_matrix() {
        let mut state = TextState::default();
        state.set_text_matrix([1.0, 0.0, 0.0, 1.0, 12.0, 40.0]);
        state.translate_line(8.0, -5.0);
        assert_eq!(state.matrix[4], 20.0);
        assert_eq!(state.matrix[5], 35.0);
    }

    #[test]
    fn text_showing_advances_text_matrix_but_not_text_line_matrix() {
        let mut state = TextState::default();
        state.set_text_matrix([1.0, 0.0, 0.0, 1.0, 10.0, 20.0]);
        state.advance_text(7.5);
        assert_eq!(state.matrix[4], 17.5);
        assert_eq!(state.line_matrix[4], 10.0);
        state.translate_line(0.0, -12.0);
        assert_eq!(state.matrix[4], 10.0);
        assert_eq!(state.matrix[5], 8.0);
        assert_eq!(state.line_matrix, state.matrix);
    }

    #[test]
    fn text_state_rejects_rotated_or_skewed_baselines() {
        let state = TextState { matrix: [0.0, 1.0, -1.0, 0.0, 10.0, 20.0], ..TextState::default() };
        assert!(!state.horizontal_baseline());
    }

    #[test]
    fn text_state_accepts_horizontal_baselines() {
        let state = TextState { matrix: [1.0, 0.0, 0.0, 1.0, 10.0, 20.0], ..TextState::default() };
        assert!(state.horizontal_baseline());
    }
    #[test]
    fn measures_simple_font_glyph_advances_with_pdf_spacing_and_scaling() {
        let document = Document::with_version("1.7");
        let mut font = lopdf::Dictionary::new();
        font.set("Subtype", Object::Name(b"Type1".to_vec()));
        font.set("FirstChar", Object::Integer(65));
        font.set("Widths", Object::Array(vec![Object::Integer(500), Object::Integer(600)]));
        let metrics = simple_font_metrics(&font, &document).unwrap();
        let state = TextState { font_size: 10.0, character_spacing: 1.0, word_spacing: 2.0, horizontal_scaling: 0.5, ..TextState::default() };
        let advance = measure_string_advance(b"AB", &FontMetrics::Simple(metrics), state).unwrap();
        assert!((advance - 6.5).abs() < 1e-9);
    }

    #[test]
    fn measures_identity_h_cid_widths_and_default_width() {
        let mut document = Document::with_version("1.7");
        let descendant_id = document.add_object(lopdf::Dictionary::from_iter([
            (b"Type".to_vec(), Object::Name(b"Font".to_vec())),
            (b"Subtype".to_vec(), Object::Name(b"CIDFontType2".to_vec())),
            (b"DW".to_vec(), Object::Integer(1000)),
            (b"W".to_vec(), Object::Array(vec![
                Object::Integer(1),
                Object::Array(vec![Object::Integer(500), Object::Integer(600)]),
                Object::Integer(10),
                Object::Integer(12),
                Object::Integer(750),
            ])),
        ]));
        let to_unicode_id = document.add_object(lopdf::Stream::new(lopdf::Dictionary::new(), Vec::new()));
        let mut font = lopdf::Dictionary::new();
        font.set("Type", "Font");
        font.set("Subtype", "Type0");
        font.set("Encoding", "Identity-H");
        font.set("ToUnicode", to_unicode_id);
        font.set("DescendantFonts", vec![Object::Reference(descendant_id)]);
        let metrics = font_metrics(&font, &document).unwrap();
        let state = TextState {
            font_size: 10.0,
            character_spacing: 1.0,
            horizontal_scaling: 0.5,
            ..TextState::default()
        };
        let advance = measure_string_advance(&[0, 1, 0, 3], &metrics, state).unwrap();
        assert!((advance - 8.5).abs() < 1e-9);
        let range_advance = measure_string_advance(&[0, 10, 0, 11], &metrics, TextState {
            font_size: 10.0, ..TextState::default()
        }).unwrap();
        assert!((range_advance - 15.0).abs() < 1e-9);
    }

    #[test]
    fn identity_h_metrics_reject_incomplete_character_codes() {
        let metrics = FontMetrics::IdentityH(CidFontMetrics {
            widths: BTreeMap::new(),
            default_width: 1000.0,
        });
        assert!(measure_string_advance(&[0x00], &metrics, TextState::default()).is_err());
    }

    #[test]
    fn extracts_per_character_positions_across_text_showing_and_line_moves() {
        use lopdf::{content::{Content, Operation}, dictionary, Stream};

        let mut document = Document::with_version("1.5");
        let pages_id = document.new_object_id();
        let font_id = document.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Courier",
            "Encoding" => "WinAnsiEncoding",
            "FirstChar" => 65,
            "Widths" => Object::Array(vec![500.into(), 600.into(), 700.into()]),
        });
        let resources_id = document.add_object(dictionary! {
            "Font" => dictionary! { "F1" => font_id },
        });
        let content = Content {
            operations: vec![
                Operation::new("BT", vec![]),
                Operation::new("Tf", vec!["F1".into(), 10.into()]),
                Operation::new("Tm", vec![1.into(), 0.into(), 0.into(), 1.into(), 100.into(), 200.into()]),
                Operation::new("Tj", vec![Object::string_literal("AB")]),
                Operation::new("Tj", vec![Object::string_literal("C")]),
                Operation::new("Td", vec![0.into(), (-20).into()]),
                Operation::new("Tj", vec![Object::string_literal("A")]),
                Operation::new("TL", vec![12.into()]),
                Operation::new("T*", vec![]),
                Operation::new("Tj", vec![Object::string_literal("B")]),
                Operation::new("ET", vec![]),
            ],
        };
        let content_id = document.add_object(Stream::new(dictionary! {}, content.encode().unwrap()));
        let page_id = document.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_id,
            "Resources" => resources_id,
        });
        document.objects.insert(pages_id, Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        }));
        let catalog_id = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        document.trailer.set("Root", catalog_id);

        let lines = extract_positioned_text(&document, page_id, 1_000_000).unwrap();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].text, "ABC");
        assert_eq!(lines[0].glyphs.len(), 3);
        assert_eq!(lines[0].glyphs[0].x, 100.0);
        assert_eq!(lines[0].glyphs[1].x, 105.0);
        assert_eq!(lines[0].glyphs[2].x, 111.0);
        assert_eq!(lines[0].glyphs[2].advance_x, 7.0);
        assert_eq!(lines[1].glyphs[0].x, 100.0);
        assert_eq!(lines[1].glyphs[0].y, 180.0);
        assert_eq!(lines[2].glyphs[0].x, 100.0);
        assert_eq!(lines[2].glyphs[0].y, 168.0);
    }

    #[test]
    fn simple_font_metrics_reject_type0_fonts() {
        let document = Document::with_version("1.7");
        let mut font = lopdf::Dictionary::new();
        font.set("Subtype", Object::Name(b"Type0".to_vec()));
        assert!(simple_font_metrics(&font, &document).is_none());
        assert!(font_metrics(&font, &document).is_none());
    }
}

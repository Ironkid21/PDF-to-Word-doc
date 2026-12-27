//! Keeps a scanned page looking like the original: the page picture stays as
//! the background, recognised text is erased from it and written back as
//! editable text at the same position. Unrecognised content stays visible.

use crate::engine::ocr::{OcrWordBox, WordStyle};
use anyhow::{Context, Result};
use image::{codecs::jpeg::JpegEncoder, Rgb, RgbImage};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path};

/// Words below this confidence stay in the picture instead of becoming text.
const MINIMUM_CONFIDENCE: f32 = 50.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScanLine {
    pub text: String,
    /// Points from the top-left corner of the page.
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub color: [u8; 3],
    /// Styled pieces of the line; empty for recognised (OCR) text.
    #[serde(default)]
    pub runs: Vec<(String, WordStyle)>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScanLayer {
    pub jpeg: Vec<u8>,
    pub width_points: f64,
    pub height_points: f64,
    pub lines: Vec<ScanLine>,
}

#[derive(Debug, Clone, Copy)]
struct PixelBox {
    left: u32,
    top: u32,
    right: u32,
    bottom: u32,
}

/// Groups words into line segments, splitting at wide gaps so that table
/// cells and columns keep their own horizontal position.
fn segments(words: &[OcrWordBox]) -> Vec<Vec<&OcrWordBox>> {
    let mut lines: BTreeMap<(u32, u32, u32), Vec<&OcrWordBox>> = BTreeMap::new();
    for word in words.iter().filter(|word| {
        word.confidence >= MINIMUM_CONFIDENCE
            && (word.confidence >= 100.0 || word.text.chars().any(char::is_alphanumeric))
    }) {
        lines.entry((word.block_number, word.paragraph_number, word.line_number)).or_default().push(word);
    }
    let mut result = Vec::new();
    for mut line in lines.into_values() {
        line.sort_by_key(|word| word.left);
        let mut current: Vec<&OcrWordBox> = Vec::new();
        for word in line {
            if current.last().is_some_and(|last| word.left - (last.left + last.width) > last.height * 3 / 2) {
                result.push(std::mem::take(&mut current));
            }
            current.push(word);
        }
        result.push(current);
    }
    result
}

/// Joins neighbouring words that share a style.
fn styled_runs(words: &[&OcrWordBox]) -> Vec<(String, WordStyle)> {
    let mut runs: Vec<(String, WordStyle)> = Vec::new();
    for word in words {
        let Some(style) = word.style else { return Vec::new() };
        match runs.last_mut() {
            Some((text, last)) if *last == style => {
                text.push(' ');
                text.push_str(&word.text);
            }
            _ => {
                if let Some((text, _)) = runs.last_mut() {
                    text.push(' ');
                }
                runs.push((word.text.clone(), style));
            }
        }
    }
    runs
}

fn distance(a: &Rgb<u8>, b: &Rgb<u8>) -> u32 {
    a.0.iter().zip(b.0).map(|(x, y)| u32::from(x.abs_diff(y))).sum()
}

/// Returns (background, ink) colours for a box.
fn colours(image: &RgbImage, area: PixelBox) -> (Rgb<u8>, Rgb<u8>) {
    let mut ring: [Vec<u8>; 3] = Default::default();
    for x in area.left..area.right {
        for y in [area.top, area.bottom - 1] {
            for (channel, values) in ring.iter_mut().enumerate() {
                values.push(image.get_pixel(x, y).0[channel]);
            }
        }
    }
    let background = Rgb(ring.map(|mut values| {
        values.sort_unstable();
        values.get(values.len() / 2).copied().unwrap_or(255)
    }));
    let mut sum = [0u64; 3];
    let mut count = 0u64;
    let farthest = (area.top..area.bottom)
        .flat_map(|y| (area.left..area.right).map(move |x| (x, y)))
        .map(|(x, y)| distance(image.get_pixel(x, y), &background))
        .max()
        .unwrap_or(0);
    for y in area.top..area.bottom {
        for x in area.left..area.right {
            let pixel = image.get_pixel(x, y);
            if farthest > 60 && distance(pixel, &background) * 3 >= farthest * 2 {
                (0..3).for_each(|channel| sum[channel] += u64::from(pixel.0[channel]));
                count += 1;
            }
        }
    }
    let ink = if count == 0 { Rgb([0, 0, 0]) } else { Rgb(sum.map(|value| (value / count) as u8)) };
    (background, ink)
}

pub fn build(image_path: &Path, words: &[OcrWordBox], page_width_points: f64) -> Result<ScanLayer> {
    let mut page = image::open(image_path).context("Could not reopen the rendered page")?.to_rgb8();
    let (width, height) = page.dimensions();
    let scale = page_width_points / f64::from(width.max(1));
    let mut lines = Vec::new();
    for segment in segments(words) {
        let left = segment.iter().map(|word| word.left).min().unwrap_or(0).max(0) as u32;
        let top = segment.iter().map(|word| word.top).min().unwrap_or(0).max(0) as u32;
        let right = segment.iter().map(|word| word.left + word.width).max().unwrap_or(0).max(0) as u32;
        let bottom = segment.iter().map(|word| word.top + word.height).max().unwrap_or(0).max(0) as u32;
        let area = PixelBox {
            left: left.saturating_sub(3),
            top: top.saturating_sub(3),
            right: (right + 3).min(width),
            bottom: (bottom + 3).min(height),
        };
        if area.right <= area.left + 1 || area.bottom <= area.top + 1 {
            continue;
        }
        let (background, ink) = colours(&page, area);
        for y in area.top..area.bottom {
            for x in area.left..area.right {
                page.put_pixel(x, y, background);
            }
        }
        lines.push(ScanLine {
            text: segment.iter().map(|word| word.text.as_str()).collect::<Vec<_>>().join(" "),
            x: f64::from(left) * scale,
            y: f64::from(top) * scale,
            width: f64::from(right.saturating_sub(left)) * scale,
            height: f64::from(bottom.saturating_sub(top)) * scale,
            color: ink.0,
            runs: styled_runs(&segment),
        });
    }
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, 80).encode_image(&page).context("Could not encode the page picture")?;
    Ok(ScanLayer { jpeg, width_points: page_width_points, height_points: f64::from(height) * scale, lines })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(left: i32, text: &str, confidence: f32) -> OcrWordBox {
        OcrWordBox { style: None, page_number: 1, block_number: 1, paragraph_number: 1, line_number: 1, word_number: 1,
                     left, top: 10, width: 40, height: 20, confidence, text: text.into() }
    }

    #[test]
    fn wide_gaps_split_cells_and_weak_words_stay_in_the_picture() {
        let words = [word(10, "Name", 90.0), word(55, "here", 90.0), word(400, "42", 90.0), word(500, "smudge", 10.0)];
        let found = segments(&words);
        assert_eq!(found.iter().map(Vec::len).collect::<Vec<_>>(), vec![2, 1]);
    }
}

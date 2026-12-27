//! Positions for pages that already contain text, read with PDFium.
//!
//! The words are handed to the same page builder used for scanned pages, so
//! every page keeps its graphics and gets editable text where it was.

use crate::engine::{
    ocr::{OcrWordBox, WordStyle},
    pdf_renderer::{PdfRenderOptions, PdfiumRenderer},
};
use anyhow::{Context, Result};
use std::{collections::HashMap, path::Path};

/// One character box in rendered-page pixels.
pub struct CharBox {
    pub character: char,
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub style: Option<WordStyle>,
}

/// Joins characters, in the order the PDF stores them, into words and lines.
pub fn words_from_chars(page_number: u32, characters: &[CharBox]) -> Vec<OcrWordBox> {
    let mut words: Vec<OcrWordBox> = Vec::new();
    let mut open = false;
    let mut line = 0u32;
    let mut previous: Option<(i32, i32, i32)> = None; // right, top, bottom
    for item in characters {
        if item.character.is_whitespace() || item.character.is_control() {
            open = false;
            continue;
        }
        let height = (item.bottom - item.top).max(1);
        let same_line = previous.is_some_and(|(right, top, bottom)| {
            let overlap = bottom.min(item.bottom) - top.max(item.top);
            overlap * 2 > height.min(bottom - top) && item.left >= right - height
        });
        if !same_line {
            line += 1;
            open = false;
        } else if previous.is_some_and(|(right, _, _)| item.left - right > height / 3) {
            open = false;
        }
        match words.last_mut() {
            Some(word) if open => {
                let right = (word.left + word.width).max(item.right);
                let bottom = (word.top + word.height).max(item.bottom);
                word.left = word.left.min(item.left);
                word.top = word.top.min(item.top);
                word.width = right - word.left;
                word.height = bottom - word.top;
                word.text.push(item.character);
            }
            _ => words.push(OcrWordBox {
                style: item.style,
                page_number, block_number: 1, paragraph_number: 1, line_number: line,
                word_number: words.len() as u32 + 1, left: item.left, top: item.top,
                width: (item.right - item.left).max(1), height, confidence: 100.0,
                text: item.character.to_string(),
            }),
        }
        open = true;
        previous = Some((item.right, item.top, item.bottom));
    }
    words
}

pub fn read_words(
    renderer: &PdfiumRenderer,
    path: &Path,
    password: Option<&str>,
    options: PdfRenderOptions,
) -> Result<HashMap<u32, Vec<OcrWordBox>>> {
    let document = renderer.open(path, password)?;
    let mut pages = HashMap::new();
    for (index, page) in document.pages().iter().enumerate() {
        let number = u32::try_from(index + 1).context("Too many pages")?;
        let config = options.config_for(page.width().value, page.height().value);
        let Ok(text) = page.text() else { continue };
        let mut characters = Vec::new();
        for character in text.chars().iter() {
            let (Some(value), Ok(bounds)) = (character.unicode_char(), character.loose_bounds()) else { continue };
            let (Ok(a), Ok(b)) = (
                page.points_to_pixels(bounds.left(), bounds.top(), &config),
                page.points_to_pixels(bounds.right(), bounds.bottom(), &config),
            ) else { continue };
            let name = character.font_name();
            let weight = format!("{:?}", character.font_weight());
            let color = character.fill_color()
                .map_or([0, 0, 0], |value| [value.red(), value.green(), value.blue()]);
            let style = WordStyle {
                size_points: character.scaled_font_size().value,
                bold: ["Bold", "Black", "Heavy"].iter().any(|key| name.contains(key))
                    || ["600", "700", "800", "900"].iter().any(|key| weight.contains(key)),
                italic: character.font_is_italic() || name.contains("Italic") || name.contains("Oblique"),
                color,
            };
            characters.push(CharBox {
                style: (style.size_points >= 1.0).then_some(style),
                character: value,
                left: a.0.min(b.0), top: a.1.min(b.1),
                right: a.0.max(b.0), bottom: a.1.max(b.1),
            });
        }
        pages.insert(number, words_from_chars(number, &characters));
    }
    Ok(pages)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn characters_become_words_and_lines() {
        let at = |character: char, left: i32, top: i32| CharBox { character, left, top, right: left + 10, bottom: top + 20, style: None };
        let characters = [at('a', 0, 0), at('b', 10, 0), at('c', 40, 0), at('d', 0, 30)];
        let words = words_from_chars(1, &characters);
        assert_eq!(words.iter().map(|w| (w.text.as_str(), w.line_number)).collect::<Vec<_>>(),
                   vec![("ab", 1), ("c", 1), ("d", 2)]);
    }
}

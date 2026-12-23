//! Sentence segmentation for Color_Table.
//!
//! The splitter treats a full stop as a sentence boundary only when it is
//! followed by whitespace or the end of the input. It avoids common false
//! boundaries such as decimal values, version numbers, common abbreviations,
//! initials and ellipses. Character-level TextStyle data is retained in the
//! resulting sentence spans.

use crate::engine::document_model::{TextSpan, TextStyle};

#[derive(Debug, Clone)]
struct StyledChar {
    character: char,
    style: TextStyle,
}

/// Splits a sequence of styled text spans into sentence spans, preserving
/// character formatting and the full-stop punctuation that ends each sentence.
///
/// The source spans are concatenated exactly as supplied. Callers that combine
/// independent PDF text blocks should insert an intentional separator span
/// between blocks before calling this function.
pub fn split_styled_spans_into_sentences(spans: &[TextSpan]) -> Vec<Vec<TextSpan>> {
    let mut sentences = Vec::new();
    for_each_styled_sentence(spans, |sentence| {
        sentences.push(sentence);
        Ok::<(), std::convert::Infallible>(())
    }).expect("infallible sentence collector");
    sentences
}

/// Segments styled text and delivers one sentence at a time.
///
/// The character scan remains page-scoped so abbreviations and decimal/version
/// checks retain their existing look-ahead behaviour, but completed sentence
/// span vectors are released immediately after the callback. DOCX generation
/// can therefore write rows without retaining every sentence in a dense page.
pub fn for_each_styled_sentence<F, E>(spans: &[TextSpan], mut on_sentence: F) -> Result<(), E>
where
    F: FnMut(Vec<TextSpan>) -> Result<(), E>,
{
    let characters = spans
        .iter()
        .flat_map(|span| {
            span.text.chars().map(move |character| StyledChar {
                character,
                style: span.style.clone(),
            })
        })
        .collect::<Vec<_>>();

    if characters.is_empty() {
        return Ok(());
    }

    let mut sentence_start = 0usize;
    for index in 0..characters.len() {
        let is_boundary = match characters[index].character {
            '.' => is_sentence_full_stop(&characters, index),
            '?' | '!' | '؟' | '۔' | '।' | '॥' => is_spaced_terminator(&characters, index),
            '。' | '！' | '？' => !characters.get(index + 1)
                .is_some_and(|next| matches!(next.character, '。' | '！' | '？')),
            _ => false,
        };
        if !is_boundary || index < sentence_start {
            continue;
        }

        // Closing quotes and brackets belong to the sentence they close.
        let mut end = index;
        while characters.get(end + 1).is_some_and(|next| is_closer(next.character)) {
            end += 1;
        }
        let sentence = build_spans(&characters[sentence_start..=end]);
        if !spans_are_whitespace_only(&sentence) {
            on_sentence(sentence)?;
        }
        sentence_start = end + 1;

        // Keep whitespace outside the previous sentence attached to the next
        // sentence. This avoids leading spaces on table rows.
        while sentence_start < characters.len()
            && characters[sentence_start].character.is_whitespace()
        {
            sentence_start += 1;
        }
    }

    if sentence_start < characters.len() {
        let remainder = build_spans(&characters[sentence_start..]);
        if !spans_are_whitespace_only(&remainder) {
            on_sentence(remainder)?;
        }
    }

    Ok(())
}

fn is_closer(character: char) -> bool {
    matches!(character, '"' | '\'' | ')' | ']' | '}' | '”' | '’' | '»' | '」' | '』' | '）')
}

/// Terminators that need following whitespace, and must not be followed by a
/// lowercase word (as in `"Why?" he asked`).
fn is_spaced_terminator(characters: &[StyledChar], index: usize) -> bool {
    let mut after = index + 1;
    while characters.get(after).is_some_and(|value| is_closer(value.character)) {
        after += 1;
    }
    if characters.get(after).is_some_and(|value| !value.character.is_whitespace()) {
        return false;
    }
    while characters.get(after).is_some_and(|value| value.character.is_whitespace()) {
        after += 1;
    }
    !characters.get(after).is_some_and(|value| value.character.is_lowercase())
}

fn is_sentence_full_stop(characters: &[StyledChar], index: usize) -> bool {
    let previous = index.checked_sub(1).and_then(|i| characters.get(i));
    let next = characters.get(index + 1);

    // Don't split decimal numbers, IP-like numeric components or version
    // notation such as 2.5 and 1.2.3.
    if previous.is_some_and(|value| value.character.is_ascii_digit())
        && next.is_some_and(|value| value.character.is_ascii_digit())
    {
        return false;
    }

    // Ellipses are kept together; only the final dot can end the sentence.
    if next.is_some_and(|value| value.character == '.') {
        return false;
    }
    if previous.is_some_and(|value| value.character == '.') {
        return false;
    }

    // A period inside a token (example.com, filename.pdf, e.g.) is not a
    // sentence boundary unless this is the final dot followed by whitespace.
    let mut after = index + 1;
    while after < characters.len()
        && matches!(characters[after].character, '"' | '\'' | ')' | ']' | '}' | '”' | '’')
    {
        after += 1;
    }
    if after < characters.len() && !characters[after].character.is_whitespace() {
        return false;
    }

    let abbreviation = preceding_token(characters, index);

    // Move past whitespace and closing punctuation to inspect the next word.
    let mut next_word = after;
    while next_word < characters.len() && characters[next_word].character.is_whitespace() {
        next_word += 1;
    }

    if is_abbreviation(&abbreviation) {
        // Country initials and introductory abbreviations can also occur at
        // sentence ends. Treat them as terminal when followed by a capitalized
        // next sentence (or when they are the final token in the text).
        let can_end_sentence = matches!(
            abbreviation.as_str(),
            "a.m" | "p.m" | "u.s" | "u.k" | "u.n" | "e.g" | "i.e" | "etc"
        );
        let next_word_starts_sentence = next_word >= characters.len()
            || characters
                .get(next_word)
                .is_some_and(|value| value.character.is_ascii_uppercase());
        if !can_end_sentence || !next_word_starts_sentence {
            return false;
        }
    }

    // Suppress a one-letter initial before a capitalized surname/name.
    if abbreviation.len() == 1
        && abbreviation.chars().next().is_some_and(|character| character.is_ascii_alphabetic())
        && characters
            .get(next_word)
            .is_some_and(|value| value.character.is_ascii_uppercase())
    {
        return false;
    }

    true
}

fn preceding_token(characters: &[StyledChar], period_index: usize) -> String {
    let mut start = period_index;
    while start > 0 {
        let character = characters[start - 1].character;
        if character.is_whitespace()
            || matches!(character, '(' | '[' | '{' | '"' | '\'' | ':' | ';' | '!' | '?')
        {
            break;
        }
        start -= 1;
    }

    characters[start..period_index]
        .iter()
        .map(|value| value.character)
        .collect::<String>()
        .to_ascii_lowercase()
}

fn is_abbreviation(token: &str) -> bool {
    matches!(
        token,
        "mr"
            | "mrs"
            | "ms"
            | "dr"
            | "prof"
            | "sr"
            | "jr"
            | "st"
            | "vs"
            | "etc"
            | "e.g"
            | "i.e"
            | "u.s"
            | "u.k"
            | "u.n"
            | "a.m"
            | "p.m"
            | "no"
            | "fig"
            | "approx"
            | "inc"
            | "ltd"
            | "co"
            | "corp"
            | "dept"
            | "est"
            | "vol"
            | "rev"
            | "gen"
            | "sen"
            | "rep"
            | "sgt"
            | "capt"
            | "cmdr"
            | "jan"
            | "feb"
            | "mar"
            | "apr"
            | "jun"
            | "jul"
            | "aug"
            | "sep"
            | "sept"
            | "oct"
            | "nov"
            | "dec"
    )
}

fn build_spans(characters: &[StyledChar]) -> Vec<TextSpan> {
    let mut spans: Vec<TextSpan> = Vec::new();

    for character in characters {
        if let Some(last) = spans.last_mut() {
            if last.style == character.style {
                last.text.push(character.character);
                continue;
            }
        }

        spans.push(TextSpan {
            text: character.character.to_string(),
            style: character.style.clone(),
        });
    }

    spans
}

fn spans_are_whitespace_only(spans: &[TextSpan]) -> bool {
    spans
        .iter()
        .all(|span| span.text.chars().all(char::is_whitespace))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::document_model::RgbColor;

    fn plain(text: &str) -> Vec<TextSpan> {
        vec![TextSpan {
            text: text.to_string(),
            style: TextStyle::default(),
        }]
    }

    fn sentence_text(sentences: &[Vec<TextSpan>]) -> Vec<String> {
        sentences
            .iter()
            .map(|sentence| sentence.iter().map(|span| span.text.as_str()).collect())
            .collect()
    }

    #[test]
    fn callback_sentence_stream_matches_collected_sentence_output() {
        let spans = plain("First sentence. Second sentence. Final fragment");
        let collected = split_styled_spans_into_sentences(&spans);
        let mut streamed = Vec::new();
        for_each_styled_sentence(&spans, |sentence| {
            streamed.push(sentence);
            Ok::<(), std::convert::Infallible>(())
        }).unwrap();
        assert_eq!(streamed, collected);
    }

    #[test]
    fn callback_sentence_stream_stops_when_the_writer_fails() {
        let spans = plain("First sentence. Second sentence.");
        let mut emitted = 0usize;
        let result = for_each_styled_sentence(&spans, |_sentence| {
            emitted += 1;
            Err::<(), _>("simulated output failure")
        });
        assert_eq!(result, Err("simulated output failure"));
        assert_eq!(emitted, 1);
    }

    #[test]
    fn splits_other_terminators_and_keeps_closing_quotes() {
        let sentences = split_styled_spans_into_sentences(&plain(
            "Ready? Yes! He said \"Go.\" \"Why?\" he asked at 3 p.m. today. 你好。再见！",
        ));
        assert_eq!(
            sentence_text(&sentences),
            vec!["Ready?", "Yes!", "He said \"Go.\"", "\"Why?\" he asked at 3 p.m. today.", "你好。", "再见！"]
        );
    }

    #[test]
    fn splits_complete_sentences_and_keeps_full_stop() {
        let sentences = split_styled_spans_into_sentences(&plain(
            "First sentence. Second sentence. Third sentence.",
        ));

        assert_eq!(
            sentence_text(&sentences),
            vec![
                "First sentence.",
                "Second sentence.",
                "Third sentence."
            ]
        );
    }

    #[test]
    fn does_not_split_decimal_or_version_numbers() {
        let sentences = split_styled_spans_into_sentences(&plain(
            "The value is 3.14. Version 2.1.0 is installed.",
        ));

        assert_eq!(
            sentence_text(&sentences),
            vec!["The value is 3.14.", "Version 2.1.0 is installed."]
        );
    }

    #[test]
    fn protects_common_abbreviations_and_initials() {
        let sentences = split_styled_spans_into_sentences(&plain(
            "Dr. Smith met Mr. Jones in the U.S. They spoke, e.g. about costs. J. R. R. Tolkien wrote books.",
        ));

        assert_eq!(
            sentence_text(&sentences),
            vec![
                "Dr. Smith met Mr. Jones in the U.S.",
                "They spoke, e.g. about costs.",
                "J. R. R. Tolkien wrote books."
            ]
        );
    }

    #[test]
    fn keeps_website_and_filename_periods_inside_tokens() {
        let sentences = split_styled_spans_into_sentences(&plain(
            "Visit example.com for details. Open report.v2.pdf now.",
        ));

        assert_eq!(
            sentence_text(&sentences),
            vec!["Visit example.com for details.", "Open report.v2.pdf now."]
        );
    }

    #[test]
    fn retains_character_level_formatting_across_sentence_split() {
        let red = TextStyle {
            color: Some(RgbColor {
                red: 255,
                green: 0,
                blue: 0,
            }),
            ..TextStyle::default()
        };
        let spans = vec![
            TextSpan {
                text: "Red ".into(),
                style: red.clone(),
            },
            TextSpan {
                text: "text. ".into(),
                style: TextStyle::default(),
            },
            TextSpan {
                text: "Normal.".into(),
                style: TextStyle::default(),
            },
        ];

        let sentences = split_styled_spans_into_sentences(&spans);
        assert_eq!(sentences.len(), 2);
        assert_eq!(sentences[0][0].style.color, red.color);
        assert_eq!(sentences[0][1].text, "text.");
    }

    #[test]
    fn keeps_trailing_text_without_a_full_stop() {
        let sentences =
            split_styled_spans_into_sentences(&plain("One complete sentence. A final fragment"));

        assert_eq!(
            sentence_text(&sentences),
            vec!["One complete sentence.", "A final fragment"]
        );
    }

    #[test]
    fn keeps_ellipsis_as_part_of_sentence() {
        let sentences =
            split_styled_spans_into_sentences(&plain("Wait... now continue. Finished."));

        assert_eq!(
            sentence_text(&sentences),
            vec!["Wait... now continue.", "Finished."]
        );
    }
}

use super::{theme, welcome::card};
use crate::core::models::ConversionMethod;
use eframe::egui;

/// Names shown to users; folder and protocol names are unchanged.
pub fn format_name(method: ConversionMethod) -> &'static str {
    match method {
        ConversionMethod::WordConversion => ".doc Source",
        ConversionMethod::BilingualTable => ".doc Table",
    }
}

/// OCR models shipped with the installer.
const LANGUAGES: [(&str, &str); 16] = [
    ("eng", "English"), ("tam", "Tamil"), ("mal", "Malayalam"), ("hin", "Hindi"), ("tel", "Telugu"), ("kan", "Kannada"),
    ("deu", "German"), ("fra", "French"), ("spa", "Spanish"), ("ita", "Italian"), ("por", "Portuguese"), ("rus", "Russian"),
    ("ara", "Arabic"), ("chi_sim", "Chinese"), ("jpn", "Japanese"), ("kor", "Korean"),
];

pub fn show(ui: &mut egui::Ui, methods: &mut Vec<ConversionMethod>, languages: &mut String) {
    ui.label(theme::heading("Select output"));
    ui.label(egui::RichText::new("Choose one or both.").color(theme::MUTED));
    let options = [
        (ConversionMethod::WordConversion, "Keeps the original page layout."),
        (ConversionMethod::BilingualTable, "Sentence-based table: one sentence per row, for translation."),
    ];
    ui.columns(2, |columns| {
        for (column, (method, detail)) in columns.iter_mut().zip(options) {
            let selected = methods.contains(&method);
            if card(column, format_name(method), detail, selected) {
                if selected { methods.retain(|value| *value != method); } else { methods.push(method); }
            }
        }
    });
    ui.add_space(12.0);
    ui.label(theme::heading("Document languages").size(14.0));
    ui.label(egui::RichText::new("Used to read scanned pages. Tick only the languages in your files.").color(theme::MUTED));
    let mut chosen: Vec<String> = languages.split(',').map(|code| code.trim().to_string()).filter(|code| !code.is_empty()).collect();
    ui.horizontal_wrapped(|ui| {
        for (code, name) in LANGUAGES {
            let selected = chosen.iter().any(|value| value == code);
            let (fill, colour) = if selected { (theme::ACCENT, theme::BG) } else { (theme::RAISED, theme::TEXT) };
            let button = egui::Button::new(egui::RichText::new(name).color(colour)).fill(fill);
            if ui.add(button).clicked() {
                if !selected { chosen.push(code.to_string()); } else { chosen.retain(|value| value != code); }
                *languages = chosen.join(", ");
            }
        }
    });
}

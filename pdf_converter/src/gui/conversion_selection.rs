use super::{theme, welcome::card};
use crate::core::models::ConversionMethod;
use eframe::egui;

/// Names shown to users; folder and protocol names are unchanged.
pub fn format_name(method: ConversionMethod) -> &'static str {
    match method {
        ConversionMethod::WordConversion => ".docx Source",
        ConversionMethod::BilingualTable => ".docx Table",
    }
}

pub fn show(ui: &mut egui::Ui, methods: &mut Vec<ConversionMethod>) {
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
}

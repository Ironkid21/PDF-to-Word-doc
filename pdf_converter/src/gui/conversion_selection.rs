use super::theme;
use crate::core::models::ConversionMethod;
use eframe::egui;

/// Output cards plus the Convert button. Returns true when Convert is pressed.
pub fn show(ui: &mut egui::Ui, methods: &mut Vec<ConversionMethod>, has_files: bool) -> bool {
    ui.add_space(8.0);
    ui.heading(egui::RichText::new("Choose output").size(20.0).strong());
    for (method, title, description) in [
        (ConversionMethod::WordConversion, "Color_Source", "Keeps the source layout"),
        (ConversionMethod::BilingualTable, "Color_Table", "Sentence table for translation"),
    ] {
        let selected = methods.contains(&method);
        let mark = if selected { "\u{2714}  " } else { "" };
        let stroke = if selected { theme::ACCENT } else { theme::BORDER };
        let card = egui::Button::new(format!("{mark}{title}\n{description}"))
            .fill(theme::SURFACE)
            .stroke(egui::Stroke::new(2.0, stroke));
        if ui.add_sized([ui.available_width(), 60.0], card).clicked() {
            if selected {
                methods.retain(|value| *value != method);
            } else {
                methods.push(method);
            }
        }
    }
    ui.label(egui::RichText::new("Creates editable .docx files. Legacy .doc is not available yet.").small().color(theme::MUTED));
    let label = egui::RichText::new("Convert").strong().color(egui::Color32::WHITE);
    let button = egui::Button::new(label).fill(theme::ACCENT).min_size(egui::vec2(160.0, 44.0));
    ui.add_enabled(has_files && !methods.is_empty(), button).clicked()
}

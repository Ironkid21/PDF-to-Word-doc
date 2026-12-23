use crate::core::models::ConversionMethod;
use eframe::egui;
pub fn show(ui: &mut egui::Ui, methods: &mut Vec<ConversionMethod>) -> bool {
    ui.heading(egui::RichText::new("Choose conversion method").size(30.0)); ui.label("Select one method or both. Both creates separate Word documents in separate folders."); ui.add_space(10.0);
    ui.label(egui::RichText::new("FINAL OUTPUT FORMAT  ·  .DOCX").strong().color(crate::gui::theme::CYAN));
    ui.label(egui::RichText::new("Editable Word documents are generated offline. Genuine legacy .doc output is not available in this build.").small().color(crate::gui::theme::MUTED));
    ui.add_space(18.0);
    for (method, title, desc) in [(ConversionMethod::BilingualTable, "Bilingual Table", "Extract text sentence by sentence into an editable table."), (ConversionMethod::WordConversion, "Word Conversion", "Reconstruct the original PDF layout in an editable Word document.")] {
        let mut selected = methods.contains(&method);
        ui.group(|ui| { ui.horizontal(|ui| { if ui.checkbox(&mut selected, title).changed() { if selected { methods.push(method); } else { methods.retain(|m| *m != method); } } }); ui.label(desc); });
        ui.add_space(8.0);
    }
    ui.add_space(20.0); if ui.add_enabled(!methods.is_empty(), egui::Button::new("Process  →")).clicked() { return true; }
    false
}

use crate::core::models::{ConversionMethod, JobItem};
use eframe::egui;
pub fn show(ui: &mut egui::Ui, items: &[JobItem], methods: &[ConversionMethod], status: &str) -> bool {
    ui.heading(egui::RichText::new("Processing queue").size(30.0)); ui.label(status); ui.add_space(20.0);
    ui.add(egui::ProgressBar::new(0.0).text("Conversion engine not connected yet"));
    ui.label(format!("{} PDFs · {} conversion methods", items.len(), methods.len()));
    for item in items { ui.horizontal(|ui| { ui.label("WAITING"); ui.label(&item.display_name); for m in methods { ui.label(egui::RichText::new(m.label()).small().color(egui::Color32::GRAY)); } }); }
    ui.add_space(25.0); ui.label("The application shell is ready; PDF/OCR and Word export workers are not implemented in this build.");
    if ui.button("View prototype results  →").clicked() { return true; }
    false
}

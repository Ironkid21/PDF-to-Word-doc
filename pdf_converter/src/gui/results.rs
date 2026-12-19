use crate::core::models::{ConversionMethod, JobItem};
use eframe::egui;
pub fn show(ui: &mut egui::Ui, job_id: &Option<String>, items: &[JobItem], methods: &[ConversionMethod]) -> bool {
    ui.heading(egui::RichText::new("Results").size(30.0)); ui.label(format!("Job ID: {}", job_id.as_deref().unwrap_or("Not created"))); ui.label("This prototype has not generated Word documents.");
    for item in items { ui.label(&item.display_name); } for m in methods { ui.label(m.label()); }
    ui.add_space(20.0); if ui.button("Start new run").clicked() { return true; }
    false
}

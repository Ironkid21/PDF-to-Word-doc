use crate::core::models::{ConversionMethod, JobItem};
use eframe::egui;
use std::path::PathBuf;

pub fn show(
    ui: &mut egui::Ui,
    job_id: &Option<String>,
    items: &[JobItem],
    methods: &[ConversionMethod],
    output_paths: &[PathBuf],
    messages: &[String],
    outputs_created: usize,
    failed_operations: usize,
) -> bool {
    ui.heading(egui::RichText::new("Results").size(30.0));
    ui.label(format!(
        "Job ID: {}",
        job_id.as_deref().unwrap_or("Not created")
    ));
    ui.add_space(8.0);

    ui.horizontal(|ui| {
        ui.label(format!("{} output file(s) created", outputs_created));
        ui.label("·");
        ui.label(format!("{} failed operation(s)", failed_operations));
    });

    ui.add_space(12.0);
    ui.horizontal(|ui| {
        ui.heading("Generated Word documents");
        ui.label(egui::RichText::new(".DOCX").strong().color(crate::gui::theme::ACCENT));
    });
    if output_paths.is_empty() {
        ui.label("No Word documents were generated.");
    } else {
        for path in output_paths {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(".DOCX").strong().color(crate::gui::theme::ACCENT));
                ui.label(egui::RichText::new(path.display().to_string()).monospace());
            });
        }
    }

    if !messages.is_empty() {
        ui.add_space(12.0);
        ui.heading("Warnings and errors");
        egui::ScrollArea::vertical()
            .max_height(180.0)
            .show(ui, |ui| {
                for message in messages {
                    ui.label(message);
                }
            });
    }

    ui.add_space(12.0);
    ui.collapsing("Job inputs and selected methods", |ui| {
        for item in items {
            ui.label(&item.display_name);
        }
        for method in methods {
            ui.label(method.label());
        }
    });

    ui.add_space(20.0);
    if ui.button("Start new run").clicked() {
        return true;
    }
    false
}

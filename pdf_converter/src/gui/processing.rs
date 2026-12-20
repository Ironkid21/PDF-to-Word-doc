use crate::core::models::{ConversionMethod, JobItem};
use eframe::egui;

pub fn show(
    ui: &mut egui::Ui,
    items: &[JobItem],
    methods: &[ConversionMethod],
    status: &str,
    progress: f32,
    can_cancel: bool,
) -> bool {
    ui.heading(egui::RichText::new("Processing queue").size(30.0));
    ui.label(status);
    ui.add_space(16.0);
    ui.add(
        egui::ProgressBar::new(progress.clamp(0.0, 1.0))
            .show_percentage()
            .animate(progress < 1.0)
    );
    ui.add_space(10.0);
    ui.label(format!(
        "{} PDF file(s) · {} conversion method(s) selected · FIFO execution",
        items.len(),
        methods.len()
    ));

    for item in items {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("QUEUED").small().color(egui::Color32::GRAY));
            ui.label(&item.display_name);
            for method in methods {
                ui.label(
                    egui::RichText::new(method.label())
                        .small()
                        .color(egui::Color32::LIGHT_BLUE),
                );
            }
        });
    }

    ui.add_space(16.0);
    ui.label(
        egui::RichText::new(
            "The background worker processes one PDF at a time. Scanned or mixed pages are sent to the configured local OCR tools when available.",
        )
        .small()
        .color(egui::Color32::GRAY),
    );
    ui.add_space(16.0);
    ui.label(
        egui::RichText::new(
            "Cancellation is cooperative: an active OCR pass or Word export is allowed to finish before the worker stops.",
        )
        .small()
        .color(egui::Color32::GRAY),
    );
    ui.add_space(8.0);
    ui.add_enabled(can_cancel, egui::Button::new("Cancel job")).clicked()
}

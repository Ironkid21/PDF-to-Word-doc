use crate::core::models::AppMode;
use eframe::egui;
use super::theme;

/// Kept as an explicit mode chooser for users who navigate back to the welcome screen.
pub fn show(ui: &mut egui::Ui, mode: &mut Option<AppMode>) -> bool {
    ui.add_space(36.0);
    ui.label(egui::RichText::new("DOCUMENT INTELLIGENCE").size(11.0).strong().color(theme::ACCENT));
    ui.heading(egui::RichText::new("Make every PDF editable.").size(34.0).strong());
    ui.label(egui::RichText::new("A local-first workspace for structured extraction and Word document reconstruction.").size(16.0).color(theme::MUTED));
    ui.add_space(28.0);
    ui.horizontal(|ui| {
        ui.group(|ui| {
            ui.set_min_size(egui::vec2(260.0, 118.0));
            ui.label(egui::RichText::new("LOCAL WORKSPACE").strong().color(theme::ACCENT));
            ui.label("Process files on this computer. Works without a LAN connection.");
            if ui.selectable_label(*mode == Some(AppMode::Standalone), "Select local mode").clicked() { *mode = Some(AppMode::Standalone); }
        });
        ui.group(|ui| {
            ui.set_min_size(egui::vec2(260.0, 118.0));
            ui.label(egui::RichText::new("LAN WORKSPACE").strong().color(theme::ACCENT));
            ui.label("Send documents to a configured host on your local network.");
            if ui.selectable_label(*mode == Some(AppMode::Lan), "Select LAN mode").clicked() { *mode = Some(AppMode::Lan); }
        });
    });
    ui.add_space(22.0);
    ui.add_enabled(mode.is_some(), egui::Button::new("Continue  →")).clicked()
}

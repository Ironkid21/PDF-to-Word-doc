use crate::core::models::AppMode;
use eframe::egui;
pub fn show(ui: &mut egui::Ui, mode: &mut Option<AppMode>) -> bool {
    ui.add_space(70.0); ui.heading(egui::RichText::new("Welcome aboard.").size(38.0)); ui.label(egui::RichText::new("Choose your workspace.").size(22.0).color(egui::Color32::LIGHT_GRAY)); ui.add_space(36.0);
    ui.horizontal(|ui| {
        ui.vertical(|ui| { if ui.selectable_label(*mode == Some(AppMode::Standalone), egui::RichText::new("LOCAL / STANDALONE").size(19.0).strong()).clicked() { *mode = Some(AppMode::Standalone); } ui.label("Process PDFs on this computer. No LAN connection required."); });
        ui.add_space(55.0);
        ui.vertical(|ui| { if ui.selectable_label(*mode == Some(AppMode::Lan), egui::RichText::new("NETWORK / LAN MODE").size(19.0).strong()).clicked() { *mode = Some(AppMode::Lan); } ui.label("Connect to an eligible LAN host or offer this computer as host."); });
    });
    ui.add_space(40.0); if ui.add_enabled(mode.is_some(), egui::Button::new("Continue  →")).clicked() { return true; }
    false
}

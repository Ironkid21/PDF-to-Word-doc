use super::super::app::Stage;
use eframe::egui;
pub fn progress(ui: &mut egui::Ui, stage: Stage) {
    let labels = ["01  WORKSPACE", "02  LAN", "03  FILES", "04  METHOD", "05  PROCESS", "06  RESULTS"];
    let active = match stage { Stage::Welcome => 0, Stage::LanSetup => 1, Stage::Files => 2, Stage::Methods => 3, Stage::Processing => 4, Stage::Results => 5 };
    ui.horizontal(|ui| { for (i, label) in labels.iter().enumerate() { let color = if i == active { super::theme::LIME } else if i < active { egui::Color32::from_rgb(110, 160, 90) } else { egui::Color32::GRAY }; ui.label(egui::RichText::new(*label).size(11.0).strong().color(color)); if i != 5 { ui.label(egui::RichText::new("────").color(egui::Color32::DARK_GRAY)); } } });
}

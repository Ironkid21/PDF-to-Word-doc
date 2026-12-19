use super::super::app::Stage;
use eframe::egui;
pub fn progress(ui: &mut egui::Ui, stage: Stage) {
    let labels = ["01  WORKSPACE", "02  FILES", "03  METHOD", "04  PROCESS", "05  RESULTS"];
    let active = match stage { Stage::Welcome => 0, Stage::Files => 1, Stage::Methods => 2, Stage::Processing => 3, Stage::Results => 4 };
    ui.horizontal(|ui| { for (i, label) in labels.iter().enumerate() { let color = if i == active { super::theme::LIME } else if i < active { egui::Color32::from_rgb(110, 160, 90) } else { egui::Color32::GRAY }; ui.label(egui::RichText::new(*label).size(11.0).strong().color(color)); if i != 4 { ui.label(egui::RichText::new("────").color(egui::Color32::DARK_GRAY)); } } });
}

use super::theme;
use crate::core::models::AppMode;
use eframe::egui;

pub fn card(ui: &mut egui::Ui, title: &str, detail: &str, selected: bool) -> bool {
    let stroke = if selected { theme::ACCENT } else { theme::BORDER };
    let mark = if selected { "\u{25CF}" } else { "\u{25CB}" };
    let text = format!("{mark}  {title}\n{detail}");
    let (fill, colour) = if selected { (theme::ACCENT, theme::BG) } else { (theme::SURFACE, theme::TEXT) };
    let button = egui::Button::new(egui::RichText::new(text).size(17.0).color(colour)).wrap()
        .fill(fill).stroke(egui::Stroke::new(1.5, stroke));
    ui.add_sized([ui.available_width(), 110.0], button).clicked()
}

/// First screen: choose where documents are processed.
pub fn show(ui: &mut egui::Ui, mode: &mut Option<AppMode>) {
    ui.add_space((ui.available_height() * 0.15).min(100.0));
    ui.vertical_centered(|ui| {
        ui.label(theme::heading("Make every PDF editable").size(30.0).color(theme::ACCENT));
        ui.label(egui::RichText::new("Choose a workspace to begin.").color(theme::MUTED));
    });
    ui.add_space(24.0);
    ui.columns(2, |columns| {
        if card(&mut columns[0], "Local workspace", "Convert on this computer. Works offline.", *mode == Some(AppMode::Standalone)) {
            *mode = Some(AppMode::Standalone);
        }
        if card(&mut columns[1], "LAN workspace", "Share conversion across your private network.", *mode == Some(AppMode::Lan)) {
            *mode = Some(AppMode::Lan);
        }
    });
}

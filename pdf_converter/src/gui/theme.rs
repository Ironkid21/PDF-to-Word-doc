use eframe::egui;
pub fn apply(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    v.panel_fill = egui::Color32::from_rgb(11, 11, 12);
    v.window_fill = egui::Color32::from_rgb(17, 19, 23);
    v.widgets.active.bg_fill = egui::Color32::from_rgb(9, 62, 120);
    v.widgets.hovered.bg_fill = egui::Color32::from_rgb(22, 76, 130);
    v.selection.bg_fill = egui::Color32::from_rgb(163, 230, 53);
    v.selection.stroke.color = egui::Color32::BLACK;
    ctx.set_visuals(v);
    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = egui::vec2(12.0, 12.0);
    style.visuals.override_text_color = Some(egui::Color32::from_rgb(235, 237, 240));
    ctx.set_style(style);
}
pub const LIME: egui::Color32 = egui::Color32::from_rgb(163, 230, 53);
pub const BLUE: egui::Color32 = egui::Color32::from_rgb(9, 62, 120);

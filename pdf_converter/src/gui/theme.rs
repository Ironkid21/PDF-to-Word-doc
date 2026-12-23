use eframe::egui;

/// Scale-inspired cool dark palette, adapted for a dense Windows desktop tool.
pub const BG: egui::Color32 = egui::Color32::from_rgb(4, 4, 12);
pub const SURFACE: egui::Color32 = egui::Color32::from_rgb(12, 14, 25);
pub const RAISED: egui::Color32 = egui::Color32::from_rgb(20, 23, 39);
pub const VIOLET: egui::Color32 = egui::Color32::from_rgb(63, 63, 191);
pub const CYAN: egui::Color32 = egui::Color32::from_rgb(163, 220, 236);
pub const MUTED: egui::Color32 = egui::Color32::from_rgb(146, 157, 174);
pub const BORDER: egui::Color32 = egui::Color32::from_rgb(48, 58, 78);
pub const SUCCESS: egui::Color32 = egui::Color32::from_rgb(121, 205, 184);

pub fn apply(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG;
    visuals.window_fill = SURFACE;
    visuals.extreme_bg_color = BG;
    visuals.faint_bg_color = SURFACE;
    visuals.widgets.noninteractive.bg_fill = SURFACE;
    visuals.widgets.noninteractive.fg_stroke.color = egui::Color32::from_rgb(226, 232, 240);
    visuals.widgets.inactive.bg_fill = RAISED;
    visuals.widgets.inactive.fg_stroke.color = egui::Color32::from_rgb(226, 232, 240);
    visuals.widgets.hovered.bg_fill = VIOLET;
    visuals.widgets.hovered.fg_stroke.color = egui::Color32::WHITE;
    visuals.widgets.active.bg_fill = egui::Color32::from_rgb(52, 91, 157);
    visuals.widgets.active.fg_stroke.color = egui::Color32::WHITE;
    visuals.selection.bg_fill = VIOLET;
    visuals.selection.stroke.color = CYAN;
    visuals.window_stroke.color = BORDER;
    visuals.widgets.noninteractive.corner_radius = egui::CornerRadius::same(6);
    visuals.widgets.inactive.corner_radius = egui::CornerRadius::same(6);
    visuals.widgets.hovered.corner_radius = egui::CornerRadius::same(6);
    visuals.widgets.active.corner_radius = egui::CornerRadius::same(6);
    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = egui::vec2(12.0, 10.0);
    style.spacing.button_padding = egui::vec2(16.0, 9.0);
    style.spacing.window_margin = egui::Margin::same(18);
    style.visuals.override_text_color = Some(egui::Color32::from_rgb(232, 237, 245));
    style.text_styles.insert(egui::TextStyle::Heading, egui::FontId::proportional(25.0));
    style.text_styles.insert(egui::TextStyle::Body, egui::FontId::proportional(15.0));
    style.text_styles.insert(egui::TextStyle::Button, egui::FontId::proportional(14.0));
    style.text_styles.insert(egui::TextStyle::Small, egui::FontId::proportional(12.0));
    ctx.set_style(style);
}

use eframe::egui;

/// Light work area with a navy sidebar and teal accent.
pub const BG: egui::Color32 = egui::Color32::from_rgb(243, 244, 246);
pub const SURFACE: egui::Color32 = egui::Color32::from_rgb(255, 255, 255);
pub const RAISED: egui::Color32 = egui::Color32::from_rgb(232, 235, 240);
pub const ACCENT: egui::Color32 = egui::Color32::from_rgb(15, 118, 110);
pub const ACCENT_SOFT: egui::Color32 = egui::Color32::from_rgb(204, 235, 231);
pub const NAVY: egui::Color32 = egui::Color32::from_rgb(15, 30, 54);
pub const TEXT: egui::Color32 = egui::Color32::from_rgb(17, 24, 39);
pub const MUTED: egui::Color32 = egui::Color32::from_rgb(75, 85, 99);
pub const BORDER: egui::Color32 = egui::Color32::from_rgb(212, 216, 222);
pub const SUCCESS: egui::Color32 = egui::Color32::from_rgb(20, 83, 45);

pub fn apply(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::light();
    visuals.panel_fill = BG;
    visuals.window_fill = SURFACE;
    visuals.extreme_bg_color = BG;
    visuals.faint_bg_color = SURFACE;
    visuals.widgets.noninteractive.bg_fill = SURFACE;
    visuals.widgets.noninteractive.fg_stroke.color = TEXT;
    for (widget, fill) in [
        (&mut visuals.widgets.inactive, RAISED),
        (&mut visuals.widgets.hovered, ACCENT_SOFT),
        (&mut visuals.widgets.active, ACCENT_SOFT),
    ] {
        widget.bg_fill = fill;
        widget.weak_bg_fill = fill;
        widget.fg_stroke.color = TEXT;
    }
    visuals.selection.bg_fill = ACCENT_SOFT;
    visuals.selection.stroke.color = ACCENT;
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
    style.visuals.override_text_color = Some(TEXT);
    style.text_styles.insert(egui::TextStyle::Heading, egui::FontId::proportional(25.0));
    style.text_styles.insert(egui::TextStyle::Body, egui::FontId::proportional(15.0));
    style.text_styles.insert(egui::TextStyle::Button, egui::FontId::proportional(14.0));
    style.text_styles.insert(egui::TextStyle::Small, egui::FontId::proportional(12.0));
    ctx.set_style(style);
}

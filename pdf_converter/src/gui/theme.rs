use eframe::egui::{self, Color32, CornerRadius, Stroke};

/// Black work area with a yellow accent, matching the Split TM desktop app.
pub const BG: Color32 = Color32::from_rgb(0, 0, 0);
pub const SURFACE: Color32 = Color32::from_rgb(11, 11, 11);
pub const RAISED: Color32 = Color32::from_rgb(20, 20, 20);
pub const ACCENT: Color32 = Color32::from_rgb(255, 196, 37);
pub const TEXT: Color32 = Color32::from_rgb(232, 232, 232);
pub const MUTED: Color32 = Color32::from_rgb(150, 150, 150);
pub const BORDER: Color32 = Color32::from_rgb(56, 56, 56);
pub const SUCCESS: Color32 = Color32::from_rgb(121, 205, 184);

/// Loads the bundled Overpass font (SIL Open Font License). Call once at start.
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "overpass".into(),
        egui::FontData::from_static(include_bytes!("../../assets/fonts/Overpass-Regular.ttf")).into(),
    );
    fonts.families.entry(egui::FontFamily::Proportional).or_default().insert(0, "overpass".into());
    fonts.font_data.insert("bold".into(), egui::FontData::from_static(include_bytes!("../../assets/fonts/Overpass-SemiBold.ttf")).into());
    // Icons are not in Overpass, so fall back to egui's own fonts.
    let mut bold = fonts.families.get(&egui::FontFamily::Proportional).cloned().unwrap_or_default();
    bold.insert(0, "bold".into());
    fonts.families.insert(egui::FontFamily::Name("bold".into()), bold);
    ctx.set_fonts(fonts);
}

/// Letter-spaced capitals used for labels and buttons.
pub fn caps(text: &str, size: f32, color: Color32) -> egui::RichText {
    egui::RichText::new(text.to_uppercase()).size(size).extra_letter_spacing(size * 0.12).color(color)
}

/// A left-aligned, truncated file name in a fixed-width table cell.
pub fn name_cell(ui: &mut egui::Ui, width: f32, name: &str) {
    ui.allocate_ui_with_layout(egui::vec2(width, 20.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.set_min_width(width);
        ui.add(egui::Label::new(name).truncate()).on_hover_text(name);
    });
}

/// A bordered block with a gold title, used to separate page sections.
pub fn card<R>(ui: &mut egui::Ui, title: &str, contents: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let frame = egui::Frame::new().fill(SURFACE).stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(8)).inner_margin(egui::Margin::same(16));
    let result = frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(caps(title, 14.0, ACCENT).family(egui::FontFamily::Name("bold".into())));
        ui.separator();
        contents(ui)
    }).inner;
    ui.add_space(6.0);
    result
}

/// Screen heading in the semibold face.
pub fn heading(text: &str) -> egui::RichText {
    caps(text, 20.0, TEXT).family(egui::FontFamily::Name("bold".into()))
}

/// The one gold call-to-action on a screen.
pub fn primary(text: &str) -> egui::Button<'static> {
    egui::Button::new(caps(text, 13.0, BG).strong()).fill(ACCENT).min_size(egui::vec2(132.0, 42.0))
}

pub fn apply(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG;
    visuals.window_fill = SURFACE;
    visuals.extreme_bg_color = BG;
    visuals.faint_bg_color = SURFACE;
    visuals.window_stroke.color = BORDER;
    visuals.selection.bg_fill = Color32::from_rgb(72, 66, 10);
    visuals.selection.stroke.color = ACCENT;
    visuals.widgets.noninteractive.bg_fill = SURFACE;
    visuals.widgets.noninteractive.bg_stroke.color = BORDER;
    for (widget, fill, outline) in [
        (&mut visuals.widgets.noninteractive, SURFACE, BORDER),
        (&mut visuals.widgets.inactive, RAISED, BORDER),
        (&mut visuals.widgets.hovered, RAISED, ACCENT),
        (&mut visuals.widgets.active, RAISED, ACCENT),
    ] {
        widget.bg_fill = fill;
        widget.weak_bg_fill = fill;
        widget.bg_stroke = Stroke::new(1.0, outline);
        widget.fg_stroke.color = TEXT;
        widget.corner_radius = CornerRadius::same(2);
    }
    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = egui::vec2(12.0, 10.0);
    style.spacing.button_padding = egui::vec2(16.0, 9.0);
    style.spacing.window_margin = egui::Margin::same(18);
    style.visuals.override_text_color = None;
    style.text_styles.insert(egui::TextStyle::Heading, egui::FontId::proportional(24.0));
    style.text_styles.insert(egui::TextStyle::Body, egui::FontId::proportional(15.0));
    style.text_styles.insert(egui::TextStyle::Button, egui::FontId::proportional(14.0));
    style.text_styles.insert(egui::TextStyle::Small, egui::FontId::proportional(12.0));
    // Solid scroll bars stay visible, so long lists are obviously scrollable.
    style.spacing.scroll = egui::style::ScrollStyle::solid();
    // Draw the handle in the light text colour so it stands out on black.
    style.spacing.scroll.foreground_color = true;
    style.spacing.scroll.bar_width = 12.0;
    ctx.set_style(style);
}

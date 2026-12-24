use crate::{core::models::SubmissionItem, intake::selection};
use eframe::egui;
use super::theme;

fn add(items: &mut Vec<SubmissionItem>, status: &mut String, paths: Vec<std::path::PathBuf>) {
    for path in paths {
        if let Err(error) = selection::add_path(items, &path) {
            *status = error.to_string();
        }
    }
}

fn wireframe_cube(painter: &egui::Painter, center: egui::Pos2) {
    let at = |x: f32, y: f32| center + egui::vec2(x, y);
    let front = [at(-48.0, -40.0), at(-17.0, -16.0), at(-17.0, 50.0), at(-48.0, 26.0)];
    let back = [at(17.0, -52.0), at(48.0, -28.0), at(48.0, 38.0), at(17.0, 14.0)];
    let grey = egui::Stroke::new(1.0, theme::MUTED);
    let yellow = egui::Stroke::new(1.0, theme::ACCENT);
    for i in 0..4 {
        let next = (i + 1) % 4;
        painter.line_segment([front[i], front[next]], grey);
        painter.line_segment([back[i], back[next]], if i == 3 { grey } else { yellow });
        painter.line_segment([front[i], back[i]], grey);
    }
}

fn drop_zone(ui: &mut egui::Ui, items: &mut Vec<SubmissionItem>, status: &mut String) {
    let rect = ui.max_rect();
    ui.painter().rect_filled(rect, 2.0, theme::SURFACE);
    let corners = [rect.left_top(), rect.right_top(), rect.right_bottom(), rect.left_bottom(), rect.left_top()];
    ui.painter().extend(egui::Shape::dashed_line(&corners, egui::Stroke::new(1.0, theme::BORDER), 4.0, 3.0));
    ui.vertical_centered(|ui| {
        ui.add_space(((rect.height() - 330.0) / 2.0).max(12.0));
        let (cube, _) = ui.allocate_exact_size(egui::vec2(110.0, 110.0), egui::Sense::hover());
        wireframe_cube(ui.painter(), cube.center());
        ui.add_space(14.0);
        ui.label(theme::caps("Drop PDF or ZIP files here", 22.0, theme::TEXT));
        ui.add_space(14.0);
        ui.label(egui::RichText::new("ZIP packages are opened automatically. In local mode, everything is processed on this computer.").color(theme::MUTED));
        ui.add_space(14.0);
        if ui.add(theme::primary("Add files\u{2026}")).clicked() {
            if let Some(paths) = rfd::FileDialog::new().add_filter("PDF or ZIP", &["pdf", "zip"]).pick_files() {
                add(items, status, paths);
            }
        }
        if ui.link(egui::RichText::new("or add a folder").color(theme::MUTED)).clicked() {
            if let Some(paths) = rfd::FileDialog::new().pick_folders() {
                add(items, status, paths);
            }
        }
    });
}

/// Drop zone beside the input list. Returns true when Continue is pressed.
pub fn show(ui: &mut egui::Ui, items: &mut Vec<SubmissionItem>, status: &mut String) -> bool {
    let area = ui.available_rect_before_wrap();
    let gap = 24.0;
    let left_width = (area.width() - gap) * 0.54;
    let left = egui::Rect::from_min_size(area.min, egui::vec2(left_width, area.height()));
    let right = egui::Rect::from_min_max(egui::pos2(left.right() + gap, area.top()), area.max);
    ui.scope_builder(egui::UiBuilder::new().max_rect(left), |ui| drop_zone(ui, items, status));

    ui.painter().rect(right, 2.0, theme::SURFACE, egui::Stroke::new(1.0, theme::BORDER), egui::StrokeKind::Inside);
    let mut proceed = false;
    ui.scope_builder(egui::UiBuilder::new().max_rect(right.shrink(22.0)), |ui| {
        ui.horizontal(|ui| {
            ui.label(theme::caps("Input files", 12.0, theme::TEXT).strong());
            ui.label(egui::RichText::new(format!("{} / 30", items.len())).small().color(theme::MUTED));
        });
        if items.is_empty() {
            ui.label(egui::RichText::new("No files added yet.").color(theme::MUTED));
        }
        let mut remove = None;
        egui::ScrollArea::vertical().max_height((right.height() - 160.0).max(60.0)).show(ui, |ui| {
            for (index, item) in items.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(theme::caps(&item.kind, 10.0, theme::ACCENT));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("Remove").clicked() {
                            remove = Some(index);
                        }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.add(egui::Label::new(&item.display_name).truncate());
                        });
                    });
                });
                ui.separator();
            }
        });
        if let Some(index) = remove {
            items.remove(index);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
            let label = theme::caps("Continue", 13.0, theme::TEXT);
            let button = egui::Button::new(label);
            ui.add_enabled_ui(!items.is_empty(), |ui| {
                proceed = ui.add_sized([132.0, 42.0], button).clicked();
            });
        });
    });
    proceed
}

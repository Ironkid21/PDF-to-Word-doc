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

/// Original emblem: a document inside three slowly turning gold orbits.
fn emblem(ui: &egui::Ui, center: egui::Pos2) {
    let painter = ui.painter();
    let time = ui.input(|input| input.time) as f32;
    let gold = egui::Stroke::new(1.2, theme::ACCENT);
    let faint = egui::Stroke::new(0.8, theme::ACCENT.gamma_multiply(0.4));
    for (index, tilt) in [0.0_f32, 1.05, 2.1].into_iter().enumerate() {
        let (sin, cos) = (tilt + time * 0.08).sin_cos();
        let at = |angle: f32| {
            let (x, y) = (angle.cos() * 92.0, angle.sin() * 34.0);
            center + egui::vec2(x * cos - y * sin, x * sin + y * cos)
        };
        painter.add(egui::Shape::line((0..=72).map(|i| at(i as f32 * std::f32::consts::TAU / 72.0)).collect(), faint));
        painter.circle_filled(at(time * 0.7 + index as f32 * 2.1), 3.0, theme::ACCENT);
    }
    let p = |x: f32, y: f32| center + egui::vec2(x, y);
    painter.add(egui::Shape::closed_line(vec![p(-24.0, -32.0), p(10.0, -32.0), p(24.0, -18.0), p(24.0, 32.0), p(-24.0, 32.0)], gold));
    painter.add(egui::Shape::line(vec![p(10.0, -32.0), p(10.0, -18.0), p(24.0, -18.0)], gold));
    for y in [-6.0, 5.0, 16.0] {
        painter.line_segment([p(-14.0, y), p(14.0, y)], gold);
    }
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
}

fn drop_zone(ui: &mut egui::Ui, items: &mut Vec<SubmissionItem>, status: &mut String) {
    let rect = ui.max_rect();
    ui.painter().rect_filled(rect, 2.0, theme::SURFACE);
    let corners = [rect.left_top(), rect.right_top(), rect.right_bottom(), rect.left_bottom(), rect.left_top()];
    ui.painter().extend(egui::Shape::dashed_line(&corners, egui::Stroke::new(1.0, theme::BORDER), 4.0, 3.0));
    ui.vertical_centered(|ui| {
        ui.add_space(((rect.height() - 400.0) / 2.0).max(12.0));
        let (cube, _) = ui.allocate_exact_size(egui::vec2(200.0, 190.0), egui::Sense::hover());
        emblem(ui, cube.center());
        ui.add_space(14.0);
        ui.label(theme::heading("Drop PDF or ZIP files here"));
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

/// Drop zone and the table of input files; stacked in narrow windows.
pub fn show(ui: &mut egui::Ui, items: &mut Vec<SubmissionItem>, status: &mut String) {
    let area = ui.available_rect_before_wrap();
    let wide = area.width() >= 900.0;
    let gap = 20.0;
    let (first, second) = if wide {
        let width = (area.width() - gap) * 0.45;
        let left = egui::Rect::from_min_size(area.min, egui::vec2(width, area.height()));
        (left, egui::Rect::from_min_max(egui::pos2(left.right() + gap, area.top()), area.max))
    } else {
        let top = egui::Rect::from_min_size(area.min, egui::vec2(area.width(), 410.0));
        (top, egui::Rect::from_min_size(egui::pos2(area.left(), top.bottom() + gap), egui::vec2(area.width(), 300.0)))
    };
    ui.scope_builder(egui::UiBuilder::new().max_rect(first), |ui| drop_zone(ui, items, status));
    ui.painter().rect(second, 2.0, theme::SURFACE, egui::Stroke::new(1.0, theme::BORDER), egui::StrokeKind::Inside);
    ui.scope_builder(egui::UiBuilder::new().max_rect(second.shrink(18.0)), |ui| {
        ui.label(theme::heading(&format!("Input files  {} / 30", items.len())).size(14.0));
        ui.separator();
        if items.is_empty() {
            ui.label(egui::RichText::new("No files added yet.").color(theme::MUTED));
            return;
        }
        let mut remove = None;
        egui::ScrollArea::vertical().max_height((second.height() - 90.0).max(60.0)).auto_shrink([false, false]).show(ui, |ui| {
            let name_width = (ui.available_width() - 210.0).max(120.0);
            egui::Grid::new("input-files").striped(true).spacing([16.0, 10.0]).show(ui, |ui| {
                for title in ["#", "File name", "Type", ""] {
                    ui.label(theme::caps(title, 11.0, theme::ACCENT));
                }
                ui.end_row();
                for (index, item) in items.iter().enumerate() {
                    ui.label((index + 1).to_string());
                    theme::name_cell(ui, name_width, &item.display_name);
                    ui.label(&item.kind);
                    if ui.small_button("Remove").clicked() { remove = Some(index); }
                    ui.end_row();
                }
            });
        });
        if let Some(index) = remove { items.remove(index); }
    });
    ui.allocate_rect(area.union(second), egui::Sense::hover());
}

use crate::{core::models::SubmissionItem, intake::selection};
use eframe::egui;
use super::theme;

pub fn show(ui: &mut egui::Ui, items: &mut Vec<SubmissionItem>, status: &mut String) {
    ui.heading(egui::RichText::new("Add PDF files").size(24.0).strong());
    egui::Frame::group(ui.style()).fill(theme::SURFACE).stroke(egui::Stroke::new(2.0, theme::ACCENT)).corner_radius(egui::CornerRadius::same(8)).inner_margin(egui::Margin::same(20)).show(ui, |ui| {
        ui.label(egui::RichText::new("Drag PDFs, folders or ZIP archives here, or browse").color(theme::MUTED));
        ui.horizontal_wrapped(|ui| {
            if ui.add_sized([190.0, 44.0], egui::Button::new("Browse PDFs")).clicked() {
                if let Some(paths) = rfd::FileDialog::new().add_filter("PDF", &["pdf"]).pick_files() { for path in paths { if let Err(error) = selection::add_path(items, &path) { *status = error.to_string(); } } }
            }
            if ui.add_sized([190.0, 44.0], egui::Button::new("Browse folders")).clicked() {
                if let Some(paths) = rfd::FileDialog::new().pick_folders() { for path in paths { if let Err(error) = selection::add_path(items, &path) { *status = error.to_string(); } } }
            }
            if ui.add_sized([190.0, 44.0], egui::Button::new("Add ZIP")).clicked() {
                if let Some(path) = rfd::FileDialog::new().add_filter("ZIP", &["zip"]).pick_file() { if let Err(error) = selection::add_path(items, &path) { *status = error.to_string(); } }
            }
        });
    });
    ui.add_space(20.0);
    ui.horizontal(|ui| {
        ui.heading("Selected items");
        ui.label(egui::RichText::new(format!("{} / 30", items.len())).color(theme::ACCENT).strong());
    });
    ui.label(egui::RichText::new("A folder or ZIP archive counts as one item. ZIP files are treated as a single submission.").small().color(theme::MUTED));
    ui.add_space(8.0);

    egui::Frame::group(ui.style()).fill(theme::SURFACE).stroke(egui::Stroke::new(1.0, theme::BORDER)).corner_radius(egui::CornerRadius::same(8)).show(ui, |ui| {
        egui::ScrollArea::vertical().max_height(200.0).show(ui, |ui| {
            let mut remove = None;
            for (index, item) in items.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(match item.kind.as_str() { "Folder" => "FOLDER", "ZIP" => "ZIP", _ => "PDF" }).size(10.0).strong().color(theme::ACCENT));
                    ui.label(&item.display_name);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| { if ui.small_button("Remove").clicked() { remove = Some(index); }});
                });
                ui.separator();
            }
            if let Some(index) = remove { items.remove(index); }
            if items.is_empty() { ui.vertical_centered(|ui| { ui.add_space(22.0); ui.label(egui::RichText::new("No files added yet").color(theme::MUTED)); ui.add_space(22.0); }); }
        });
    });
}

use crate::{core::models::SubmissionItem, intake::selection};
use eframe::egui;

pub fn show(ui: &mut egui::Ui, items: &mut Vec<SubmissionItem>, status: &mut String) -> bool {
    ui.heading(egui::RichText::new("Add your files").size(30.0));
    ui.label("Add individual PDFs, multiple folders, or one ZIP archive. Folders are scanned recursively.");
    ui.add_space(20.0);

    ui.group(|ui| {
        ui.set_min_height(100.0);
        ui.vertical_centered(|ui| {
            ui.add_space(18.0);
            ui.label(egui::RichText::new("DROP FILES OR FOLDERS HERE").size(17.0).strong());
            ui.label("Or use the browsing options below.");
            ui.add_space(18.0);
        });
    });

    ui.horizontal_wrapped(|ui| {
        if ui.button("Browse PDFs").clicked() {
            if let Some(paths) = rfd::FileDialog::new().add_filter("PDF", &["pdf"]).pick_files() {
                for path in paths {
                    if let Err(error) = selection::add_path(items, &path) {
                        *status = error.to_string();
                    }
                }
            }
        }

        if ui.button("Browse folders").clicked() {
            if let Some(paths) = rfd::FileDialog::new().pick_folders() {
                for path in paths {
                    if let Err(error) = selection::add_path(items, &path) {
                        *status = error.to_string();
                    }
                }
            }
        }

        if ui.button("Add ZIP").clicked() {
            if let Some(path) = rfd::FileDialog::new().add_filter("ZIP", &["zip"]).pick_file() {
                if let Err(error) = selection::add_path(items, &path) {
                    *status = error.to_string();
                }
            }
        }
    });

    ui.add_space(15.0);
    ui.horizontal(|ui| {
        ui.heading("Selected submission items");
        ui.label(format!("{} / 30", items.len()));
    });
    ui.label("A selected folder or ZIP counts as one item, regardless of how many PDFs it contains.");

    egui::ScrollArea::vertical().max_height(280.0).show(ui, |ui| {
        let mut remove = None;
        for (index, item) in items.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.label(match item.kind.as_str() {
                    "Folder" => "FOLDER",
                    "ZIP" => "ZIP",
                    _ => "PDF",
                });
                ui.label(&item.display_name);
                ui.label(egui::RichText::new(&item.kind).small().color(egui::Color32::GRAY));
                if ui.small_button("Remove").clicked() {
                    remove = Some(index);
                }
            });
        }
        if let Some(index) = remove {
            items.remove(index);
        }
    });

    ui.add_space(18.0);
    ui.add_enabled_ui(!items.is_empty(), |ui| {
        if ui.button("Proceed to conversion method  →").clicked() {
            return true;
        }
        false
    }).inner
}

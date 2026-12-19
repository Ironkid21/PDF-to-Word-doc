use crate::{core::models::JobItem, intake::selection};
use eframe::egui;
pub fn show(ui: &mut egui::Ui, items: &mut Vec<JobItem>, status: &mut String) -> bool {
    ui.heading(egui::RichText::new("Add your files").size(30.0)); ui.label("Add PDFs, folders or one ZIP archive. Folders are scanned recursively."); ui.add_space(20.0);
    ui.group(|ui| { ui.set_min_height(100.0); ui.vertical_centered(|ui| { ui.add_space(18.0); ui.label(egui::RichText::new("DROP FILES OR FOLDERS HERE").size(17.0).strong()); ui.label("Or use the browsing options below."); ui.add_space(18.0); }); });
    ui.horizontal_wrapped(|ui| {
        if ui.button("Browse PDFs").clicked() { if let Some(paths) = rfd::FileDialog::new().add_filter("PDF", &["pdf"]).pick_files() { for p in paths { if let Err(e) = selection::add_path(items, &p) { *status = e.to_string(); } } } }
        if ui.button("Browse folders").clicked() { if let Some(p) = rfd::FileDialog::new().pick_folders() { if let Err(e) = selection::add_path(items, &p) { *status = e.to_string(); } } }
        if ui.button("Add ZIP").clicked() { if let Some(p) = rfd::FileDialog::new().add_filter("ZIP", &["zip"]).pick_file() { if let Err(e) = selection::add_path(items, &p) { *status = e.to_string(); } } }
    });
    ui.add_space(15.0); ui.horizontal(|ui| { ui.heading("Selected items"); ui.label(format!("{} / 30", items.len())); });
    egui::ScrollArea::vertical().max_height(280.0).show(ui, |ui| { let mut remove = None; for (i, item) in items.iter().enumerate() { ui.horizontal(|ui| { ui.label("PDF"); ui.label(&item.display_name); ui.label(egui::RichText::new(&item.source_kind).small().color(egui::Color32::GRAY)); if ui.small_button("Remove").clicked() { remove = Some(i); } }); } if let Some(i) = remove { items.remove(i); } });
    ui.add_space(18.0); if ui.add_enabled(!items.is_empty(), egui::Button::new("Proceed to conversion method  →")).clicked() { return true; }
    false
}

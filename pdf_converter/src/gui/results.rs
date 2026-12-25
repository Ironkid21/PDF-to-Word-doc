use super::{conversion_selection::format_name, processing::{duration_text, FileRun}, theme};
use eframe::egui;

pub fn show(ui: &mut egui::Ui, files: &[FileRun], warnings: &[String], output_directory: &str, status: &mut String) {
    ui.label(theme::heading("Export"));
    let failed = files.iter().filter(|file| file.failed).count();
    ui.label(format!("{} file(s) processed, {failed} failed", files.len()));
    if ui.add(theme::primary("Open output folder")).clicked() {
        let program = if cfg!(windows) { "explorer" } else { "xdg-open" };
        if let Err(error) = std::process::Command::new(program).arg(output_directory).spawn() {
            *status = format!("Could not open {output_directory}: {error}");
        }
    }
    let name_width = (ui.available_width() - 380.0).max(150.0);
    egui::Grid::new("results").striped(true).spacing([20.0, 10.0]).show(ui, |ui| {
        for title in ["File", "Time taken", "Output format"] { ui.label(theme::caps(title, 11.0, theme::ACCENT)); }
        ui.end_row();
        for file in files {
            theme::name_cell(ui, name_width, &file.name);
            ui.label(duration_text(file.elapsed));
            let formats = file.outputs.iter().map(|method| format_name(*method)).collect::<Vec<_>>().join(", ");
            ui.label(if formats.is_empty() { "Not created".to_string() } else { formats });
            ui.end_row();
        }
    });
    if !warnings.is_empty() {
        ui.add_space(16.0);
        egui::CollapsingHeader::new(format!("Warnings ({})", warnings.len())).show(ui, |ui| {
            egui::ScrollArea::vertical().max_height(220.0).auto_shrink([false, true]).show(ui, |ui| {
                for (index, warning) in warnings.iter().enumerate() {
                    let warning = warning.replace("Word Conversion", ".docx Source").replace("Bilingual Table", ".docx Table");
                    ui.label(format!("{}. {warning}", index + 1));
                }
            });
        });
    }
}

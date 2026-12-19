use crate::{
    conversion::legacy_doc_exporter::LegacyDocExporter,
    engine::ocr::TesseractEngine,
    storage::settings::AppSettings,
};
use eframe::egui;
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub enum SettingsAction {
    ValidatePdfium(PathBuf),
    ValidateTesseract(Option<PathBuf>),
    ValidateLibreOffice(Option<PathBuf>),
    Save,
}

pub fn show(
    ctx: &egui::Context,
    open: &mut bool,
    settings: &AppSettings,
    pdfium_loaded: bool,
    tesseract: Option<&TesseractEngine>,
    libreoffice: Option<&LegacyDocExporter>,
    pdfium_path: &mut String,
    tesseract_path: &mut String,
    libreoffice_path: &mut String,
    output_directory: &mut String,
    languages: &mut String,
    status: &str,
) -> Option<SettingsAction> {
    let mut action = None;

    egui::Window::new("Settings")
        .open(open)
        .collapsible(false)
        .resizable(true)
        .default_width(620.0)
        .show(ctx, |ui| {
            ui.set_min_width(560.0);
            ui.heading("Local resources");
            ui.label("Choose software resources that already exist on this computer. The application will not download or install them automatically.");
            ui.add_space(12.0);

            ui.separator();
            ui.heading("PDF rendering engine");
            ui.label("PDFium is used to render scanned and image-containing PDF pages for OCR.");
            ui.add_enabled_ui(!pdfium_loaded, |ui| {
                ui.horizontal(|ui| {
                    ui.label("PDFium DLL");
                    ui.add(egui::TextEdit::singleline(pdfium_path).desired_width(360.0));
                    if ui.button("Browse…").clicked() {
                        if let Some(path) = rfd::FileDialog::new()
                            .add_filter("PDFium DLL", &["dll"])
                            .pick_file()
                        {
                            *pdfium_path = path.display().to_string();
                        }
                    }
                });
            });

            if pdfium_loaded {
                ui.colored_label(egui::Color32::from_rgb(130, 210, 120), "PDFium is loaded for this application session.");
                ui.label("To change the loaded PDFium DLL, close and reopen the application.");
            } else {
                ui.horizontal(|ui| {
                    if ui.button("Validate and load PDFium").clicked() {
                        let path = PathBuf::from(pdfium_path.trim());
                        if !pdfium_path.trim().is_empty() {
                            action = Some(SettingsAction::ValidatePdfium(path));
                        }
                    }
                    ui.label("Select an existing compatible 64-bit pdfium.dll.");
                });
            }

            ui.add_space(14.0);
            ui.separator();
            ui.heading("OCR engine");
            ui.label("Tesseract runs locally and works offline. The application will use installed language packs only.");
            ui.horizontal(|ui| {
                ui.label("Tesseract executable");
                ui.add(egui::TextEdit::singleline(tesseract_path).desired_width(360.0));
                if ui.button("Browse…").clicked() {
                    if let Some(path) = rfd::FileDialog::new()
                        .add_filter("Tesseract executable", &["exe"])
                        .pick_file()
                    {
                        *tesseract_path = path.display().to_string();
                    }
                }
            });

            ui.horizontal(|ui| {
                if ui.button("Detect / validate Tesseract").clicked() {
                    let path = if tesseract_path.trim().is_empty() {
                        None
                    } else {
                        Some(PathBuf::from(tesseract_path.trim()))
                    };
                    action = Some(SettingsAction::ValidateTesseract(path));
                }
            });

            if let Some(engine) = tesseract {
                ui.colored_label(egui::Color32::from_rgb(130, 210, 120), format!("Detected: {}", engine.version()));
                ui.label(format!("Executable: {}", engine.executable().display()));
                let installed = engine.available_languages().iter().cloned().collect::<Vec<_>>().join(", ");
                ui.label(format!("Installed language packs: {}", if installed.is_empty() { "none detected".into() } else { installed }));
            } else {
                ui.colored_label(egui::Color32::from_rgb(235, 180, 90), "Tesseract was not detected. OCR is unavailable until an existing installation is selected.");
            }

            ui.add_space(8.0);
            ui.label("Fallback OCR language codes (comma-separated):");
            ui.add(egui::TextEdit::singleline(languages).desired_width(f32::INFINITY));
            ui.label("The initial English fallback uses the eng model. Automatic page-level language detection is not connected yet.");
            ui.label("Downloading or installing additional language packs will require your explicit permission.");

            ui.add_space(14.0);
            ui.separator();
            ui.heading("Legacy Word (.doc) export");
            ui.label("A genuine Word 97–2003 DOC file is created from the editable DOCX intermediate using an existing LibreOffice installation. The application will not download or install LibreOffice.");

            ui.horizontal(|ui| {
                ui.label("LibreOffice executable");
                ui.add(egui::TextEdit::singleline(libreoffice_path).desired_width(340.0));
                if ui.button("Browse…").clicked() {
                    if let Some(path) = rfd::FileDialog::new()
                        .add_filter("LibreOffice executable", &["exe", "com"])
                        .pick_file()
                    {
                        *libreoffice_path = path.display().to_string();
                    }
                }
            });

            ui.horizontal(|ui| {
                if ui.button("Detect / validate LibreOffice").clicked() {
                    let path = if libreoffice_path.trim().is_empty() {
                        None
                    } else {
                        Some(PathBuf::from(libreoffice_path.trim()))
                    };
                    action = Some(SettingsAction::ValidateLibreOffice(path));
                }
            });

            if let Some(exporter) = libreoffice {
                ui.colored_label(
                    egui::Color32::from_rgb(130, 210, 120),
                    format!("Detected: {}", exporter.version()),
                );
                ui.label(format!("Executable: {}", exporter.executable().display()));
                ui.label("Legacy DOC export is available on this computer.");
            } else {
                ui.colored_label(
                    egui::Color32::from_rgb(235, 180, 90),
                    "LibreOffice was not detected. Final .doc export will remain unavailable until an existing installation is selected.",
                );
            }

            ui.add_space(14.0);
            ui.separator();
            ui.heading("Output location");
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(output_directory).desired_width(460.0));
                if ui.button("Browse…").clicked() {
                    if let Some(path) = rfd::FileDialog::new().pick_folder() {
                        *output_directory = path.display().to_string();
                    }
                }
            });
            ui.label(format!("Current saved output folder: {}", settings.output_directory.display()));

            ui.add_space(14.0);
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("Save settings").clicked() {
                    action = Some(SettingsAction::Save);
                }
                ui.label(egui::RichText::new(status).small().color(egui::Color32::LIGHT_GRAY));
            });
        });

    action
}

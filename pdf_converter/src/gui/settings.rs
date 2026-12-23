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
    DownloadLanguagePacks(Vec<String>),
    Save,
}

pub fn show(
    ctx: &egui::Context,
    open: &mut bool,
    settings: &AppSettings,
    pdfium_loaded: bool,
    tesseract: Option<&TesseractEngine>,
    _libreoffice: Option<&LegacyDocExporter>,
    pdfium_path: &mut String,
    tesseract_path: &mut String,
    _libreoffice_path: &mut String,
    output_directory: &mut String,
    languages: &mut String,
    language_download_in_progress: bool,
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
            ui.label("The portable package loads its bundled PDFium and Tesseract runtimes automatically. You can override either path with a compatible local installation.");
            ui.add_space(12.0);

            ui.separator();
            ui.heading("PDF rendering engine");
            ui.label("PDFium renders scanned and image-containing PDF pages for OCR. The Windows package includes a compatible runtime.");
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
            ui.label("Tesseract runs locally and works offline. The Windows package includes English; additional models can be downloaded from this page with your permission.");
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
                ui.colored_label(egui::Color32::from_rgb(235, 180, 90), "Tesseract was not detected. Check that the portable tesseract folder is beside the application, or select an existing installation.");
            }

            ui.add_space(8.0);
            ui.label("Fallback OCR language codes (comma-separated; examples: eng, fra, deu, ara, chi_sim, tam):");
            ui.add(egui::TextEdit::singleline(languages).desired_width(f32::INFINITY));
            ui.label("The initial English fallback uses the eng model. Automatic page-level language detection is not connected yet.");
            let mut requested = languages.split(',')
                .map(str::trim)
                .filter(|language| !language.is_empty())
                .map(|language| language.replace('-', "_").to_ascii_lowercase())
                .collect::<Vec<_>>();
            let mut seen_languages = std::collections::HashSet::new();
            requested.retain(|language| seen_languages.insert(language.clone()));
            if requested.is_empty() {
                ui.label("Enter at least one Tesseract language code.");
            } else if let Some(engine) = tesseract {
                let missing = engine.missing_languages(&requested);
                if !missing.is_empty() {
                    ui.colored_label(egui::Color32::from_rgb(235, 180, 90), format!("Missing OCR models: {}", missing.join(", ")));
                    if language_download_in_progress {
                        ui.label("Downloading selected OCR models…");
                    } else if ui.button("Download missing language models").clicked() {
                        action = Some(SettingsAction::DownloadLanguagePacks(requested));
                        ui.label("This click authorizes a one-time download from the official Tesseract tessdata_fast repository. Models are saved under your Windows user profile; OCR then works offline.");
                    } else {
                        ui.label("Clicking the button authorizes a one-time download from the official Tesseract tessdata_fast repository. Models are saved under your Windows user profile; OCR then works offline.");
                    }
                } else {
                    ui.label("All selected OCR language models are installed.");
                }
            } else if language_download_in_progress {
                ui.label("Downloading OCR language models…");
            } else {
                ui.label("Detect a Tesseract runtime before downloading language models.");
            }

            ui.add_space(14.0);
            ui.separator();
            ui.heading("Word document output");
            ui.colored_label(egui::Color32::from_rgb(130, 210, 120), "Editable .docx files are generated internally. Microsoft Word and LibreOffice are not required.");
            ui.label("Native binary .doc (Word 97–2003) export is a separate compatibility feature and will not be offered until its offline writer passes document-integrity and compatibility tests.");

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

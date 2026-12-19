use crate::core::models::{AppMode, ConversionMethod, JobItem, SubmissionItem};
use crate::gui;
use eframe::egui;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stage { Welcome, Files, Methods, Processing, Results }

pub struct PdfConverterApp {
    stage: Stage,
    mode: Option<AppMode>,
    selected_items: Vec<SubmissionItem>,
    items: Vec<JobItem>,
    methods: Vec<ConversionMethod>,
    status: String,
    job_id: Option<String>,
}

impl PdfConverterApp {
    pub fn new() -> Self {
        Self {
            stage: Stage::Welcome,
            mode: None,
            selected_items: vec![],
            items: vec![],
            methods: vec![],
            status: "Ready".into(),
            job_id: None,
        }
    }

    fn go_back(&mut self) {
        self.stage = match self.stage {
            Stage::Welcome => Stage::Welcome,
            Stage::Files => Stage::Welcome,
            Stage::Methods => Stage::Files,
            Stage::Processing => Stage::Methods,
            Stage::Results => Stage::Welcome,
        };
    }

    fn start_job(&mut self) {
        if self.selected_items.is_empty() {
            self.status = "Select at least one PDF, folder or ZIP archive.".into();
            return;
        }
        if self.methods.is_empty() {
            self.status = "Select at least one conversion method.".into();
            return;
        }

        // ZIPs are deliberately blocked until safe extraction is implemented.
        // This prevents a mixed submission from silently processing only its PDFs.
        if self.selected_items.iter().any(|item| item.kind == "ZIP") {
            self.status = "This submission includes a ZIP archive. ZIP extraction is not implemented in this build, so no files were started. Remove the ZIP or wait for archive support.".into();
            return;
        }

        // Folder traversal and content hashing happen only after the user chooses
        // conversion methods and presses Process. No full-file hashing is done
        // while the user is still selecting files or navigating the wizard.
        let (pdfs, warnings) = crate::intake::selection::discover_pdfs(&self.selected_items);
        self.items = pdfs;

        if self.items.is_empty() {
            self.status = if warnings.is_empty() {
                "No processable PDF files were found in the selected items.".into()
            } else {
                warnings.join(" | ")
            };
            return;
        }

        self.status = if warnings.is_empty() {
            format!("{} unique PDF file(s) queued.", self.items.len())
        } else {
            format!("{} unique PDF file(s) queued. {}", self.items.len(), warnings.join(" | "))
        };
        self.job_id = Some(uuid::Uuid::new_v4().to_string());
        self.status.push_str(" Conversion engine integration is pending.");
        self.stage = Stage::Processing;
    }

    fn start_new_run(&mut self) {
        self.selected_items.clear();
        self.items.clear();
        self.methods.clear();
        self.job_id = None;
        self.status = "Ready for a new run.".into();
        self.stage = Stage::Welcome;
    }
}

impl eframe::App for PdfConverterApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        gui::theme::apply(ctx);

        egui::TopBottomPanel::top("header").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading("PDF CONVERTER");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label("RUST · OFFLINE FIRST");
                });
            });
            ui.add_space(8.0);
            gui::navigation::progress(ui, self.stage);
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add_space(20.0);
            let mut next_stage = None;

            match self.stage {
                Stage::Welcome => {
                    if gui::welcome::show(ui, &mut self.mode) {
                        next_stage = Some(Stage::Files);
                    }
                }
                Stage::Files => {
                    if gui::file_selection::show(ui, &mut self.selected_items, &mut self.status) {
                        next_stage = Some(Stage::Methods);
                    }
                }
                Stage::Methods => {
                    if gui::conversion_selection::show(ui, &mut self.methods) {
                        self.start_job();
                    }
                }
                Stage::Processing => {
                    if gui::processing::show(ui, &self.items, &self.methods, &self.status) {
                        next_stage = Some(Stage::Results);
                    }
                }
                Stage::Results => {
                    if gui::results::show(ui, &self.job_id, &self.items, &self.methods) {
                        self.start_new_run();
                    }
                }
            }

            if let Some(stage) = next_stage {
                self.stage = stage;
            }

            ui.add_space(24.0);
            ui.separator();
            ui.horizontal(|ui| {
                if !matches!(self.stage, Stage::Welcome | Stage::Processing | Stage::Results)
                    && ui.button("← Back").clicked()
                {
                    self.go_back();
                }
                ui.label(
                    egui::RichText::new(&self.status)
                        .small()
                        .color(egui::Color32::LIGHT_GRAY),
                );
            });
        });

        // Files/folders/ZIPs dropped onto the window become selected submission items.
        let dropped: Vec<_> = ctx.input(|input| {
            input.raw.dropped_files.iter().filter_map(|file| file.path.clone()).collect()
        });
        if !dropped.is_empty() && matches!(self.stage, Stage::Files) {
            for path in dropped {
                if let Err(error) =
                    crate::intake::selection::add_path(&mut self.selected_items, &path)
                {
                    self.status = error.to_string();
                }
            }
        }
    }
}

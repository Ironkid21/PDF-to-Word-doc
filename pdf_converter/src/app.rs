use crate::core::models::{AppMode, ConversionMethod, JobItem, SubmissionItem};
use crate::gui;
use crate::intake::archive_manager::{
    ArchivePasswordRequest, ArchivePasswords, SkippedArchives,
};
use eframe::egui;
use std::collections::HashSet;
use zeroize::Zeroizing;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stage { Welcome, Files, Methods, Processing, Results }

pub struct PdfConverterApp {
    stage: Stage,
    mode: Option<AppMode>,
    selected_items: Vec<SubmissionItem>,
    items: Vec<JobItem>,
    _archive_workspace: Option<tempfile::TempDir>,
    archive_passwords: ArchivePasswords,
    skipped_archives: SkippedArchives,
    password_request: Option<ArchivePasswordRequest>,
    password_input: Zeroizing<String>,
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
            _archive_workspace: None,
            archive_passwords: ArchivePasswords::new(),
            skipped_archives: SkippedArchives::new(),
            password_request: None,
            password_input: Zeroizing::new(String::new()),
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

        // Folder traversal, archive extraction and content hashing happen only
        // after the user chooses conversion methods and presses Process.
        let discovery = crate::intake::selection::discover_pdfs(
            &self.selected_items,
            &self.archive_passwords,
            &self.skipped_archives,
        );

        let (pdfs, warnings, archive_workspace) = match discovery {
            Ok(result) => result,
            Err(request) => {
                if request.password_rejected {
                    // Remove the rejected password before displaying the retry prompt.
                    self.archive_passwords.remove(&request.archive_label);
                    self.password_input.clear();
                    self.status = "The password was not accepted. Please try again.";
                } else {
                    self.status = "A password is required to continue extracting this archive.";
                }
                self.password_request = Some(request);
                self._archive_workspace = None;
                self.items.clear();
                return;
            }
        };

        self.password_request = None;
        self.items = pdfs;
        self._archive_workspace = archive_workspace;

        if self.items.is_empty() {
            self._archive_workspace = None;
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
            format!(
                "{} unique PDF file(s) queued. Warnings: {}",
                self.items.len(),
                warnings.join(" | ")
            )
        };
        self.job_id = Some(uuid::Uuid::new_v4().to_string());
        self.status.push_str(" Conversion engine integration is pending.");
        self.stage = Stage::Processing;
    }

    fn submit_archive_password(&mut self, request: &ArchivePasswordRequest) {
        let password = std::mem::take(&mut *self.password_input);
        self.archive_passwords.insert(
            request.archive_label.clone(),
            Zeroizing::new(password),
        );
        self.password_request = None;
        self.start_job();
    }

    fn skip_protected_archive(&mut self, request: &ArchivePasswordRequest) {
        self.archive_passwords.remove(&request.archive_label);
        self.skipped_archives.insert(request.archive_label.clone());
        self.password_input.clear();
        self.password_request = None;
        self.start_job();
    }

    fn cancel_password_prompt(&mut self) {
        self.password_input.clear();
        self.archive_passwords.clear();
        self.skipped_archives.clear();
        self.password_request = None;
        self.status = "ZIP password request cancelled. No conversion was started.".into();
    }

    fn start_new_run(&mut self) {
        self.selected_items.clear();
        self.items.clear();
        self._archive_workspace = None;
        self.archive_passwords.clear();
        self.skipped_archives.clear();
        self.password_request = None;
        self.password_input.clear();
        self.methods.clear();
        self.job_id = None;
        self.status = "Ready for a new run.".into();
        self.stage = Stage::Welcome;
    }

    fn show_password_prompt(&mut self, ctx: &egui::Context) {
        let Some(request) = self.password_request.clone() else {
            return;
        };

        let mut action = PasswordPromptAction::None;
        egui::Window::new("ZIP password required")
            .id(egui::Id::new("zip-password-prompt"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_min_width(430.0);
                ui.label("This archive contains password-protected content.");
                ui.add_space(8.0);
                ui.label(egui::RichText::new(&request.archive_label).strong());
                ui.label(format!("Protected item: {}", request.entry_name));
                ui.add_space(8.0);

                if request.password_rejected {
                    ui.colored_label(
                        egui::Color32::from_rgb(240, 110, 100),
                        "That password was incorrect. Please try again.",
                    );
                }

                ui.label("Enter the archive password:");
                let response = ui.add(
                    egui::TextEdit::singleline(&mut *self.password_input)
                        .password(true)
                        .desired_width(f32::INFINITY),
                );
                if response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)) {
                    if !self.password_input.is_empty() {
                        action = PasswordPromptAction::Unlock;
                    }
                }

                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if ui.add_enabled(
                        !self.password_input.is_empty(),
                        egui::Button::new("Unlock archive"),
                    ).clicked() {
                        action = PasswordPromptAction::Unlock;
                    }
                    if ui.button("Skip protected archive").clicked() {
                        action = PasswordPromptAction::Skip;
                    }
                    if ui.button("Cancel").clicked() {
                        action = PasswordPromptAction::Cancel;
                    }
                });

                ui.add_space(6.0);
                ui.label(
                    egui::RichText::new(
                        "Passwords are held temporarily in memory only. They are not saved to job history or logs.",
                    ).small().color(egui::Color32::GRAY),
                );
            });

        match action {
            PasswordPromptAction::Unlock => self.submit_archive_password(&request),
            PasswordPromptAction::Skip => self.skip_protected_archive(&request),
            PasswordPromptAction::Cancel => self.cancel_password_prompt(),
            PasswordPromptAction::None => {}
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PasswordPromptAction {
    None,
    Unlock,
    Skip,
    Cancel,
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
                    && self.password_request.is_none()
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

        self.show_password_prompt(ctx);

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

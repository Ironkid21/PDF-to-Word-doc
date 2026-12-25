use super::{conversion_selection::format_name, theme};
use crate::core::models::ConversionMethod;
use eframe::egui;
use std::time::{Duration, Instant};

/// Progress of one input, built from worker events.
pub struct FileRun {
    pub name: String,
    pub started: Option<Instant>,
    pub elapsed: Option<Duration>,
    pub outputs: Vec<ConversionMethod>,
    pub failed: bool,
}

impl FileRun {
    pub fn new(name: String) -> Self {
        Self { name, started: None, elapsed: None, outputs: Vec::new(), failed: false }
    }

    pub fn stop(&mut self) {
        if let Some(started) = self.started.take() { self.elapsed = Some(started.elapsed()); }
    }

    fn state(&self) -> (&'static str, egui::Color32) {
        if self.failed { ("Failed", egui::Color32::from_rgb(235, 100, 90)) }
        else if self.started.is_some() { ("Converting", theme::ACCENT) }
        else if self.elapsed.is_some() || !self.outputs.is_empty() { ("Done", theme::SUCCESS) }
        else { ("Waiting", theme::MUTED) }
    }
}

pub fn duration_text(value: Option<Duration>) -> String {
    match value.map(|value| value.as_secs_f32()) {
        Some(seconds) if seconds < 60.0 => format!("{seconds:.1} s"),
        Some(seconds) => format!("{} min {} s", seconds as u64 / 60, seconds as u64 % 60),
        None => "\u{2014}".into(),
    }
}

pub fn show(ui: &mut egui::Ui, files: &[FileRun], status: &str, progress: f32) {
    ui.label(theme::heading("Converting"));
    ui.add(egui::ProgressBar::new(progress.clamp(0.0, 1.0)).show_percentage().fill(theme::ACCENT.gamma_multiply(0.6)));
    ui.label(egui::RichText::new(status).color(theme::MUTED));
    let done = files.iter().filter(|file| file.elapsed.is_some()).count();
    ui.label(format!("{done} of {} file(s) finished", files.len()));
    let name_width = (ui.available_width() - 360.0).max(150.0);
    egui::Grid::new("progress").striped(true).spacing([20.0, 10.0]).show(ui, |ui| {
        for title in ["File", "Status", "Time", "Created"] { ui.label(theme::caps(title, 11.0, theme::ACCENT)); }
        ui.end_row();
        for file in files {
            theme::name_cell(ui, name_width, &file.name);
            let (text, color) = file.state();
            ui.colored_label(color, text);
            ui.label(duration_text(file.started.map(|start| start.elapsed()).or(file.elapsed)));
            ui.label(file.outputs.iter().map(|method| format_name(*method)).collect::<Vec<_>>().join(", "));
            ui.end_row();
        }
    });
}

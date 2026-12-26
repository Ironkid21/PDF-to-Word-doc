use crate::storage::history::{JobHistoryEntry, JobHistoryEvent};
use eframe::egui;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HistoryAction {
    Refresh,
    Select(String),
    Delete(String),
    Resume(String),
}

pub fn show(
    ui: &mut egui::Ui,
    entries: &[JobHistoryEntry],
    selected_job_id: Option<&str>,
    events: &[JobHistoryEvent],
    status: &str,
) -> Option<HistoryAction> {
    let mut action = None;

    ui.label(super::theme::heading("Job History"));
    ui.scope(|ui| {
            ui.horizontal(|ui| {
                ui.label(status);
                if ui.button("Refresh").clicked() {
                    action = Some(HistoryAction::Refresh);
                }
            });

            ui.add_space(8.0);
            ui.label(
                egui::RichText::new(
                    "History contains local job metadata and output paths only. Deleting a record never deletes generated Word files.",
                )
                .small()
                .color(egui::Color32::GRAY),
            );
            ui.separator();

            if let Some(job_id) = selected_job_id {
                super::theme::card(ui, "Record details", |ui| {
                    let mut report = format!("PDF to Word job history\nJob ID: {job_id}\n");
                    if let Some(entry) = entries.iter().find(|entry| entry.job_id == job_id) {
                        report += &format!("Status: {}\nCreated: {}\nInputs: {}  Outputs: {}  Failures: {}  Warnings: {}\n",
                            entry.status, entry.created_at, entry.input_count, entry.outputs_created, entry.failed_operations, entry.warning_count);
                    }
                    for event in events {
                        let file = event.file_index.map(|index| format!(" file #{index}")).unwrap_or_default();
                        report += &format!("\n[{}] {}{file} {}\n{}\n", event.created_at, event.event_type,
                            event.method.as_deref().unwrap_or(""), event.message);
                    }
                    let saved = egui::Id::new("history-save-result");
                    ui.horizontal(|ui| {
                        if ui.button("Copy details").clicked() {
                            ui.ctx().copy_text(report.clone());
                        }
                        if ui.button("Download as .txt").clicked() {
                            if let Some(path) = rfd::FileDialog::new().add_filter("Text file", &["txt"])
                                .set_file_name(format!("history-{job_id}.txt")).save_file() {
                                let message = match std::fs::write(&path, report.replace('\n', "\r\n")) {
                                    Ok(()) => format!("Saved to {}", path.display()),
                                    Err(error) => format!("Could not save: {error}"),
                                };
                                ui.data_mut(|data| data.insert_temp(saved, message));
                            }
                        }
                        ui.label(ui.data(|data| data.get_temp::<String>(saved)).unwrap_or_default());
                    });
                    egui::ScrollArea::vertical().id_salt("history-details").max_height(280.0).auto_shrink([false, true])
                        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
                        .show(ui, |ui| { ui.add(egui::Label::new(report.as_str()).wrap()); });
                });
            }

            egui::ScrollArea::vertical()
                .id_salt("history-list")
                .max_height(420.0)
                .show(ui, |ui| {
                    if entries.is_empty() {
                        ui.label("No saved jobs yet.");
                    }

                    for entry in entries {
                        ui.group(|ui| {
                            ui.horizontal(|ui| {
                                ui.vertical(|ui| {
                                    ui.label(
                                        egui::RichText::new(&entry.status)
                                            .strong()
                                            .color(status_color(&entry.status)),
                                    );
                                    ui.label(format!(
                                        "{} · {} input(s) · {} method(s)",
                                        entry.created_at,
                                        entry.input_count,
                                        entry.method_count
                                    ));
                                    ui.label(format!(
                                        "{} output(s) · {} failure(s) · {} warning(s)",
                                        entry.outputs_created,
                                        entry.failed_operations,
                                        entry.warning_count
                                    ));
                                    if !entry.completed_at.as_deref().unwrap_or("").is_empty() {
                                        ui.label(format!(
                                            "Finished: {}",
                                            entry.completed_at.as_deref().unwrap_or_default()
                                        ));
                                    }
                                });

                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if matches!(entry.status.as_str(), "Interrupted" | "Cancelled" | "Failed" | "CompletedWithErrors")
                                            && ui.button("Resume").clicked() {
                                            action = Some(HistoryAction::Resume(entry.job_id.clone()));
                                        }
                                        if ui.button("Delete history").clicked() {
                                            action = Some(HistoryAction::Delete(
                                                entry.job_id.clone(),
                                            ));
                                        }
                                        if ui.button("Details").clicked() {
                                            action = Some(HistoryAction::Select(
                                                entry.job_id.clone(),
                                            ));
                                        }
                                    },
                                );
                            });
                            ui.label(
                                egui::RichText::new(format!("Job ID: {}", entry.job_id))
                                    .small()
                                    .monospace()
                                    .color(egui::Color32::GRAY),
                            );
                        });
                    }
                });

        });

    action
}

fn status_color(status: &str) -> egui::Color32 {
    match status {
        "Completed" => egui::Color32::from_rgb(130, 210, 120),
        "CompletedWithErrors" | "Interrupted" => egui::Color32::from_rgb(230, 180, 80),
        "Failed" => egui::Color32::from_rgb(235, 100, 90),
        _ => super::theme::ACCENT,
    }
}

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
    ctx: &egui::Context,
    open: &mut bool,
    entries: &[JobHistoryEntry],
    selected_job_id: Option<&str>,
    events: &[JobHistoryEvent],
    status: &str,
) -> Option<HistoryAction> {
    let mut action = None;

    egui::Window::new("Job History")
        .open(open)
        .collapsible(false)
        .resizable(true)
        .default_size([850.0, 620.0])
        .show(ctx, |ui| {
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

            egui::ScrollArea::vertical()
                .max_height(300.0)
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

            if let Some(job_id) = selected_job_id {
                ui.separator();
                ui.heading("Selected job events");
                ui.label(egui::RichText::new(job_id).small().monospace());
                egui::ScrollArea::vertical()
                    .max_height(220.0)
                    .show(ui, |ui| {
                        if events.is_empty() {
                            ui.label("No event details are available for this job.");
                        }
                        for event in events {
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new(&event.event_type).strong());
                                if let Some(method) = &event.method {
                                    ui.label(method);
                                }
                                if let Some(index) = event.file_index {
                                    ui.label(format!("File #{index}"));
                                }
                                ui.label(
                                    egui::RichText::new(&event.created_at)
                                        .small()
                                        .color(egui::Color32::GRAY),
                                );
                            });
                            ui.label(&event.message);
                            ui.add_space(4.0);
                        }
                    });
            }
        });

    action
}

fn status_color(status: &str) -> egui::Color32 {
    match status {
        "Completed" => egui::Color32::from_rgb(130, 210, 120),
        "CompletedWithErrors" | "Interrupted" => egui::Color32::from_rgb(230, 180, 80),
        "Failed" => egui::Color32::from_rgb(235, 100, 90),
        _ => egui::Color32::LIGHT_BLUE,
    }
}

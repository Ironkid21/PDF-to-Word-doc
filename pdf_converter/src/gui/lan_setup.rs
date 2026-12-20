use crate::lan::LanHostAdvertisement;
use eframe::egui;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LanRole {
    Host,
    Client,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LanSetupAction {
    None,
    StartHost,
    ContinueAsClient,
    StopHost,
    ReconnectResults,
}

pub fn show(
    ui: &mut egui::Ui,
    role: &mut LanRole,
    host_address: &mut String,
    pairing_code: &mut String,
    hosts: &mut Vec<LanHostAdvertisement>,
    host_status: &str,
    host_running: bool,
    status: &mut String,
    reconnect_job_id: &mut String,
) -> LanSetupAction {
    let mut action = LanSetupAction::None;
    ui.heading(egui::RichText::new("LAN workspace").size(30.0));
    ui.label("Choose whether this computer will process jobs or submit PDFs to another computer.");
    ui.add_space(18.0);
    ui.add_enabled_ui(!host_running, |ui| {
        ui.horizontal(|ui| {
            if ui.selectable_label(*role == LanRole::Host, "HOST — process jobs").clicked() {
                *role = LanRole::Host;
            }
            if ui.selectable_label(*role == LanRole::Client, "CLIENT — submit PDFs").clicked() {
                *role = LanRole::Client;
            }
        });
    });
    ui.add_space(14.0);
    ui.label("Pairing code (minimum 8 characters)");
    ui.add(egui::TextEdit::singleline(pairing_code).password(true).desired_width(320.0));
    ui.add_space(10.0);
    match role {
        LanRole::Host => {
            ui.label("Keep this application running while clients submit jobs.");
            if host_running {
                ui.colored_label(egui::Color32::LIGHT_GREEN, host_status);
                if ui.button("Stop LAN host").clicked() {
                    action = LanSetupAction::StopHost;
                }
            } else if ui.add_enabled(pairing_code.trim().len() >= 8, egui::Button::new("Start LAN host")).clicked() {
                action = LanSetupAction::StartHost;
            }
        }
        LanRole::Client => {
            ui.horizontal(|ui| {
                ui.label("Host address");
                ui.add(egui::TextEdit::singleline(host_address).hint_text("192.168.1.20:port").desired_width(260.0));
                if ui.button("Discover hosts").clicked() {
                    match crate::lan::discover_hosts(Duration::from_millis(900)) {
                        Ok(found) => {
                            *hosts = found;
                            *status = if hosts.is_empty() {
                                "No compatible LAN hosts were discovered. Check that the host is running and both computers are on the same private network.".into()
                            } else {
                                format!("{} compatible LAN host(s) discovered.", hosts.len())
                            };
                        }
                        Err(error) => *status = format!("LAN discovery failed: {error:#}"),
                    }
                }
            });
            for host in hosts.iter() {
                if ui.selectable_label(
                    host_address.as_str() == format!("{}:{}", host.address, host.port),
                    format!("{} — {}:{}", host.host_name, host.address, host.port),
                ).clicked() {
                    *host_address = format!("{}:{}", host.address, host.port);
                }
            }
            if ui.add_enabled(
                !host_address.trim().is_empty() && pairing_code.trim().len() >= 8,
                egui::Button::new("Continue to files →"),
            ).clicked() {
                action = LanSetupAction::ContinueAsClient;
            }
            ui.add_space(14.0);
            ui.separator();
            ui.label("Retrieve a completed job after a dropped connection");
            ui.add(egui::TextEdit::singleline(reconnect_job_id).hint_text("Paste the saved job ID").desired_width(320.0));
            if ui.add_enabled(
                !host_address.trim().is_empty() && pairing_code.trim().len() >= 8 && !reconnect_job_id.trim().is_empty(),
                egui::Button::new("Reconnect and download results"),
            ).clicked() {
                action = LanSetupAction::ReconnectResults;
            }
        }
    }
    if !status.is_empty() {
        ui.add_space(12.0);
        ui.label(status.as_str());
    }
    action
}

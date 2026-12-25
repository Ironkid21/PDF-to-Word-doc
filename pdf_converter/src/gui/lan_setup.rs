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
    ui.label(super::theme::heading("LAN workspace"));
    ui.label("1. Choose this computer's role.  2. Enter the shared pairing code.  3. Continue.");
    ui.add_space(18.0);
    ui.add_enabled_ui(!host_running, |ui| {
        ui.horizontal(|ui| {
            if ui.selectable_label(*role == LanRole::Host, "HOST — this computer converts files for others").clicked() {
                *role = LanRole::Host;
            }
            if ui.selectable_label(*role == LanRole::Client, "CLIENT — send my PDFs to a host").clicked() {
                *role = LanRole::Client;
            }
        });
    });
    ui.add_space(14.0);
    ui.label("Pairing code (8 characters or more). Type the same code on the host and on every client.");
    ui.add(egui::TextEdit::singleline(pairing_code).password(true).desired_width(320.0));
    ui.add_space(10.0);
    match role {
        LanRole::Host => {
            ui.label("Keep this application running while clients submit jobs.");
            if host_running {
                ui.colored_label(super::theme::SUCCESS, host_status);
                if ui.button("Stop LAN host").clicked() {
                    action = LanSetupAction::StopHost;
                }
            } else if ui.add_enabled(pairing_code.trim().len() >= 8, egui::Button::new("Start LAN host")).clicked() {
                action = LanSetupAction::StartHost;
            }
        }
        LanRole::Client => {
            ui.label("Host address is filled in automatically when one host is found. Otherwise pick a host below or type its address.");
            let searched = egui::Id::new("lan-auto-search");
            if !ui.data(|data| data.get_temp::<bool>(searched).unwrap_or(false)) {
                ui.data_mut(|data| data.insert_temp(searched, true));
                if let Ok(found) = crate::lan::discover_hosts(Duration::from_millis(900)) {
                    if let [only] = found.as_slice() { *host_address = format!("{}:{}", only.address, only.port); }
                    *hosts = found;
                }
            }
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

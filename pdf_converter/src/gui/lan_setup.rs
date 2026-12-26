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
    ui.label(super::theme::heading("\u{1F5A7}  LAN workspace").size(24.0));
    ui.label("1. Choose this computer's role.  2. Set the pairing code.  3. Start the host, or connect to it.");
    ui.add_space(8.0);
    ui.add_enabled_ui(!host_running, |ui| {
        ui.columns(2, |columns| {
            for (column, value, text) in [
                (0, LanRole::Host, "\u{1F4BB}  HOST: this computer converts files for others"),
                (1, LanRole::Client, "\u{27A1}  CLIENT: send my PDFs to a host"),
            ] {
                let selected = *role == value;
                let colour = if selected { super::theme::BG } else { super::theme::TEXT };
                let fill = if selected { super::theme::ACCENT } else { super::theme::RAISED };
                let button = egui::Button::new(egui::RichText::new(text).color(colour).size(15.0)).fill(fill).wrap();
                let width = columns[column].available_width();
                if columns[column].add_sized([width, 52.0], button).clicked() {
                    *role = value;
                }
            }
        });
    });
    ui.add_space(6.0);
    super::theme::card(ui, "\u{1F517}  Pairing code", |ui| {
        ui.label(match role {
            LanRole::Host => "A password that you create here. It lets only your colleagues connect and encrypts the transfer. Give it to them.",
            LanRole::Client => "Ask the person running the host computer for this code and type it exactly.",
        });
        let show = egui::Id::new("lan-show-code");
        let mut visible = ui.data(|data| data.get_temp::<bool>(show).unwrap_or(false));
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled(!host_running, egui::TextEdit::singleline(pairing_code)
                .password(!visible).hint_text("At least 8 characters").desired_width(300.0));
            if ui.checkbox(&mut visible, "Show").changed() {
                ui.data_mut(|data| data.insert_temp(show, visible));
            }
            if *role == LanRole::Host && !host_running && ui.button("Generate code").clicked() {
                *pairing_code = uuid::Uuid::new_v4().simple().to_string()[..10].to_uppercase();
                ui.data_mut(|data| data.insert_temp(show, true));
            }
            if ui.add_enabled(!pairing_code.is_empty(), egui::Button::new("\u{1F4CB} Copy")).clicked() {
                ui.ctx().copy_text(pairing_code.clone());
                *status = "Pairing code copied.".into();
            }
        });
    });
    match role {
        LanRole::Host => super::theme::card(ui, "\u{25B6}  Host", |ui| {
            ui.label("Keep this application open while clients submit jobs.");
            if host_running {
                ui.colored_label(super::theme::SUCCESS, host_status);
                if ui.button("Stop LAN host").clicked() {
                    action = LanSetupAction::StopHost;
                }
            } else if ui.add_enabled(pairing_code.trim().len() >= 8, super::theme::primary("Start LAN host")).clicked() {
                action = LanSetupAction::StartHost;
            }
        }),
        LanRole::Client => {
            super::theme::card(ui, "\u{1F5A5}  Host address", |ui| {
                ui.label("Filled in automatically when one host is found. Otherwise pick a host or type its address.");
                let searched = egui::Id::new("lan-auto-search");
                if !ui.data(|data| data.get_temp::<bool>(searched).unwrap_or(false)) {
                    ui.data_mut(|data| data.insert_temp(searched, true));
                    if let Ok(found) = crate::lan::discover_hosts(Duration::from_millis(900)) {
                        if let [only] = found.as_slice() { *host_address = format!("{}:{}", only.address, only.port); }
                        *hosts = found;
                    }
                }
                ui.horizontal_wrapped(|ui| {
                    ui.add(egui::TextEdit::singleline(host_address).hint_text("192.168.1.20:port").desired_width(260.0));
                    if ui.button("\u{1F50D} Discover hosts").clicked() {
                        match crate::lan::discover_hosts(Duration::from_millis(900)) {
                            Ok(found) => {
                                *hosts = found;
                                *status = if hosts.is_empty() {
                                    "No LAN hosts found. Check that the host is running and both computers are on the same private network.".into()
                                } else {
                                    format!("{} LAN host(s) found.", hosts.len())
                                };
                            }
                            Err(error) => *status = format!("LAN discovery failed: {error:#}"),
                        }
                    }
                });
                for host in hosts.iter() {
                    let address = format!("{}:{}", host.address, host.port);
                    if ui.selectable_label(*host_address == address, format!("{}  {address}", host.host_name)).clicked() {
                        *host_address = address;
                    }
                }
            });
            super::theme::card(ui, "\u{1F4BC}  Retrieve a completed job after a dropped connection", |ui| {
                ui.add(egui::TextEdit::singleline(reconnect_job_id).hint_text("Paste the saved job ID").desired_width(320.0));
                if ui.add_enabled(
                    !host_address.trim().is_empty() && pairing_code.trim().len() >= 8 && !reconnect_job_id.trim().is_empty(),
                    egui::Button::new("\u{27F3} Reconnect and download results"),
                ).clicked() {
                    action = LanSetupAction::ReconnectResults;
                }
            });
        }
    }
    action
}

use super::{super::app::Stage, theme};
use eframe::egui;

pub fn progress(ui: &mut egui::Ui, stage: Stage) {
    let steps = [("01", "FILES AND OUTPUT", Stage::Files), ("02", "PROCESS", Stage::Processing), ("03", "RESULTS", Stage::Results)];
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        for (index, (number, label, target)) in steps.iter().enumerate() {
            let active = *target == stage || (stage == Stage::Methods && *target == Stage::Files);
            let complete = matches!((stage, *target), (Stage::Processing, Stage::Files) | (Stage::Results, Stage::Files | Stage::Processing));
            let color = if active { theme::ACCENT } else if complete { theme::SUCCESS } else { theme::MUTED };
            ui.label(egui::RichText::new(format!("{number}  {label}")).size(11.0).strong().color(color));
            if index != steps.len()-1 { ui.label(egui::RichText::new("›").color(theme::BORDER)); }
        }
    });
    ui.add_space(8.0);
    ui.separator();
}

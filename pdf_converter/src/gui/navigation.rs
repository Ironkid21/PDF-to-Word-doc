use super::{super::app::Stage, theme};
use eframe::egui;

pub fn progress(ui: &mut egui::Ui, stage: Stage) {
    let current = match stage {
        Stage::Files => 0,
        Stage::Methods | Stage::Processing => 1,
        Stage::Results => 2,
        Stage::Welcome | Stage::LanSetup => usize::MAX,
    };
    ui.horizontal(|ui| {
        for (index, label) in ["Add files", "Conversion", "Export"].iter().enumerate() {
            let active = index == current;
            let number = if active { theme::ACCENT } else { theme::MUTED };
            ui.label(theme::caps(&format!("0{}", index + 1), 11.0, number).strong());
            let text = ui.label(theme::caps(label, 11.0, if active { theme::ACCENT } else { theme::MUTED }));
            if active {
                let y = text.rect.bottom() + 8.0;
                ui.painter().hline(text.rect.left() - 34.0..=text.rect.right(), y, egui::Stroke::new(1.5, theme::ACCENT));
            }
            if index < 2 {
                let (rect, _) = ui.allocate_exact_size(egui::vec2(34.0, 12.0), egui::Sense::hover());
                ui.painter().hline(rect.x_range(), rect.center().y, egui::Stroke::new(1.0, theme::BORDER));
            }
        }
    });
}

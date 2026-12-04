use crate::model::UiState;
use eframe::egui;

pub fn render(ui: &mut egui::Ui, _state: &mut UiState) {
    ui.heading("Toolchains & Containers");
    ui.label("View 3 — implemented in P04-S04.");
}

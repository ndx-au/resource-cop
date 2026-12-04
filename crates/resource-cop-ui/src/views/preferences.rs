use eframe::egui;
use rcop_core::ProfileName;

use crate::ipc_client::set_profile;
use crate::model::UiState;
use crate::prefs::{save_preferences, DEFAULT_UI_SCALE, MAX_UI_SCALE, MIN_UI_SCALE};

pub fn render(ui: &mut egui::Ui, state: &mut UiState) {
    ui.heading("Preferences");
    ui.add_space(6.0);

    ui.group(|ui| {
        ui.strong("Display & Text Size");
        ui.label("Adjust the UI scale factor (applied immediately and saved across launches).");
        ui.add_space(4.0);

        let mut scale = state.prefs.ui_scale;
        let slider = ui.add(
            egui::Slider::new(&mut scale, MIN_UI_SCALE..=MAX_UI_SCALE)
                .step_by(0.05)
                .text("UI Scale")
                .custom_formatter(|v, _| format!("{:.0}%", v * 100.0)),
        );

        let mut changed = slider.changed();
        ui.horizontal(|ui| {
            for (label, preset) in [
                ("100%", 1.00_f32),
                ("125%", 1.25_f32),
                ("150%", 1.50_f32),
                ("175%", 1.75_f32),
                ("200%", 2.00_f32),
            ] {
                let selected = (scale - preset).abs() < 0.01;
                if ui.selectable_label(selected, label).clicked() {
                    scale = preset;
                    changed = true;
                }
            }
            if ui.button("Reset").clicked() {
                scale = DEFAULT_UI_SCALE;
                changed = true;
            }
        });

        if changed {
            state.prefs.ui_scale = scale.clamp(MIN_UI_SCALE, MAX_UI_SCALE);
            if let Err(err) = save_preferences(&state.prefs) {
                state.action_banner = Some(format!("Failed to save preferences: {err}"));
            } else {
                state.action_banner = Some(format!(
                    "Saved UI scale {:.0}%",
                    state.prefs.ui_scale * 100.0
                ));
            }
        }
    });

    ui.add_space(10.0);

    ui.group(|ui| {
        ui.strong("Daemon Resource Profile");
        let current = state.status.as_ref().map(|s| s.active_profile);
        ui.horizontal(|ui| {
            for (label, profile) in [
                ("Balanced", ProfileName::Balanced),
                ("Agent Swarm", ProfileName::AgentSwarm),
                ("Build Sprint", ProfileName::BuildSprint),
                ("Quiet / Battery", ProfileName::QuietBattery),
            ] {
                let selected = current == Some(profile);
                if ui.selectable_label(selected, label).clicked() {
                    match set_profile(state.socket_override.as_deref(), profile) {
                        Ok(res) => {
                            state.action_banner = Some(format!(
                                "Switched daemon profile to {}",
                                res.active_profile.as_str()
                            ));
                        }
                        Err(err) => {
                            state.action_banner = Some(format!("Profile switch failed: {err}"));
                        }
                    }
                }
            }
        });
    });
}

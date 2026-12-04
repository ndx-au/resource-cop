use eframe::egui::{self, Color32, Pos2, ProgressBar, RichText, Stroke, Vec2};
use rcop_core::{launch_tmog, ProfileName, TmogLaunchOutcome, TMOG_INSTALL_URL};

use crate::ipc_client::{freeze_or_thaw, set_profile};
use crate::model::{PsiHistoryRing, UiState};

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
const MIB: f64 = 1024.0 * 1024.0;

pub fn render(ui: &mut egui::Ui, state: &mut UiState) {
    let (banner_label, [r, g, b]) = state.governor_banner();
    let banner_color = Color32::from_rgb(r, g, b);

    egui::Frame::group(ui.style())
        .fill(banner_color.linear_multiply(0.18))
        .stroke(Stroke::new(1.5, banner_color))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(banner_label)
                        .strong()
                        .size(18.0)
                        .color(banner_color),
                );
                ui.separator();
                if let Some(ref st) = state.status {
                    ui.label(format!(
                        "Daemon v{} | Profile: {}",
                        st.daemon_version,
                        st.active_profile.as_str()
                    ));
                } else {
                    ui.label("resource-copd socket unreachable — local telemetry fallback active");
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Inspect in TMOG").clicked() {
                        match launch_tmog(state.tmog_path.as_deref()) {
                            TmogLaunchOutcome::Launched { path, pid } => {
                                state.action_banner =
                                    Some(format!("Launched TMOG ({}, pid {pid})", path.display()));
                            }
                            TmogLaunchOutcome::NotInstalled { install_url } => {
                                state.action_banner = Some(format!(
                                    "TMOG not installed — install from {install_url}"
                                ));
                            }
                            TmogLaunchOutcome::SpawnFailed { error, .. } => {
                                state.action_banner = Some(format!(
                                    "TMOG launch failed ({error}) — {TMOG_INSTALL_URL}"
                                ));
                            }
                        }
                    }
                });
            });
        });

    ui.add_space(6.0);

    let badges = state.capability_badges();
    if !badges.is_empty() {
        ui.horizontal_wrapped(|ui| {
            for badge in badges {
                let badge_color = if badge.supported {
                    Color32::from_rgb(16, 185, 129)
                } else {
                    Color32::from_rgb(245, 158, 11)
                };
                egui::Frame::group(ui.style())
                    .fill(badge_color.linear_multiply(0.15))
                    .stroke(Stroke::new(1.0, badge_color))
                    .show(ui, |ui| {
                        ui.label(RichText::new(&badge.label).small().color(badge_color))
                            .on_hover_text(&badge.detail);
                    });
            }
        });
        ui.add_space(6.0);
    }

    // Profile switcher bar
    ui.horizontal(|ui| {
        ui.label(RichText::new("Profile:").strong());
        let active = state.status.as_ref().map(|s| s.active_profile);
        for (profile, label) in [
            (ProfileName::Balanced, "Balanced"),
            (ProfileName::AgentSwarm, "Agent Swarm"),
            (ProfileName::BuildSprint, "Build Sprint"),
            (ProfileName::QuietBattery, "Quiet / Battery"),
        ] {
            let selected = active == Some(profile);
            if ui
                .add_enabled(
                    state.daemon_online,
                    egui::Button::selectable(selected, label),
                )
                .clicked()
            {
                match set_profile(state.socket_override.as_deref(), profile) {
                    Ok(res) => {
                        if let Some(ref mut st) = state.status {
                            st.active_profile = res.active_profile;
                        }
                        state.action_banner = Some(format!(
                            "Switched profile: {} -> {}",
                            res.previous_profile.as_str(),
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

    ui.add_space(8.0);

    // RAM, Zram, Disk Swap gauges
    ui.columns(2, |cols| {
        cols[0].group(|ui| {
            ui.heading("Memory & Zram");
            if let Some(tel) = state.status.as_ref().and_then(|s| s.telemetry.as_ref()) {
                let ram_frac = (tel.memory.used_percent / 100.0).clamp(0.0, 1.0) as f32;
                ui.add(
                    ProgressBar::new(ram_frac)
                        .text(format!(
                            "RAM: {:.1} / {:.1} GiB ({:.1}%)",
                            tel.memory.used_bytes as f64 / GIB,
                            tel.memory.total_bytes as f64 / GIB,
                            tel.memory.used_percent
                        ))
                        .show_percentage(),
                );
                ui.add_space(4.0);
                if let Some(ref zram) = tel.zram {
                    ui.label(format!(
                        "Zram: {:.2} GiB orig -> {:.2} GiB compr ({:.2}x ratio)",
                        zram.orig_data_bytes as f64 / GIB,
                        zram.compr_data_bytes as f64 / GIB,
                        zram.compression_ratio
                    ));
                } else {
                    ui.label("Zram: not detected");
                }
                ui.label(format!(
                    "Disk Swap: {:.1} / {:.1} MiB ({:+.1} MiB/min)",
                    tel.swap.used_bytes as f64 / MIB,
                    tel.swap.total_bytes as f64 / MIB,
                    tel.swap.delta_mib_per_min
                ));
            } else {
                ui.label("Telemetry unavailable (daemon offline)");
            }
        });

        cols[1].group(|ui| {
            ui.heading("Storage (/ & /tmp)");
            if let Some(root_fs) = state.status.as_ref().and_then(|s| s.root_fs.as_ref()) {
                let frac = (root_fs.used_percent / 100.0).clamp(0.0, 1.0) as f32;
                ui.add(ProgressBar::new(frac).text(format!(
                    "/: {:.1} / {:.1} GiB ({:.1}%)",
                    root_fs.used_bytes as f64 / GIB,
                    root_fs.total_bytes as f64 / GIB,
                    root_fs.used_percent
                )));
            } else {
                ui.label("/: awaiting daemon telemetry");
            }
            ui.add_space(4.0);
            if let Some(tmp_fs) = state.local_tmp_telemetry() {
                let frac = (tmp_fs.used_percent / 100.0).clamp(0.0, 1.0) as f32;
                ui.add(ProgressBar::new(frac).text(format!(
                    "/tmp: {:.2} / {:.2} GiB ({:.1}%)",
                    tmp_fs.used_bytes as f64 / GIB,
                    tmp_fs.total_bytes as f64 / GIB,
                    tmp_fs.used_percent
                )));
            } else {
                ui.label("/tmp: statvfs unavailable");
            }
        });
    });

    ui.add_space(8.0);

    // PSI 10s / 60s Sparklines
    ui.group(|ui| {
        ui.heading("PSI Memory Pressure Sparklines (10s / 60s)");
        draw_psi_sparkline(ui, &state.psi_history);
    });

    ui.add_space(8.0);

    // Active leases & freezes
    ui.columns(2, |cols| {
        cols[0].group(|ui| {
            let leases = state
                .status
                .as_ref()
                .map(|s| s.active_leases.as_slice())
                .unwrap_or(&[]);
            ui.heading(format!("Active Leases ({})", leases.len()));
            if leases.is_empty() {
                ui.label("No active build/agent concurrency leases.");
            } else {
                for lease in leases {
                    ui.label(format!(
                        "{} [{}] pid={} ttl={}s",
                        lease.id, lease.slot, lease.pid, lease.ttl_s
                    ));
                }
            }
        });

        cols[1].group(|ui| {
            let frozen = state
                .status
                .as_ref()
                .map(|s| s.frozen_scopes.as_slice())
                .unwrap_or(&[]);
            ui.horizontal(|ui| {
                ui.heading(format!("Active Freezes ({})", frozen.len()));
                if !frozen.is_empty() && ui.button("Thaw All").clicked() {
                    match freeze_or_thaw(state.socket_override.as_deref(), "all", false) {
                        Ok(_) => state.action_banner = Some("Thawed all scopes".to_string()),
                        Err(e) => state.action_banner = Some(format!("Thaw failed: {e}")),
                    }
                }
            });
            if frozen.is_empty() {
                ui.label("No frozen cgroup scopes.");
            } else {
                for scope in frozen {
                    ui.label(scope);
                }
            }
        });
    });
}

fn draw_psi_sparkline(ui: &mut egui::Ui, history: &PsiHistoryRing) {
    let desired_size = Vec2::new(ui.available_width().max(200.0), 72.0);
    let (rect, _response) = ui.allocate_exact_size(desired_size, egui::Sense::hover());
    let painter = ui.painter_at(rect);

    painter.rect_filled(rect, 4.0, Color32::from_gray(24));
    painter.rect_stroke(
        rect,
        4.0,
        Stroke::new(1.0, Color32::from_gray(60)),
        egui::StrokeKind::Inside,
    );

    if history.avg10.len() < 2 {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "Collecting PSI samples...",
            egui::FontId::proportional(12.0),
            Color32::GRAY,
        );
        return;
    }

    let max_val = history
        .avg10
        .iter()
        .chain(history.avg60.iter())
        .copied()
        .fold(10.0f32, f32::max);

    let plot_series = |values: &std::collections::VecDeque<f32>, color: Color32| {
        let len = values.len().max(2);
        let pts: Vec<Pos2> = values
            .iter()
            .enumerate()
            .map(|(idx, &val)| {
                let x = rect.left() + 4.0 + (idx as f32 / (len - 1) as f32) * (rect.width() - 8.0);
                let norm = (val / max_val).clamp(0.0, 1.0);
                let y = rect.bottom() - 4.0 - norm * (rect.height() - 8.0);
                Pos2::new(x, y)
            })
            .collect();
        painter.add(egui::Shape::line(pts, Stroke::new(1.8, color)));
    };

    plot_series(&history.avg60, Color32::from_rgb(96, 165, 250));
    plot_series(&history.avg10, Color32::from_rgb(245, 158, 11));

    let last10 = history.avg10.back().copied().unwrap_or(0.0);
    let last60 = history.avg60.back().copied().unwrap_or(0.0);
    painter.text(
        Pos2::new(rect.left() + 8.0, rect.top() + 6.0),
        egui::Align2::LEFT_TOP,
        format!("avg10: {last10:.2}% (amber) | avg60: {last60:.2}% (blue)"),
        egui::FontId::proportional(11.0),
        Color32::LIGHT_GRAY,
    );
}

#[cfg(unix)]
use std::path::Path;
#[cfg(unix)]
use std::time::Duration;

use eframe::egui::{self, Color32, RichText};
#[cfg(unix)]
use rcop_linux::processes::{safe_freeze_pid, safe_reap_pid};

use crate::ipc_client::freeze_or_thaw;
use crate::model::UiState;

const MIB: f64 = 1024.0 * 1024.0;

pub fn render(ui: &mut egui::Ui, state: &mut UiState) {
    ui.horizontal(|ui| {
        ui.heading("Processes & Agents");
        ui.separator();
        if ui
            .checkbox(&mut state.process_filter_mcp_only, "MCP / LSP Only")
            .changed()
        {
            state.refresh_processes();
        }
        if ui.button("Refresh").clicked() {
            state.refresh_processes();
        }
    });

    if state.process_report.is_none() {
        state.refresh_processes();
    }

    let Some(report) = state.process_report.clone() else {
        ui.label("Unable to scan /proc.");
        return;
    };

    ui.label(format!(
        "Total processes: {} | Groups: {} | Duplicate MCP groups: {} | Orphans: {} | Combined RSS+Swap: {:.1} MiB",
        report.total_processes,
        report.total_groups,
        report.duplicate_mcp_groups,
        report.orphan_processes,
        report.total_impact_bytes as f64 / MIB
    ));
    ui.add_space(6.0);

    egui::ScrollArea::vertical().show(ui, |ui| {
        egui::Grid::new("processes_grid")
            .striped(true)
            .num_columns(6)
            .spacing([10.0, 6.0])
            .show(ui, |ui| {
                ui.strong("Signature");
                ui.strong("Count");
                ui.strong("RSS+Swap");
                ui.strong("Flags");
                ui.strong("Cgroup");
                ui.strong("Actions");
                ui.end_row();

                for group in report.groups.iter().take(40) {
                    ui.label(&group.signature);
                    ui.label(format!("{}", group.instance_count));
                    ui.label(format!("{:.1} MiB", group.total_impact_bytes as f64 / MIB));

                    let mut flags = Vec::new();
                    if group.duplicate_flagged {
                        flags.push("DUP-MCP");
                    }
                    if !group.orphan_pids.is_empty() {
                        flags.push("ORPHAN");
                    }
                    if !group.idle_pids.is_empty() {
                        flags.push("IDLE");
                    }
                    if flags.is_empty() {
                        ui.label("ok");
                    } else {
                        ui.label(
                            RichText::new(flags.join(",")).color(Color32::from_rgb(245, 158, 11)),
                        );
                    }

                    ui.label(group.cgroup_path.as_deref().unwrap_or("-"));

                    ui.horizontal(|ui| {
                        let first_pid = group.pids.first().copied();
                        if ui.small_button("Freeze").clicked() {
                            if state.daemon_online {
                                match freeze_or_thaw(
                                    state.socket_override.as_deref(),
                                    &group.signature,
                                    true,
                                ) {
                                    Ok(r) => {
                                        state.action_banner =
                                            Some(r.message.unwrap_or_else(|| {
                                                format!("Freeze {}: ok={}", r.target, r.ok)
                                            }));
                                    }
                                    Err(e) => {
                                        state.action_banner = Some(format!("Freeze error: {e}"));
                                    }
                                }
                            } else if let Some(pid) = first_pid {
                                #[cfg(unix)]
                                match safe_freeze_pid(pid, Path::new("/proc"), &state.allowlist) {
                                    Ok(()) => {
                                        state.action_banner = Some(format!("Frozen PID {pid}"))
                                    }
                                    Err(e) => {
                                        state.action_banner = Some(format!("Freeze blocked: {e}"))
                                    }
                                }
                                #[cfg(not(unix))]
                                {
                                    state.action_banner =
                                        Some(format!("Freeze PID {pid} requires running daemon"));
                                }
                            }
                        }

                        if ui.small_button("Thaw").clicked() {
                            if state.daemon_online {
                                match freeze_or_thaw(
                                    state.socket_override.as_deref(),
                                    &group.signature,
                                    false,
                                ) {
                                    Ok(r) => {
                                        state.action_banner =
                                            Some(r.message.unwrap_or_else(|| {
                                                format!("Thaw {}: ok={}", r.target, r.ok)
                                            }));
                                    }
                                    Err(e) => {
                                        state.action_banner = Some(format!("Thaw error: {e}"));
                                    }
                                }
                            } else {
                                state.action_banner =
                                    Some("Thaw requires running resource-copd".to_string());
                            }
                        }

                        if ui.small_button("Terminate").clicked() {
                            if let Some(pid) = first_pid {
                                #[cfg(unix)]
                                match safe_reap_pid(
                                    pid,
                                    Path::new("/proc"),
                                    &state.allowlist,
                                    Duration::from_millis(250),
                                ) {
                                    Ok(outcome) => {
                                        state.action_banner =
                                            Some(format!("Terminated PID {pid} ({outcome:?})"));
                                        state.refresh_processes();
                                    }
                                    Err(e) => {
                                        state.action_banner =
                                            Some(format!("Terminate blocked: {e}"))
                                    }
                                }
                                #[cfg(not(unix))]
                                {
                                    state.action_banner = Some(format!(
                                        "Terminate PID {pid} via Job Object or Freeze on Windows"
                                    ));
                                }
                            }
                        }
                    });
                    ui.end_row();
                }
            });
    });
}

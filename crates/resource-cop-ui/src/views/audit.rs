use std::process::{Command, Stdio};

use eframe::egui::{self, Color32, RichText};
use rcop_core::{build_pkexec_args, AuditSeverity, PolkitAction};
#[cfg(unix)]
use rcop_linux::oomd::read_recent_oomd_events;

use crate::ipc_client::fetch_incidents;
use crate::model::UiState;

pub fn resolve_rcop_bin() -> std::path::PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        let sibling = exe.with_file_name("rcop");
        if sibling.is_file() {
            return sibling;
        }
    }
    std::path::PathBuf::from("/usr/bin/rcop")
}

pub fn spawn_polkit_remediation(action: PolkitAction) -> Result<String, String> {
    let rcop_bin = resolve_rcop_bin();
    let args = build_pkexec_args(&rcop_bin, action);
    Command::new("pkexec")
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|child| {
            format!(
                "Dispatched Polkit action {} (pid {})",
                action.action_id(),
                child.id()
            )
        })
        .map_err(|e| format!("Failed to launch pkexec for {}: {e}", action.action_id()))
}

pub fn render(ui: &mut egui::Ui, state: &mut UiState) {
    ui.horizontal(|ui| {
        ui.heading("Audit & Black-Box Incidents");
        ui.separator();
        if ui.button("Run Drift Audit").clicked() {
            state.refresh_audit();
        }
        if ui.button("Apply All via Polkit").clicked() {
            match spawn_polkit_remediation(PolkitAction::AuditFix) {
                Ok(msg) => state.action_banner = Some(msg),
                Err(err) => state.action_banner = Some(err),
            }
        }
        if ui.button("Refresh Incidents").clicked() {
            if let Ok(inc) = fetch_incidents(state.socket_override.as_deref(), 20) {
                state.incidents = inc.incidents;
            }
        }
    });

    if state.audit_report.is_none() {
        state.refresh_audit();
    }

    if let Some(report) = state.audit_report.clone() {
        ui.label(format!(
            "Scorecard — CRITICAL: {} | WARN: {} | OK: {}",
            report.critical_count, report.warn_count, report.ok_count
        ));
        ui.add_space(6.0);

        for finding in &report.findings {
            let (sev_label, sev_color) = match finding.severity {
                AuditSeverity::Critical => ("CRITICAL", Color32::from_rgb(239, 68, 68)),
                AuditSeverity::Warn => ("WARN", Color32::from_rgb(245, 158, 11)),
                AuditSeverity::Ok => ("OK", Color32::from_rgb(16, 185, 129)),
            };
            ui.group(|ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(sev_label).strong().color(sev_color));
                    ui.strong(&finding.id);
                    ui.label(&finding.message);
                    if let Some(action) = PolkitAction::from_finding_id(&finding.id) {
                        if !matches!(finding.severity, AuditSeverity::Ok)
                            && ui.small_button("Fix via Polkit").clicked()
                        {
                            match spawn_polkit_remediation(action) {
                                Ok(msg) => state.action_banner = Some(msg),
                                Err(err) => state.action_banner = Some(err),
                            }
                        }
                    }
                });
                if let Some(ref rem) = finding.remediation {
                    if !rem.diff.is_empty() {
                        ui.label(
                            RichText::new(&rem.diff)
                                .monospace()
                                .size(11.0)
                                .color(Color32::LIGHT_GRAY),
                        );
                    }
                }
            });
            ui.add_space(4.0);
        }
    }

    ui.add_space(8.0);
    ui.heading("Black-Box Incident & systemd-oomd Timeline");
    if state.incidents.is_empty() {
        ui.label("No Black-Box containment incidents recorded.");
    } else {
        for inc in &state.incidents {
            ui.label(format!(
                "[{}] {} | {} -> {} ({})",
                inc.timestamp_unix_ms, inc.level, inc.trigger, inc.action, inc.target
            ));
        }
    }

    #[cfg(unix)]
    {
        let oomd_events = read_recent_oomd_events(60, 5);
        if !oomd_events.is_empty() {
            ui.add_space(4.0);
            ui.strong("Recent systemd-oomd journal events (last 60m):");
            for ev in oomd_events {
                ui.label(format!("{} | {}", ev.timestamp_usec, ev.message));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn polkit_command_construction_uses_non_shell_rcop_args() {
        let args = build_pkexec_args(Path::new("/usr/bin/rcop"), PolkitAction::RemediateDocker);
        assert_eq!(args[0], "/usr/bin/rcop");
        assert!(!args.iter().any(|a| a.contains("sh")));
    }
}

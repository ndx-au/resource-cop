use eframe::egui::{self, ProgressBar, RichText};

use crate::model::UiState;

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

pub fn render(ui: &mut egui::Ui, state: &mut UiState) {
    ui.horizontal(|ui| {
        ui.heading("Toolchains & Containers");
        ui.separator();
        ui.label("Configure per-toolchain memory/CPU ceilings and inspect live cgroup usage.");
    });
    ui.add_space(6.0);

    let top_groups = state
        .status
        .as_ref()
        .map(|s| s.top_memory_groups.clone())
        .unwrap_or_default();

    for card in &mut state.toolchain_cards {
        ui.group(|ui| {
            ui.horizontal(|ui| {
                ui.strong(RichText::new(card.name).size(15.0));
                ui.separator();
                ui.label(card.notes);
            });

            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label("MemoryHigh (GiB):");
                ui.add(egui::Slider::new(&mut card.memory_high_gib, 1.0..=64.0).step_by(0.5));
                ui.label("MemoryMax (GiB):");
                let min_max = card.memory_high_gib;
                if card.memory_max_gib < min_max {
                    card.memory_max_gib = min_max;
                }
                ui.add(egui::Slider::new(&mut card.memory_max_gib, min_max..=96.0).step_by(0.5));
            });

            ui.horizontal(|ui| {
                ui.label("CPUQuota (%):");
                ui.add(egui::Slider::new(&mut card.cpu_quota_pct, 10..=100));
                ui.label("Jobs:");
                ui.add(egui::Slider::new(&mut card.jobs, 1..=32));
            });

            let live_bytes: u64 = top_groups
                .iter()
                .filter(|g| {
                    let lname = g.name.to_ascii_lowercase();
                    let cname = card.name.to_ascii_lowercase();
                    (cname.contains("cargo")
                        && (lname.contains("cargo") || lname.contains("rustc")))
                        || (cname.contains("docker")
                            && (lname.contains("docker") || lname.contains("buildkit")))
                        || (cname.contains("node") && lname.contains("node"))
                        || (cname.contains("python")
                            && (lname.contains("python")
                                || lname.contains("java")
                                || lname.contains("go")))
                        || (cname.contains("ollama") && lname.contains("ollama"))
                })
                .map(|g| g.total_bytes)
                .sum();
            let live_gib = live_bytes as f64 / GIB;
            let frac = (live_gib as f32 / card.memory_max_gib.max(0.1)).clamp(0.0, 1.0);
            ui.add(ProgressBar::new(frac).text(format!(
                "Live usage: {live_gib:.2} GiB / {:.1} GiB cap",
                card.memory_max_gib
            )));
        });
        ui.add_space(6.0);
    }

    if let Some(report) = &state.audit_report {
        let toolchain_findings: Vec<_> = report
            .findings
            .iter()
            .filter(|f| f.id.starts_with("toolchain."))
            .collect();
        if !toolchain_findings.is_empty() {
            ui.separator();
            ui.heading("Toolchain Drift Audit");
            for f in toolchain_findings {
                let tag = match f.severity {
                    rcop_core::AuditSeverity::Critical => "CRITICAL",
                    rcop_core::AuditSeverity::Warn => "WARN",
                    rcop_core::AuditSeverity::Ok => "OK",
                };
                ui.label(format!("[{tag}] {}: {}", f.id, f.message));
            }
        }
    }
}

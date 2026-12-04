#![cfg_attr(not(unix), allow(unused_imports, unused_variables))]

#[cfg(unix)]
use std::path::Path;

use eframe::egui::{self, Color32, RichText};
#[cfg(unix)]
use rcop_linux::disk::{allowlist_roots_from_options, DiskScanItem, DiskScanOptions};
#[cfg(unix)]
use rcop_linux::hygiene::safe_delete_path;

use crate::model::UiState;

#[cfg(unix)]
const MIB: f64 = 1024.0 * 1024.0;

#[cfg(unix)]
pub fn format_lock_badge(item: &DiskScanItem) -> (String, Color32) {
    if item.open_fd_holders.is_empty() {
        ("Safe".to_string(), Color32::from_rgb(16, 185, 129))
    } else {
        let holder = &item.open_fd_holders[0];
        (
            format!("In Use by PID {} ({})", holder.pid, holder.comm),
            Color32::from_rgb(239, 68, 68),
        )
    }
}

#[cfg(unix)]
pub fn build_dry_run_preview(items: &[DiskScanItem]) -> Vec<String> {
    items
        .iter()
        .filter(|i| i.eligible_for_clean && i.open_fd_holders.is_empty())
        .map(|i| {
            format!(
                "[DRY-RUN] would clean {} ({:.2} MiB, age={}s)",
                i.path,
                i.bytes as f64 / MIB,
                i.age_seconds
            )
        })
        .collect()
}

#[cfg(not(unix))]
pub fn render(ui: &mut egui::Ui, _state: &mut UiState) {
    ui.heading("Storage & Temp Hygiene");
    ui.label("Use `rcop clean --paths <PATH>` on Windows for handle-locked safe cache sweeping.");
}

#[cfg(unix)]
pub fn render(ui: &mut egui::Ui, state: &mut UiState) {
    ui.horizontal(|ui| {
        ui.heading("Storage & tmpfs Hygiene");
        ui.separator();
        if ui.button("Scan Now").clicked() {
            state.refresh_storage();
        }
        if ui.button("Preview Safe Clean (--dry-run)").clicked() {
            if state.disk_report.is_none() {
                state.refresh_storage();
            }
            if let Some(ref report) = state.disk_report {
                state.clean_preview_lines = build_dry_run_preview(&report.items);
                state.clean_confirm_armed = !state.clean_preview_lines.is_empty();
                state.action_banner = Some(format!(
                    "Dry-run preview: {} safe item(s) eligible for cleanup",
                    state.clean_preview_lines.len()
                ));
            }
        }

        if ui
            .add_enabled(
                state.clean_confirm_armed,
                egui::Button::new(
                    RichText::new("Confirm Safe Clean").color(Color32::from_rgb(245, 158, 11)),
                ),
            )
            .clicked()
        {
            let opts = DiskScanOptions::default();
            let roots = allowlist_roots_from_options(&opts);
            let mut freed_bytes: u64 = 0;
            let mut deleted_count: usize = 0;
            if let Some(ref report) = state.disk_report {
                for item in report
                    .items
                    .iter()
                    .filter(|i| i.eligible_for_clean && i.open_fd_holders.is_empty())
                {
                    if let Ok(outcome) =
                        safe_delete_path(Path::new(&item.path), &roots, &opts.proc_root, false)
                    {
                        if outcome.deleted {
                            freed_bytes += outcome.bytes;
                            deleted_count += 1;
                        }
                    }
                }
            }
            state.clean_confirm_armed = false;
            state.refresh_storage();
            state.action_banner = Some(format!(
                "Safe clean completed: removed {deleted_count} item(s), reclaimed {:.2} MiB",
                freed_bytes as f64 / MIB
            ));
        }
    });

    if state.disk_report.is_none() {
        state.refresh_storage();
    }

    let Some(report) = state.disk_report.clone() else {
        ui.label("Storage scan not available.");
        return;
    };

    ui.label(format!(
        "Total reclaimable: {:.1} MiB | Safe (no open FDs): {:.1} MiB | Items: {}",
        report.total_reclaimable_bytes as f64 / MIB,
        report.safe_reclaimable_bytes as f64 / MIB,
        report.items.len()
    ));

    if !state.clean_preview_lines.is_empty() {
        ui.group(|ui| {
            ui.strong("Dry-Run Preview (must inspect before Confirm Safe Clean):");
            for line in state.clean_preview_lines.iter().take(10) {
                ui.label(line);
            }
        });
    }

    ui.add_space(6.0);
    egui::ScrollArea::vertical().show(ui, |ui| {
        egui::Grid::new("storage_grid")
            .striped(true)
            .num_columns(5)
            .spacing([10.0, 6.0])
            .show(ui, |ui| {
                ui.strong("Path");
                ui.strong("Category");
                ui.strong("Size");
                ui.strong("Age");
                ui.strong("Open-FD Status");
                ui.end_row();

                for item in report.items.iter().take(50) {
                    ui.label(&item.path);
                    ui.label(format!("{:?}", item.category));
                    ui.label(format!("{:.2} MiB", item.bytes as f64 / MIB));
                    ui.label(format!("{}s", item.age_seconds));
                    let (badge, color) = format_lock_badge(item);
                    ui.label(RichText::new(badge).color(color));
                    ui.end_row();
                }
            });
    });
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use rcop_core::{CacheCategory, OpenFdHolder};

    #[test]
    fn open_fd_lock_badge_and_dry_run_preview_exclude_held_files() {
        let safe_item = DiskScanItem {
            path: "/tmp/safe-cache".to_string(),
            category: CacheCategory::Tmp,
            bytes: 2 * 1024 * 1024,
            age_seconds: 120,
            lock_status: "safe".to_string(),
            open_fd_holders: Vec::new(),
            eligible_for_clean: true,
        };
        let held_item = DiskScanItem {
            path: "/tmp/held-cache".to_string(),
            category: CacheCategory::Tmp,
            bytes: 4 * 1024 * 1024,
            age_seconds: 120,
            lock_status: "locked".to_string(),
            open_fd_holders: vec![OpenFdHolder {
                pid: 4242,
                comm: "cargo".to_string(),
                fd: "3".to_string(),
                target: "/tmp/held-cache".to_string(),
            }],
            eligible_for_clean: true,
        };

        let (safe_badge, _) = format_lock_badge(&safe_item);
        let (held_badge, _) = format_lock_badge(&held_item);
        assert_eq!(safe_badge, "Safe");
        assert_eq!(held_badge, "In Use by PID 4242 (cargo)");

        let preview = build_dry_run_preview(&[safe_item, held_item]);
        assert_eq!(preview.len(), 1);
        assert!(preview[0].contains("/tmp/safe-cache"));
    }
}

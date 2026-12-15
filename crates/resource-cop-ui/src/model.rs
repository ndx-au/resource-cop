use std::collections::{HashMap, VecDeque};
#[cfg(unix)]
use std::path::Path;
use std::path::PathBuf;
#[cfg(unix)]
use std::sync::mpsc;

#[cfg(unix)]
use eframe::egui;
use rcop_core::{
    aggregate_processes, AuditReport, GovernorLevel, HostHardware, PlatformCapabilities,
    ProcessGroupBy, ProcessReport, ProtectedAllowlist, DEFAULT_MAX_MCP_DUPES,
};
use rcop_ipc::{IncidentSummary, StatusResult};
#[cfg(unix)]
use rcop_linux::audit::{run_audit, AuditRoots};
#[cfg(unix)]
use rcop_linux::disk::{allowlist_roots_from_options, scan_disk, DiskScanOptions, DiskScanReport};
#[cfg(unix)]
use rcop_linux::hygiene::safe_delete_path;
#[cfg(unix)]
use rcop_linux::processes::scan_proc_processes;
#[cfg(unix)]
use rcop_linux::telemetry::read_tmpfs_statvfs;

use crate::prefs::{load_preferences, UiPreferences};

#[cfg(unix)]
type CleanResult = (usize, u64, Result<DiskScanReport, String>);

pub const PSI_HISTORY_CAP: usize = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveTab {
    Overview,
    Processes,
    Toolchains,
    Storage,
    Audit,
    Preferences,
}

impl ActiveTab {
    pub const ALL: &'static [ActiveTab] = &[
        ActiveTab::Overview,
        ActiveTab::Processes,
        ActiveTab::Toolchains,
        ActiveTab::Storage,
        ActiveTab::Audit,
        ActiveTab::Preferences,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Processes => "Processes & Agents",
            Self::Toolchains => "Toolchains & Containers",
            Self::Storage => "Storage & tmpfs",
            Self::Audit => "Audit & Incidents",
            Self::Preferences => "Preferences",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct PsiHistoryRing {
    pub avg10: VecDeque<f32>,
    pub avg60: VecDeque<f32>,
}

impl PsiHistoryRing {
    pub fn push(&mut self, v10: f64, v60: f64) {
        if self.avg10.len() >= PSI_HISTORY_CAP {
            self.avg10.pop_front();
        }
        if self.avg60.len() >= PSI_HISTORY_CAP {
            self.avg60.pop_front();
        }
        self.avg10.push_back(v10 as f32);
        self.avg60.push_back(v60 as f32);
    }
}

/// Explicit platform capability badge rendered in the Overview Cockpit (Gate 2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityBadge {
    pub label: String,
    pub supported: bool,
    pub detail: String,
}

/// Derives honest capability badges from [`PlatformCapabilities`] (PRD Section 5.4).
pub fn capability_badges_for(caps: &PlatformCapabilities) -> Vec<CapabilityBadge> {
    if caps.platform == "windows" {
        return vec![
            CapabilityBadge {
                label: if caps.memory_caps.hard_cap {
                    "Job Object Hard Cap".to_string()
                } else {
                    "Job Object Hard Cap: Unsupported".to_string()
                },
                supported: caps.memory_caps.hard_cap,
                detail: caps.memory_caps.mechanism.clone(),
            },
            CapabilityBadge {
                label: if caps.cpu_io_restraint.cpu_quota {
                    "EcoQoS / ProBalance".to_string()
                } else {
                    "EcoQoS / ProBalance: Unsupported".to_string()
                },
                supported: caps.cpu_io_restraint.cpu_quota,
                detail: caps.cpu_io_restraint.mechanism.clone(),
            },
            CapabilityBadge {
                label: if caps.freeze_thaw.process_group_signal {
                    "NtSuspendProcess".to_string()
                } else {
                    "NtSuspendProcess: Unsupported".to_string()
                },
                supported: caps.freeze_thaw.process_group_signal,
                detail: caps.freeze_thaw.mechanism.clone(),
            },
            CapabilityBadge {
                label: if caps.container_caps.vm_config_audit {
                    ".wslconfig / Docker Audit".to_string()
                } else {
                    ".wslconfig / Docker Audit: Unsupported".to_string()
                },
                supported: caps.container_caps.vm_config_audit,
                detail: caps.container_caps.mechanism.clone(),
            },
            CapabilityBadge {
                label: if caps.tray_support.notification_area {
                    "Notification Area Tray".to_string()
                } else {
                    "Notification Area Tray: Unsupported".to_string()
                },
                supported: caps.tray_support.notification_area,
                detail: caps.tray_support.mechanism.clone(),
            },
        ];
    }

    let mut badges = Vec::with_capacity(5);
    badges.push(CapabilityBadge {
        label: format!("Platform: {}", caps.platform),
        supported: true,
        detail: caps.tray_support.mechanism.clone(),
    });
    badges.push(CapabilityBadge {
        label: if caps.memory_caps.hard_cap {
            "Hard Cgroup Cap: Supported".to_string()
        } else {
            "Hard Cgroup Cap: Unsupported (Advisory)".to_string()
        },
        supported: caps.memory_caps.hard_cap,
        detail: caps.memory_caps.mechanism.clone(),
    });
    badges.push(CapabilityBadge {
        label: if caps.freeze_thaw.cgroup_freeze {
            "Atomic Freeze: cgroup.freeze".to_string()
        } else if caps.freeze_thaw.process_group_signal {
            "QoS & Process-Group Freeze: Supported".to_string()
        } else {
            "Freeze: Unsupported".to_string()
        },
        supported: caps.freeze_thaw.cgroup_freeze || caps.freeze_thaw.process_group_signal,
        detail: caps.freeze_thaw.mechanism.clone(),
    });
    badges.push(CapabilityBadge {
        label: if caps.pressure_signals.psi_epoll {
            "Pressure: PSI epoll".to_string()
        } else {
            "Pressure: Native Memory Pressure".to_string()
        },
        supported: true,
        detail: caps.pressure_signals.mechanism.clone(),
    });
    badges.push(CapabilityBadge {
        label: if caps.container_caps.dedicated_slice {
            "Containers: systemd slice".to_string()
        } else if caps.container_caps.vm_config_audit {
            "Containers: VM Config Audit".to_string()
        } else {
            "Containers: Unmanaged".to_string()
        },
        supported: caps.container_caps.dedicated_slice || caps.container_caps.vm_config_audit,
        detail: caps.container_caps.mechanism.clone(),
    });
    badges
}

#[derive(Debug, Clone)]
pub struct ToolchainCardState {
    pub name: &'static str,
    pub memory_high_gib: f32,
    pub memory_max_gib: f32,
    pub cpu_quota_pct: u8,
    pub jobs: usize,
    pub notes: &'static str,
}

pub struct UiState {
    pub active_tab: ActiveTab,
    pub socket_override: Option<PathBuf>,
    pub tmog_path: Option<PathBuf>,
    pub daemon_online: bool,
    pub daemon_error: Option<String>,
    pub status: Option<StatusResult>,
    pub psi_history: PsiHistoryRing,
    pub process_report: Option<ProcessReport>,
    pub process_filter_mcp_only: bool,
    pub incidents: Vec<IncidentSummary>,
    #[cfg(unix)]
    pub disk_report: Option<DiskScanReport>,
    #[cfg(unix)]
    pub storage_scanning: bool,
    #[cfg(unix)]
    pub storage_cleaning: bool,
    #[cfg(unix)]
    storage_scan_rx: Option<mpsc::Receiver<Result<DiskScanReport, String>>>,
    #[cfg(unix)]
    storage_clean_rx: Option<mpsc::Receiver<CleanResult>>,
    #[cfg_attr(not(unix), allow(dead_code))]
    pub clean_preview_lines: Vec<String>,
    #[cfg_attr(not(unix), allow(dead_code))]
    pub clean_confirm_armed: bool,
    pub audit_report: Option<AuditReport>,
    pub toolchain_cards: Vec<ToolchainCardState>,
    pub action_banner: Option<String>,
    pub allowlist: ProtectedAllowlist,
    pub prefs: UiPreferences,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            active_tab: ActiveTab::Overview,
            socket_override: None,
            tmog_path: None,
            daemon_online: false,
            daemon_error: None,
            status: None,
            psi_history: PsiHistoryRing::default(),
            process_report: None,
            process_filter_mcp_only: false,
            incidents: Vec::new(),
            #[cfg(unix)]
            disk_report: None,
            #[cfg(unix)]
            storage_scanning: false,
            #[cfg(unix)]
            storage_cleaning: false,
            #[cfg(unix)]
            storage_scan_rx: None,
            #[cfg(unix)]
            storage_clean_rx: None,
            clean_preview_lines: Vec::new(),
            clean_confirm_armed: false,
            audit_report: None,
            toolchain_cards: default_toolchain_cards(),
            action_banner: None,
            allowlist: ProtectedAllowlist::new(std::process::id()),
            prefs: load_preferences(),
        }
    }
}

impl UiState {
    pub fn with_paths(socket_override: Option<PathBuf>, tmog_path: Option<PathBuf>) -> Self {
        Self {
            socket_override,
            tmog_path,
            ..Self::default()
        }
    }
    pub fn apply_status(&mut self, res: Result<StatusResult, String>) {
        match res {
            Ok(st) => {
                if let Some(ref tel) = st.telemetry {
                    let (v10, v60) = tel
                        .psi
                        .memory
                        .as_ref()
                        .map(|m| (m.some.avg10, m.some.avg60))
                        .unwrap_or((0.0, 0.0));
                    self.psi_history.push(v10, v60);
                }
                self.daemon_online = true;
                self.daemon_error = None;
                self.status = Some(st);
            }
            Err(err) => {
                self.daemon_online = false;
                self.daemon_error = Some(err);
                self.status = None;
            }
        }
    }

    pub fn refresh_processes(&mut self) {
        #[cfg(unix)]
        let samples_opt = scan_proc_processes(Path::new("/proc")).ok();
        #[cfg(target_os = "windows")]
        let samples_opt = Some(rcop_windows::telemetry::live::sample_windows_processes());
        if let Some(samples) = samples_opt {
            let group_by = if self.process_filter_mcp_only {
                ProcessGroupBy::Mcp
            } else {
                ProcessGroupBy::Signature
            };
            let empty_deltas = HashMap::new();
            self.process_report = Some(aggregate_processes(
                &samples,
                &empty_deltas,
                group_by,
                DEFAULT_MAX_MCP_DUPES,
                &self.allowlist,
            ));
        }
    }

    #[cfg(unix)]
    pub fn start_storage_scan(&mut self, ctx: &egui::Context) {
        if self.storage_scanning || self.storage_cleaning {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.storage_scan_rx = Some(rx);
        self.storage_scanning = true;
        self.clean_preview_lines.clear();
        self.clean_confirm_armed = false;
        let ctx_clone = ctx.clone();
        let socket = self.socket_override.clone();
        std::thread::spawn(move || {
            if let Err(msg) = rcop_ipc::check_scan(socket.as_ref()) {
                let _ = tx.send(Err(msg));
                ctx_clone.request_repaint();
                return;
            }
            let report = scan_disk(&DiskScanOptions::default());
            let _ = tx.send(Ok(report));
            ctx_clone.request_repaint();
        });
    }

    #[cfg(unix)]
    pub fn start_storage_clean(&mut self, ctx: &egui::Context) {
        if self.storage_scanning || self.storage_cleaning {
            return;
        }
        let paths: Vec<String> = self
            .disk_report
            .as_ref()
            .map(|report| {
                report
                    .items
                    .iter()
                    .filter(|i| i.eligible_for_clean && i.open_fd_holders.is_empty())
                    .map(|i| i.path.clone())
                    .collect()
            })
            .unwrap_or_default();

        let (tx, rx) = mpsc::channel();
        self.storage_clean_rx = Some(rx);
        self.storage_cleaning = true;
        self.clean_confirm_armed = false;
        let ctx_clone = ctx.clone();
        let socket = self.socket_override.clone();
        std::thread::spawn(move || {
            if let Err(msg) = rcop_ipc::check_scan(socket.as_ref()) {
                let _ = tx.send((0, 0, Err(msg)));
                ctx_clone.request_repaint();
                return;
            }
            let opts = DiskScanOptions::default();
            let roots = allowlist_roots_from_options(&opts);
            let mut freed_bytes: u64 = 0;
            let mut deleted_count: usize = 0;
            for p in paths {
                if let Ok(outcome) = safe_delete_path(Path::new(&p), &roots, &opts.proc_root, false)
                {
                    if outcome.deleted {
                        freed_bytes += outcome.bytes;
                        deleted_count += 1;
                    }
                }
            }
            let report = scan_disk(&opts);
            let _ = tx.send((deleted_count, freed_bytes, Ok(report)));
            ctx_clone.request_repaint();
        });
    }

    pub fn poll_background_tasks(&mut self) {
        #[cfg(unix)]
        {
            if let Some(ref rx) = self.storage_scan_rx {
                if let Ok(report) = rx.try_recv() {
                    match report {
                        Ok(report) => self.disk_report = Some(report),
                        Err(message) => self.action_banner = Some(message),
                    }
                    self.storage_scanning = false;
                    self.storage_scan_rx = None;
                }
            }
            if let Some(ref rx) = self.storage_clean_rx {
                if let Ok((deleted_count, freed_bytes, report)) = rx.try_recv() {
                    let report = match report {
                        Ok(report) => report,
                        Err(message) => {
                            self.storage_cleaning = false;
                            self.storage_clean_rx = None;
                            self.action_banner = Some(message);
                            return;
                        }
                    };
                    self.disk_report = Some(report);
                    self.clean_preview_lines.clear();
                    self.storage_cleaning = false;
                    self.storage_clean_rx = None;
                    self.action_banner = Some(format!(
                        "Safe clean completed: removed {deleted_count} item(s), reclaimed {:.2} MiB",
                        freed_bytes as f64 / (1024.0 * 1024.0)
                    ));
                }
            }
        }
    }

    pub fn refresh_audit(&mut self) {
        let hw = self
            .status
            .as_ref()
            .map(|s| s.hardware)
            .unwrap_or(HostHardware {
                ram_bytes: 16 * 1024 * 1024 * 1024,
                cpu_cores: 8,
            });
        #[cfg(unix)]
        {
            let roots = AuditRoots::default();
            if let Ok(report) = run_audit(&roots, &hw, false, true) {
                self.audit_report = Some(report);
            }
        }
        #[cfg(target_os = "windows")]
        {
            let roots = rcop_windows::audit::WindowsAuditRoots::default();
            if let Ok(report) =
                rcop_windows::audit::run_windows_container_audit(&roots, &hw, false, true)
            {
                self.audit_report = Some(report);
            }
        }
    }

    pub fn local_tmp_telemetry(&self) -> Option<rcop_core::TmpfsTelemetry> {
        let from_status = self
            .status
            .as_ref()
            .and_then(|s| s.telemetry.as_ref().and_then(|t| t.tmpfs.clone()));
        #[cfg(unix)]
        {
            from_status.or_else(|| read_tmpfs_statvfs(Path::new("/tmp")).ok())
        }
        #[cfg(not(unix))]
        {
            from_status
        }
    }

    pub fn capability_badges(&self) -> Vec<CapabilityBadge> {
        self.status
            .as_ref()
            .map(|s| capability_badges_for(&s.capabilities))
            .unwrap_or_default()
    }

    pub fn governor_banner(&self) -> (&'static str, [u8; 3]) {
        if !self.daemon_online {
            return ("DAEMON OFFLINE", [100, 116, 139]);
        }
        match self.status.as_ref().map(|s| s.governor_level) {
            Some(GovernorLevel::L0Healthy) => ("L0 HEALTHY", [16, 185, 129]),
            Some(GovernorLevel::L1Advisory) => ("L1 ADVISORY", [245, 158, 11]),
            Some(GovernorLevel::L2Containment) => ("L2 CONTAINMENT", [239, 68, 68]),
            Some(GovernorLevel::L3SurgicalEmergency) => ("L3 EMERGENCY", [220, 38, 38]),
            None => ("DAEMON OFFLINE", [100, 116, 139]),
        }
    }
}

fn default_toolchain_cards() -> Vec<ToolchainCardState> {
    vec![
        ToolchainCardState {
            name: "Cargo / Rust",
            memory_high_gib: 8.0,
            memory_max_gib: 12.0,
            cpu_quota_pct: 80,
            jobs: 4,
            notes: "Sets CARGO_BUILD_JOBS & transient cgroup v2 scope via `rcop run --profile rust-build`",
        },
        ToolchainCardState {
            name: "Docker / BuildKit",
            memory_high_gib: 8.0,
            memory_max_gib: 12.0,
            cpu_quota_pct: 75,
            jobs: 4,
            notes: "Capped via `/workstation-containers.slice` and `/etc/docker/daemon.json`",
        },
        ToolchainCardState {
            name: "Node.js / TS",
            memory_high_gib: 4.0,
            memory_max_gib: 6.0,
            cpu_quota_pct: 70,
            jobs: 2,
            notes: "Caps `NODE_OPTIONS=--max-old-space-size` inside guarded scopes",
        },
        ToolchainCardState {
            name: "Python / JVM / Go",
            memory_high_gib: 4.0,
            memory_max_gib: 6.0,
            cpu_quota_pct: 70,
            jobs: 4,
            notes: "Caps `GOMEMLIMIT`, Gradle/Maven heap, and uv/pip build concurrency",
        },
        ToolchainCardState {
            name: "Ollama / Local LLM",
            memory_high_gib: 10.0,
            memory_max_gib: 14.0,
            cpu_quota_pct: 85,
            jobs: 1,
            notes: "Monitors idle model weight residency and supports 1-click freeze/unload",
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn psi_history_ring_is_bounded_at_capacity() {
        let mut ring = PsiHistoryRing::default();
        for i in 0..(PSI_HISTORY_CAP + 25) {
            ring.push(i as f64, (i * 2) as f64);
        }
        assert_eq!(ring.avg10.len(), PSI_HISTORY_CAP);
        assert_eq!(ring.avg60.len(), PSI_HISTORY_CAP);
        assert_eq!(*ring.avg10.front().unwrap(), 25.0);
        assert_eq!(*ring.avg10.back().unwrap(), (PSI_HISTORY_CAP + 24) as f32);
    }

    #[test]
    fn daemon_offline_state_sets_offline_banner_without_panic() {
        let mut state = UiState::default();
        state.apply_status(Err("connection refused".to_string()));
        assert!(!state.daemon_online);
        let (label, _) = state.governor_banner();
        assert_eq!(label, "DAEMON OFFLINE");
    }

    #[test]
    fn all_five_tabs_are_present() {
        assert_eq!(ActiveTab::ALL.len(), 6);
    }

    #[test]
    fn gate_2_capability_badges_reflect_linux_and_macos_matrices() {
        use rcop_core::{
            ContainerCapability, CpuIoCapability, FreezeCapability, MemoryCapCapability,
            PressureSignalCapability, TmpfsCapability, TrayCapability,
        };

        let macos_caps = PlatformCapabilities {
            platform: "macos".to_string(),
            pressure_signals: PressureSignalCapability {
                psi_epoll: false,
                cgroup_memory_pressure: false,
                mechanism: "dispatch_source memory pressure + vm_stat compressor ratio".to_string(),
            },
            memory_caps: MemoryCapCapability {
                hard_cap: false,
                soft_throttle: false,
                mechanism: "Advisory + setrlimit".to_string(),
            },
            cpu_io_restraint: CpuIoCapability {
                cpu_quota: false,
                cpu_weight: false,
                io_weight: false,
                nice: true,
                ionice: false,
                mechanism: "taskpolicy QoS tiers + renice".to_string(),
            },
            freeze_thaw: FreezeCapability {
                cgroup_freeze: false,
                process_group_signal: true,
                mechanism: "SIGSTOP/SIGCONT process groups".to_string(),
            },
            container_caps: ContainerCapability {
                dedicated_slice: false,
                vm_config_audit: true,
                mechanism: "Docker Desktop / OrbStack / Colima VM config audit".to_string(),
            },
            tmpfs_monitoring: TmpfsCapability {
                statvfs_available: true,
                open_fd_check: true,
                mechanism: "APFS purgeable / /Volumes statvfs".to_string(),
            },
            tray_support: TrayCapability {
                status_notifier_item: false,
                menu_bar: true,
                notification_area: false,
                mechanism: "tray-icon (NSStatusItem Menu Bar)".to_string(),
            },
        };

        let mac_badges = capability_badges_for(&macos_caps);
        assert!(mac_badges
            .iter()
            .any(|b| b.label == "Hard Cgroup Cap: Unsupported (Advisory)" && !b.supported));
        assert!(mac_badges
            .iter()
            .any(|b| b.label == "QoS & Process-Group Freeze: Supported" && b.supported));
        assert!(mac_badges
            .iter()
            .any(|b| b.label == "Containers: VM Config Audit" && b.supported));

        let mut linux_caps = macos_caps;
        linux_caps.platform = "linux".to_string();
        linux_caps.memory_caps.hard_cap = true;
        linux_caps.freeze_thaw.cgroup_freeze = true;
        linux_caps.pressure_signals.psi_epoll = true;
        linux_caps.container_caps.dedicated_slice = true;
        let linux_badges = capability_badges_for(&linux_caps);
        assert!(linux_badges
            .iter()
            .any(|b| b.label == "Hard Cgroup Cap: Supported" && b.supported));
        assert!(linux_badges
            .iter()
            .any(|b| b.label == "Atomic Freeze: cgroup.freeze" && b.supported));
    }

    #[test]
    fn gate_2_capability_badges_reflect_windows_matrix() {
        use rcop_core::{
            ContainerCapability, CpuIoCapability, FreezeCapability, MemoryCapCapability,
            PressureSignalCapability, TmpfsCapability, TrayCapability,
        };
        let win_caps = PlatformCapabilities {
            platform: "windows".to_string(),
            pressure_signals: PressureSignalCapability {
                psi_epoll: false,
                cgroup_memory_pressure: false,
                mechanism: "GlobalMemoryStatusEx, pagefile commit delta, ETW".to_string(),
            },
            memory_caps: MemoryCapCapability {
                hard_cap: true,
                soft_throttle: true,
                mechanism: "Job Objects (JobMemoryLimit / ProcessMemoryLimit)".to_string(),
            },
            cpu_io_restraint: CpuIoCapability {
                cpu_quota: true,
                cpu_weight: false,
                io_weight: false,
                nice: true,
                ionice: false,
                mechanism: "Job Objects CpuRateControl + EcoQoS / ProBalance".to_string(),
            },
            freeze_thaw: FreezeCapability {
                cgroup_freeze: false,
                process_group_signal: true,
                mechanism: "NtSuspendProcess / Job suspend".to_string(),
            },
            container_caps: ContainerCapability {
                dedicated_slice: false,
                vm_config_audit: true,
                mechanism: ".wslconfig + Docker Desktop VM config audit".to_string(),
            },
            tmpfs_monitoring: TmpfsCapability {
                statvfs_available: false,
                open_fd_check: true,
                mechanism: "Temp dir / pagefile growth + Windows handle lock probe".to_string(),
            },
            tray_support: TrayCapability {
                status_notifier_item: false,
                menu_bar: false,
                notification_area: true,
                mechanism: "tray-icon (Notification Area)".to_string(),
            },
        };

        let badges = capability_badges_for(&win_caps);
        assert!(badges
            .iter()
            .any(|b| b.label == "Job Object Hard Cap" && b.supported));
        assert!(badges
            .iter()
            .any(|b| b.label == "EcoQoS / ProBalance" && b.supported));
        assert!(badges
            .iter()
            .any(|b| b.label == "NtSuspendProcess" && b.supported));
        assert!(badges
            .iter()
            .any(|b| b.label == ".wslconfig / Docker Audit" && b.supported));
        assert!(badges
            .iter()
            .any(|b| b.label == "Notification Area Tray" && b.supported));
    }
}

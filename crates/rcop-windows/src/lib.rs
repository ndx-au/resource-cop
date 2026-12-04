//! Windows 11 + WSL2 platform backend for `resource-cop` (`rcop-windows`).
//!
//! Implements [`PlatformBackend`] using `GlobalMemoryStatusEx`, pagefile commit
//! delta & ETW pressure hooks, Windows Job Objects (`JobMemoryLimit`,
//! `CpuRateControl`), `EcoQoS` / ProBalance-style priority restraint,
//! `NtSuspendProcess` / Job freeze-thaw, Windows Service + Named Pipe / `AF_UNIX`
//! IPC, `.wslconfig` & Docker Desktop guardrail auditing, and handle-locked
//! safe cache sweeping.

pub mod audit;
pub mod hygiene;
pub mod job;
pub mod restraint;
pub mod service;
pub mod telemetry;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use rcop_core::{
    ContainerCapability, CoreError, CpuIoCapability, FreezeCapability, HostHardware,
    MemoryCapCapability, PlatformBackend, PlatformCapabilities, PressureSignalCapability,
    TmpfsCapability, TrayCapability,
};

/// Errors specific to Windows enforcement capabilities.
#[derive(Debug, Error, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WindowsEnforcementError {
    /// Requesting Linux-only cgroup v2 controls on Windows fails explicitly.
    #[error(
        "unsupported capability on Windows: '{requested}' requires Linux cgroups v2; use {alternative}"
    )]
    UnsupportedCapability {
        requested: String,
        platform: String,
        alternative: String,
    },
}

/// Windows 11 + WSL2 (`GlobalMemoryStatusEx`, Job Objects, `EcoQoS`, `NtSuspendProcess`,
/// `.wslconfig`, `tray-icon`) platform backend.
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsBackend;

impl WindowsBackend {
    /// Creates a new [`WindowsBackend`] instance.
    pub fn new() -> Self {
        Self
    }

    /// Explicitly rejects Linux-only cgroup v2 freeze/slice requests with a diagnostic
    /// pointing to Windows Job Objects / `NtSuspendProcess`.
    pub fn request_cgroup_freeze(&self) -> Result<(), WindowsEnforcementError> {
        Err(WindowsEnforcementError::UnsupportedCapability {
            requested: "cgroup_v2.cgroup.freeze".to_string(),
            platform: "windows".to_string(),
            alternative: "Job Objects + NtSuspendProcess / Job suspend".to_string(),
        })
    }
}

impl PlatformBackend for WindowsBackend {
    fn platform_name(&self) -> &'static str {
        "windows"
    }

    fn capabilities(&self) -> PlatformCapabilities {
        PlatformCapabilities {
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
        }
    }

    fn host_hardware(&self) -> Result<HostHardware, CoreError> {
        #[cfg(target_os = "windows")]
        {
            telemetry::live::query_host_hardware()
        }
        #[cfg(not(target_os = "windows"))]
        {
            Err(CoreError::HardwareDetection(
                "WindowsBackend::host_hardware requires Windows GlobalMemoryStatusEx".to_string(),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_backend_reports_exact_prd_capability_matrix() {
        let backend = WindowsBackend::new();
        assert_eq!(backend.platform_name(), "windows");

        let caps = backend.capabilities();
        assert_eq!(caps.platform, "windows");
        assert!(!caps.pressure_signals.psi_epoll);
        assert!(!caps.pressure_signals.cgroup_memory_pressure);
        assert!(caps.memory_caps.hard_cap);
        assert!(caps.memory_caps.soft_throttle);
        assert!(caps.cpu_io_restraint.cpu_quota);
        assert!(caps.cpu_io_restraint.nice);
        assert!(!caps.freeze_thaw.cgroup_freeze);
        assert!(caps.freeze_thaw.process_group_signal);
        assert!(!caps.container_caps.dedicated_slice);
        assert!(caps.container_caps.vm_config_audit);
        assert!(caps.tmpfs_monitoring.open_fd_check);
        assert!(!caps.tray_support.status_notifier_item);
        assert!(!caps.tray_support.menu_bar);
        assert!(caps.tray_support.notification_area);
    }

    #[test]
    fn cgroup_freeze_request_fails_explicitly_on_windows() {
        let backend = WindowsBackend::new();
        let err = backend.request_cgroup_freeze().unwrap_err();
        assert!(err.to_string().contains("NtSuspendProcess"));
    }
}

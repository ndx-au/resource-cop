//! macOS platform backend for `resource-cop` (`rcop-macos`).
//!
//! Implements [`PlatformBackend`] using `sysctl`, `dispatch_source` memory pressure,
//! `vm_stat` compressor telemetry, `taskpolicy` QoS restraint, `SIGSTOP`/`SIGCONT`
//! process-group freeze/thaw, `launchd` service helpers, container VM config audits,
//! and open-FD safe APFS/dev-cache sweeps.

#[cfg(unix)]
pub mod audit;
#[cfg(unix)]
pub mod hygiene;
#[cfg(unix)]
pub mod launchd;
#[cfg(unix)]
pub mod restraint;
#[cfg(unix)]
pub mod telemetry;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use rcop_core::{
    ContainerCapability, CoreError, CpuIoCapability, FreezeCapability, HostHardware,
    MemoryCapCapability, PlatformBackend, PlatformCapabilities, PressureSignalCapability,
    TmpfsCapability, TrayCapability,
};

/// Errors specific to macOS enforcement capabilities.
#[derive(Debug, Error, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum MacOsEnforcementError {
    /// Gate 3a: Linux-only cgroup memory hard-cap / freeze enforcement requested on macOS.
    #[error(
        "unsupported capability on macOS: '{requested}' requires Linux cgroups v2 (memory.max/cgroup.freeze); macOS only supports advisory setrlimit, taskpolicy QoS, and SIGSTOP/SIGCONT process-group freeze"
    )]
    UnsupportedCapability {
        requested: String,
        platform: String,
        alternative: String,
    },
}

/// macOS (`dispatch_source`, `vm_stat`, `taskpolicy`, `SIGSTOP`/`SIGCONT`, `launchd`, `tray-icon`)
/// platform backend.
#[derive(Debug, Default, Clone, Copy)]
pub struct MacOsBackend;

impl MacOsBackend {
    /// Creates a new [`MacOsBackend`] instance.
    pub fn new() -> Self {
        Self
    }

    /// Gate 3a (known-bad control): requesting Linux-only cgroup memory hard-cap enforcement
    /// on macOS MUST fail explicitly with an unsupported-capability diagnostic rather than
    /// silently claiming enforcement.
    pub fn request_cgroup_hard_cap(
        &self,
        _memory_max_bytes: u64,
    ) -> Result<(), MacOsEnforcementError> {
        Err(MacOsEnforcementError::UnsupportedCapability {
            requested: "cgroup_v2.memory.max".to_string(),
            platform: "macos".to_string(),
            alternative: "Use taskpolicy background QoS + SIGSTOP/SIGCONT process-group freeze or advisory setrlimit".to_string(),
        })
    }
}

impl PlatformBackend for MacOsBackend {
    fn platform_name(&self) -> &'static str {
        "macos"
    }

    fn capabilities(&self) -> PlatformCapabilities {
        PlatformCapabilities {
            platform: "macos".to_string(),
            pressure_signals: PressureSignalCapability {
                psi_epoll: false,
                cgroup_memory_pressure: false,
                mechanism: "dispatch_source memory pressure + vm_stat compressor ratio".to_string(),
            },
            memory_caps: MemoryCapCapability {
                hard_cap: false,
                soft_throttle: false,
                mechanism: "Advisory + setrlimit (no kernel cgroups; Jetsam managed)".to_string(),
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
                mechanism: "SIGSTOP/SIGCONT process groups (App Tamer style)".to_string(),
            },
            container_caps: ContainerCapability {
                dedicated_slice: false,
                vm_config_audit: true,
                mechanism: "Docker Desktop / OrbStack / Colima VM config audit".to_string(),
            },
            tmpfs_monitoring: TmpfsCapability {
                statvfs_available: true,
                open_fd_check: true,
                mechanism: "APFS purgeable / /Volumes statvfs + libproc/lsof open-FD check"
                    .to_string(),
            },
            tray_support: TrayCapability {
                status_notifier_item: false,
                menu_bar: true,
                notification_area: false,
                mechanism: "tray-icon (NSStatusItem Menu Bar)".to_string(),
            },
        }
    }

    fn host_hardware(&self) -> Result<HostHardware, CoreError> {
        #[cfg(target_os = "macos")]
        {
            let ram_bytes = telemetry::live::read_sysctl_u64(c"hw.memsize")?;
            let cpu_cores = telemetry::live::read_sysctl_u32(c"hw.ncpu")
                .map(|n| n as usize)
                .unwrap_or_else(|_| {
                    std::thread::available_parallelism()
                        .map(|n| n.get())
                        .unwrap_or(1)
                });
            Ok(HostHardware {
                ram_bytes,
                cpu_cores: cpu_cores.max(1),
            })
        }
        #[cfg(not(target_os = "macos"))]
        {
            Err(CoreError::HardwareDetection(
                "MacOsBackend::host_hardware requires macOS sysctl".to_string(),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_backend_reports_exact_prd_capability_matrix() {
        let backend = MacOsBackend::new();
        assert_eq!(backend.platform_name(), "macos");
        let caps = backend.capabilities();
        assert_eq!(caps.platform, "macos");
        assert!(!caps.pressure_signals.psi_epoll);
        assert!(!caps.pressure_signals.cgroup_memory_pressure);
        assert!(!caps.memory_caps.hard_cap);
        assert!(!caps.memory_caps.soft_throttle);
        assert!(caps.cpu_io_restraint.nice);
        assert!(!caps.freeze_thaw.cgroup_freeze);
        assert!(caps.freeze_thaw.process_group_signal);
        assert!(!caps.container_caps.dedicated_slice);
        assert!(caps.container_caps.vm_config_audit);
        assert!(caps.tmpfs_monitoring.statvfs_available);
        assert!(caps.tmpfs_monitoring.open_fd_check);
        assert!(!caps.tray_support.status_notifier_item);
        assert!(caps.tray_support.menu_bar);
    }

    #[test]
    fn gate_3a_cgroup_hard_cap_returns_explicit_unsupported_diagnostic() {
        let backend = MacOsBackend::new();
        let err = backend
            .request_cgroup_hard_cap(4 * 1024 * 1024 * 1024)
            .expect_err("Gate 3a: cgroup hard cap must fail on macOS");
        let msg = err.to_string();
        assert!(
            msg.contains("unsupported capability on macOS") && msg.contains("cgroup_v2.memory.max"),
            "unexpected diagnostic: {msg}"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn live_macos_host_hardware_and_telemetry_smoke() {
        let backend = MacOsBackend::new();
        let hw = backend
            .host_hardware()
            .expect("live sysctl hw.memsize/hw.ncpu should succeed on macOS");
        assert!(hw.ram_bytes > 0);
        assert!(hw.cpu_cores >= 1);

        let snap = telemetry::live::collect_macos_telemetry()
            .expect("live macOS telemetry should succeed");
        assert_eq!(snap.memory.total_bytes, hw.ram_bytes);
    }
}

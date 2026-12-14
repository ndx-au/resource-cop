#[cfg(unix)]
pub mod audit;
#[cfg(unix)]
pub mod cgroup;
#[cfg(unix)]
pub mod disk;
#[cfg(target_os = "linux")]
pub mod evidence;
#[cfg(unix)]
pub mod hardening;
#[cfg(target_os = "linux")]
pub mod history;
#[cfg(unix)]
pub mod hygiene;
#[cfg(target_os = "linux")]
pub mod inventory;
#[cfg(unix)]
pub mod ipc;
#[cfg(unix)]
pub mod oomd;
#[cfg(unix)]
pub mod pidfd;
#[cfg(unix)]
pub mod processes;
#[cfg(target_os = "linux")]
pub mod psi;
#[cfg(target_os = "linux")]
pub mod storage;
#[cfg(unix)]
pub mod telemetry;

use std::fs;
use std::path::Path;

use rcop_core::{
    ContainerCapability, CoreError, CpuIoCapability, FreezeCapability, HostHardware,
    MemoryCapCapability, PlatformBackend, PlatformCapabilities, PressureSignalCapability,
    TmpfsCapability, TrayCapability,
};

/// Linux (cgroups v2, PSI `epoll`, `/proc`, `ksni`) platform backend.
#[derive(Debug, Default, Clone, Copy)]
pub struct LinuxBackend;

impl LinuxBackend {
    /// Creates a new [`LinuxBackend`] instance.
    pub fn new() -> Self {
        Self
    }

    /// Parses `MemTotal` in bytes from `/proc/meminfo` content.
    pub fn parse_meminfo_total_bytes(content: &str) -> Result<u64, CoreError> {
        for line in content.lines() {
            if let Some(rest) = line.strip_prefix("MemTotal:") {
                let kb_str = rest
                    .split_whitespace()
                    .next()
                    .ok_or_else(|| CoreError::HardwareDetection("empty MemTotal line".into()))?;
                let kb: u64 = kb_str.parse().map_err(|e| {
                    CoreError::HardwareDetection(format!("invalid MemTotal value '{kb_str}': {e}"))
                })?;
                return Ok(kb * 1024);
            }
        }
        Err(CoreError::HardwareDetection(
            "MemTotal not found in /proc/meminfo".into(),
        ))
    }
}

impl PlatformBackend for LinuxBackend {
    fn platform_name(&self) -> &'static str {
        "linux"
    }

    fn capabilities(&self) -> PlatformCapabilities {
        PlatformCapabilities {
            platform: "linux".to_string(),
            pressure_signals: PressureSignalCapability {
                psi_epoll: Path::new("/proc/pressure/memory").exists(),
                cgroup_memory_pressure: Path::new("/sys/fs/cgroup/cgroup.controllers").exists(),
                mechanism: "Kernel PSI (epoll on /proc/pressure/* + cgroup memory.pressure)"
                    .to_string(),
            },
            memory_caps: MemoryCapCapability {
                hard_cap: true,
                soft_throttle: true,
                mechanism: "cgroup v2 memory.max + memory.high throttle".to_string(),
            },
            cpu_io_restraint: CpuIoCapability {
                cpu_quota: true,
                cpu_weight: true,
                io_weight: true,
                nice: true,
                ionice: true,
                mechanism: "cgroup v2 cpu.max, cpu.weight, io.weight, nice/ionice".to_string(),
            },
            freeze_thaw: FreezeCapability {
                cgroup_freeze: true,
                process_group_signal: true,
                mechanism: "cgroup v2 cgroup.freeze (atomic process tree)".to_string(),
            },
            container_caps: ContainerCapability {
                dedicated_slice: true,
                vm_config_audit: false,
                mechanism: "workstation-containers.slice + Docker daemon.json".to_string(),
            },
            tmpfs_monitoring: TmpfsCapability {
                statvfs_available: true,
                open_fd_check: true,
                mechanism: "/tmp & /dev/shm statvfs + /proc/*/fd open-FD check".to_string(),
            },
            tray_support: TrayCapability {
                status_notifier_item: true,
                menu_bar: false,
                notification_area: false,
                mechanism: "ksni (D-Bus StatusNotifierItem)".to_string(),
            },
        }
    }

    fn host_hardware(&self) -> Result<HostHardware, CoreError> {
        let meminfo = fs::read_to_string("/proc/meminfo").map_err(|source| CoreError::Io {
            path: "/proc/meminfo".to_string(),
            source,
        })?;
        let ram_bytes = Self::parse_meminfo_total_bytes(&meminfo)?;
        let cpu_cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1);
        Ok(HostHardware {
            ram_bytes,
            cpu_cores,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_backend_reports_platform_and_capabilities() {
        let backend = LinuxBackend::new();
        assert_eq!(backend.platform_name(), "linux");
        let caps = backend.capabilities();
        assert_eq!(caps.platform, "linux");
        assert!(caps.memory_caps.hard_cap);
        assert!(caps.memory_caps.soft_throttle);
        assert!(caps.freeze_thaw.cgroup_freeze);
        assert!(caps.container_caps.dedicated_slice);
        assert!(caps.tray_support.status_notifier_item);
    }

    #[test]
    fn parses_proc_meminfo_total_bytes() {
        let sample = "MemTotal:       32645120 kB\nMemFree:         123456 kB\n";
        let bytes = LinuxBackend::parse_meminfo_total_bytes(sample).expect("should parse MemTotal");
        assert_eq!(bytes, 32_645_120 * 1024);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn host_hardware_succeeds_on_linux() {
        let backend = LinuxBackend::new();
        let hw = backend
            .host_hardware()
            .expect("host_hardware should succeed");
        assert!(hw.ram_bytes > 0);
        assert!(hw.cpu_cores >= 1);
    }
}

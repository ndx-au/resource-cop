use serde::{Deserialize, Serialize};

use crate::CoreError;

/// Detected or simulated host hardware capacity used for proportional defaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostHardware {
    /// Total physical RAM in bytes.
    pub ram_bytes: u64,
    /// Logical CPU core count.
    pub cpu_cores: usize,
}

impl HostHardware {
    /// Returns total RAM in whole GiB (minimum 1 GiB for safe scaling).
    pub fn ram_gib(&self) -> u64 {
        (self.ram_bytes / (1024 * 1024 * 1024)).max(1)
    }
}

/// Pressure signal capabilities exposed by the platform backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PressureSignalCapability {
    /// Kernel PSI `epoll` support on `/proc/pressure/*`.
    pub psi_epoll: bool,
    /// Per-cgroup `memory.pressure` support.
    pub cgroup_memory_pressure: bool,
    /// Human-readable mechanism summary.
    pub mechanism: String,
}

/// Memory cap and throttling capabilities exposed by the platform backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryCapCapability {
    /// Hard memory ceiling enforcement (e.g., cgroup v2 `memory.max` or Job Objects).
    pub hard_cap: bool,
    /// Soft memory throttling (e.g., cgroup v2 `memory.high`).
    pub soft_throttle: bool,
    /// Human-readable mechanism summary.
    pub mechanism: String,
}

/// CPU and I/O restraint capabilities exposed by the platform backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CpuIoCapability {
    pub cpu_quota: bool,
    pub cpu_weight: bool,
    pub io_weight: bool,
    pub nice: bool,
    pub ionice: bool,
    pub mechanism: String,
}

/// Process-tree pause/freeze capabilities exposed by the platform backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FreezeCapability {
    /// Atomic cgroup v2 `cgroup.freeze` support.
    pub cgroup_freeze: bool,
    /// Process-group signal pause/resume (`SIGSTOP`/`SIGCONT`).
    pub process_group_signal: bool,
    pub mechanism: String,
}

/// Container runtime capping capabilities exposed by the platform backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContainerCapability {
    /// Dedicated systemd slice (e.g. `workstation-containers.slice`).
    pub dedicated_slice: bool,
    /// VM configuration audit (e.g. Docker Desktop / `.wslconfig`).
    pub vm_config_audit: bool,
    pub mechanism: String,
}

/// RAM-disk (`tmpfs` / purgeable temp) monitoring capabilities.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TmpfsCapability {
    pub statvfs_available: bool,
    pub open_fd_check: bool,
    pub mechanism: String,
}

/// Desktop tray integration capabilities.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrayCapability {
    /// Linux D-Bus StatusNotifierItem (`ksni`).
    pub status_notifier_item: bool,
    /// macOS `NSStatusItem` Menu Bar.
    pub menu_bar: bool,
    /// Windows Notification Area.
    pub notification_area: bool,
    pub mechanism: String,
}

/// Explicit capability matrix advertised by each OS backend (PRD Section 5.4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformCapabilities {
    pub platform: String,
    pub pressure_signals: PressureSignalCapability,
    pub memory_caps: MemoryCapCapability,
    pub cpu_io_restraint: CpuIoCapability,
    pub freeze_thaw: FreezeCapability,
    pub container_caps: ContainerCapability,
    pub tmpfs_monitoring: TmpfsCapability,
    pub tray_support: TrayCapability,
}

/// Cross-platform OS enforcement and telemetry abstraction.
///
/// Instead of lowest-common-denominator hiding, each backend explicitly advertises
/// its supported mechanisms via [`PlatformCapabilities`].
pub trait PlatformBackend: Send + Sync {
    /// Short lowercase platform identifier (e.g. `"linux"`, `"macos"`, `"windows"`).
    fn platform_name(&self) -> &'static str;

    /// Returns the explicit capability matrix for this platform.
    fn capabilities(&self) -> PlatformCapabilities;

    /// Detects host physical RAM and logical CPU core count.
    fn host_hardware(&self) -> Result<HostHardware, CoreError>;
}

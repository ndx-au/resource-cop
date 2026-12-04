use serde::{Deserialize, Serialize};

/// Memory breakdown parsed from `/proc/meminfo`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct MemoryTelemetry {
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub available_bytes: u64,
    pub buffers_bytes: u64,
    pub cached_bytes: u64,
    pub swap_total_bytes: u64,
    pub swap_free_bytes: u64,
    pub used_bytes: u64,
    pub used_percent: f64,
}

/// Zram block device compression statistics from `/sys/block/zram*/mm_stat`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct ZramTelemetry {
    pub orig_data_bytes: u64,
    pub compr_data_bytes: u64,
    pub mem_used_total_bytes: u64,
    pub compression_ratio: f64,
}

/// Disk-backed swap usage and rate of change from `/proc/swaps` (excluding zram).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct SwapTelemetry {
    pub total_bytes: u64,
    pub used_bytes: u64,
    pub delta_mib_per_min: f64,
}

/// Single PSI stall line (`some` or `full`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct PsiMetric {
    pub avg10: f64,
    pub avg60: f64,
    pub avg300: f64,
    pub total_us: u64,
}

/// PSI stall metrics for a single resource (`/proc/pressure/{memory,io,cpu}` or cgroup `memory.pressure`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct PsiStall {
    pub some: PsiMetric,
    pub full: Option<PsiMetric>,
}

/// Combined PSI telemetry across host and optional cgroup pressure files.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct PsiTelemetry {
    pub memory: Option<PsiStall>,
    pub io: Option<PsiStall>,
    pub cpu: Option<PsiStall>,
    pub cgroup_memory: Option<PsiStall>,
}

/// RAM-disk / filesystem usage from `statvfs` (e.g., `/tmp`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct TmpfsTelemetry {
    pub mount_point: String,
    pub total_bytes: u64,
    pub used_bytes: u64,
    pub available_bytes: u64,
    pub used_percent: f64,
}

/// Point-in-time platform-agnostic telemetry snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct TelemetrySnapshot {
    pub timestamp_unix_ms: u64,
    pub memory: MemoryTelemetry,
    pub zram: Option<ZramTelemetry>,
    pub swap: SwapTelemetry,
    pub psi: PsiTelemetry,
    pub tmpfs: Option<TmpfsTelemetry>,
}

/// Result of attempting `mlockall(MCL_CURRENT | MCL_FUTURE)` at daemon startup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum MlockStatus {
    Locked,
    UnprivilegedFallback { errno: i32, reason: String },
}

/// Result of attempting to write `/proc/self/oom_score_adj`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum OomScoreStatus {
    Adjusted { value: i32 },
    UnprivilegedFallback { errno: i32, reason: String },
}

/// Combined daemon self-protection status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardeningStatus {
    pub mlockall: MlockStatus,
    pub oom_score_adj: OomScoreStatus,
    pub scan_pool_capacity: usize,
}

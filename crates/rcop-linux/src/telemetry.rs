//! Linux `/proc` and `/sys` telemetry parsers (`meminfo`, `zram`, `swaps`, `PSI`, `/tmp` `statvfs`).

use std::ffi::CString;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use rcop_core::{
    CoreError, MemoryTelemetry, PsiMetric, PsiStall, PsiTelemetry, SwapTelemetry,
    TelemetrySnapshot, TmpfsTelemetry, ZramTelemetry,
};

/// Tracks consecutive disk-swap samples to compute `delta_mib_per_min`.
#[derive(Debug, Clone, Copy)]
pub struct SwapRateTracker {
    last_used_bytes: u64,
    last_sampled_at: Instant,
}

impl SwapRateTracker {
    /// Creates a new tracker initialized at `initial_used_bytes`.
    pub fn new(initial_used_bytes: u64) -> Self {
        Self {
            last_used_bytes: initial_used_bytes,
            last_sampled_at: Instant::now(),
        }
    }

    /// Updates the tracker with a new `used_bytes` reading and returns `delta_mib_per_min`.
    pub fn update(&mut self, current_used_bytes: u64, now: Instant) -> f64 {
        let elapsed_secs = now
            .saturating_duration_since(self.last_sampled_at)
            .as_secs_f64();
        let delta_mib_per_min = if elapsed_secs > 0.001 {
            let delta_bytes = current_used_bytes as f64 - self.last_used_bytes as f64;
            (delta_bytes / (1024.0 * 1024.0)) / (elapsed_secs / 60.0)
        } else {
            0.0
        };
        self.last_used_bytes = current_used_bytes;
        self.last_sampled_at = now;
        delta_mib_per_min
    }
}

/// Parses `/proc/meminfo` content into [`MemoryTelemetry`].
pub fn parse_meminfo(content: &str) -> Result<MemoryTelemetry, CoreError> {
    let mut total_kib = None;
    let mut free_kib = 0u64;
    let mut available_kib = None;
    let mut buffers_kib = 0u64;
    let mut cached_kib = 0u64;
    let mut swap_total_kib = 0u64;
    let mut swap_free_kib = 0u64;

    for line in content.lines() {
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        let Some(val_str) = rest.split_whitespace().next() else {
            continue;
        };
        let Ok(val_kib) = val_str.parse::<u64>() else {
            continue;
        };
        match key {
            "MemTotal" => total_kib = Some(val_kib),
            "MemFree" => free_kib = val_kib,
            "MemAvailable" => available_kib = Some(val_kib),
            "Buffers" => buffers_kib = val_kib,
            "Cached" => cached_kib = val_kib,
            "SwapTotal" => swap_total_kib = val_kib,
            "SwapFree" => swap_free_kib = val_kib,
            _ => {}
        }
    }

    let total_bytes = total_kib.ok_or_else(|| {
        CoreError::HardwareDetection("MemTotal missing from /proc/meminfo".into())
    })? * 1024;
    let free_bytes = free_kib * 1024;
    let available_bytes = available_kib.unwrap_or(free_kib) * 1024;
    let used_bytes = total_bytes.saturating_sub(available_bytes);
    let used_percent = if total_bytes > 0 {
        (used_bytes as f64 / total_bytes as f64) * 100.0
    } else {
        0.0
    };

    Ok(MemoryTelemetry {
        total_bytes,
        free_bytes,
        available_bytes,
        buffers_bytes: buffers_kib * 1024,
        cached_bytes: cached_kib * 1024,
        swap_total_bytes: swap_total_kib * 1024,
        swap_free_bytes: swap_free_kib * 1024,
        used_bytes,
        used_percent,
    })
}

/// Parses `/proc/swaps` and returns `(disk_total_bytes, disk_used_bytes)` excluding `/dev/zram*`.
pub fn parse_proc_swaps(content: &str) -> Result<(u64, u64), CoreError> {
    let mut total_kib = 0u64;
    let mut used_kib = 0u64;

    for (idx, line) in content.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || (idx == 0 && trimmed.starts_with("Filename")) {
            continue;
        }
        let cols: Vec<&str> = trimmed.split_whitespace().collect();
        if cols.len() < 4 {
            continue;
        }
        let filename = cols[0];
        if filename.starts_with("/dev/zram") {
            continue;
        }
        let size_kib = cols[2].parse::<u64>().unwrap_or(0);
        let entry_used_kib = cols[3].parse::<u64>().unwrap_or(0);
        total_kib = total_kib.saturating_add(size_kib);
        used_kib = used_kib.saturating_add(entry_used_kib);
    }

    Ok((total_kib * 1024, used_kib * 1024))
}

/// Parses `/sys/block/zram*/mm_stat` (whitespace-separated bytes).
///
/// Format: `orig_data_size compr_data_size mem_used_total mem_limit mem_used_max same_pages pages_compacted ...`
pub fn parse_zram_mm_stat(content: &str) -> Result<ZramTelemetry, CoreError> {
    let cols: Vec<&str> = content.split_whitespace().collect();
    if cols.len() < 3 {
        return Err(CoreError::HardwareDetection(
            "zram mm_stat has fewer than 3 columns".into(),
        ));
    }
    let orig_data_bytes = cols[0]
        .parse::<u64>()
        .map_err(|e| CoreError::HardwareDetection(format!("invalid zram orig_data_size: {e}")))?;
    let compr_data_bytes = cols[1]
        .parse::<u64>()
        .map_err(|e| CoreError::HardwareDetection(format!("invalid zram compr_data_size: {e}")))?;
    let mem_used_total_bytes = cols[2]
        .parse::<u64>()
        .map_err(|e| CoreError::HardwareDetection(format!("invalid zram mem_used_total: {e}")))?;

    let compression_ratio = if mem_used_total_bytes > 0 {
        orig_data_bytes as f64 / mem_used_total_bytes as f64
    } else if compr_data_bytes > 0 {
        orig_data_bytes as f64 / compr_data_bytes as f64
    } else {
        1.0
    };

    Ok(ZramTelemetry {
        orig_data_bytes,
        compr_data_bytes,
        mem_used_total_bytes,
        compression_ratio,
    })
}

/// Parses a kernel PSI file (`/proc/pressure/{memory,io,cpu}` or cgroup `memory.pressure`).
pub fn parse_psi_file(content: &str) -> Result<PsiStall, CoreError> {
    let mut some: Option<PsiMetric> = None;
    let mut full: Option<PsiMetric> = None;

    for line in content.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("some ") {
            some = Some(parse_psi_line(rest)?);
        } else if let Some(rest) = trimmed.strip_prefix("full ") {
            full = Some(parse_psi_line(rest)?);
        }
    }

    let some = some.ok_or_else(|| {
        CoreError::HardwareDetection("PSI file missing required 'some' line".into())
    })?;

    Ok(PsiStall { some, full })
}

fn parse_psi_line(rest: &str) -> Result<PsiMetric, CoreError> {
    let mut metric = PsiMetric::default();
    let mut has_avg10 = false;
    for token in rest.split_whitespace() {
        let Some((k, v)) = token.split_once('=') else {
            continue;
        };
        match k {
            "avg10" => {
                has_avg10 = true;
                metric.avg10 = v.parse().map_err(|e| {
                    CoreError::HardwareDetection(format!("invalid PSI avg10 '{v}': {e}"))
                })?;
            }
            "avg60" => {
                metric.avg60 = v.parse().map_err(|e| {
                    CoreError::HardwareDetection(format!("invalid PSI avg60 '{v}': {e}"))
                })?;
            }
            "avg300" => {
                metric.avg300 = v.parse().map_err(|e| {
                    CoreError::HardwareDetection(format!("invalid PSI avg300 '{v}': {e}"))
                })?;
            }
            "total" => {
                metric.total_us = v.parse().map_err(|e| {
                    CoreError::HardwareDetection(format!("invalid PSI total '{v}': {e}"))
                })?;
            }
            _ => {}
        }
    }
    if !has_avg10 || !(0.0..=100.0).contains(&metric.avg10) {
        return Err(CoreError::HardwareDetection(
            "missing or invalid PSI avg10".into(),
        ));
    }
    Ok(metric)
}

/// Queries filesystem capacity and usage via `libc::statvfs` for a mount point (e.g. `/tmp`).
pub fn read_tmpfs_statvfs(path: &Path) -> Result<TmpfsTelemetry, CoreError> {
    let c_path = CString::new(path.as_os_str().as_bytes()).map_err(|_| {
        CoreError::HardwareDetection(format!("invalid path for statvfs: {}", path.display()))
    })?;
    // SAFETY: `statvfs` initializes `stat` on success.
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) };
    if rc != 0 {
        return Err(CoreError::Io {
            path: path.display().to_string(),
            source: io::Error::last_os_error(),
        });
    }

    let frsize = stat.f_frsize as u64;
    let total_bytes = (stat.f_blocks as u64).saturating_mul(frsize);
    let available_bytes = (stat.f_bavail as u64).saturating_mul(frsize);
    let free_root_bytes = (stat.f_bfree as u64).saturating_mul(frsize);
    let used_bytes = total_bytes.saturating_sub(free_root_bytes);
    let used_percent = if total_bytes > 0 {
        (used_bytes as f64 / total_bytes as f64) * 100.0
    } else {
        0.0
    };

    Ok(TmpfsTelemetry {
        mount_point: path.display().to_string(),
        total_bytes,
        used_bytes,
        available_bytes,
        used_percent,
    })
}

/// Collects a full live [`TelemetrySnapshot`] from `/proc`, `/sys/block/zram*`, and `/tmp`.
///
/// Missing `zram0`, empty `/proc/swaps`, or absent cgroup `memory.pressure` are handled
/// cleanly as `None` or zero without returning an error.
pub fn collect_telemetry(
    swap_tracker: Option<&mut SwapRateTracker>,
    cgroup_pressure_path: Option<&Path>,
) -> Result<TelemetrySnapshot, CoreError> {
    collect_telemetry_from_proc_root(Path::new("/proc"), swap_tracker, cgroup_pressure_path)
}

/// Collects a [`TelemetrySnapshot`] using a custom `proc_root` (e.g. `/proc` in production
/// or a deterministic fixture directory in tests).
pub fn collect_telemetry_from_proc_root(
    proc_root: &Path,
    swap_tracker: Option<&mut SwapRateTracker>,
    cgroup_pressure_path: Option<&Path>,
) -> Result<TelemetrySnapshot, CoreError> {
    let meminfo_path = proc_root.join("meminfo");
    let meminfo_raw = fs::read_to_string(&meminfo_path).map_err(|source| CoreError::Io {
        path: meminfo_path.display().to_string(),
        source,
    })?;
    let memory = parse_meminfo(&meminfo_raw)?;

    let swaps_path = proc_root.join("swaps");
    let (swap_total, swap_used) = match fs::read_to_string(&swaps_path) {
        Ok(raw) => parse_proc_swaps(&raw)?,
        Err(err) if err.kind() == io::ErrorKind::NotFound => (0, 0),
        Err(source) => {
            return Err(CoreError::Io {
                path: swaps_path.display().to_string(),
                source,
            });
        }
    };
    let delta_mib_per_min = match swap_tracker {
        Some(tracker) => tracker.update(swap_used, Instant::now()),
        None => 0.0,
    };

    let zram = read_first_zram_stat(proc_root);

    let pressure_dir = proc_root.join("pressure");
    let psi = PsiTelemetry {
        memory: read_optional_psi(&pressure_dir.join("memory")),
        io: read_optional_psi(&pressure_dir.join("io")),
        cpu: read_optional_psi(&pressure_dir.join("cpu")),
        cgroup_memory: cgroup_pressure_path.and_then(read_optional_psi),
    };

    let tmpfs = read_tmpfs_statvfs(Path::new("/tmp")).ok();

    let timestamp_unix_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);

    Ok(TelemetrySnapshot {
        timestamp_unix_ms,
        memory,
        zram,
        swap: SwapTelemetry {
            total_bytes: swap_total,
            used_bytes: swap_used,
            delta_mib_per_min,
        },
        psi,
        tmpfs,
    })
}

fn read_optional_psi(path: &Path) -> Option<PsiStall> {
    let raw = fs::read_to_string(path).ok()?;
    parse_psi_file(&raw).ok()
}

fn read_first_zram_stat(proc_root: &Path) -> Option<ZramTelemetry> {
    let mut total = ZramTelemetry::default();
    let mut found = false;
    for idx in 0..8 {
        let path = proc_root.join(format!("../sys/block/zram{idx}/mm_stat"));
        if let Ok(raw) = fs::read_to_string(&path) {
            if let Ok(stat) = parse_zram_mm_stat(&raw) {
                found = true;
                total.orig_data_bytes = total.orig_data_bytes.saturating_add(stat.orig_data_bytes);
                total.compr_data_bytes =
                    total.compr_data_bytes.saturating_add(stat.compr_data_bytes);
                total.mem_used_total_bytes = total
                    .mem_used_total_bytes
                    .saturating_add(stat.mem_used_total_bytes);
            }
        }
    }
    if !found {
        return None;
    }
    total.compression_ratio = if total.mem_used_total_bytes > 0 {
        total.orig_data_bytes as f64 / total.mem_used_total_bytes as f64
    } else {
        1.0
    };
    Some(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn parses_meminfo_fixture_accurately() {
        let fixture = "\
MemTotal:       32645120 kB
MemFree:         4000000 kB
MemAvailable:   16322560 kB
Buffers:          512000 kB
Cached:          8000000 kB
SwapTotal:       8388608 kB
SwapFree:        6291456 kB
";
        let mem = parse_meminfo(fixture).expect("meminfo fixture should parse");
        assert_eq!(mem.total_bytes, 32_645_120 * 1024);
        assert_eq!(mem.available_bytes, 16_322_560 * 1024);
        assert_eq!(mem.used_bytes, (32_645_120 - 16_322_560) * 1024);
        assert!((mem.used_percent - 50.0).abs() < 0.01);
        assert_eq!(mem.swap_total_bytes, 8_388_608 * 1024);
        assert_eq!(mem.swap_free_bytes, 6_291_456 * 1024);
    }

    #[test]
    fn parses_proc_swaps_excluding_zram_and_handles_empty() {
        let fixture = "\
Filename\t\t\t\tType\t\tSize\t\tUsed\t\tPriority
/dev/zram0                              partition\t8388604\t\t1048576\t\t100
/swapfile                               file\t\t4194304\t\t524288\t\t-2
";
        let (total, used) = parse_proc_swaps(fixture).expect("swaps fixture should parse");
        assert_eq!(total, 4_194_304 * 1024);
        assert_eq!(used, 524_288 * 1024);

        let empty_fixture = "Filename\t\t\t\tType\t\tSize\t\tUsed\t\tPriority\n";
        let (empty_total, empty_used) =
            parse_proc_swaps(empty_fixture).expect("empty swaps should succeed");
        assert_eq!(empty_total, 0);
        assert_eq!(empty_used, 0);
    }

    #[test]
    fn swap_rate_tracker_computes_mib_per_minute() {
        let t0 = Instant::now();
        let mut tracker = SwapRateTracker {
            last_used_bytes: 0,
            last_sampled_at: t0,
        };
        let t1 = t0 + Duration::from_secs(30);
        // 10 MiB growth in 30s = 20 MiB/min
        let rate = tracker.update(10 * 1024 * 1024, t1);
        assert!((rate - 20.0).abs() < 0.05, "rate was {rate}");
    }

    #[test]
    fn parses_zram_mm_stat_fixture() {
        let fixture = "1073741824 268435456 300000000 0 320000000 1024 0 0 0\n";
        let zram = parse_zram_mm_stat(fixture).expect("zram fixture should parse");
        assert_eq!(zram.orig_data_bytes, 1_073_741_824);
        assert_eq!(zram.compr_data_bytes, 268_435_456);
        assert_eq!(zram.mem_used_total_bytes, 300_000_000);
        assert!(zram.compression_ratio > 3.5);
    }

    #[test]
    fn parses_psi_memory_and_cpu_fixtures() {
        let mem_psi = "\
some avg10=12.50 avg60=5.25 avg300=1.00 total=987654321
full avg10=3.10 avg60=1.05 avg300=0.20 total=123456789
";
        let stall = parse_psi_file(mem_psi).expect("memory PSI should parse");
        assert!((stall.some.avg10 - 12.50).abs() < f64::EPSILON);
        assert_eq!(stall.some.total_us, 987_654_321);
        let full = stall.full.expect("memory PSI should have full");
        assert!((full.avg10 - 3.10).abs() < f64::EPSILON);
        assert_eq!(full.total_us, 123_456_789);

        let cpu_psi = "some avg10=0.50 avg60=0.25 avg300=0.10 total=55555\n";
        let cpu_stall = parse_psi_file(cpu_psi).expect("cpu PSI should parse");
        assert!(cpu_stall.full.is_none());
        assert_eq!(cpu_stall.some.total_us, 55555);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn live_host_telemetry_and_tmpfs_statvfs_smoke() {
        let mut tracker = SwapRateTracker::new(0);
        let snap = collect_telemetry(Some(&mut tracker), None)
            .expect("live host telemetry should succeed");
        assert!(snap.memory.total_bytes > 0);
        assert!(snap.tmpfs.is_some());
        let tmp = snap.tmpfs.unwrap();
        assert_eq!(tmp.mount_point, "/tmp");
        assert!(tmp.total_bytes > 0);
    }
}

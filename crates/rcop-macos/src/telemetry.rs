//! macOS memory pressure (`dispatch_source`), `vm_stat`, and `sysctl` telemetry.

use serde::{Deserialize, Serialize};

use rcop_core::{
    CoreError, GovernorLevel, MemoryTelemetry, PsiTelemetry, SwapTelemetry, TelemetrySnapshot,
};

/// `DISPATCH_MEMORYPRESSURE_NORMAL` bitflag (`0x01`).
pub const DISPATCH_MEMORYPRESSURE_NORMAL: usize = 0x01;
/// `DISPATCH_MEMORYPRESSURE_WARN` bitflag (`0x02`).
pub const DISPATCH_MEMORYPRESSURE_WARN: usize = 0x02;
/// `DISPATCH_MEMORYPRESSURE_CRITICAL` bitflag (`0x04`).
pub const DISPATCH_MEMORYPRESSURE_CRITICAL: usize = 0x04;

/// macOS `dispatch_source` memory pressure state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MacOsPressureLevel {
    Normal,
    Warn,
    Critical,
}

impl MacOsPressureLevel {
    /// Maps a `DISPATCH_MEMORYPRESSURE_*` flag (or `kern.memorystatus_vm_pressure_level`)
    /// to [`MacOsPressureLevel`].
    pub fn from_dispatch_flag(flag: usize) -> Self {
        if (flag & DISPATCH_MEMORYPRESSURE_CRITICAL) != 0 {
            Self::Critical
        } else if (flag & DISPATCH_MEMORYPRESSURE_WARN) != 0 {
            Self::Warn
        } else {
            Self::Normal
        }
    }

    /// Maps macOS pressure level to the cross-platform [`GovernorLevel`].
    pub fn to_governor_level(self, compressor_ratio_pct: f64) -> GovernorLevel {
        match self {
            Self::Critical => GovernorLevel::L3SurgicalEmergency,
            Self::Warn => {
                if compressor_ratio_pct >= 50.0 {
                    GovernorLevel::L2Containment
                } else {
                    GovernorLevel::L1Advisory
                }
            }
            Self::Normal => {
                if compressor_ratio_pct >= 65.0 {
                    GovernorLevel::L1Advisory
                } else {
                    GovernorLevel::L0Healthy
                }
            }
        }
    }
}

/// Parsed macOS `vm_stat` page counts and derived byte/compressor metrics.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VmStatMetrics {
    pub page_size_bytes: u64,
    pub pages_free: u64,
    pub pages_active: u64,
    pub pages_inactive: u64,
    pub pages_speculative: u64,
    pub pages_wired: u64,
    pub pages_purgeable: u64,
    pub pages_stored_in_compressor: u64,
    pub pages_occupied_by_compressor: u64,
    pub swapins: u64,
    pub swapouts: u64,
}

impl VmStatMetrics {
    /// Parses `vm_stat` stdout into [`VmStatMetrics`].
    pub fn parse(output: &str) -> Result<Self, CoreError> {
        let mut metrics = Self {
            page_size_bytes: 16384,
            pages_free: 0,
            pages_active: 0,
            pages_inactive: 0,
            pages_speculative: 0,
            pages_wired: 0,
            pages_purgeable: 0,
            pages_stored_in_compressor: 0,
            pages_occupied_by_compressor: 0,
            swapins: 0,
            swapouts: 0,
        };

        let mut found_any_field = false;
        for line in output.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(idx) = trimmed.find("page size of ") {
                let rest = &trimmed[idx + "page size of ".len()..];
                if let Some(num_str) = rest.split_whitespace().next() {
                    if let Ok(ps) = num_str.parse::<u64>() {
                        metrics.page_size_bytes = ps;
                    }
                }
                continue;
            }
            let Some((key, val_raw)) = trimmed.split_once(':') else {
                continue;
            };
            let val_clean = val_raw.trim().trim_end_matches('.');
            let Ok(val) = val_clean.parse::<u64>() else {
                continue;
            };
            found_any_field = true;
            match key.trim() {
                "Pages free" => metrics.pages_free = val,
                "Pages active" => metrics.pages_active = val,
                "Pages inactive" => metrics.pages_inactive = val,
                "Pages speculative" => metrics.pages_speculative = val,
                "Pages wired down" => metrics.pages_wired = val,
                "Pages purgeable" => metrics.pages_purgeable = val,
                "Pages stored in compressor" => metrics.pages_stored_in_compressor = val,
                "Pages occupied by compressor" => metrics.pages_occupied_by_compressor = val,
                "Swapins" => metrics.swapins = val,
                "Swapouts" => metrics.swapouts = val,
                _ => {}
            }
        }

        if !found_any_field {
            return Err(CoreError::HardwareDetection(
                "unrecognized vm_stat output".to_string(),
            ));
        }
        Ok(metrics)
    }

    /// Bytes occupied by the macOS compressed memory pool.
    pub fn compressor_occupied_bytes(&self) -> u64 {
        self.pages_occupied_by_compressor
            .saturating_mul(self.page_size_bytes)
    }

    /// Uncompressed bytes stored inside the macOS compressor.
    pub fn compressor_stored_bytes(&self) -> u64 {
        self.pages_stored_in_compressor
            .saturating_mul(self.page_size_bytes)
    }

    /// Percentage of total physical RAM occupied by the compressor.
    pub fn compressor_ratio_pct(&self, total_ram_bytes: u64) -> f64 {
        if total_ram_bytes == 0 {
            return 0.0;
        }
        (self.compressor_occupied_bytes() as f64 / total_ram_bytes as f64) * 100.0
    }

    /// Estimated available bytes (`free + inactive + speculative + purgeable`).
    pub fn available_bytes(&self) -> u64 {
        self.pages_free
            .saturating_add(self.pages_inactive)
            .saturating_add(self.pages_speculative)
            .saturating_add(self.pages_purgeable)
            .saturating_mul(self.page_size_bytes)
    }
}

/// Parsed `sysctl vm.swapusage` values in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwapUsage {
    pub total_bytes: u64,
    pub used_bytes: u64,
    pub free_bytes: u64,
}

impl SwapUsage {
    /// Parses `sysctl vm.swapusage` output such as:
    /// `vm.swapusage: total = 2048.00M  used = 512.25M  free = 1535.75M  (encrypted)`
    pub fn parse(output: &str) -> Result<Self, CoreError> {
        let total_bytes = extract_swap_field(output, "total =")?;
        let used_bytes = extract_swap_field(output, "used =")?;
        let free_bytes = extract_swap_field(output, "free =")?;
        Ok(Self {
            total_bytes,
            used_bytes,
            free_bytes,
        })
    }
}

fn extract_swap_field(input: &str, needle: &str) -> Result<u64, CoreError> {
    let idx = input.find(needle).ok_or_else(|| {
        CoreError::HardwareDetection(format!("missing '{needle}' in vm.swapusage"))
    })?;
    let rest = input[idx + needle.len()..].trim_start();
    let token = rest
        .split_whitespace()
        .next()
        .ok_or_else(|| CoreError::HardwareDetection(format!("empty value for '{needle}'")))?;
    parse_size_token(token)
}

fn parse_size_token(token: &str) -> Result<u64, CoreError> {
    let (num_str, mult) = if let Some(s) = token.strip_suffix('G') {
        (s, 1024.0 * 1024.0 * 1024.0)
    } else if let Some(s) = token.strip_suffix('M') {
        (s, 1024.0 * 1024.0)
    } else if let Some(s) = token.strip_suffix('K') {
        (s, 1024.0)
    } else {
        (token, 1.0)
    };
    let val: f64 = num_str.parse().map_err(|e| {
        CoreError::HardwareDetection(format!("invalid swap size token '{token}': {e}"))
    })?;
    Ok((val * mult).round() as u64)
}

/// Builds a cross-platform [`TelemetrySnapshot`] from parsed macOS metrics.
pub fn build_telemetry_snapshot(
    total_ram_bytes: u64,
    vm_stat: &VmStatMetrics,
    swap: &SwapUsage,
    pressure: MacOsPressureLevel,
) -> TelemetrySnapshot {
    let available = vm_stat.available_bytes().min(total_ram_bytes);
    let comp_pct = vm_stat.compressor_ratio_pct(total_ram_bytes);
    let _level = pressure.to_governor_level(comp_pct);
    let used_bytes = total_ram_bytes.saturating_sub(available);
    let used_percent = if total_ram_bytes > 0 {
        (used_bytes as f64 / total_ram_bytes as f64) * 100.0
    } else {
        0.0
    };
    let timestamp_unix_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    TelemetrySnapshot {
        timestamp_unix_ms,
        memory: MemoryTelemetry {
            total_bytes: total_ram_bytes,
            free_bytes: vm_stat
                .pages_free
                .saturating_mul(vm_stat.page_size_bytes)
                .min(total_ram_bytes),
            available_bytes: available,
            buffers_bytes: 0,
            cached_bytes: vm_stat
                .pages_purgeable
                .saturating_mul(vm_stat.page_size_bytes),
            swap_total_bytes: swap.total_bytes,
            swap_free_bytes: swap.free_bytes,
            used_bytes,
            used_percent,
        },
        zram: None,
        swap: SwapTelemetry {
            total_bytes: swap.total_bytes,
            used_bytes: swap.used_bytes,
            delta_mib_per_min: 0.0,
        },
        psi: PsiTelemetry::default(),
        tmpfs: None,
    }
}

/// Live `dispatch_source` memory pressure monitor on macOS.
#[cfg(target_os = "macos")]
pub mod live {
    use std::ffi::{c_void, CStr};
    use std::process::Command;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use super::{
        build_telemetry_snapshot, MacOsPressureLevel, SwapUsage, VmStatMetrics,
        DISPATCH_MEMORYPRESSURE_CRITICAL, DISPATCH_MEMORYPRESSURE_NORMAL,
        DISPATCH_MEMORYPRESSURE_WARN,
    };
    use rcop_core::{CoreError, TelemetrySnapshot};

    #[repr(C)]
    struct DispatchObject {
        _private: [u8; 0],
    }

    type DispatchSourceT = *mut DispatchObject;
    type DispatchQueueT = *mut DispatchObject;

    extern "C" {
        static _dispatch_source_type_memorypressure: DispatchObject;
        fn dispatch_get_global_queue(identifier: isize, flags: usize) -> DispatchQueueT;
        fn dispatch_source_create(
            source_type: *const DispatchObject,
            handle: usize,
            mask: usize,
            queue: DispatchQueueT,
        ) -> DispatchSourceT;
        fn dispatch_set_context(object: DispatchSourceT, context: *mut c_void);
        fn dispatch_source_set_event_handler_f(
            source: DispatchSourceT,
            handler: extern "C" fn(*mut c_void),
        );
        fn dispatch_source_get_data(source: DispatchSourceT) -> usize;
        fn dispatch_resume(object: DispatchSourceT);
        fn dispatch_source_cancel(source: DispatchSourceT);
        fn dispatch_release(object: DispatchSourceT);
        fn sysctlbyname(
            name: *const libc::c_char,
            oldp: *mut c_void,
            oldlenp: *mut libc::size_t,
            newp: *const c_void,
            newlen: libc::size_t,
        ) -> libc::c_int;
    }

    struct SourceContext {
        source: DispatchSourceT,
        latest_flag: Arc<AtomicUsize>,
    }

    extern "C" fn memory_pressure_handler(ctx_ptr: *mut c_void) {
        if ctx_ptr.is_null() {
            return;
        }
        // SAFETY: `ctx_ptr` is a valid boxed `SourceContext` owned by `DispatchMemoryPressureMonitor`.
        let ctx = unsafe { &*(ctx_ptr as *const SourceContext) };
        let data = unsafe { dispatch_source_get_data(ctx.source) };
        ctx.latest_flag.store(data, Ordering::Relaxed);
    }

    /// Event-driven macOS `DISPATCH_SOURCE_TYPE_MEMORYPRESSURE` monitor.
    pub struct DispatchMemoryPressureMonitor {
        source: DispatchSourceT,
        ctx_ptr: *mut SourceContext,
        latest_flag: Arc<AtomicUsize>,
    }

    // SAFETY: `DispatchSourceT` is thread-safe in libdispatch and `latest_flag` is atomic.
    unsafe impl Send for DispatchMemoryPressureMonitor {}
    unsafe impl Sync for DispatchMemoryPressureMonitor {}

    impl DispatchMemoryPressureMonitor {
        /// Registers a `DISPATCH_SOURCE_TYPE_MEMORYPRESSURE` listener on the default global queue.
        pub fn new() -> Result<Self, CoreError> {
            let mask = DISPATCH_MEMORYPRESSURE_NORMAL
                | DISPATCH_MEMORYPRESSURE_WARN
                | DISPATCH_MEMORYPRESSURE_CRITICAL;
            let initial = read_sysctl_u32(c"kern.memorystatus_vm_pressure_level")
                .map(|v| v as usize)
                .unwrap_or(DISPATCH_MEMORYPRESSURE_NORMAL);
            let latest_flag = Arc::new(AtomicUsize::new(initial));

            // SAFETY: libdispatch C API with valid static source type and global queue.
            let queue = unsafe { dispatch_get_global_queue(0, 0) };
            let source = unsafe {
                dispatch_source_create(
                    &_dispatch_source_type_memorypressure as *const DispatchObject,
                    0,
                    mask,
                    queue,
                )
            };
            if source.is_null() {
                return Err(CoreError::HardwareDetection(
                    "dispatch_source_create(MEMORYPRESSURE) returned null".to_string(),
                ));
            }
            let ctx = Box::new(SourceContext {
                source,
                latest_flag: Arc::clone(&latest_flag),
            });
            let ctx_ptr = Box::into_raw(ctx);
            unsafe {
                dispatch_set_context(source, ctx_ptr.cast::<c_void>());
                dispatch_source_set_event_handler_f(source, memory_pressure_handler);
                dispatch_resume(source);
            }
            Ok(Self {
                source,
                ctx_ptr,
                latest_flag,
            })
        }

        /// Returns the current [`MacOsPressureLevel`] observed by `dispatch_source` (or `sysctl` fallback).
        pub fn level(&self) -> MacOsPressureLevel {
            let flag = self.latest_flag.load(Ordering::Relaxed);
            MacOsPressureLevel::from_dispatch_flag(flag)
        }
    }

    impl Drop for DispatchMemoryPressureMonitor {
        fn drop(&mut self) {
            unsafe {
                dispatch_source_cancel(self.source);
                dispatch_release(self.source);
                drop(Box::from_raw(self.ctx_ptr));
            }
        }
    }

    /// Reads a 64-bit unsigned integer `sysctl` key (e.g. `hw.memsize`).
    pub fn read_sysctl_u64(name: &CStr) -> Result<u64, CoreError> {
        let mut val: u64 = 0;
        let mut size = std::mem::size_of::<u64>();
        let rc = unsafe {
            sysctlbyname(
                name.as_ptr(),
                (&mut val as *mut u64).cast::<c_void>(),
                &mut size,
                std::ptr::null(),
                0,
            )
        };
        if rc != 0 {
            return Err(CoreError::HardwareDetection(format!(
                "sysctlbyname({}) failed: {}",
                name.to_string_lossy(),
                std::io::Error::last_os_error()
            )));
        }
        Ok(val)
    }

    /// Reads a 32-bit unsigned integer `sysctl` key (e.g. `hw.ncpu`).
    pub fn read_sysctl_u32(name: &CStr) -> Result<u32, CoreError> {
        let mut val: u32 = 0;
        let mut size = std::mem::size_of::<u32>();
        let rc = unsafe {
            sysctlbyname(
                name.as_ptr(),
                (&mut val as *mut u32).cast::<c_void>(),
                &mut size,
                std::ptr::null(),
                0,
            )
        };
        if rc != 0 {
            return Err(CoreError::HardwareDetection(format!(
                "sysctlbyname({}) failed: {}",
                name.to_string_lossy(),
                std::io::Error::last_os_error()
            )));
        }
        Ok(val)
    }

    /// Executes `vm_stat` and parses [`VmStatMetrics`].
    pub fn collect_vm_stat() -> Result<VmStatMetrics, CoreError> {
        let out = Command::new("vm_stat")
            .output()
            .map_err(|source| CoreError::Io {
                path: "vm_stat".to_string(),
                source,
            })?;
        let text = String::from_utf8_lossy(&out.stdout);
        VmStatMetrics::parse(&text)
    }

    /// Executes `sysctl vm.swapusage` and parses [`SwapUsage`].
    pub fn collect_swap_usage() -> Result<SwapUsage, CoreError> {
        let out = Command::new("sysctl")
            .arg("vm.swapusage")
            .output()
            .map_err(|source| CoreError::Io {
                path: "sysctl vm.swapusage".to_string(),
                source,
            })?;
        let text = String::from_utf8_lossy(&out.stdout);
        SwapUsage::parse(&text)
    }

    /// Collects a full macOS [`TelemetrySnapshot`] using live `sysctl` + `vm_stat`.
    pub fn collect_macos_telemetry() -> Result<TelemetrySnapshot, CoreError> {
        let total_ram = read_sysctl_u64(c"hw.memsize")?;
        let vm_stat = collect_vm_stat()?;
        let swap = collect_swap_usage().unwrap_or(SwapUsage {
            total_bytes: 0,
            used_bytes: 0,
            free_bytes: 0,
        });
        let pressure_raw = read_sysctl_u32(c"kern.memorystatus_vm_pressure_level")
            .map(|v| v as usize)
            .unwrap_or(DISPATCH_MEMORYPRESSURE_NORMAL);
        let pressure = MacOsPressureLevel::from_dispatch_flag(pressure_raw);
        let mut snap = build_telemetry_snapshot(total_ram, &vm_stat, &swap, pressure);
        snap.tmpfs = crate::hygiene::read_statvfs(std::path::Path::new("/tmp")).ok();
        Ok(snap)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_VM_STAT: &str = "\
Mach Virtual Memory Statistics: (page size of 16384 bytes)
Pages free:                              120000.
Pages active:                            250000.
Pages inactive:                          110000.
Pages speculative:                        10000.
Pages throttled:                              0.
Pages wired down:                        180000.
Pages purgeable:                          20000.
\"Translation faults\":                 123456789.
Pages stored in compressor:              300000.
Pages occupied by compressor:            125000.
Swapins:                                   1200.
Swapouts:                                   400.
";

    #[test]
    fn parses_vm_stat_fixture_and_computes_compressor_ratio() {
        let metrics = VmStatMetrics::parse(SAMPLE_VM_STAT).expect("should parse vm_stat");
        assert_eq!(metrics.page_size_bytes, 16384);
        assert_eq!(metrics.pages_free, 120_000);
        assert_eq!(metrics.pages_occupied_by_compressor, 125_000);
        assert_eq!(metrics.compressor_occupied_bytes(), 125_000 * 16384);

        // 16 GiB RAM
        let ram_16g = 16 * 1024 * 1024 * 1024;
        let ratio = metrics.compressor_ratio_pct(ram_16g);
        assert!(ratio > 11.0 && ratio < 13.0, "unexpected ratio: {ratio}");
    }

    #[test]
    fn parses_sysctl_vm_swapusage_fixture() {
        let sample =
            "vm.swapusage: total = 2048.00M  used = 512.25M  free = 1535.75M  (encrypted)\n";
        let swap = SwapUsage::parse(sample).expect("should parse vm.swapusage");
        assert_eq!(swap.total_bytes, 2048 * 1024 * 1024);
        assert_eq!(swap.used_bytes, (512.25 * 1024.0 * 1024.0) as u64);
    }

    #[test]
    fn maps_dispatch_source_pressure_flags_to_governor_levels() {
        assert_eq!(
            MacOsPressureLevel::from_dispatch_flag(DISPATCH_MEMORYPRESSURE_NORMAL),
            MacOsPressureLevel::Normal
        );
        assert_eq!(
            MacOsPressureLevel::from_dispatch_flag(DISPATCH_MEMORYPRESSURE_WARN),
            MacOsPressureLevel::Warn
        );
        assert_eq!(
            MacOsPressureLevel::from_dispatch_flag(DISPATCH_MEMORYPRESSURE_CRITICAL),
            MacOsPressureLevel::Critical
        );

        assert_eq!(
            MacOsPressureLevel::Normal.to_governor_level(10.0),
            GovernorLevel::L0Healthy
        );
        assert_eq!(
            MacOsPressureLevel::Warn.to_governor_level(25.0),
            GovernorLevel::L1Advisory
        );
        assert_eq!(
            MacOsPressureLevel::Warn.to_governor_level(55.0),
            GovernorLevel::L2Containment
        );
        assert_eq!(
            MacOsPressureLevel::Critical.to_governor_level(10.0),
            GovernorLevel::L3SurgicalEmergency
        );
    }
}

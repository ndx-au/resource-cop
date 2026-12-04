//! Windows pressure & memory telemetry (`GlobalMemoryStatusEx`, pagefile commit delta, ETW hooks).

use std::time::{SystemTime, UNIX_EPOCH};

use rcop_core::{
    MemoryTelemetry, PsiMetric, PsiStall, PsiTelemetry, SwapTelemetry, TelemetrySnapshot,
};
use serde::{Deserialize, Serialize};

/// Parsed Windows memory & pagefile snapshot derived from `GlobalMemoryStatusEx`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowsMemoryStatus {
    pub total_phys_bytes: u64,
    pub avail_phys_bytes: u64,
    pub total_pagefile_bytes: u64,
    pub avail_pagefile_bytes: u64,
    pub memory_load_pct: u32,
}

impl WindowsMemoryStatus {
    /// Current committed pagefile/memory bytes (`total_pagefile - avail_pagefile`).
    pub fn commit_used_bytes(&self) -> u64 {
        self.total_pagefile_bytes
            .saturating_sub(self.avail_pagefile_bytes)
    }

    /// Physical RAM currently in use (`total_phys - avail_phys`).
    pub fn phys_used_bytes(&self) -> u64 {
        self.total_phys_bytes.saturating_sub(self.avail_phys_bytes)
    }
}

/// Converts a [`WindowsMemoryStatus`] and optional previous commit sample into a
/// cross-platform [`TelemetrySnapshot`] with synthetic pressure percentages mapped
/// from physical memory load and pagefile commit growth rate.
pub fn compute_windows_telemetry(
    status: WindowsMemoryStatus,
    prev_commit_bytes: Option<u64>,
    elapsed_secs: f64,
) -> TelemetrySnapshot {
    let commit_used = status.commit_used_bytes();
    let commit_delta = prev_commit_bytes
        .map(|prev| commit_used.saturating_sub(prev))
        .unwrap_or(0);
    let dt = elapsed_secs.max(1.0);
    let delta_per_min_mib = (commit_delta as f64 / (1024.0 * 1024.0)) * (60.0 / dt);

    // Map Windows memory load % + commit growth rate into normalized 0..100 pressure
    // equivalents so the L0-L3 governor thresholds behave consistently on Windows.
    let load = status.memory_load_pct as f64;
    let some_avg10 = if load >= 92.0 || delta_per_min_mib >= 512.0 {
        48.0
    } else if load >= 85.0 || delta_per_min_mib >= 256.0 {
        36.0
    } else if load >= 75.0 || delta_per_min_mib >= 128.0 {
        18.0
    } else {
        (load * 0.1).min(9.0)
    };
    let full_avg10 = if load >= 95.0 {
        50.0
    } else if load >= 88.0 {
        22.0
    } else {
        0.0
    };

    let total = status.total_phys_bytes;
    let used = status.phys_used_bytes();
    let used_percent = if total > 0 {
        (used as f64 / total as f64) * 100.0
    } else {
        0.0
    };
    let timestamp_unix_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);

    TelemetrySnapshot {
        timestamp_unix_ms,
        memory: MemoryTelemetry {
            total_bytes: status.total_phys_bytes,
            free_bytes: status.avail_phys_bytes,
            available_bytes: status.avail_phys_bytes,
            buffers_bytes: 0,
            cached_bytes: 0,
            swap_total_bytes: status.total_pagefile_bytes,
            swap_free_bytes: status.avail_pagefile_bytes,
            used_bytes: used,
            used_percent,
        },
        zram: None,
        swap: SwapTelemetry {
            total_bytes: status.total_pagefile_bytes,
            used_bytes: commit_used,
            delta_mib_per_min: delta_per_min_mib,
        },
        psi: PsiTelemetry {
            memory: Some(PsiStall {
                some: PsiMetric {
                    avg10: some_avg10,
                    avg60: some_avg10 * 0.85,
                    avg300: some_avg10 * 0.7,
                    total_us: 0,
                },
                full: Some(PsiMetric {
                    avg10: full_avg10,
                    avg60: full_avg10 * 0.85,
                    avg300: full_avg10 * 0.7,
                    total_us: 0,
                }),
            }),
            io: None,
            cpu: None,
            cgroup_memory: None,
        },
        tmpfs: None,
    }
}

/// ETW / performance-counter pressure hook state for Windows daemon loops.
#[derive(Debug, Default, Clone)]
pub struct WindowsPressureMonitor {
    last_commit_bytes: Option<u64>,
}

impl WindowsPressureMonitor {
    pub fn new() -> Self {
        Self::default()
    }

    /// Updates internal commit baseline and returns a [`TelemetrySnapshot`].
    pub fn compute_next(
        &mut self,
        status: WindowsMemoryStatus,
        elapsed_secs: f64,
    ) -> TelemetrySnapshot {
        let snap = compute_windows_telemetry(status, self.last_commit_bytes, elapsed_secs);
        self.last_commit_bytes = Some(status.commit_used_bytes());
        snap
    }
}

#[cfg(target_os = "windows")]
pub mod live {
    use std::mem::{size_of, zeroed};

    use rcop_core::{CoreError, HostHardware, ProcessSample};
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::SystemInformation::{
        GetSystemInfo, GlobalMemoryStatusEx, MEMORYSTATUSEX, SYSTEM_INFO,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ,
    };

    use super::*;

    /// Queries live Windows physical RAM and pagefile commit metrics via `GlobalMemoryStatusEx`.
    pub fn query_memory_status() -> Result<WindowsMemoryStatus, CoreError> {
        // SAFETY: `MEMORYSTATUSEX` is zero-initialized with `dwLength` set to its exact byte size.
        let mut status: MEMORYSTATUSEX = unsafe { zeroed() };
        status.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
        if ok == 0 {
            return Err(CoreError::HardwareDetection(format!(
                "GlobalMemoryStatusEx failed: {}",
                std::io::Error::last_os_error()
            )));
        }
        Ok(WindowsMemoryStatus {
            total_phys_bytes: status.ullTotalPhys,
            avail_phys_bytes: status.ullAvailPhys,
            total_pagefile_bytes: status.ullTotalPageFile,
            avail_pagefile_bytes: status.ullAvailPageFile,
            memory_load_pct: status.dwMemoryLoad,
        })
    }

    /// Queries host physical RAM and logical CPU core count via `GlobalMemoryStatusEx` + `GetSystemInfo`.
    pub fn query_host_hardware() -> Result<HostHardware, CoreError> {
        let mem = query_memory_status()?;
        // SAFETY: `SYSTEM_INFO` is POD and initialized by `GetSystemInfo`.
        let mut sys_info: SYSTEM_INFO = unsafe { zeroed() };
        unsafe { GetSystemInfo(&mut sys_info) };
        let cores = (sys_info.dwNumberOfProcessors as usize).max(1);
        Ok(HostHardware {
            ram_bytes: mem.total_phys_bytes,
            cpu_cores: cores,
        })
    }

    /// Collects a live [`TelemetrySnapshot`] on Windows.
    pub fn collect_windows_telemetry(
        monitor: &mut WindowsPressureMonitor,
        elapsed_secs: f64,
    ) -> Result<TelemetrySnapshot, CoreError> {
        let mem = query_memory_status()?;
        Ok(monitor.compute_next(mem, elapsed_secs))
    }

    /// Samples running Windows processes via `CreateToolhelp32Snapshot` + `GetProcessMemoryInfo`.
    pub fn sample_windows_processes() -> Vec<ProcessSample> {
        let mut out = Vec::new();
        // SAFETY: `CreateToolhelp32Snapshot` returns a valid handle or `INVALID_HANDLE_VALUE`.
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snapshot == INVALID_HANDLE_VALUE || snapshot.is_null() {
            return out;
        }
        // SAFETY: `PROCESSENTRY32W` has `dwSize` set to its exact size.
        let mut entry: PROCESSENTRY32W = unsafe { zeroed() };
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;

        let mut has_entry = unsafe { Process32FirstW(snapshot, &mut entry) } != 0;
        while has_entry {
            let pid = entry.th32ProcessID;
            let len = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let comm = String::from_utf16_lossy(&entry.szExeFile[..len]);
            let mut rss_bytes = 0u64;
            if pid > 4 {
                // SAFETY: `OpenProcess` with limited query + VM read returns a handle or null.
                let proc_handle = unsafe {
                    OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, 0, pid)
                };
                if !proc_handle.is_null() {
                    let mut pmc: PROCESS_MEMORY_COUNTERS = unsafe { zeroed() };
                    pmc.cb = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
                    if unsafe { GetProcessMemoryInfo(proc_handle, &mut pmc, pmc.cb) } != 0 {
                        rss_bytes = pmc.WorkingSetSize as u64;
                    }
                    unsafe { CloseHandle(proc_handle) };
                }
            }
            out.push(ProcessSample {
                pid,
                ppid: entry.th32ParentProcessID,
                comm: comm.clone(),
                exe_path: comm.clone(),
                cmdline: vec![comm],
                cgroup_path: String::new(),
                vm_rss_bytes: rss_bytes,
                vm_swap_bytes: 0,
                cpu_ticks: 0,
                state: 'R',
                oom_score_adj: 0,
            });
            has_entry = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
        }
        unsafe { CloseHandle(snapshot) };
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_telemetry_maps_memory_load_and_pagefile_commit_delta() {
        let baseline = WindowsMemoryStatus {
            total_phys_bytes: 32 * 1024 * 1024 * 1024,
            avail_phys_bytes: 16 * 1024 * 1024 * 1024,
            total_pagefile_bytes: 40 * 1024 * 1024 * 1024,
            avail_pagefile_bytes: 24 * 1024 * 1024 * 1024,
            memory_load_pct: 50,
        };
        let mut monitor = WindowsPressureMonitor::new();
        let snap1 = monitor.compute_next(baseline, 5.0);
        assert_eq!(snap1.memory.total_bytes, 32 * 1024 * 1024 * 1024);
        assert!(snap1.psi.memory.as_ref().unwrap().some.avg10 < 10.0);

        let stressed = WindowsMemoryStatus {
            avail_phys_bytes: 2 * 1024 * 1024 * 1024,
            avail_pagefile_bytes: 10 * 1024 * 1024 * 1024,
            memory_load_pct: 94,
            ..baseline
        };
        let snap2 = monitor.compute_next(stressed, 5.0);
        assert!(snap2.psi.memory.as_ref().unwrap().some.avg10 >= 45.0);
        assert!(snap2.swap.delta_mib_per_min > 0.0);
    }
}

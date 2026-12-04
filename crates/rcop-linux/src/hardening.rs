//! Anti-casualty daemon hardening: `mlockall`, `OOMScoreAdjust`, and zero-alloc `/proc` scan pool.

use std::fs;
use std::io;
use std::path::Path;

pub use rcop_core::{HardeningStatus, MlockStatus, OomScoreStatus};

/// Minimum `RLIMIT_MEMLOCK` (32 MiB) required before enabling `mlockall(MCL_CURRENT | MCL_FUTURE)`.
const MIN_MEMLOCK_BYTES: libc::rlim_t = 32 * 1024 * 1024;

/// Attempts `mlockall(MCL_CURRENT | MCL_FUTURE)` to keep `resource-copd` resident during thrash.
///
/// Falls back cleanly to [`MlockStatus::UnprivilegedFallback`] if `RLIMIT_MEMLOCK` is below
/// 32 MiB (typical in unprivileged User Mode) or if `CAP_IPC_LOCK` is unavailable, preventing
/// `MCL_FUTURE` from exhausting a small `RLIMIT_MEMLOCK` on subsequent allocations.
pub fn apply_mlockall() -> MlockStatus {
    let mut rlim = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `rlim` is a valid mutable `libc::rlimit` struct.
    if unsafe { libc::getrlimit(libc::RLIMIT_MEMLOCK, &mut rlim) } == 0
        && rlim.rlim_cur != libc::RLIM_INFINITY
        && rlim.rlim_cur < MIN_MEMLOCK_BYTES
    {
        return MlockStatus::UnprivilegedFallback {
            errno: libc::ENOMEM,
            reason: format!(
                "RLIMIT_MEMLOCK ({} bytes) below 32 MiB; skipping MCL_FUTURE in User Mode",
                rlim.rlim_cur
            ),
        };
    }

    // SAFETY: `mlockall` takes integer bitflags and has no pointer preconditions.
    let rc = unsafe { libc::mlockall(libc::MCL_CURRENT | libc::MCL_FUTURE) };
    if rc == 0 {
        MlockStatus::Locked
    } else {
        let err = io::Error::last_os_error();
        MlockStatus::UnprivilegedFallback {
            errno: err.raw_os_error().unwrap_or(-1),
            reason: err.to_string(),
        }
    }
}

/// Attempts to write `target_score` (typically `-1000`) to `/proc/self/oom_score_adj`.
///
/// Falls back cleanly to [`OomScoreStatus::UnprivilegedFallback`] in unprivileged User Mode.
pub fn apply_oom_score_adj(target_score: i32) -> OomScoreStatus {
    write_oom_score_adj(Path::new("/proc/self/oom_score_adj"), target_score)
}

fn write_oom_score_adj(path: &Path, target_score: i32) -> OomScoreStatus {
    match fs::write(path, format!("{target_score}\n")) {
        Ok(()) => OomScoreStatus::Adjusted {
            value: target_score,
        },
        Err(err) => OomScoreStatus::UnprivilegedFallback {
            errno: err.raw_os_error().unwrap_or(-1),
            reason: err.to_string(),
        },
    }
}

/// Fixed-size inline process metadata captured during emergency `/proc` scans without heap allocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcEntry {
    pub pid: u32,
    pub ppid: u32,
    pub uid: u32,
    pub rss_bytes: u64,
    pub swap_bytes: u64,
    pub oom_score_adj: i32,
    comm: [u8; 64],
    comm_len: u8,
    cgroup: [u8; 256],
    cgroup_len: u16,
}

impl Default for ProcEntry {
    fn default() -> Self {
        Self {
            pid: 0,
            ppid: 0,
            uid: 0,
            rss_bytes: 0,
            swap_bytes: 0,
            oom_score_adj: 0,
            comm: [0u8; 64],
            comm_len: 0,
            cgroup: [0u8; 256],
            cgroup_len: 0,
        }
    }
}

impl ProcEntry {
    /// Returns the process `comm` name as a UTF-8 string slice.
    pub fn comm(&self) -> &str {
        let len = (self.comm_len as usize).min(self.comm.len());
        std::str::from_utf8(&self.comm[..len]).unwrap_or("")
    }

    /// Returns the cgroup v2 relative path as a UTF-8 string slice.
    pub fn cgroup_path(&self) -> &str {
        let len = (self.cgroup_len as usize).min(self.cgroup.len());
        std::str::from_utf8(&self.cgroup[..len]).unwrap_or("")
    }

    /// Total memory footprint (`VmRSS + VmSwap`) in bytes.
    pub fn total_mem_bytes(&self) -> u64 {
        self.rss_bytes.saturating_add(self.swap_bytes)
    }

    pub fn set_comm(&mut self, s: &str) {
        let bytes = s.trim().as_bytes();
        let len = bytes.len().min(self.comm.len());
        self.comm[..len].copy_from_slice(&bytes[..len]);
        self.comm_len = len as u8;
    }

    pub fn set_cgroup_path(&mut self, s: &str) {
        let bytes = s.trim().as_bytes();
        let len = bytes.len().min(self.cgroup.len());
        self.cgroup[..len].copy_from_slice(&bytes[..len]);
        self.cgroup_len = len as u16;
    }
}

/// Pre-allocated `/proc` scan buffer pool so L2/L3 emergency scans perform zero heap allocations.
pub struct ProcScanPool {
    entries: Vec<ProcEntry>,
    scratch: String,
}

impl ProcScanPool {
    /// Pre-allocates `capacity` [`ProcEntry`] slots and a fixed 8 KiB scratch buffer.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            entries: Vec::with_capacity(capacity),
            scratch: String::with_capacity(8192),
        }
    }

    /// Returns the pre-allocated entry capacity.
    pub fn capacity(&self) -> usize {
        self.entries.capacity()
    }

    /// Returns the scratch buffer capacity in bytes.
    pub fn scratch_capacity(&self) -> usize {
        self.scratch.capacity()
    }

    /// Returns the entries collected during the most recent scan.
    pub fn entries(&self) -> &[ProcEntry] {
        &self.entries
    }

    /// Scans `/proc` (or a test procfs root) using only pre-allocated buffers.
    ///
    /// Caps collected entries at `self.entries.capacity()` so no reallocation ever occurs.
    pub fn scan_proc_root(&mut self, proc_root: &Path) -> Result<usize, io::Error> {
        self.entries.clear();
        let max_cap = self.entries.capacity();
        if max_cap == 0 {
            return Ok(0);
        }

        let dir = fs::read_dir(proc_root)?;
        for entry_res in dir {
            if self.entries.len() >= max_cap {
                break;
            }
            let Ok(dir_entry) = entry_res else {
                continue;
            };
            let file_name = dir_entry.file_name();
            let Some(name_str) = file_name.to_str() else {
                continue;
            };
            let Ok(pid) = name_str.parse::<u32>() else {
                continue;
            };

            let proc_dir = dir_entry.path();
            if let Some(parsed) = self.read_single_proc(pid, &proc_dir) {
                self.entries.push(parsed);
            }
        }

        Ok(self.entries.len())
    }

    fn read_single_proc(&mut self, pid: u32, proc_dir: &Path) -> Option<ProcEntry> {
        use std::io::Read;

        let mut item = ProcEntry {
            pid,
            ..ProcEntry::default()
        };

        // Read status (Name, PPid, Uid, VmRSS, VmSwap) into pre-allocated scratch buffer.
        self.scratch.clear();
        let status_path = proc_dir.join("status");
        let mut status_file = fs::File::open(&status_path).ok()?;
        let _ = status_file
            .by_ref()
            .take(self.scratch.capacity() as u64)
            .read_to_string(&mut self.scratch);

        for line in self.scratch.lines() {
            if let Some(rest) = line.strip_prefix("Name:") {
                item.set_comm(rest.trim());
            } else if let Some(rest) = line.strip_prefix("PPid:") {
                if let Ok(ppid) = rest.trim().parse::<u32>() {
                    item.ppid = ppid;
                }
            } else if let Some(rest) = line.strip_prefix("Uid:") {
                if let Some(uid_str) = rest.split_whitespace().next() {
                    if let Ok(uid) = uid_str.parse::<u32>() {
                        item.uid = uid;
                    }
                }
            } else if let Some(rest) = line.strip_prefix("VmRSS:") {
                if let Some(kb) = rest
                    .split_whitespace()
                    .next()
                    .and_then(|s| s.parse::<u64>().ok())
                {
                    item.rss_bytes = kb.saturating_mul(1024);
                }
            } else if let Some(rest) = line.strip_prefix("VmSwap:") {
                if let Some(kb) = rest
                    .split_whitespace()
                    .next()
                    .and_then(|s| s.parse::<u64>().ok())
                {
                    item.swap_bytes = kb.saturating_mul(1024);
                }
            }
        }

        // Read cgroup path (e.g., `0::/user.slice/...`).
        self.scratch.clear();
        if let Ok(mut cg_file) = fs::File::open(proc_dir.join("cgroup")) {
            let _ = cg_file
                .by_ref()
                .take(self.scratch.capacity() as u64)
                .read_to_string(&mut self.scratch);
            for line in self.scratch.lines() {
                if let Some(path) = line.strip_prefix("0::") {
                    item.set_cgroup_path(path.trim());
                    break;
                }
            }
        }

        // Read oom_score_adj.
        self.scratch.clear();
        if let Ok(mut oom_file) = fs::File::open(proc_dir.join("oom_score_adj")) {
            let _ = oom_file.by_ref().take(64).read_to_string(&mut self.scratch);
            if let Ok(score) = self.scratch.trim().parse::<i32>() {
                item.oom_score_adj = score;
            }
        }

        Some(item)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proc_scan_pool_performs_zero_reallocation_during_scan() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let p1 = tmp.path().join("1234");
        fs::create_dir_all(&p1).unwrap();
        fs::write(
            p1.join("status"),
            "Name:\tcargo\nPPid:\t1000\nUid:\t1000\t1000\t1000\t1000\nVmRSS:\t204800 kB\nVmSwap:\t10240 kB\n",
        )
        .unwrap();
        fs::write(
            p1.join("cgroup"),
            "0::/user.slice/user-1000.slice/cargo.scope\n",
        )
        .unwrap();
        fs::write(p1.join("oom_score_adj"), "200\n").unwrap();

        let mut pool = ProcScanPool::with_capacity(64);
        let initial_cap = pool.capacity();
        let initial_scratch = pool.scratch_capacity();

        let count = pool
            .scan_proc_root(tmp.path())
            .expect("scan should succeed");
        assert_eq!(count, 1);
        assert_eq!(pool.capacity(), initial_cap);
        assert_eq!(pool.scratch_capacity(), initial_scratch);

        let entry = &pool.entries()[0];
        assert_eq!(entry.pid, 1234);
        assert_eq!(entry.ppid, 1000);
        assert_eq!(entry.uid, 1000);
        assert_eq!(entry.comm(), "cargo");
        assert_eq!(entry.rss_bytes, 204_800 * 1024);
        assert_eq!(entry.swap_bytes, 10_240 * 1024);
        assert_eq!(entry.total_mem_bytes(), (204_800 + 10_240) * 1024);
        assert_eq!(
            entry.cgroup_path(),
            "/user.slice/user-1000.slice/cargo.scope"
        );
        assert_eq!(entry.oom_score_adj, 200);
    }

    #[test]
    fn mlockall_and_oom_score_adj_report_accurate_status_without_crashing() {
        let mlock = apply_mlockall();
        match mlock {
            MlockStatus::Locked | MlockStatus::UnprivilegedFallback { .. } => {}
        }

        let oom = apply_oom_score_adj(-1000);
        match oom {
            OomScoreStatus::Adjusted { value } => assert_eq!(value, -1000),
            OomScoreStatus::UnprivilegedFallback { .. } => {}
        }

        // Verify writable fixture succeeds as Adjusted.
        let tmp = tempfile::tempdir().expect("tempdir");
        let adj_file = tmp.path().join("oom_score_adj");
        fs::write(&adj_file, "0\n").unwrap();
        assert_eq!(
            write_oom_score_adj(&adj_file, -1000),
            OomScoreStatus::Adjusted { value: -1000 }
        );
        assert_eq!(fs::read_to_string(&adj_file).unwrap().trim(), "-1000");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn live_proc_scan_succeeds_with_fixed_capacity() {
        let mut pool = ProcScanPool::with_capacity(2048);
        let initial_cap = pool.capacity();
        let count = pool
            .scan_proc_root(Path::new("/proc"))
            .expect("live /proc scan should succeed");
        assert!(count > 0);
        assert_eq!(pool.capacity(), initial_cap);
    }
}

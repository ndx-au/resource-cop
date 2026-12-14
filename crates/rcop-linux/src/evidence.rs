//! Low-rate Linux incident frames. Filesystem enumeration belongs to the worker.
use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use rcop_core::TelemetrySnapshot;
use serde::{Deserialize, Serialize};

const MAX_GROUPS: usize = 256;
const TOP: usize = 8;
pub const STALE_MS: u64 = 30_000;

pub fn monotonic_ms() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: ts points to writable storage for one timespec.
    unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut ts) };
    (ts.tv_sec as u64) * 1000 + ts.tv_nsec as u64 / 1_000_000
}

fn read(path: &Path) -> Option<String> {
    let mut s = String::new();
    fs::File::open(path)
        .ok()?
        .take(16385)
        .read_to_string(&mut s)
        .ok()?;
    (s.len() <= 16384).then_some(s)
}

pub fn boot_id(proc_root: &Path) -> Option<String> {
    let raw = read(&proc_root.join("sys/kernel/random/boot_id"))?;
    let id = raw.trim();
    (!id.is_empty() && id.len() <= 64 && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-'))
        .then(|| id.into())
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Workload {
    pub id: String,
    pub memory_bytes: Option<u64>,
    pub memory_delta_bytes: Option<i64>,
    pub read_bytes: Option<u64>,
    pub write_bytes: Option<u64>,
    pub io_some_avg10: Option<f64>,
}

#[derive(Default, Clone, Copy)]
struct Counters {
    memory: Option<u64>,
    io: Option<(u64, u64)>,
}

fn io_totals(raw: &str) -> Option<(u64, u64)> {
    let (mut r, mut w) = (0_u64, 0_u64);
    for line in raw.lines().filter(|l| !l.trim().is_empty()) {
        let field = |name| {
            line.split_whitespace()
                .find_map(|s| s.strip_prefix(name))?
                .parse::<u64>()
                .ok()
        };
        r = r.checked_add(field("rbytes=")?)?;
        w = w.checked_add(field("wbytes=")?)?;
    }
    Some((r, w))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Frame {
    pub timestamp_unix_ms: u64,
    pub boot_id: Option<String>,
    pub monotonic_ms: u64,
    pub sample_age_ms: u64,
    pub stale: bool,
    pub memory_some_avg10: Option<f64>,
    pub memory_full_avg10: Option<f64>,
    pub io_some_avg10: Option<f64>,
    pub io_full_avg10: Option<f64>,
    pub available_bytes: Option<u64>,
    pub zram_physical_bytes: Option<u64>,
    pub swap_in_pages_per_sec: Option<f64>,
    pub swap_out_pages_per_sec: Option<f64>,
    pub interval_ms: Option<u64>,
    pub workloads: Option<Vec<Workload>>,
    pub truncated: bool,
}

/// Fixed-size subset sent through the watchdog's bounded queue.
pub struct Observation {
    timestamp_unix_ms: u64,
    memory_some_avg10: Option<f64>,
    memory_full_avg10: Option<f64>,
    io_some_avg10: Option<f64>,
    io_full_avg10: Option<f64>,
    zram_physical_bytes: Option<u64>,
    available_bytes: u64,
}

impl From<&TelemetrySnapshot> for Observation {
    fn from(snap: &TelemetrySnapshot) -> Self {
        Self {
            timestamp_unix_ms: snap.timestamp_unix_ms,
            memory_some_avg10: snap.psi.memory.map(|p| p.some.avg10),
            memory_full_avg10: snap.psi.memory.and_then(|p| p.full).map(|p| p.avg10),
            io_some_avg10: snap.psi.io.map(|p| p.some.avg10),
            io_full_avg10: snap.psi.io.and_then(|p| p.full).map(|p| p.avg10),
            zram_physical_bytes: snap.zram.map(|z| z.mem_used_total_bytes),
            available_bytes: snap.memory.available_bytes,
        }
    }
}

pub struct Collector {
    proc_root: PathBuf,
    root: PathBuf,
    boot: Option<String>,
    previous: HashMap<u64, Counters>,
    last_ms: Option<u64>,
    swap: Option<(u64, u64)>,
}

impl Collector {
    pub fn new(proc_root: &Path) -> Self {
        Self {
            proc_root: proc_root.to_owned(),
            root: proc_root.join("../sys/fs/cgroup"),
            boot: boot_id(proc_root),
            previous: HashMap::new(),
            last_ms: None,
            swap: None,
        }
    }

    pub fn sample(&mut self, snap: impl Into<Observation>, sampled_ms: u64, now: u64) -> Frame {
        let snap = snap.into();
        let age = now.saturating_sub(sampled_ms);
        let interval = self
            .last_ms
            .replace(now)
            .and_then(|t| now.checked_sub(t))
            .filter(|dt| *dt > 0);
        let stale = age > STALE_MS || interval.is_some_and(|dt| dt > STALE_MS);
        if stale {
            self.previous.clear();
            self.swap = None;
        }
        let swap = read(&self.proc_root.join("vmstat")).and_then(|s| {
            let pages = |key| {
                s.lines()
                    .find_map(|line| line.strip_prefix(key))?
                    .trim()
                    .parse::<u64>()
                    .ok()
            };
            Some((pages("pswpin ")?, pages("pswpout ")?))
        });
        let rate = |a: u64, b: u64| Some(a.checked_sub(b)? as f64 * 1000.0 / interval? as f64);
        let rates = match (swap, self.swap) {
            (Some((a, b)), Some((x, y))) => (rate(a, x), rate(b, y)),
            _ => (None, None),
        };
        self.swap = swap;
        let mut truncated = false;
        let workloads = self.groups(&mut truncated);
        Frame {
            timestamp_unix_ms: snap.timestamp_unix_ms,
            boot_id: self.boot.clone(),
            monotonic_ms: sampled_ms,
            sample_age_ms: age,
            stale,
            memory_some_avg10: snap.memory_some_avg10,
            memory_full_avg10: snap.memory_full_avg10,
            io_some_avg10: snap.io_some_avg10,
            io_full_avg10: snap.io_full_avg10,
            available_bytes: read(&self.proc_root.join("meminfo")).and_then(|s| {
                s.lines()
                    .find_map(|l| l.strip_prefix("MemAvailable:"))?
                    .split_whitespace()
                    .next()?
                    .parse::<u64>()
                    .ok()?;
                Some(snap.available_bytes)
            }),
            zram_physical_bytes: snap.zram_physical_bytes,
            swap_in_pages_per_sec: rates.0,
            swap_out_pages_per_sec: rates.1,
            interval_ms: interval,
            workloads,
            truncated,
        }
    }

    // A populated scope owns its subtree. Descend through systemd slices and
    // user managers but never add a compiler twice via its ancestor counters.
    fn groups(&mut self, truncated: &mut bool) -> Option<Vec<Workload>> {
        let prev = std::mem::take(&mut self.previous);
        let mut result = Vec::new();
        let mut pending = vec![self.root.clone()];
        let mut remaining = MAX_GROUPS;
        while let Some(parent) = pending.pop() {
            let children = match fs::read_dir(&parent) {
                Ok(it) => it,
                Err(_) if parent == self.root => return None,
                Err(_) => {
                    *truncated = true;
                    continue;
                }
            };
            for ent in children.flatten() {
                if !ent.file_type().is_ok_and(|t| t.is_dir()) {
                    continue;
                }
                if remaining == 0 {
                    *truncated = true;
                    break;
                }
                remaining -= 1;
                let dir = ent.path();
                let name = ent.file_name();
                let name = name.to_string_lossy();
                if name.ends_with(".slice")
                    || name.starts_with("user@")
                    || (!name.ends_with(".scope")
                        && !name.ends_with(".service")
                        && read(&dir.join("cgroup.procs")).is_some_and(|p| p.trim().is_empty()))
                {
                    pending.push(dir);
                    continue;
                }
                let Ok(metadata) = ent.metadata() else {
                    continue;
                };
                let current = Counters {
                    memory: read(&dir.join("memory.current")).and_then(|s| s.trim().parse().ok()),
                    io: read(&dir.join("io.stat")).and_then(|s| io_totals(&s)),
                };
                let inode = metadata.ino();
                self.previous.insert(inode, current);
                let prior = prev.get(&inode).copied().unwrap_or_default();
                let delta = current.io.zip(prior.io);
                let path = dir.strip_prefix(&self.root).ok()?.to_string_lossy();
                let id = if path.len() > 96 || path.chars().any(char::is_control) {
                    format!("group-{inode}")
                } else {
                    path.into_owned()
                };
                result.push(Workload {
                    id,
                    memory_bytes: current.memory,
                    memory_delta_bytes: current
                        .memory
                        .zip(prior.memory)
                        .and_then(|(n, o)| (n as i128 - o as i128).try_into().ok()),
                    read_bytes: delta.and_then(|(n, o)| n.0.checked_sub(o.0)),
                    write_bytes: delta.and_then(|(n, o)| n.1.checked_sub(o.1)),
                    io_some_avg10: read(&dir.join("io.pressure"))
                        .and_then(|s| crate::telemetry::parse_psi_file(&s).ok())
                        .map(|p| p.some.avg10),
                });
            }
        }
        result.sort_by_key(|g| {
            std::cmp::Reverse((
                g.read_bytes
                    .unwrap_or(0)
                    .saturating_add(g.write_bytes.unwrap_or(0)),
                g.memory_bytes,
            ))
        });
        *truncated |= result.len() > TOP;
        result.truncate(TOP);
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::telemetry::collect_telemetry_from_proc_root;

    #[test]
    fn replay_competing_agents() {
        let dir = tempfile::tempdir().unwrap();
        let proc = dir.path().join("proc");
        let sys = dir.path().join("sys");
        for path in ["pressure", "sys/kernel/random"] {
            fs::create_dir_all(proc.join(path)).unwrap();
        }
        fs::write(
            proc.join("meminfo"),
            "MemTotal: 8192 kB\nMemAvailable: 1024 kB\n",
        )
        .unwrap();
        fs::write(proc.join("sys/kernel/random/boot_id"), "boot-a").unwrap();
        fs::write(proc.join("pressure/io"), "some avg10=40\nfull avg10=18").unwrap();
        fs::write(proc.join("pressure/memory"), "some avg10=25\nfull avg10=0").unwrap();
        fs::create_dir_all(sys.join("block/zram0")).unwrap();
        fs::write(sys.join("block/zram0/mm_stat"), "5000 3000 4000").unwrap();
        let update = |path: &str, mem, r, w| {
            let cg = sys.join("fs/cgroup").join(path);
            fs::create_dir_all(&cg).unwrap();
            fs::write(cg.join("memory.current"), format!("{mem}")).unwrap();
            fs::write(cg.join("io.stat"), format!("8:0 rbytes={r} wbytes={w}")).unwrap();
        };
        update("agent.scope", 20, 100, 60);
        update("agent.scope/helpers/compiler", 10, 80, 40);
        update("other.scope", 15, 80, 30);
        fs::write(proc.join("vmstat"), "pswpin 100\npswpout 150").unwrap();
        let mut collector = Collector::new(&proc);
        let snap = collect_telemetry_from_proc_root(&proc, None, None).unwrap();
        let first = collector.sample(&snap, 0, 0);
        assert!(first
            .workloads
            .unwrap()
            .iter()
            .all(|g| g.read_bytes.is_none()));
        update("agent.scope", 40, 250, 125);
        update("agent.scope/helpers/compiler", 30, 230, 105);
        update("other.scope", 10, 0, 30);
        fs::write(proc.join("vmstat"), "pswpin 106\npswpout 150").unwrap();
        let f = collector.sample(&snap, 1999, 2000);
        assert_eq!(f.boot_id.as_deref(), Some("boot-a"));
        assert_eq!((f.monotonic_ms, f.sample_age_ms, f.stale), (1999, 1, false));
        assert_eq!((f.io_some_avg10, f.io_full_avg10), (Some(40.), Some(18.)));
        assert_eq!(
            (f.memory_some_avg10, f.memory_full_avg10),
            (Some(25.), Some(0.))
        );
        assert_eq!(
            (f.swap_in_pages_per_sec, f.swap_out_pages_per_sec),
            (Some(3.), Some(0.))
        );
        assert_eq!(
            (f.available_bytes, f.zram_physical_bytes),
            (Some(1048576), Some(4000))
        );
        let mut groups = f.workloads.unwrap();
        let valid = |g: &[Workload]| {
            g.len() == 2
                && g[0].id == "agent.scope"
                && g[0].memory_delta_bytes == Some(20)
                && g[0].read_bytes == Some(150)
                && g[0].write_bytes == Some(65)
                && g[1].read_bytes.is_none()
                && g[1].write_bytes == Some(0)
                && g[1].memory_delta_bytes == Some(-5)
                && g[1].io_some_avg10.is_none()
        };
        assert!(valid(&groups));
        groups[1].read_bytes = Some(0);
        assert!(!valid(&groups));
        groups[1].read_bytes = None;
        groups.push(groups[0].clone());
        assert!(!valid(&groups));
        let old = collector.sample(&snap, 2000, 40000);
        assert!(old.stale);
        assert!(old.swap_in_pages_per_sec.is_none());
        assert!(old
            .workloads
            .unwrap()
            .iter()
            .all(|g| g.write_bytes.is_none()));
    }
}

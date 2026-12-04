//! Storage, `tmpfs`, dev-artifact, Docker, and journald scanner (PRD Section 7, Pillar 5).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use rcop_core::{
    contains_forbidden_component, AllowlistRoot, CacheCategory, OpenFdHolder,
    DEV_ARTIFACT_DIR_NAMES,
};
use serde::{Deserialize, Serialize};

use crate::hygiene::{entry_size_bytes, find_open_fd_holders};
use crate::telemetry::read_tmpfs_statvfs;

/// Default RAM-backed mount utilization threshold (1 GiB).
pub const DEFAULT_RAM_MOUNT_WARN_BYTES: u64 = 1024 * 1024 * 1024;

/// Default RAM-backed mount utilization percentage threshold (40%).
pub const DEFAULT_RAM_MOUNT_WARN_PCT: f64 = 40.0;

/// Options controlling `rcop disk scan`.
#[derive(Debug, Clone)]
pub struct DiskScanOptions {
    pub proc_root: PathBuf,
    pub cache_roots: Vec<(PathBuf, CacheCategory)>,
    pub dev_roots: Vec<PathBuf>,
    pub include_system_probes: bool,
    pub min_age_secs: u64,
}

/// Default per-home regenerable cache roots shared by scanner and allowlist.
pub fn default_home_cache_roots(home_dir: &Path) -> Vec<(PathBuf, CacheCategory)> {
    vec![
        (home_dir.join(".npm/_cacache"), CacheCategory::NpmCache),
        (
            home_dir.join(".local/share/pnpm/store"),
            CacheCategory::PnpmStore,
        ),
        (home_dir.join(".pnpm-store"), CacheCategory::PnpmStore),
        (home_dir.join(".cache/pip"), CacheCategory::PipCache),
        (home_dir.join(".cache/uv"), CacheCategory::UvCache),
        (home_dir.join(".cache/ccache"), CacheCategory::Ccache),
        (home_dir.join(".ccache"), CacheCategory::Ccache),
        (home_dir.join(".cache/bazel"), CacheCategory::BazelCache),
        (
            home_dir.join(".cargo/registry/cache"),
            CacheCategory::CargoRegistryCache,
        ),
        (home_dir.join("go/pkg/mod"), CacheCategory::GoModCache),
        (home_dir.join(".gradle/caches"), CacheCategory::GradleCache),
        (home_dir.join(".cache"), CacheCategory::UserCache),
    ]
}

impl Default for DiskScanOptions {
    fn default() -> Self {
        let mut cache_roots = vec![
            (PathBuf::from("/tmp"), CacheCategory::Tmp),
            (PathBuf::from("/var/tmp"), CacheCategory::VarTmp),
            (PathBuf::from("/dev/shm"), CacheCategory::DevShm),
        ];
        let mut dev_roots = Vec::new();
        if let Ok(home) = std::env::var("HOME") {
            let home_dir = PathBuf::from(home);
            cache_roots.extend(default_home_cache_roots(&home_dir));
            for rel in ["code", "projects"] {
                let p = home_dir.join(rel);
                if p.is_dir() {
                    dev_roots.push(p);
                }
            }
        }
        Self {
            proc_root: PathBuf::from("/proc"),
            cache_roots,
            dev_roots,
            include_system_probes: true,
            min_age_secs: 0,
        }
    }
}

/// Summary of a RAM-backed mount (`/tmp`, `/dev/shm`, `/run`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MountWatchdogSummary {
    pub mount: String,
    pub total_bytes: u64,
    pub used_bytes: u64,
    pub used_percent: f64,
    pub threshold_exceeded: bool,
}

/// Single candidate item discovered by `rcop disk scan`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskScanItem {
    pub path: String,
    pub category: CacheCategory,
    pub bytes: u64,
    pub age_seconds: u64,
    pub lock_status: String,
    pub open_fd_holders: Vec<OpenFdHolder>,
    pub eligible_for_clean: bool,
}

/// Schema v1 JSON report for `rcop disk scan`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiskScanReport {
    pub schema_version: u32,
    pub ram_mounts: Vec<MountWatchdogSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub docker_reclaimable_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub journald_usage_bytes: Option<u64>,
    pub total_reclaimable_bytes: u64,
    pub safe_reclaimable_bytes: u64,
    pub items: Vec<DiskScanItem>,
}

/// Runs a low-impact storage scan across allowlisted caches, RAM mounts, dev roots, Docker, and journald.
pub fn scan_disk(opts: &DiskScanOptions) -> DiskScanReport {
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let mut ram_mounts = Vec::new();
    if opts.include_system_probes {
        for mount in ["/tmp", "/dev/shm", "/run"] {
            if let Ok(t) = read_tmpfs_statvfs(Path::new(mount)) {
                let threshold_exceeded = t.used_bytes >= DEFAULT_RAM_MOUNT_WARN_BYTES
                    || t.used_percent >= DEFAULT_RAM_MOUNT_WARN_PCT;
                ram_mounts.push(MountWatchdogSummary {
                    mount: mount.to_string(),
                    total_bytes: t.total_bytes,
                    used_bytes: t.used_bytes,
                    used_percent: t.used_percent,
                    threshold_exceeded,
                });
            }
        }
    }

    let mut items = Vec::new();

    for (root, category) in &opts.cache_roots {
        if !root.is_dir() {
            continue;
        }
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if contains_forbidden_component(&path) {
                continue;
            }
            // Skip systemd private sockets/dirs in /tmp.
            if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
                if name.starts_with("systemd-private-") || name.starts_with(".X11-unix") {
                    continue;
                }
            }
            if let Some(item) = inspect_candidate(&path, *category, now_secs, &opts.proc_root) {
                if item.age_seconds >= opts.min_age_secs {
                    items.push(item);
                }
            }
        }
    }

    for dev_root in &opts.dev_roots {
        if dev_root.is_dir() {
            scan_dev_root(
                dev_root,
                0,
                4,
                now_secs,
                opts.min_age_secs,
                &opts.proc_root,
                &mut items,
            );
        }
    }

    items.sort_by_key(|i| std::cmp::Reverse(i.bytes));

    let total_reclaimable_bytes: u64 = items.iter().map(|i| i.bytes).sum();
    let safe_reclaimable_bytes: u64 = items
        .iter()
        .filter(|i| i.eligible_for_clean)
        .map(|i| i.bytes)
        .sum();

    let (docker_reclaimable_bytes, journald_usage_bytes) = if opts.include_system_probes {
        (
            probe_docker_reclaimable_bytes(),
            probe_journald_usage_bytes(),
        )
    } else {
        (None, None)
    };

    DiskScanReport {
        schema_version: 1,
        ram_mounts,
        docker_reclaimable_bytes,
        journald_usage_bytes,
        total_reclaimable_bytes,
        safe_reclaimable_bytes,
        items,
    }
}

fn scan_dev_root(
    dir: &Path,
    depth: usize,
    max_depth: usize,
    now_secs: u64,
    min_age_secs: u64,
    proc_root: &Path,
    out: &mut Vec<DiskScanItem>,
) {
    if depth > max_depth || contains_forbidden_component(dir) {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if name == ".git" {
            continue;
        }
        if DEV_ARTIFACT_DIR_NAMES.contains(&name) {
            if let Some(cat) = CacheCategory::from_dev_dir_name(name) {
                if let Some(item) = inspect_candidate(&path, cat, now_secs, proc_root) {
                    if item.age_seconds >= min_age_secs {
                        out.push(item);
                    }
                }
            }
            // Do not descend into matched artifact directory.
            continue;
        }
        scan_dev_root(
            &path,
            depth + 1,
            max_depth,
            now_secs,
            min_age_secs,
            proc_root,
            out,
        );
    }
}

fn inspect_candidate(
    path: &Path,
    category: CacheCategory,
    now_secs: u64,
    proc_root: &Path,
) -> Option<DiskScanItem> {
    let meta = fs::symlink_metadata(path).ok()?;
    let bytes = entry_size_bytes(path);
    let mtime_secs = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(now_secs);
    let age_seconds = now_secs.saturating_sub(mtime_secs);
    let holders = find_open_fd_holders(proc_root, path);
    let eligible_for_clean = holders.is_empty() && !meta.file_type().is_symlink();
    let lock_status = if holders.is_empty() {
        "Safe".to_string()
    } else {
        format!("In Use by PID {} ({})", holders[0].pid, holders[0].comm)
    };

    Some(DiskScanItem {
        path: path.display().to_string(),
        category,
        bytes,
        age_seconds,
        lock_status,
        open_fd_holders: holders,
        eligible_for_clean,
    })
}

/// Builds the combined [`AllowlistRoot`] list from [`DiskScanOptions`].
pub fn allowlist_roots_from_options(opts: &DiskScanOptions) -> Vec<AllowlistRoot> {
    let mut roots: Vec<AllowlistRoot> =
        opts.dev_roots.iter().map(AllowlistRoot::dev_root).collect();
    for (p, cat) in &opts.cache_roots {
        roots.push(AllowlistRoot::cache_root(p, *cat));
    }
    roots
}

fn probe_docker_reclaimable_bytes() -> Option<u64> {
    let out = Command::new("docker")
        .args(["system", "df", "--format", "{{.Reclaimable}}"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut total = 0u64;
    for line in text.lines() {
        if let Some(size_token) = line.split_whitespace().next() {
            total = total.saturating_add(parse_human_size_approx(size_token));
        }
    }
    Some(total)
}

fn probe_journald_usage_bytes() -> Option<u64> {
    let out = Command::new("journalctl")
        .arg("--disk-usage")
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    // Example: "Archived and active journals take up 128.0M in the file system."
    for token in text.split_whitespace() {
        if token.ends_with('B')
            || token.ends_with('K')
            || token.ends_with('M')
            || token.ends_with('G')
        {
            let parsed = parse_human_size_approx(token);
            if parsed > 0 {
                return Some(parsed);
            }
        }
    }
    Some(0)
}

fn parse_human_size_approx(s: &str) -> u64 {
    let trimmed = s.trim();
    let idx = trimmed
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(trimmed.len());
    let num: f64 = trimmed[..idx].parse().unwrap_or(0.0);
    let unit = trimmed[idx..].to_ascii_uppercase();
    let mult = match unit.as_str() {
        "B" | "" => 1.0,
        "K" | "KB" | "KIB" => 1024.0,
        "M" | "MB" | "MIB" => 1024.0 * 1024.0,
        "G" | "GB" | "GIB" => 1024.0 * 1024.0 * 1024.0,
        _ => 1.0,
    };
    (num * mult) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_disk_detects_dev_artifacts_and_open_fd_locks() {
        let sandbox = tempfile::tempdir().unwrap();
        let cache = sandbox.path().join("cache");
        let dev = sandbox.path().join("dev");
        let target = dev.join("my_app").join("target");
        let git = dev.join("my_app").join(".git");
        fs::create_dir_all(&cache).unwrap();
        fs::create_dir_all(&target).unwrap();
        fs::create_dir_all(&git).unwrap();

        fs::write(cache.join("old.bin"), vec![1u8; 4096]).unwrap();
        fs::write(target.join("app.rlib"), vec![2u8; 8192]).unwrap();
        fs::write(git.join("HEAD"), b"ref: refs/heads/main\n").unwrap();

        let opts = DiskScanOptions {
            proc_root: PathBuf::from("/proc"),
            cache_roots: vec![(cache, CacheCategory::UserCache)],
            dev_roots: vec![dev],
            include_system_probes: false,
            min_age_secs: 0,
        };
        let report = scan_disk(&opts);
        assert_eq!(report.schema_version, 1);
        assert_eq!(report.items.len(), 2);
        assert_eq!(report.total_reclaimable_bytes, 4096 + 8192);
        assert!(report
            .items
            .iter()
            .all(|i| !i.path.contains(".git") && i.lock_status == "Safe"));
    }

    #[test]
    fn expanded_toolchain_caches_and_dev_artifacts_are_discovered() {
        let sandbox = tempfile::tempdir().unwrap();
        let home = sandbox.path().join("home");
        let dev = home.join("code");
        for dir in [
            home.join(".npm/_cacache/content"),
            home.join(".local/share/pnpm/store/v3"),
            home.join(".cache/pip/wheels"),
            home.join(".cache/uv/archive"),
            home.join("go/pkg/mod/cache"),
            home.join(".gradle/caches/modules"),
            dev.join("web/node_modules/pkg"),
            dev.join("web/.next/cache"),
            dev.join("web/dist"),
            dev.join("web/.turbo"),
            dev.join("py/.venv/lib"),
        ] {
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("blob.bin"), vec![7u8; 1024]).unwrap();
        }

        let opts = DiskScanOptions {
            proc_root: PathBuf::from("/proc"),
            cache_roots: default_home_cache_roots(&home),
            dev_roots: vec![dev],
            include_system_probes: false,
            min_age_secs: 0,
        };
        let report = scan_disk(&opts);
        let cats: std::collections::BTreeSet<CacheCategory> =
            report.items.iter().map(|i| i.category).collect();
        for expected in [
            CacheCategory::NpmCache,
            CacheCategory::PnpmStore,
            CacheCategory::PipCache,
            CacheCategory::UvCache,
            CacheCategory::GoModCache,
            CacheCategory::GradleCache,
            CacheCategory::NodeModules,
            CacheCategory::NextCache,
            CacheCategory::Dist,
            CacheCategory::TurboCache,
            CacheCategory::PythonVenv,
        ] {
            assert!(cats.contains(&expected), "missing category {expected:?}");
        }
    }
}

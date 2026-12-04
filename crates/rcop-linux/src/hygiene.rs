//! Linux `/proc/*/fd` open-FD safety gate and allowlisted deletion executor (PRD Pillar 5).

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use rcop_core::{
    validate_allowlisted_candidate, AllowlistRoot, DeletionOutcome, OpenFdHolder, SafetyGateError,
};

/// Computes total byte size of a file or directory (without following symlinks).
pub fn entry_size_bytes(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return 0;
    };
    if meta.is_file() {
        return meta.len();
    }
    if meta.is_dir() {
        let mut total = 0u64;
        if let Ok(entries) = fs::read_dir(path) {
            for entry in entries.flatten() {
                total = total.saturating_add(entry_size_bytes(&entry.path()));
            }
        }
        return total;
    }
    0
}

/// Scans `proc_root/*/fd` (typically `/proc`) for any running process holding an open file
/// descriptor on `target` (or inside `target` if `target` is a directory).
pub fn find_open_fd_holders(proc_root: &Path, target: &Path) -> Vec<OpenFdHolder> {
    let target_canon = fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
    let target_meta = fs::symlink_metadata(&target_canon).ok();
    let target_dev_ino = target_meta
        .as_ref()
        .filter(|m| !m.is_dir())
        .map(|m| (m.dev(), m.ino()));
    let target_is_dir = target_meta.as_ref().is_some_and(|m| m.is_dir());

    let mut holders = Vec::new();
    let Ok(proc_entries) = fs::read_dir(proc_root) else {
        return holders;
    };

    for entry in proc_entries.flatten() {
        let fname = entry.file_name();
        let Some(pid_str) = fname.to_str() else {
            continue;
        };
        let Ok(pid) = pid_str.parse::<u32>() else {
            continue;
        };
        if pid == 0 {
            continue;
        }

        let fd_dir = entry.path().join("fd");
        let Ok(fd_entries) = fs::read_dir(&fd_dir) else {
            continue;
        };

        let mut comm_cache: Option<String> = None;
        for fd_entry in fd_entries.flatten() {
            let fd_path = fd_entry.path();
            let Ok(link_target) = fs::read_link(&fd_path) else {
                continue;
            };
            let link_str = link_target.to_string_lossy();
            let clean_str = link_str.strip_suffix(" (deleted)").unwrap_or(&link_str);
            let clean_path = Path::new(clean_str);

            let path_matches = if target_is_dir {
                clean_path == target_canon || clean_path.starts_with(&target_canon)
            } else {
                clean_path == target_canon || clean_path == target
            };

            let inode_matches = if let Some((t_dev, t_ino)) = target_dev_ino {
                fs::metadata(&fd_path)
                    .map(|m| m.dev() == t_dev && m.ino() == t_ino)
                    .unwrap_or(false)
            } else {
                false
            };

            if path_matches || inode_matches {
                let comm = comm_cache.get_or_insert_with(|| {
                    fs::read_to_string(entry.path().join("comm"))
                        .map(|s| s.trim().to_string())
                        .unwrap_or_else(|_| "unknown".to_string())
                });
                holders.push(OpenFdHolder {
                    pid,
                    comm: comm.clone(),
                    fd: fd_entry.file_name().to_string_lossy().into_owned(),
                    target: link_str.into_owned(),
                });
                break;
            }
        }
    }

    holders.sort_by_key(|h| h.pid);
    holders
}

/// Enforces the non-negotiable deletion safety gate:
/// 1. Strict allowlist + `.git` / forbidden path check + symlink-escape check.
/// 2. `/proc/*/fd` open-FD verification (zero open handles).
/// 3. `--dry-run` default (never mutates filesystem when `dry_run == true`).
pub fn safe_delete_path(
    candidate: &Path,
    roots: &[AllowlistRoot],
    proc_root: &Path,
    dry_run: bool,
) -> Result<DeletionOutcome, SafetyGateError> {
    let (checked_path, category) = validate_allowlisted_candidate(candidate, roots)?;
    let holders = find_open_fd_holders(proc_root, &checked_path);
    if !holders.is_empty() {
        return Err(SafetyGateError::OpenFileDescriptor {
            path: checked_path.display().to_string(),
            holders,
        });
    }

    let bytes = entry_size_bytes(&checked_path);
    if dry_run {
        return Ok(DeletionOutcome {
            path: checked_path.display().to_string(),
            category,
            bytes,
            dry_run: true,
            deleted: false,
        });
    }

    let meta = fs::symlink_metadata(&checked_path).map_err(|e| SafetyGateError::Io {
        path: checked_path.display().to_string(),
        message: e.to_string(),
    })?;
    if meta.is_dir() {
        fs::remove_dir_all(&checked_path).map_err(|e| SafetyGateError::Io {
            path: checked_path.display().to_string(),
            message: e.to_string(),
        })?;
    } else {
        fs::remove_file(&checked_path).map_err(|e| SafetyGateError::Io {
            path: checked_path.display().to_string(),
            message: e.to_string(),
        })?;
    }

    Ok(DeletionOutcome {
        path: checked_path.display().to_string(),
        category,
        bytes,
        dry_run: false,
        deleted: true,
    })
}

/// Returns default Linux allowlist roots (`tmp`, `var/tmp`, `dev/shm`, user caches, and dev roots).
pub fn default_allowlist_roots(dev_roots: &[PathBuf]) -> Vec<AllowlistRoot> {
    use rcop_core::CacheCategory;

    let mut roots = vec![
        AllowlistRoot::cache_root("/tmp", CacheCategory::Tmp),
        AllowlistRoot::cache_root("/var/tmp", CacheCategory::VarTmp),
        AllowlistRoot::cache_root("/dev/shm", CacheCategory::DevShm),
    ];

    if let Ok(home) = std::env::var("HOME") {
        let home_dir = PathBuf::from(home);
        roots.push(AllowlistRoot::cache_root(
            home_dir.join(".npm/_cacache"),
            CacheCategory::NpmCache,
        ));
        roots.push(AllowlistRoot::cache_root(
            home_dir.join(".cargo/registry/cache"),
            CacheCategory::CargoRegistryCache,
        ));
        roots.push(AllowlistRoot::cache_root(
            home_dir.join("go/pkg/mod"),
            CacheCategory::GoModCache,
        ));
        roots.push(AllowlistRoot::cache_root(
            home_dir.join(".cache"),
            CacheCategory::UserCache,
        ));
    }

    for dev in dev_roots {
        roots.push(AllowlistRoot::dev_root(dev));
    }

    roots
}

#[cfg(test)]
mod tests {
    use super::*;
    use rcop_core::CacheCategory;
    use std::io::Write;
    use std::process::{Command, Stdio};

    #[test]
    fn gate_4a_open_fd_held_by_child_blocks_deletion_and_reports_pid() {
        let sandbox = tempfile::tempdir().unwrap();
        let cache_dir = sandbox.path().join("cache");
        fs::create_dir_all(&cache_dir).unwrap();
        let open_file = cache_dir.join("locked.tmp");
        {
            let mut f = fs::File::create(&open_file).unwrap();
            f.write_all(b"active-handle-data").unwrap();
        }

        // Spawn a child holding an open FD on `open_file`.
        let mut child = Command::new("sh")
            .args(["-c", &format!("exec 3<'{}'; sleep 15", open_file.display())])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn child holding open fd");

        // Give the shell a moment to open fd 3.
        let mut holders = Vec::new();
        for _ in 0..30 {
            holders = find_open_fd_holders(Path::new("/proc"), &open_file);
            if !holders.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(!holders.is_empty(), "child should hold an open FD");

        let roots = vec![AllowlistRoot::cache_root(
            &cache_dir,
            CacheCategory::UserCache,
        )];
        let err = safe_delete_path(&open_file, &roots, Path::new("/proc"), false)
            .expect_err("open-FD file must refuse deletion");
        match err {
            SafetyGateError::OpenFileDescriptor { holders, .. } => {
                assert!(holders.iter().any(|h| h.pid == child.id()));
            }
            other => panic!("expected OpenFileDescriptor, got {other:?}"),
        }
        assert!(open_file.exists(), "open-FD file must still exist");

        let _ = child.kill();
        let _ = child.wait();
    }

    #[test]
    fn unopened_allowlisted_file_respects_dry_run_then_deletes_without_touching_git() {
        let sandbox = tempfile::tempdir().unwrap();
        let repo = sandbox.path().join("repo");
        let target_dir = repo.join("target");
        let git_dir = repo.join(".git");
        fs::create_dir_all(&target_dir).unwrap();
        fs::create_dir_all(&git_dir).unwrap();

        let artifact = target_dir.join("stale.rlib");
        let git_head = git_dir.join("HEAD");
        fs::write(&artifact, b"artifact-bytes").unwrap();
        fs::write(&git_head, b"ref: refs/heads/main\n").unwrap();

        let roots = vec![AllowlistRoot::dev_root(&repo)];

        // Dry-run removes 0 bytes.
        let dry = safe_delete_path(&artifact, &roots, Path::new("/proc"), true)
            .expect("dry-run should succeed");
        assert!(dry.dry_run);
        assert!(!dry.deleted);
        assert!(artifact.exists());

        // Real delete removes only the unopened artifact, leaving .git untouched.
        let real = safe_delete_path(&artifact, &roots, Path::new("/proc"), false)
            .expect("unopened allowlisted file should delete");
        assert!(!real.dry_run);
        assert!(real.deleted);
        assert_eq!(real.bytes, 14);
        assert!(!artifact.exists());
        assert!(git_head.exists());
    }
}

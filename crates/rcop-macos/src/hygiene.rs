//! macOS APFS/dev-cache allowlist, `/Volumes` telemetry, and open-FD safety gate (Gate 3b).

use std::ffi::CString;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
#[cfg(target_os = "macos")]
use std::process::Command;

use rcop_core::{
    validate_allowlisted_candidate, AllowlistRoot, CacheCategory, CoreError, DeletionOutcome,
    OpenFdHolder, SafetyGateError, TmpfsTelemetry,
};

/// Returns the default macOS allowlisted dev-cache and temp roots.
pub fn default_macos_allowlist_roots(
    home_dir: &Path,
    workspace_root: Option<&Path>,
) -> Vec<AllowlistRoot> {
    let mut roots = vec![
        AllowlistRoot::cache_root("/tmp", CacheCategory::Tmp),
        AllowlistRoot::cache_root("/private/tmp", CacheCategory::Tmp),
        AllowlistRoot::cache_root(
            home_dir.join("Library/Caches/Homebrew"),
            CacheCategory::UserCache,
        ),
        AllowlistRoot::cache_root(
            home_dir.join("Library/Developer/Xcode/DerivedData"),
            CacheCategory::DevTarget,
        ),
        AllowlistRoot::cache_root(home_dir.join("Library/Caches/pip"), CacheCategory::PipCache),
        AllowlistRoot::cache_root(
            home_dir.join(".cargo/registry/cache"),
            CacheCategory::CargoRegistryCache,
        ),
    ];
    if let Ok(tmpdir) = std::env::var("TMPDIR") {
        if !tmpdir.is_empty() {
            roots.push(AllowlistRoot::cache_root(tmpdir, CacheCategory::Tmp));
        }
    }
    if let Some(ws) = workspace_root {
        roots.push(AllowlistRoot::dev_root(ws));
    }
    roots
}

/// Computes total byte size of a file or directory without following symlinks.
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

/// Queries filesystem capacity and usage via `libc::statvfs`.
pub fn read_statvfs(path: &Path) -> Result<TmpfsTelemetry, CoreError> {
    let c_path = CString::new(path.as_os_str().as_bytes()).map_err(|_| {
        CoreError::HardwareDetection(format!("invalid path for statvfs: {}", path.display()))
    })?;
    // SAFETY: `statvfs` initializes `stat` on success.
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) };
    if rc != 0 {
        return Err(CoreError::Io {
            path: path.display().to_string(),
            source: std::io::Error::last_os_error(),
        });
    }

    let frsize = if stat.f_frsize > 0 {
        stat.f_frsize as u64
    } else {
        stat.f_bsize as u64
    };
    let total_bytes = (stat.f_blocks as u64).saturating_mul(frsize);
    let available_bytes = (stat.f_bavail as u64).saturating_mul(frsize);
    let free_bytes = (stat.f_bfree as u64).saturating_mul(frsize);
    let used_bytes = total_bytes.saturating_sub(free_bytes);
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

/// Collects `statvfs` telemetry for `/`, `/tmp`, and mounted `/Volumes/*` entries.
pub fn collect_volumes_telemetry() -> Vec<TmpfsTelemetry> {
    let mut out = Vec::new();
    for base in ["/tmp", "/"] {
        if let Ok(t) = read_statvfs(Path::new(base)) {
            out.push(t);
        }
    }
    if let Ok(entries) = fs::read_dir("/Volumes") {
        for entry in entries.flatten() {
            let p = entry.path();
            if let Ok(t) = read_statvfs(&p) {
                out.push(t);
            }
        }
    }
    out
}

/// Parses APFS purgeable space in bytes from `diskutil info /` output if present.
pub fn parse_diskutil_apfs_purgeable(output: &str) -> Option<u64> {
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.contains("Purgeable") {
            if let Some(paren_start) = trimmed.find('(') {
                let inside = &trimmed[paren_start + 1..];
                if let Some(num_tok) = inside.split_whitespace().next() {
                    if let Ok(bytes) = num_tok.parse::<u64>() {
                        return Some(bytes);
                    }
                }
            }
        }
    }
    None
}

/// Parses `lsof -w -F pcn` field output into [`OpenFdHolder`] entries.
pub fn parse_lsof_f_output(output: &str) -> Vec<OpenFdHolder> {
    let mut holders = Vec::new();
    let mut cur_pid: Option<u32> = None;
    let mut cur_comm = String::from("unknown");

    for line in output.lines() {
        if let Some(pid_str) = line.strip_prefix('p') {
            cur_pid = pid_str.trim().parse::<u32>().ok();
            cur_comm = String::from("unknown");
        } else if let Some(comm) = line.strip_prefix('c') {
            cur_comm = comm.trim().to_string();
        } else if let Some(name) = line.strip_prefix('n') {
            if let Some(pid) = cur_pid {
                holders.push(OpenFdHolder {
                    pid,
                    comm: cur_comm.clone(),
                    fd: "vnode".to_string(),
                    target: name.to_string(),
                });
            }
        }
    }
    holders
}

/// Finds processes holding open file descriptors on `target` (macOS `lsof` / `libproc` backend).
pub fn find_macos_open_fd_holders(target: &Path) -> Vec<OpenFdHolder> {
    #[cfg(target_os = "macos")]
    {
        let target_canon = fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
        let is_dir = fs::symlink_metadata(&target_canon)
            .map(|m| m.is_dir())
            .unwrap_or(false);

        let mut cmd = Command::new("lsof");
        cmd.args(["-w", "-F", "pcn"]);
        if is_dir {
            cmd.arg("+D").arg(&target_canon);
        } else {
            cmd.arg("--").arg(&target_canon);
        }
        if let Ok(out) = cmd.output() {
            let text = String::from_utf8_lossy(&out.stdout);
            let holders = parse_lsof_f_output(&text);
            if !holders.is_empty() {
                return holders;
            }
        }
        Vec::new()
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = target;
        Vec::new()
    }
}

/// Executes the macOS open-FD + allowlist + symlink-escape + `.git` gate before deleting `target`.
pub fn safe_delete_macos_path(
    target: &Path,
    roots: &[AllowlistRoot],
    dry_run: bool,
) -> Result<DeletionOutcome, SafetyGateError> {
    let (canonical_target, category) = validate_allowlisted_candidate(target, roots)?;
    let holders = find_macos_open_fd_holders(&canonical_target);
    if !holders.is_empty() {
        return Err(SafetyGateError::OpenFileDescriptor {
            path: canonical_target.display().to_string(),
            holders,
        });
    }

    let bytes = entry_size_bytes(&canonical_target);
    let path_str = canonical_target.display().to_string();
    if dry_run {
        return Ok(DeletionOutcome {
            path: path_str,
            category,
            bytes,
            dry_run: true,
            deleted: false,
        });
    }

    let meta = fs::symlink_metadata(&canonical_target).map_err(|source| SafetyGateError::Io {
        path: path_str.clone(),
        message: source.to_string(),
    })?;
    if meta.is_dir() {
        fs::remove_dir_all(&canonical_target).map_err(|source| SafetyGateError::Io {
            path: path_str.clone(),
            message: source.to_string(),
        })?;
    } else {
        fs::remove_file(&canonical_target).map_err(|source| SafetyGateError::Io {
            path: path_str.clone(),
            message: source.to_string(),
        })?;
    }

    Ok(DeletionOutcome {
        path: path_str,
        category,
        bytes,
        dry_run: false,
        deleted: true,
    })
}

/// Scans macOS allowlisted dev-cache roots and reports discovered entries.
pub fn scan_macos_dev_caches(
    home_dir: &Path,
    workspace_root: Option<&Path>,
) -> Vec<(PathBuf, u64)> {
    let roots = default_macos_allowlist_roots(home_dir, workspace_root);
    let mut found = Vec::new();
    for root in roots {
        if root.path.exists() {
            let size = entry_size_bytes(&root.path);
            if size > 0 {
                found.push((root.path, size));
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn parses_diskutil_apfs_purgeable_and_lsof_output() {
        let diskutil_sample = "\
   Container Total Space:    494.38 GB (494384795648 Bytes)
   Container Free Space:     120.00 GB (120000000000 Bytes)
   APFS Purgeable Space:     18.42 GB (18420000000 Bytes)
";
        assert_eq!(
            parse_diskutil_apfs_purgeable(diskutil_sample),
            Some(18_420_000_000)
        );

        let lsof_sample = "p4242\ncsh\nn/private/tmp/locked.tmp\n";
        let holders = parse_lsof_f_output(lsof_sample);
        assert_eq!(holders.len(), 1);
        assert_eq!(holders[0].pid, 4242);
        assert_eq!(holders[0].comm, "sh");
    }

    #[test]
    fn gate_3b_refuses_symlink_escape_and_git_working_tree_with_zero_bytes_removed() {
        let sandbox = tempfile::tempdir().unwrap();
        let cache_dir = sandbox.path().join("Library/Caches/Homebrew");
        let outside_dir = sandbox.path().join("outside");
        let git_dir = sandbox.path().join("repo/.git");
        fs::create_dir_all(&cache_dir).unwrap();
        fs::create_dir_all(&outside_dir).unwrap();
        fs::create_dir_all(&git_dir).unwrap();

        let outside_secret = outside_dir.join("secret.txt");
        fs::write(&outside_secret, b"keep-me").unwrap();
        let escape_link = cache_dir.join("escape");
        symlink(&outside_secret, &escape_link).unwrap();

        let git_obj = git_dir.join("index");
        fs::write(&git_obj, b"git-data").unwrap();

        let roots = vec![AllowlistRoot::cache_root(
            &cache_dir,
            CacheCategory::UserCache,
        )];

        let err_symlink = safe_delete_macos_path(&escape_link, &roots, false)
            .expect_err("symlink escape must fail closed");
        assert!(matches!(
            err_symlink,
            SafetyGateError::SymlinkEscape { .. } | SafetyGateError::NotAllowlisted { .. }
        ));
        assert!(outside_secret.exists());

        let err_git = safe_delete_macos_path(&git_obj, &roots, false)
            .expect_err(".git path must fail closed");
        assert!(matches!(
            err_git,
            SafetyGateError::ForbiddenPath { .. } | SafetyGateError::NotAllowlisted { .. }
        ));
        assert!(git_obj.exists());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn gate_3b_live_open_fd_refuses_deletion_and_reports_holding_pid() {
        use std::io::Write;
        use std::process::{Command, Stdio};

        let sandbox = tempfile::tempdir().unwrap();
        let cache_dir = sandbox.path().join("cache");
        fs::create_dir_all(&cache_dir).unwrap();
        let open_file = cache_dir.join("locked.tmp");
        {
            let mut f = fs::File::create(&open_file).unwrap();
            f.write_all(b"active-handle-data").unwrap();
        }

        let mut child = Command::new("sh")
            .args(["-c", &format!("exec 3<'{}'; sleep 15", open_file.display())])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn child holding open fd");

        let mut holders = Vec::new();
        for _ in 0..30 {
            holders = find_macos_open_fd_holders(&open_file);
            if !holders.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(!holders.is_empty(), "child should hold an open FD");

        let roots = vec![AllowlistRoot::cache_root(&cache_dir, CacheCategory::Tmp)];
        let err = safe_delete_macos_path(&open_file, &roots, false)
            .expect_err("Gate 3b: open-FD file must refuse deletion on macOS");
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
}

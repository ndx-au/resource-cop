//! Read-only inventory. Never invoked by launch or used as deletion authority.
use rcop_core::{contains_forbidden_component, validate_allowlisted_candidate, AllowlistRoot};
use serde::Serialize;
use std::collections::HashSet;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

#[derive(Serialize)]
pub struct Artifact {
    pub path: PathBuf,
    pub bytes: u64,
    pub classification: &'static str,
}

#[derive(Serialize)]
pub struct Inventory {
    pub schema_version: u32,
    pub reclaimable_bytes: u64,
    pub items: Vec<Artifact>,
}

// Probe once per inventory, not once per artifact. Use device/inode to catch aliases.
fn open_files(device: u64) -> io::Result<HashSet<u64>> {
    let mut open = HashSet::new();
    for entry in fs::read_dir("/proc")? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().parse::<u32>().is_err() {
            continue;
        }
        let Ok(fds) = fs::read_dir(entry.path().join("fd")) else {
            continue;
        };
        for fd in fds {
            if let Ok(meta) = fs::metadata(fd?.path()) {
                if meta.dev() == device {
                    open.insert(meta.ino());
                }
            }
        }
    }
    Ok(open)
}

fn in_worktree(path: &Path) -> bool {
    path.ancestors().any(|dir| !matches!(fs::symlink_metadata(dir.join(".git")),Err(err) if err.kind()==io::ErrorKind::NotFound))
}

pub fn inventory(destination: &Path) -> io::Result<Inventory> {
    let root = destination.canonicalize()?;
    let device = root.metadata()?.dev();
    let open = open_files(device)?;
    // SAFETY: geteuid has no arguments and never fails.
    let uid = unsafe { libc::geteuid() };
    let mut report = Inventory {
        schema_version: 1,
        reclaimable_bytes: 0,
        items: Vec::new(),
    };
    for entry in fs::read_dir(&root)? {
        let entry = entry?;
        if !entry.file_name().to_string_lossy().starts_with("rcop-job-") {
            continue;
        }
        let job = entry.path();
        let meta = fs::symlink_metadata(&job)?;
        if !meta.is_dir()
            || meta.dev() != device
            || meta.uid() != uid
            || meta.mode() & 0o777 != 0o700
        {
            continue;
        }
        let completed = fs::symlink_metadata(job.join(".rcop-complete"))
            .is_ok_and(|m| m.is_file() && m.uid() == uid && m.nlink() == 1 && m.len() == 0);
        let roots = [AllowlistRoot::dev_root(&job)];
        for profile in ["debug", "release"] {
            let dir = job.join("target").join(profile).join("deps");
            if !dir.canonicalize().is_ok_and(|p| p == dir) || !dir.is_dir() {
                continue;
            }
            let protected = contains_forbidden_component(&dir) || in_worktree(&dir);
            for file in fs::read_dir(&dir)? {
                let path = file?.path();
                let m = fs::symlink_metadata(&path)?;
                let classification = if !completed {
                    "incomplete_job"
                } else if protected {
                    "protected_path"
                } else if !m.is_file()
                    || m.nlink() != 1
                    || m.uid() != uid
                    || m.dev() != device
                    || m.mode() & 0o111 != 0
                    || !matches!(
                        path.extension().and_then(|s| s.to_str()),
                        Some("rlib" | "rmeta" | "o")
                    )
                    || validate_allowlisted_candidate(&path, &roots).is_err()
                {
                    "protected_artifact"
                } else if open.contains(&m.ino()) {
                    "in_use"
                } else {
                    report.reclaimable_bytes = report.reclaimable_bytes.saturating_add(m.len());
                    "reclaimable"
                };
                report.items.push(Artifact {
                    path,
                    bytes: m.len(),
                    classification,
                });
            }
        }
    }
    report.items.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(report)
}

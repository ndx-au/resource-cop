//! Windows regenerable-cache allowlist, junction/symlink-escape protection,
//! and handle-locked safe cache sweeping (Gate 4b).

use std::fs;
use std::path::Path;

use rcop_core::{
    validate_allowlisted_candidate, AllowlistRoot, CacheCategory, DeletionOutcome, OpenFdHolder,
    SafetyGateError,
};

/// Returns the default Windows allowlisted regenerable-cache and temp roots.
pub fn default_windows_allowlist_roots(
    local_app_data: &Path,
    user_profile: &Path,
    workspace_root: Option<&Path>,
) -> Vec<AllowlistRoot> {
    let mut roots = vec![
        AllowlistRoot::cache_root(local_app_data.join("Temp"), CacheCategory::Tmp),
        AllowlistRoot::cache_root(
            user_profile.join(".cargo").join("registry").join("cache"),
            CacheCategory::CargoRegistryCache,
        ),
        AllowlistRoot::cache_root(
            local_app_data.join("pip").join("Cache"),
            CacheCategory::PipCache,
        ),
        AllowlistRoot::cache_root(local_app_data.join("npm-cache"), CacheCategory::UserCache),
        AllowlistRoot::cache_root(
            user_profile.join(".nuget").join("packages"),
            CacheCategory::UserCache,
        ),
        AllowlistRoot::cache_root(
            user_profile.join(".gradle").join("caches"),
            CacheCategory::UserCache,
        ),
    ];
    if let Ok(temp) = std::env::var("TEMP") {
        if !temp.is_empty() {
            roots.push(AllowlistRoot::cache_root(temp, CacheCategory::Tmp));
        }
    }
    if let Some(ws) = workspace_root {
        roots.push(AllowlistRoot::dev_root(ws));
    }
    roots
}

/// Computes total byte size of a file or directory without following symlinks/junctions.
pub fn entry_size_bytes(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return 0;
    };
    if meta.file_type().is_symlink() {
        return 0;
    }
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

/// Checks whether `path` (or any child if directory) is a Windows reparse point / symlink
/// or held open by a live Windows file handle via `CreateFileW(dwShareMode = 0)`.
#[cfg(target_os = "windows")]
pub fn probe_windows_file_handles(path: &Path) -> Result<Vec<OpenFdHolder>, SafetyGateError> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_ACCESS_DENIED, ERROR_LOCK_VIOLATION,
        ERROR_SHARING_VIOLATION, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, GetFileAttributesW, FILE_ATTRIBUTE_REPARSE_POINT, FILE_GENERIC_READ,
        FILE_GENERIC_WRITE, INVALID_FILE_ATTRIBUTES, OPEN_EXISTING,
    };

    fn to_wide(p: &Path) -> Vec<u16> {
        p.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    let wide = to_wide(path);
    let attrs = unsafe { GetFileAttributesW(wide.as_ptr()) };
    if attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
        return Err(SafetyGateError::SymlinkEscape {
            path: path.display().to_string(),
            target: "reparse_point".to_string(),
        });
    }

    if path.is_dir() {
        let mut holders = Vec::new();
        if let Ok(entries) = fs::read_dir(path) {
            for entry in entries.flatten() {
                holders.extend(probe_windows_file_handles(&entry.path())?);
            }
        }
        return Ok(holders);
    }

    if path.is_file() {
        // Exclusive open probe (`dwShareMode = 0`): fails with ERROR_SHARING_VIOLATION
        // or ERROR_LOCK_VIOLATION if any process holds an open handle to this file.
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                FILE_GENERIC_READ | FILE_GENERIC_WRITE,
                0, // dwShareMode = 0 (exclusive)
                std::ptr::null(),
                OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            let err = unsafe { GetLastError() };
            if err == ERROR_SHARING_VIOLATION
                || err == ERROR_LOCK_VIOLATION
                || err == ERROR_ACCESS_DENIED
            {
                return Ok(vec![OpenFdHolder {
                    pid: 0,
                    comm: format!("windows-handle-lock(win32={err})"),
                    fd: "CreateFileW(dwShareMode=0)".to_string(),
                    target: path.display().to_string(),
                }]);
            }
            return Err(SafetyGateError::Io {
                path: path.display().to_string(),
                message: std::io::Error::from_raw_os_error(err as i32).to_string(),
            });
        }
        unsafe { CloseHandle(handle) };
    }

    Ok(Vec::new())
}

#[cfg(not(target_os = "windows"))]
pub fn probe_windows_file_handles(path: &Path) -> Result<Vec<OpenFdHolder>, SafetyGateError> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return Err(SafetyGateError::SymlinkEscape {
                path: path.display().to_string(),
                target: fs::read_link(path)
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|_| "symlink".to_string()),
            });
        }
    }
    Ok(Vec::new())
}

/// Safely deletes an allowlisted Windows cache/temp candidate after verifying:
/// 1. Membership in the strict regenerable-cache allowlist + `.git` exclusion.
/// 2. Zero symlink/junction reparse-point escapes.
/// 3. Zero open Windows file handles (`CreateFileW` with `dwShareMode = 0`).
/// 4. `--dry-run` default (no mutation unless `dry_run == false`).
pub fn safe_delete_windows_path(
    candidate: &Path,
    roots: &[AllowlistRoot],
    dry_run: bool,
) -> Result<DeletionOutcome, SafetyGateError> {
    let (canonical, category) = validate_allowlisted_candidate(candidate, roots)?;
    let holders = probe_windows_file_handles(&canonical)?;
    if !holders.is_empty() {
        return Err(SafetyGateError::OpenFileDescriptor {
            path: canonical.display().to_string(),
            holders,
        });
    }

    let bytes = entry_size_bytes(&canonical);
    if dry_run {
        return Ok(DeletionOutcome {
            path: canonical.display().to_string(),
            category,
            bytes,
            dry_run: true,
            deleted: false,
        });
    }

    if canonical.is_dir() {
        fs::remove_dir_all(&canonical).map_err(|source| SafetyGateError::Io {
            path: canonical.display().to_string(),
            message: source.to_string(),
        })?;
    } else if canonical.exists() {
        fs::remove_file(&canonical).map_err(|source| SafetyGateError::Io {
            path: canonical.display().to_string(),
            message: source.to_string(),
        })?;
    }

    Ok(DeletionOutcome {
        path: canonical.display().to_string(),
        category,
        bytes,
        dry_run: false,
        deleted: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn windows_safe_delete_enforces_allowlist_git_exclusion_and_dry_run() {
        let dir = tempdir().unwrap();
        let temp_root = dir.path().join("Temp");
        let target_dir = dir.path().join("repo").join("target");
        let git_dir = dir.path().join("repo").join(".git");
        fs::create_dir_all(&temp_root).unwrap();
        fs::create_dir_all(&target_dir).unwrap();
        fs::create_dir_all(&git_dir).unwrap();

        let stale = temp_root.join("stale-build.tmp");
        fs::write(&stale, b"0123456789").unwrap();
        let git_obj = git_dir.join("HEAD");
        fs::write(&git_obj, b"ref: refs/heads/main\n").unwrap();

        let roots =
            default_windows_allowlist_roots(dir.path(), dir.path(), Some(&dir.path().join("repo")));
        assert!(safe_delete_windows_path(&git_obj, &roots, false).is_err());

        let dry = safe_delete_windows_path(&stale, &roots, true).unwrap();
        assert!(dry.dry_run);
        assert!(!dry.deleted);
        assert_eq!(dry.bytes, 10);
        assert!(stale.exists());

        let live = safe_delete_windows_path(&stale, &roots, false).unwrap();
        assert!(!live.dry_run);
        assert!(live.deleted);
        assert!(!stale.exists());
    }
}

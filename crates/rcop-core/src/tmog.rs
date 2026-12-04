use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

/// Official TMOG download/documentation URL when `tmog` is not installed locally.
pub const TMOG_INSTALL_URL: &str = "https://tmog.org";

/// Candidate executable names searched on `PATH`.
const TMOG_CANDIDATE_NAMES: &[&str] = &["tmog", "TMOG.AppImage"];

/// Availability status of the external TMOG companion binary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum TmogAvailability {
    Available { path: PathBuf },
    NotInstalled { install_url: String },
}

impl TmogAvailability {
    pub fn is_available(&self) -> bool {
        matches!(self, Self::Available { .. })
    }

    pub fn install_url(&self) -> &str {
        match self {
            Self::Available { .. } => TMOG_INSTALL_URL,
            Self::NotInstalled { install_url } => install_url,
        }
    }
}

/// Outcome of attempting to launch TMOG from the tray or UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum TmogLaunchOutcome {
    Launched {
        path: PathBuf,
        pid: u32,
    },
    NotInstalled {
        install_url: String,
    },
    SpawnFailed {
        path: PathBuf,
        error: String,
        install_url: String,
    },
}

/// Checks whether `path` points to a regular file with executable permissions.
fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.is_file() && meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        meta.is_file()
    }
}

/// Detects TMOG using an explicit optional path override and the current `PATH` environment.
pub fn detect_tmog(configured_path: Option<&Path>) -> TmogAvailability {
    let path_env = std::env::var_os("PATH");
    detect_tmog_with_path_env(configured_path, path_env.as_deref())
}

/// Detects TMOG using an explicit optional path override and an explicit `PATH` value.
pub fn detect_tmog_with_path_env(
    configured_path: Option<&Path>,
    path_env: Option<&OsStr>,
) -> TmogAvailability {
    if let Some(explicit) = configured_path {
        if is_executable_file(explicit) {
            return TmogAvailability::Available {
                path: explicit.to_path_buf(),
            };
        }
    }

    if let Some(paths) = path_env {
        for dir in std::env::split_paths(paths) {
            for candidate_name in TMOG_CANDIDATE_NAMES {
                let candidate = dir.join(candidate_name);
                if is_executable_file(&candidate) {
                    return TmogAvailability::Available { path: candidate };
                }
            }
        }
    }

    TmogAvailability::NotInstalled {
        install_url: TMOG_INSTALL_URL.to_string(),
    }
}

/// Spawns TMOG detached and non-blockingly using the current `PATH`, or returns `NotInstalled`.
pub fn launch_tmog(configured_path: Option<&Path>) -> TmogLaunchOutcome {
    let path_env = std::env::var_os("PATH");
    launch_tmog_with_path_env(configured_path, path_env.as_deref())
}

/// Spawns TMOG detached and non-blockingly using an explicit `PATH` value.
pub fn launch_tmog_with_path_env(
    configured_path: Option<&Path>,
    path_env: Option<&OsStr>,
) -> TmogLaunchOutcome {
    match detect_tmog_with_path_env(configured_path, path_env) {
        TmogAvailability::Available { path } => {
            match Command::new(&path)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                Ok(child) => TmogLaunchOutcome::Launched {
                    path,
                    pid: child.id(),
                },
                Err(err) => TmogLaunchOutcome::SpawnFailed {
                    path,
                    error: err.to_string(),
                    install_url: TMOG_INSTALL_URL.to_string(),
                },
            }
        }
        TmogAvailability::NotInstalled { install_url } => {
            TmogLaunchOutcome::NotInstalled { install_url }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::ffi::OsString;
    #[cfg(unix)]
    use std::fs;
    #[cfg(unix)]
    use std::time::{Duration, Instant};

    #[cfg(unix)]
    fn make_executable(path: &Path) {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).unwrap();
    }

    #[test]
    fn empty_path_returns_not_installed_with_tmog_url() {
        let avail = detect_tmog_with_path_env(None, Some(OsStr::new("")));
        assert_eq!(
            avail,
            TmogAvailability::NotInstalled {
                install_url: "https://tmog.org".to_string()
            }
        );

        let outcome = launch_tmog_with_path_env(None, Some(OsStr::new("")));
        assert_eq!(
            outcome,
            TmogLaunchOutcome::NotInstalled {
                install_url: "https://tmog.org".to_string()
            }
        );
    }

    #[cfg(unix)]
    #[test]
    fn detects_and_spawns_fake_tmog_non_blockingly() {
        let tmp = tempfile::tempdir().unwrap();
        let bin_path = tmp.path().join("tmog");
        fs::write(&bin_path, "#!/bin/sh\nsleep 2\n").unwrap();
        make_executable(&bin_path);

        let path_env = OsString::from(tmp.path().as_os_str());
        let avail = detect_tmog_with_path_env(None, Some(&path_env));
        assert_eq!(
            avail,
            TmogAvailability::Available {
                path: bin_path.clone()
            }
        );

        let start = Instant::now();
        let outcome = launch_tmog_with_path_env(None, Some(&path_env));
        let elapsed = start.elapsed();
        assert!(
            elapsed < Duration::from_millis(500),
            "launch_tmog blocked for {elapsed:?}"
        );

        match outcome {
            TmogLaunchOutcome::Launched { path, pid } => {
                assert_eq!(path, bin_path);
                assert!(pid > 0);
                // Clean up the background test sleep process.
                let _ = Command::new("kill")
                    .args(["-KILL", &pid.to_string()])
                    .status();
            }
            other => panic!("expected Launched, got {other:?}"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn configured_path_takes_precedence_over_path_env() {
        let tmp = tempfile::tempdir().unwrap();
        let custom_path = tmp.path().join("custom-tmog");
        fs::write(&custom_path, "#!/bin/sh\nexit 0\n").unwrap();
        make_executable(&custom_path);

        let avail = detect_tmog_with_path_env(Some(&custom_path), Some(OsStr::new("")));
        assert_eq!(avail, TmogAvailability::Available { path: custom_path });
    }
}

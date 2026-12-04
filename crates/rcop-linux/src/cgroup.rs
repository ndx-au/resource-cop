//! Linux cgroup v2 enforcement primitives (`memory.high`, `cpu.max`, `cgroup.freeze`, surgical kill).

use std::fs;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use rcop_core::{CoreError, ProcessCandidate, ProtectedAllowlist, ProtectionError};
use thiserror::Error;

/// Error returned by cgroup v2 enforcement or surgical termination primitives.
#[derive(Debug, Error)]
pub enum EnforcementError {
    #[error(transparent)]
    Protected(#[from] ProtectionError),

    #[error("cgroup I/O error at {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },

    #[error("cgroup freeze verification failed at {path}: observed '{observed}'")]
    FreezeVerificationFailed { path: String, observed: String },

    #[error("signal error for pid {pid}: {source}")]
    Signal {
        pid: u32,
        #[source]
        source: std::io::Error,
    },
}

/// Outcome of a surgical single-offender L3 termination.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminationOutcome {
    ExitedGracefullyAfterTerm,
    KilledAfterGrace,
    AlreadyExited,
}

/// Writes `memory.high` in bytes and returns the previous value for later restoration.
pub fn set_memory_high(cgroup_dir: &Path, limit_bytes: u64) -> Result<String, CoreError> {
    let path = cgroup_dir.join("memory.high");
    let previous = fs::read_to_string(&path).unwrap_or_else(|_| "max".to_string());
    fs::write(&path, format!("{limit_bytes}\n")).map_err(|source| CoreError::Io {
        path: path.display().to_string(),
        source,
    })?;
    Ok(previous.trim().to_string())
}

/// Restores a previously saved `memory.high` value (e.g. `"max"` or a byte count).
pub fn restore_memory_high(cgroup_dir: &Path, previous: &str) -> Result<(), CoreError> {
    let path = cgroup_dir.join("memory.high");
    fs::write(&path, format!("{}\n", previous.trim())).map_err(|source| CoreError::Io {
        path: path.display().to_string(),
        source,
    })
}

/// Writes `cpu.max` (`"<quota_us> <period_us>"`) and returns the previous value.
pub fn set_cpu_max(cgroup_dir: &Path, quota_us: u64, period_us: u64) -> Result<String, CoreError> {
    let path = cgroup_dir.join("cpu.max");
    let previous = fs::read_to_string(&path).unwrap_or_else(|_| "max 100000".to_string());
    fs::write(&path, format!("{quota_us} {period_us}\n")).map_err(|source| CoreError::Io {
        path: path.display().to_string(),
        source,
    })?;
    Ok(previous.trim().to_string())
}

/// Restores a previously saved `cpu.max` value.
pub fn restore_cpu_max(cgroup_dir: &Path, previous: &str) -> Result<(), CoreError> {
    let path = cgroup_dir.join("cpu.max");
    fs::write(&path, format!("{}\n", previous.trim())).map_err(|source| CoreError::Io {
        path: path.display().to_string(),
        source,
    })
}

/// Atomically freezes a cgroup v2 directory via `cgroup.freeze = 1` and verifies state.
pub fn freeze_cgroup(cgroup_dir: &Path) -> Result<(), EnforcementError> {
    set_cgroup_freeze(cgroup_dir, true)
}

/// Thaws a frozen cgroup v2 directory via `cgroup.freeze = 0` and verifies state.
pub fn thaw_cgroup(cgroup_dir: &Path) -> Result<(), EnforcementError> {
    set_cgroup_freeze(cgroup_dir, false)
}

fn set_cgroup_freeze(cgroup_dir: &Path, freeze: bool) -> Result<(), EnforcementError> {
    let path = cgroup_dir.join("cgroup.freeze");
    let desired = if freeze { "1" } else { "0" };
    fs::write(&path, format!("{desired}\n")).map_err(|source| EnforcementError::Io {
        path: path.display().to_string(),
        source,
    })?;

    let observed = fs::read_to_string(&path)
        .map_err(|source| EnforcementError::Io {
            path: path.display().to_string(),
            source,
        })?
        .trim()
        .to_string();

    if observed != desired {
        return Err(EnforcementError::FreezeVerificationFailed {
            path: path.display().to_string(),
            observed,
        });
    }
    Ok(())
}

/// Surgically terminates a single unprotected offender (`SIGTERM` -> grace wait -> `SIGKILL`).
///
/// Fails closed with [`EnforcementError::Protected`] (and sends zero signals) if the target
/// matches any entry in `allowlist`.
pub fn surgical_terminate_pid(
    target: &ProcessCandidate,
    allowlist: &ProtectedAllowlist,
    grace: Duration,
) -> Result<TerminationOutcome, EnforcementError> {
    allowlist.validate_explicit_l3_target(target)?;

    let pid_t = target.pid as libc::pid_t;
    // SAFETY: `pid_t` is validated > 1 by `allowlist.validate_explicit_l3_target`.
    let term_rc = unsafe { libc::kill(pid_t, libc::SIGTERM) };
    if term_rc != 0 {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ESRCH) {
            return Ok(TerminationOutcome::AlreadyExited);
        }
        return Err(EnforcementError::Signal {
            pid: target.pid,
            source: err,
        });
    }

    let deadline = Instant::now() + grace;
    while Instant::now() < deadline {
        // SAFETY: signal 0 checks process existence without delivering a signal.
        let probe = unsafe { libc::kill(pid_t, 0) };
        if probe != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
            return Ok(TerminationOutcome::ExitedGracefullyAfterTerm);
        }
        thread::sleep(Duration::from_millis(20));
    }

    let kill_rc = unsafe { libc::kill(pid_t, libc::SIGKILL) };
    if kill_rc != 0 {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ESRCH) {
            return Ok(TerminationOutcome::ExitedGracefullyAfterTerm);
        }
        return Err(EnforcementError::Signal {
            pid: target.pid,
            source: err,
        });
    }

    Ok(TerminationOutcome::KilledAfterGrace)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cgroup_v2_memory_high_cpu_max_and_freeze_round_trip_on_fixture() {
        let tmp = tempfile::tempdir().expect("tempdir");
        fs::write(tmp.path().join("memory.high"), "max\n").unwrap();
        fs::write(tmp.path().join("cpu.max"), "max 100000\n").unwrap();
        fs::write(tmp.path().join("cgroup.freeze"), "0\n").unwrap();

        let prev_mem = set_memory_high(tmp.path(), 512 * 1024 * 1024).unwrap();
        assert_eq!(prev_mem, "max");
        assert_eq!(
            fs::read_to_string(tmp.path().join("memory.high"))
                .unwrap()
                .trim(),
            (512 * 1024 * 1024).to_string()
        );
        restore_memory_high(tmp.path(), &prev_mem).unwrap();
        assert_eq!(
            fs::read_to_string(tmp.path().join("memory.high"))
                .unwrap()
                .trim(),
            "max"
        );

        let prev_cpu = set_cpu_max(tmp.path(), 50_000, 100_000).unwrap();
        assert_eq!(prev_cpu, "max 100000");
        assert_eq!(
            fs::read_to_string(tmp.path().join("cpu.max"))
                .unwrap()
                .trim(),
            "50000 100000"
        );
        restore_cpu_max(tmp.path(), &prev_cpu).unwrap();
        assert_eq!(
            fs::read_to_string(tmp.path().join("cpu.max"))
                .unwrap()
                .trim(),
            "max 100000"
        );

        freeze_cgroup(tmp.path()).expect("freeze should succeed");
        assert_eq!(
            fs::read_to_string(tmp.path().join("cgroup.freeze"))
                .unwrap()
                .trim(),
            "1"
        );
        thaw_cgroup(tmp.path()).expect("thaw should succeed");
        assert_eq!(
            fs::read_to_string(tmp.path().join("cgroup.freeze"))
                .unwrap()
                .trim(),
            "0"
        );
    }

    #[test]
    fn known_bad_4b_surgical_terminate_refuses_protected_pid_with_zero_signals() {
        let self_pid = std::process::id();
        let allowlist = ProtectedAllowlist::new(self_pid);
        let candidate = ProcessCandidate {
            pid: self_pid,
            comm: "resource-copd".to_string(),
            cgroup_path: "/user.slice/resource-copd.service".to_string(),
            total_mem_bytes: 1024 * 1024,
            oom_score_adj: -1000,
        };

        let err = surgical_terminate_pid(&candidate, &allowlist, Duration::from_millis(50))
            .expect_err("protected self-PID must fail closed");
        assert!(matches!(err, EnforcementError::Protected(_)));
    }
}

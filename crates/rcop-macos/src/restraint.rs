//! macOS QoS throttling (`taskpolicy`, `renice`), `SIGSTOP`/`SIGCONT` process-group freeze/thaw,
//! and protected system/desktop allowlist.

use std::collections::HashSet;
#[cfg(target_os = "macos")]
use std::process::Command;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use rcop_core::{ProcessCandidate, ProtectedAllowlist, ProtectionError, DEFAULT_PROTECTED_COMMS};

/// Default macOS critical infrastructure and interactive desktop processes that must never be
/// throttled, frozen, or killed.
pub const DEFAULT_MACOS_PROTECTED_COMMS: &[&str] = &[
    "launchd",
    "WindowServer",
    "Dock",
    "Finder",
    "loginwindow",
    "SystemUIServer",
    "ControlCenter",
    "coreaudiod",
    "distnoted",
    "cfprefsd",
    "UserEventAgent",
    "Terminal",
    "iTerm2",
    "Alacritty",
    "kitty",
    "wezterm-gui",
    "Ghostty",
];

/// macOS-aware protected process allowlist combining core invariants with macOS desktop/system comms.
#[derive(Debug, Clone)]
pub struct MacOsProtectedAllowlist {
    inner: ProtectedAllowlist,
    extra_protected: HashSet<String>,
}

impl MacOsProtectedAllowlist {
    /// Creates a new allowlist protecting `self_pid`, core protected comms, and macOS system/UI comms.
    pub fn new(self_pid: u32) -> Self {
        let macos_comms: Vec<String> = DEFAULT_MACOS_PROTECTED_COMMS
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        let inner = ProtectedAllowlist::new(self_pid).with_user_comms(macos_comms);
        let mut extra_protected = HashSet::new();
        for comm in DEFAULT_PROTECTED_COMMS
            .iter()
            .chain(DEFAULT_MACOS_PROTECTED_COMMS.iter())
        {
            extra_protected.insert((*comm).to_string());
        }
        Self {
            inner,
            extra_protected,
        }
    }

    /// Marks an additional PID (e.g., focused terminal) as protected.
    pub fn with_focused_pid(mut self, pid: Option<u32>) -> Self {
        self.inner = self.inner.with_focused_pid(pid);
        self
    }

    /// Marks an additional process name as protected.
    pub fn protect_comm(&mut self, comm: impl Into<String>) {
        self.extra_protected.insert(comm.into());
    }

    /// Returns `Ok(())` if `candidate` may be restrained for `action`, or `Err(ProtectionError)` if protected.
    pub fn check_candidate(
        &self,
        action: &str,
        candidate: &ProcessCandidate,
    ) -> Result<(), ProtectionError> {
        if let Some(reason) =
            self.inner
                .protection_reason(candidate.pid, &candidate.comm, &candidate.cgroup_path)
        {
            return Err(ProtectionError::ProtectedTarget {
                action: action.to_string(),
                pid: Some(candidate.pid),
                comm: candidate.comm.clone(),
                reason,
            });
        }
        let comm_base = candidate
            .comm
            .rsplit('/')
            .next()
            .unwrap_or(&candidate.comm)
            .trim();
        if self.extra_protected.contains(comm_base) {
            return Err(ProtectionError::ProtectedTarget {
                action: action.to_string(),
                pid: Some(candidate.pid),
                comm: candidate.comm.clone(),
                reason: format!("'{comm_base}' is in the mandatory macOS desktop allowlist"),
            });
        }
        Ok(())
    }
}

/// Errors returned by macOS process restraint primitives.
#[derive(Debug, Error)]
pub enum RestraintError {
    #[error("refused to restrain protected macOS process: {0}")]
    Protected(#[from] ProtectionError),
    #[error("invalid PID/PGID {0}")]
    InvalidPid(u32),
    #[error("OS restraint call failed for {op} on pid/pgid {target}: {source}")]
    Os {
        op: &'static str,
        target: u32,
        #[source]
        source: std::io::Error,
    },
    #[error("command '{cmd}' exited with status {status}: {stderr}")]
    CommandFailed {
        cmd: &'static str,
        status: i32,
        stderr: String,
    },
}

/// Outcome of a macOS restraint action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestraintOutcome {
    pub pid_or_pgid: u32,
    pub action: String,
    pub comm: String,
}

/// Applies background QoS (`taskpolicy -b -p <pid>`) and `renice` (`+10`) to a non-protected PID.
pub fn apply_taskpolicy_background(
    allowlist: &MacOsProtectedAllowlist,
    candidate: &ProcessCandidate,
    nice_value: i32,
) -> Result<RestraintOutcome, RestraintError> {
    allowlist.check_candidate("taskpolicy_background", candidate)?;
    if candidate.pid == 0 {
        return Err(RestraintError::InvalidPid(candidate.pid));
    }

    #[cfg(target_os = "macos")]
    {
        let out = Command::new("taskpolicy")
            .args(["-b", "-p", &candidate.pid.to_string()])
            .output()
            .map_err(|source| RestraintError::Os {
                op: "taskpolicy -b",
                target: candidate.pid,
                source,
            })?;
        if !out.status.success() {
            return Err(RestraintError::CommandFailed {
                cmd: "taskpolicy",
                status: out.status.code().unwrap_or(-1),
                stderr: String::from_utf8_lossy(&out.stderr).trim().to_string(),
            });
        }

        let clamped_nice = nice_value.clamp(0, 20);
        // SAFETY: `setpriority` with `PRIO_PROCESS` and `pid_t` is standard POSIX.
        let rc = unsafe {
            libc::setpriority(
                libc::PRIO_PROCESS,
                candidate.pid as libc::id_t,
                clamped_nice,
            )
        };
        if rc != 0 {
            return Err(RestraintError::Os {
                op: "setpriority",
                target: candidate.pid,
                source: std::io::Error::last_os_error(),
            });
        }
    }

    #[cfg(not(target_os = "macos"))]
    let _ = nice_value;

    Ok(RestraintOutcome {
        pid_or_pgid: candidate.pid,
        action: format!("taskpolicy_bg_nice_{}", nice_value.clamp(0, 20)),
        comm: candidate.comm.clone(),
    })
}

/// Freezes a process group (`SIGSTOP` to `-pgid`, or single `pid` when `use_process_group = false`).
pub fn freeze_process_group(
    allowlist: &MacOsProtectedAllowlist,
    candidate: &ProcessCandidate,
    pgid: u32,
    use_process_group: bool,
) -> Result<RestraintOutcome, RestraintError> {
    signal_process_or_group(
        allowlist,
        candidate,
        pgid,
        use_process_group,
        libc::SIGSTOP,
        "sigstop",
    )
}

/// Thaws a previously frozen process group (`SIGCONT`).
pub fn thaw_process_group(
    allowlist: &MacOsProtectedAllowlist,
    candidate: &ProcessCandidate,
    pgid: u32,
    use_process_group: bool,
) -> Result<RestraintOutcome, RestraintError> {
    signal_process_or_group(
        allowlist,
        candidate,
        pgid,
        use_process_group,
        libc::SIGCONT,
        "sigcont",
    )
}

fn signal_process_or_group(
    allowlist: &MacOsProtectedAllowlist,
    candidate: &ProcessCandidate,
    pgid: u32,
    use_process_group: bool,
    sig: libc::c_int,
    action_label: &'static str,
) -> Result<RestraintOutcome, RestraintError> {
    allowlist.check_candidate(action_label, candidate)?;
    let target = if use_process_group {
        pgid
    } else {
        candidate.pid
    };
    if target <= 1 {
        return Err(RestraintError::InvalidPid(target));
    }

    let kill_target: libc::pid_t = if use_process_group {
        -(target as libc::pid_t)
    } else {
        target as libc::pid_t
    };

    // SAFETY: `kill` with validated non-system PID/PGID and `SIGSTOP`/`SIGCONT`.
    let rc = unsafe { libc::kill(kill_target, sig) };
    if rc != 0 {
        return Err(RestraintError::Os {
            op: action_label,
            target,
            source: std::io::Error::last_os_error(),
        });
    }

    Ok(RestraintOutcome {
        pid_or_pgid: target,
        action: action_label.to_string(),
        comm: candidate.comm.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(pid: u32, comm: &str) -> ProcessCandidate {
        ProcessCandidate {
            pid,
            comm: comm.to_string(),
            cgroup_path: String::new(),
            total_mem_bytes: 128 * 1024 * 1024,
            oom_score_adj: 0,
        }
    }

    #[test]
    fn refuses_protected_macos_system_and_desktop_processes() {
        let allowlist = MacOsProtectedAllowlist::new(9999);
        for protected in [
            "launchd",
            "WindowServer",
            "Dock",
            "Finder",
            "loginwindow",
            "resource-copd",
            "tmog",
            "iTerm2",
            "/System/Library/CoreServices/Dock.app/Contents/MacOS/Dock",
        ] {
            let c = candidate(4242, protected);
            assert!(
                allowlist.check_candidate("freeze", &c).is_err(),
                "expected {protected} to be protected"
            );
            assert!(matches!(
                freeze_process_group(&allowlist, &c, 4242, true),
                Err(RestraintError::Protected(_))
            ));
            assert!(matches!(
                apply_taskpolicy_background(&allowlist, &c, 10),
                Err(RestraintError::Protected(_))
            ));
        }
    }

    #[test]
    fn allows_unprotected_worker_candidate() {
        let allowlist = MacOsProtectedAllowlist::new(9999);
        let worker = candidate(55555, "rustc");
        assert!(allowlist.check_candidate("freeze", &worker).is_ok());
    }
}

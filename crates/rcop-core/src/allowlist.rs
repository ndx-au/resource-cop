//! Protected desktop/session allowlist and fail-closed L3 target selector.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Non-negotiable protected desktop/session process names (AGENTS.md Invariant 2).
pub const DEFAULT_PROTECTED_COMMS: &[&str] = &[
    "systemd",
    "resource-copd",
    "gnome-shell",
    "Xwayland",
    "mutter",
    "pipewire",
    "dbus-daemon",
    "sshd",
    "NetworkManager",
    "tmog",
];

/// Error returned when an enforcement action targets a protected PID, process, or cgroup.
#[derive(Debug, Error, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProtectionError {
    #[error("refused to {action} protected target (pid={pid:?}, comm='{comm}'): {reason}")]
    ProtectedTarget {
        action: String,
        pid: Option<u32>,
        comm: String,
        reason: String,
    },

    #[error("no eligible unprotected L3 termination target found")]
    NoEligibleTarget,
}

/// Candidate process evaluated for L2/L3 containment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessCandidate {
    pub pid: u32,
    pub comm: String,
    pub cgroup_path: String,
    pub total_mem_bytes: u64,
    pub oom_score_adj: i32,
}

/// Fail-closed allowlist protecting critical desktop, session, and user-specified processes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtectedAllowlist {
    self_pid: u32,
    focused_pid: Option<u32>,
    focused_cgroup: Option<String>,
    user_protected_comms: Vec<String>,
    user_protected_cgroups: Vec<String>,
}

impl ProtectedAllowlist {
    /// Creates an allowlist with mandatory desktop/session defaults and `self_pid` protection.
    pub fn new(self_pid: u32) -> Self {
        Self {
            self_pid,
            focused_pid: None,
            focused_cgroup: None,
            user_protected_comms: Vec::new(),
            user_protected_cgroups: Vec::new(),
        }
    }

    pub fn with_focused_pid(mut self, pid: Option<u32>) -> Self {
        self.focused_pid = pid;
        self
    }

    pub fn with_focused_cgroup(mut self, cgroup: Option<String>) -> Self {
        self.focused_cgroup = cgroup;
        self
    }

    pub fn with_user_comms(mut self, comms: Vec<String>) -> Self {
        self.user_protected_comms = comms;
        self
    }

    pub fn with_user_cgroups(mut self, cgroups: Vec<String>) -> Self {
        self.user_protected_cgroups = cgroups;
        self
    }

    /// Returns `Some(reason)` if the process is protected, or `None` if unprotected.
    pub fn protection_reason(&self, pid: u32, comm: &str, cgroup_path: &str) -> Option<String> {
        if pid <= 1 {
            return Some(format!("kernel/init PID {pid} is always protected"));
        }
        if pid == self.self_pid {
            return Some("resource-copd self-PID is always protected".to_string());
        }
        if self.focused_pid == Some(pid) {
            return Some("active focused terminal/window PID is protected".to_string());
        }

        let normalized_comm = comm.trim();
        for &default_name in DEFAULT_PROTECTED_COMMS {
            if normalized_comm == default_name {
                return Some(format!(
                    "'{default_name}' is in the mandatory desktop allowlist"
                ));
            }
        }
        for custom in &self.user_protected_comms {
            if !custom.is_empty() && normalized_comm == custom {
                return Some(format!("'{custom}' is in the user allowlist"));
            }
        }

        if !cgroup_path.is_empty() {
            if let Some(ref focused_cg) = self.focused_cgroup {
                if !focused_cg.is_empty() && cgroup_path == focused_cg {
                    return Some("active focused terminal/window cgroup is protected".to_string());
                }
            }
            if cgroup_path == "/init.scope"
                || cgroup_path.contains("/system.slice/dbus")
                || cgroup_path.contains("/system.slice/ssh")
                || cgroup_path.contains("/system.slice/NetworkManager")
                || cgroup_path.contains("/resource-copd.service")
            {
                return Some(format!(
                    "cgroup '{cgroup_path}' is a protected system scope"
                ));
            }
            for custom_cg in &self.user_protected_cgroups {
                if !custom_cg.is_empty() && cgroup_path.contains(custom_cg) {
                    return Some(format!("cgroup matches user allowlist '{custom_cg}'"));
                }
            }
        }

        None
    }

    /// Returns `true` if the target is protected from throttling, freezing, or termination.
    pub fn is_protected(&self, pid: u32, comm: &str, cgroup_path: &str) -> bool {
        self.protection_reason(pid, comm, cgroup_path).is_some()
    }

    /// Fail-closed check for a specific PID/comm/cgroup before any enforcement action.
    pub fn check_target(
        &self,
        action: &str,
        pid: u32,
        comm: &str,
        cgroup_path: &str,
    ) -> Result<(), ProtectionError> {
        if let Some(reason) = self.protection_reason(pid, comm, cgroup_path) {
            return Err(ProtectionError::ProtectedTarget {
                action: action.to_string(),
                pid: Some(pid),
                comm: comm.to_string(),
                reason,
            });
        }
        Ok(())
    }

    /// Selects the highest-memory unprotected candidate for L3 surgical termination.
    ///
    /// Fails closed with [`ProtectionError::NoEligibleTarget`] if no unprotected candidate exists.
    pub fn select_l3_target<'a>(
        &self,
        candidates: &'a [ProcessCandidate],
    ) -> Result<&'a ProcessCandidate, ProtectionError> {
        candidates
            .iter()
            .filter(|c| !self.is_protected(c.pid, &c.comm, &c.cgroup_path))
            .max_by_key(|c| c.total_mem_bytes)
            .ok_or(ProtectionError::NoEligibleTarget)
    }

    /// Validates an explicitly supplied PID for L3 termination (fail-closed known-bad control 4b).
    pub fn validate_explicit_l3_target(
        &self,
        candidate: &ProcessCandidate,
    ) -> Result<(), ProtectionError> {
        self.check_target(
            "terminate",
            candidate.pid,
            &candidate.comm,
            &candidate.cgroup_path,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_protected_processes_and_focused_terminal_are_never_targeted() {
        let allowlist = ProtectedAllowlist::new(4242)
            .with_focused_pid(Some(9001))
            .with_user_comms(vec!["custom-db".to_string()]);

        for &name in DEFAULT_PROTECTED_COMMS {
            assert!(
                allowlist.is_protected(5000, name, "/user.slice/app.scope"),
                "{name} must be protected"
            );
        }

        assert!(allowlist.is_protected(1, "init", "/init.scope"));
        assert!(allowlist.is_protected(4242, "other", "/user.slice/rcop.scope"));
        assert!(allowlist.is_protected(9001, "bash", "/user.slice/pty.scope"));
        assert!(allowlist.is_protected(7777, "custom-db", "/user.slice/db.scope"));
        assert!(!allowlist.is_protected(8888, "memhog", "/user.slice/memhog.scope"));
    }

    #[test]
    fn known_bad_4b_feeding_protected_pid_into_l3_selector_fails_closed() {
        let allowlist = ProtectedAllowlist::new(4242);
        let protected_self = ProcessCandidate {
            pid: 4242,
            comm: "resource-copd".to_string(),
            cgroup_path: "/user.slice/resource-copd.service".to_string(),
            total_mem_bytes: 8 * 1024 * 1024,
            oom_score_adj: -1000,
        };
        let protected_gnome = ProcessCandidate {
            pid: 1200,
            comm: "gnome-shell".to_string(),
            cgroup_path: "/user.slice/org.gnome.Shell.service".to_string(),
            total_mem_bytes: 2 * 1024 * 1024 * 1024,
            oom_score_adj: 0,
        };

        let err_self = allowlist
            .validate_explicit_l3_target(&protected_self)
            .expect_err("self PID must fail closed");
        assert!(matches!(err_self, ProtectionError::ProtectedTarget { .. }));

        let err_gnome = allowlist
            .validate_explicit_l3_target(&protected_gnome)
            .expect_err("gnome-shell must fail closed");
        assert!(matches!(err_gnome, ProtectionError::ProtectedTarget { .. }));

        // If candidate list only contains protected processes, select_l3_target also fails closed.
        let list = vec![protected_self, protected_gnome];
        assert_eq!(
            allowlist.select_l3_target(&list),
            Err(ProtectionError::NoEligibleTarget)
        );
    }
}

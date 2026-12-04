use std::path::Path;

use serde::{Deserialize, Serialize};

/// Scoped PolicyKit action identifiers defined in `packaging/polkit/au.ndx.resource-cop.policy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PolkitAction {
    RemediateSysctl,
    RemediateDocker,
    RemediateSystemdSlice,
    RemediateTmpMount,
    AuditFix,
}

impl PolkitAction {
    pub const ALL: &'static [PolkitAction] = &[
        PolkitAction::RemediateSysctl,
        PolkitAction::RemediateDocker,
        PolkitAction::RemediateSystemdSlice,
        PolkitAction::RemediateTmpMount,
        PolkitAction::AuditFix,
    ];

    /// Returns the PolicyKit action ID.
    pub fn action_id(self) -> &'static str {
        match self {
            Self::RemediateSysctl => "au.ndx.resource-cop.remediate-sysctl",
            Self::RemediateDocker => "au.ndx.resource-cop.remediate-docker",
            Self::RemediateSystemdSlice => "au.ndx.resource-cop.remediate-systemd-slice",
            Self::RemediateTmpMount => "au.ndx.resource-cop.remediate-tmp-mount",
            Self::AuditFix => "au.ndx.resource-cop.audit-fix",
        }
    }

    /// Returns the privileged system path governed by this action.
    pub fn target_path(self) -> &'static str {
        match self {
            Self::RemediateSysctl => "/etc/sysctl.d/99-resource-cop.conf",
            Self::RemediateDocker => "/etc/docker/daemon.json",
            Self::RemediateSystemdSlice => "/etc/systemd/system/workstation-containers.slice",
            Self::RemediateTmpMount => "/etc/systemd/system/tmp.mount.d/99-resource-cop.conf",
            Self::AuditFix => "/etc/resource-cop/",
        }
    }

    /// Returns the non-shell `rcop` subcommand arguments for this scoped remediation.
    pub fn rcop_args(self) -> &'static [&'static str] {
        match self {
            Self::RemediateSysctl => &["audit", "--fix", "--check", "vm_swappiness"],
            Self::RemediateDocker => &["audit", "--fix", "--check", "docker_daemon"],
            Self::RemediateSystemdSlice => {
                &["audit", "--fix", "--check", "workstation_containers_slice"]
            }
            Self::RemediateTmpMount => &["audit", "--fix", "--check", "tmp_mount_cap"],
            Self::AuditFix => &["audit", "--fix"],
        }
    }

    /// Maps an `AuditReport` finding ID to its corresponding scoped Polkit action, if privileged.
    pub fn from_finding_id(finding_id: &str) -> Option<Self> {
        match finding_id {
            "vm_swappiness" => Some(Self::RemediateSysctl),
            "docker_daemon" | "docker_slice" => Some(Self::RemediateDocker),
            "workstation_containers_slice" => Some(Self::RemediateSystemdSlice),
            "tmp_mount_cap" | "tmpfs_cap" => Some(Self::RemediateTmpMount),
            _ => None,
        }
    }
}

/// Builds a non-shell `pkexec` argument vector invoking `rcop_bin` directly.
pub fn build_pkexec_args(rcop_bin: &Path, action: PolkitAction) -> Vec<String> {
    let mut args = Vec::with_capacity(1 + action.rcop_args().len());
    args.push(rcop_bin.display().to_string());
    for arg in action.rcop_args() {
        args.push((*arg).to_string());
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    const POLICY_XML: &str = include_str!("../../../packaging/polkit/au.ndx.resource-cop.policy");

    #[test]
    fn policy_xml_contains_all_actions_and_no_shell() {
        assert!(POLICY_XML.contains("<policyconfig>"));
        assert!(POLICY_XML.contains("</policyconfig>"));
        assert!(POLICY_XML.contains("policyconfig.dtd"));

        for action in PolkitAction::ALL {
            let id_attr = format!("id=\"{}\"", action.action_id());
            assert!(
                POLICY_XML.contains(&id_attr),
                "missing action ID {} in policy XML",
                action.action_id()
            );
        }

        // Security invariant: never authorize unrestricted shells in Polkit policy.
        assert!(!POLICY_XML.contains("/bin/sh"));
        assert!(!POLICY_XML.contains("/bin/bash"));
        assert!(!POLICY_XML.contains("/usr/bin/sh"));
        assert!(!POLICY_XML.contains("/usr/bin/bash"));
    }

    #[test]
    fn pkexec_args_never_invoke_shell() {
        let args = build_pkexec_args(Path::new("/usr/bin/rcop"), PolkitAction::RemediateSysctl);
        assert_eq!(
            args,
            vec![
                "/usr/bin/rcop",
                "audit",
                "--fix",
                "--check",
                "vm_swappiness"
            ]
        );
    }
}

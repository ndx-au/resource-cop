//! macOS `launchd` LaunchAgent / LaunchDaemon plist generation and `--dry-run` install/uninstall.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use rcop_core::CoreError;

/// Reverse-DNS `launchd` service label for `resource-copd`.
pub const LAUNCHD_LABEL: &str = "au.ndx.resource-copd";

/// Whether to target a per-user `LaunchAgent` or system-wide `LaunchDaemon`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaunchdScope {
    LaunchAgent,
    LaunchDaemon,
}

impl LaunchdScope {
    /// Default target plist path for this scope.
    pub fn default_plist_path(&self, home_dir: Option<&Path>) -> PathBuf {
        match self {
            Self::LaunchAgent => {
                let base = home_dir
                    .map(Path::to_path_buf)
                    .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
                    .unwrap_or_else(|| PathBuf::from("/tmp"));
                base.join("Library/LaunchAgents")
                    .join(format!("{LAUNCHD_LABEL}.plist"))
            }
            Self::LaunchDaemon => {
                PathBuf::from("/Library/LaunchDaemons").join(format!("{LAUNCHD_LABEL}.plist"))
            }
        }
    }
}

/// Action result for `launchd` plist install/uninstall operations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchdOperation {
    pub scope: LaunchdScope,
    pub plist_path: PathBuf,
    pub dry_run: bool,
    pub changed: bool,
    pub plist_xml: Option<String>,
    pub note: String,
}

/// Renders a valid XML `launchd` property list for `resource-copd`.
pub fn render_launchd_plist(scope: LaunchdScope, daemon_bin: &Path, log_dir: &Path) -> String {
    let mut args = vec![daemon_bin.display().to_string()];
    if scope == LaunchdScope::LaunchDaemon {
        args.push("--system".to_string());
    }
    let args_xml: String = args
        .iter()
        .map(|a| format!("        <string>{}</string>", xml_escape(a)))
        .collect::<Vec<_>>()
        .join("\n");

    let stdout_log = log_dir.join("resource-copd.stdout.log");
    let stderr_log = log_dir.join("resource-copd.stderr.log");

    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{label}</string>
    <key>ProgramArguments</key>
    <array>
{args_xml}
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
    <key>ProcessType</key>
    <string>Interactive</string>
    <key>StandardOutPath</key>
    <string>{stdout}</string>
    <key>StandardErrorPath</key>
    <string>{stderr}</string>
</dict>
</plist>
"#,
        label = LAUNCHD_LABEL,
        args_xml = args_xml,
        stdout = xml_escape(&stdout_log.display().to_string()),
        stderr = xml_escape(&stderr_log.display().to_string()),
    )
}

/// Installs (or previews with `dry_run = true`) the `launchd` plist at `plist_path`.
pub fn install_launchd_plist(
    scope: LaunchdScope,
    plist_path: &Path,
    daemon_bin: &Path,
    log_dir: &Path,
    dry_run: bool,
) -> Result<LaunchdOperation, CoreError> {
    let xml = render_launchd_plist(scope, daemon_bin, log_dir);
    if dry_run {
        return Ok(LaunchdOperation {
            scope,
            plist_path: plist_path.to_path_buf(),
            dry_run: true,
            changed: false,
            plist_xml: Some(xml),
            note: format!(
                "dry-run: would write {} ({} bytes)",
                plist_path.display(),
                0
            ),
        });
    }

    if let Some(parent) = plist_path.parent() {
        fs::create_dir_all(parent).map_err(|source| CoreError::Io {
            path: parent.display().to_string(),
            source,
        })?;
    }
    fs::write(plist_path, &xml).map_err(|source| CoreError::Io {
        path: plist_path.display().to_string(),
        source,
    })?;

    Ok(LaunchdOperation {
        scope,
        plist_path: plist_path.to_path_buf(),
        dry_run: false,
        changed: true,
        plist_xml: Some(xml),
        note: format!("wrote {}", plist_path.display()),
    })
}

/// Uninstalls (or previews with `dry_run = true`) the `launchd` plist at `plist_path`.
pub fn uninstall_launchd_plist(
    scope: LaunchdScope,
    plist_path: &Path,
    dry_run: bool,
) -> Result<LaunchdOperation, CoreError> {
    let exists = plist_path.exists();
    if dry_run {
        return Ok(LaunchdOperation {
            scope,
            plist_path: plist_path.to_path_buf(),
            dry_run: true,
            changed: false,
            plist_xml: None,
            note: if exists {
                format!("dry-run: would remove {}", plist_path.display())
            } else {
                format!("dry-run: {} not present", plist_path.display())
            },
        });
    }

    if exists {
        fs::remove_file(plist_path).map_err(|source| CoreError::Io {
            path: plist_path.display().to_string(),
            source,
        })?;
    }

    Ok(LaunchdOperation {
        scope,
        plist_path: plist_path.to_path_buf(),
        dry_run: false,
        changed: exists,
        plist_xml: None,
        note: if exists {
            format!("removed {}", plist_path.display())
        } else {
            format!("{} was not present", plist_path.display())
        },
    })
}

fn xml_escape(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_valid_launchd_agent_and_daemon_plists() {
        let agent_xml = render_launchd_plist(
            LaunchdScope::LaunchAgent,
            Path::new("/usr/local/bin/resource-copd"),
            Path::new("/tmp"),
        );
        assert!(agent_xml.contains("<string>au.ndx.resource-copd</string>"));
        assert!(agent_xml.contains("<string>/usr/local/bin/resource-copd</string>"));
        assert!(!agent_xml.contains("--system"));

        let daemon_xml = render_launchd_plist(
            LaunchdScope::LaunchDaemon,
            Path::new("/usr/local/bin/resource-copd"),
            Path::new("/var/log"),
        );
        assert!(daemon_xml.contains("<string>--system</string>"));
        assert!(daemon_xml.contains("<!DOCTYPE plist"));
    }

    #[test]
    fn dry_run_install_and_uninstall_do_not_mutate_filesystem() {
        let dir = tempfile::tempdir().expect("tempdir");
        let plist = dir.path().join("au.ndx.resource-copd.plist");

        let op = install_launchd_plist(
            LaunchdScope::LaunchAgent,
            &plist,
            Path::new("/usr/local/bin/resource-copd"),
            dir.path(),
            true,
        )
        .expect("dry-run install");
        assert!(op.dry_run);
        assert!(!op.changed);
        assert!(!plist.exists());

        let op_real = install_launchd_plist(
            LaunchdScope::LaunchAgent,
            &plist,
            Path::new("/usr/local/bin/resource-copd"),
            dir.path(),
            false,
        )
        .expect("real install");
        assert!(op_real.changed);
        assert!(plist.exists());

        let op_rm_dry =
            uninstall_launchd_plist(LaunchdScope::LaunchAgent, &plist, true).expect("dry-run rm");
        assert!(!op_rm_dry.changed);
        assert!(plist.exists());

        let op_rm =
            uninstall_launchd_plist(LaunchdScope::LaunchAgent, &plist, false).expect("real rm");
        assert!(op_rm.changed);
        assert!(!plist.exists());
    }
}

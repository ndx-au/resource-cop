use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use serde::Serialize;

const SYSTEM_SERVICE: &str = include_str!("../../../packaging/systemd/resource-copd.service");
const USER_SERVICE: &str = include_str!("../../../packaging/systemd/resource-copd-user.service");
const CONTAINERS_SLICE: &str =
    include_str!("../../../packaging/systemd/workstation-containers.slice");
const BUILDS_SLICE: &str = include_str!("../../../packaging/systemd/rcop-builds.slice");
const AI_LOCAL_SLICE: &str = include_str!("../../../packaging/systemd/rcop-ai-local.slice");
const POLKIT_POLICY: &str = include_str!("../../../packaging/polkit/au.ndx.resource-cop.policy");

const DEFAULT_SYSTEM_CONFIG: &str = "\
# Resource Cop System Guard configuration
profile = \"balanced\"
";

#[derive(Debug, Clone, Serialize)]
pub struct InstallAction {
    pub action: String,
    pub path: String,
    pub applied: bool,
}

#[derive(Debug, Serialize)]
pub struct InstallReport {
    pub schema_version: u32,
    pub operation: String,
    pub dry_run: bool,
    pub root: String,
    pub actions: Vec<InstallAction>,
    pub systemctl_commands: Vec<String>,
    pub systemctl_executed: bool,
}

struct ManagedFile {
    rel_path: &'static str,
    content: &'static str,
}

const MANAGED_FILES: &[ManagedFile] = &[
    ManagedFile {
        rel_path: "etc/systemd/system/resource-copd.service",
        content: SYSTEM_SERVICE,
    },
    ManagedFile {
        rel_path: "etc/systemd/user/resource-copd-user.service",
        content: USER_SERVICE,
    },
    ManagedFile {
        rel_path: "etc/systemd/system/workstation-containers.slice",
        content: CONTAINERS_SLICE,
    },
    ManagedFile {
        rel_path: "etc/systemd/system/rcop-builds.slice",
        content: BUILDS_SLICE,
    },
    ManagedFile {
        rel_path: "etc/systemd/system/rcop-ai-local.slice",
        content: AI_LOCAL_SLICE,
    },
    ManagedFile {
        rel_path: "usr/share/polkit-1/actions/au.ndx.resource-cop.policy",
        content: POLKIT_POLICY,
    },
    ManagedFile {
        rel_path: "etc/resource-cop/config.toml",
        content: DEFAULT_SYSTEM_CONFIG,
    },
];

pub fn execute_install_system(dry_run: bool, root: Option<PathBuf>, json: bool) -> ExitCode {
    let root_dir = root.unwrap_or_else(|| PathBuf::from("/"));
    let mut actions = Vec::with_capacity(MANAGED_FILES.len());

    for item in MANAGED_FILES {
        let dest = root_dir.join(item.rel_path);
        let mut applied = false;
        if !dry_run {
            if let Some(parent) = dest.parent() {
                if let Err(e) = fs::create_dir_all(parent) {
                    return report_io_err(&format!("mkdir {}: {e}", parent.display()), json);
                }
            }
            if let Err(e) = fs::write(&dest, item.content) {
                return report_io_err(&format!("write {}: {e}", dest.display()), json);
            }
            applied = true;
        }
        actions.push(InstallAction {
            action: "write".to_string(),
            path: dest.display().to_string(),
            applied,
        });
    }

    let systemctl_commands = vec![
        "systemctl daemon-reload".to_string(),
        "systemctl enable --now resource-copd.service".to_string(),
    ];
    let mut systemctl_executed = false;
    if !dry_run && root_dir == Path::new("/") && Path::new("/run/systemd/system").exists() {
        let _ = Command::new("systemctl").arg("daemon-reload").status();
        let _ = Command::new("systemctl")
            .args(["enable", "--now", "resource-copd.service"])
            .status();
        systemctl_executed = true;
    }

    let report = InstallReport {
        schema_version: 1,
        operation: "install-system".to_string(),
        dry_run,
        root: root_dir.display().to_string(),
        actions,
        systemctl_commands,
        systemctl_executed,
    };
    print_report(&report, json);
    ExitCode::SUCCESS
}

pub fn execute_uninstall_system(dry_run: bool, root: Option<PathBuf>, json: bool) -> ExitCode {
    let root_dir = root.unwrap_or_else(|| PathBuf::from("/"));
    let systemctl_commands = vec![
        "systemctl disable --now resource-copd.service".to_string(),
        "systemctl daemon-reload".to_string(),
    ];
    let mut systemctl_executed = false;
    if !dry_run && root_dir == Path::new("/") && Path::new("/run/systemd/system").exists() {
        let _ = Command::new("systemctl")
            .args(["disable", "--now", "resource-copd.service"])
            .status();
        let _ = Command::new("systemctl").arg("daemon-reload").status();
        systemctl_executed = true;
    }

    let mut actions = Vec::with_capacity(MANAGED_FILES.len());
    for item in MANAGED_FILES {
        let dest = root_dir.join(item.rel_path);
        let mut applied = false;
        if !dry_run && dest.exists() {
            if let Err(e) = fs::remove_file(&dest) {
                return report_io_err(&format!("remove {}: {e}", dest.display()), json);
            }
            applied = true;
        }
        actions.push(InstallAction {
            action: "remove".to_string(),
            path: dest.display().to_string(),
            applied,
        });
    }

    if !dry_run {
        let cfg_dir = root_dir.join("etc/resource-cop");
        if cfg_dir.is_dir() {
            let _ = fs::remove_dir(&cfg_dir);
        }
    }

    let report = InstallReport {
        schema_version: 1,
        operation: "uninstall-system".to_string(),
        dry_run,
        root: root_dir.display().to_string(),
        actions,
        systemctl_commands,
        systemctl_executed,
    };
    print_report(&report, json);
    ExitCode::SUCCESS
}

fn print_report(report: &InstallReport, json: bool) {
    if json {
        println!("{}", serde_json::to_string_pretty(report).unwrap());
        return;
    }
    println!(
        "{} ({}) root={}",
        report.operation,
        if report.dry_run { "dry-run" } else { "applied" },
        report.root
    );
    for a in &report.actions {
        println!("  [{:<6}] {} (applied={})", a.action, a.path, a.applied);
    }
    for cmd in &report.systemctl_commands {
        println!(
            "  [systemctl] {} (executed={})",
            cmd, report.systemctl_executed
        );
    }
}

fn report_io_err(msg: &str, json: bool) -> ExitCode {
    if json {
        println!(
            "{}",
            serde_json::json!({
                "schema_version": 1,
                "error": msg,
            })
        );
    } else {
        eprintln!("error: {msg}");
    }
    ExitCode::FAILURE
}

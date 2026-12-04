use std::path::PathBuf;
use std::process::ExitCode;

use rcop_core::{AuditSeverity, PlatformBackend};
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
use rcop_linux::audit::{run_audit, AuditRoots};
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
use rcop_linux::LinuxBackend;
#[cfg(target_os = "macos")]
use rcop_macos::audit::{run_macos_container_audit, MacOsAuditRoots};
#[cfg(target_os = "macos")]
use rcop_macos::MacOsBackend;
#[cfg(target_os = "windows")]
use rcop_windows::audit::{run_windows_container_audit, WindowsAuditRoots};
#[cfg(target_os = "windows")]
use rcop_windows::WindowsBackend;

pub struct AuditArgs {
    pub fix: bool,
    pub dry_run: bool,
    pub json: bool,
    pub proc_root: Option<PathBuf>,
    pub sys_root: Option<PathBuf>,
    pub etc_root: Option<PathBuf>,
    pub cargo_config: Option<PathBuf>,
    pub docker_daemon_json: Option<PathBuf>,
}

pub fn execute_audit(args: AuditArgs) -> ExitCode {
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let backend = LinuxBackend::new();
    #[cfg(target_os = "macos")]
    let backend = MacOsBackend::new();
    #[cfg(target_os = "windows")]
    let backend = WindowsBackend::new();
    let hw = match backend.host_hardware() {
        Ok(hw) => hw,
        Err(e) => {
            eprintln!("failed to read host hardware: {e}");
            return ExitCode::FAILURE;
        }
    };

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let report = {
        let mut roots = AuditRoots::default();
        if let Some(p) = args.proc_root {
            roots.proc_root = p;
        }
        if let Some(p) = args.sys_root {
            roots.sys_root = p;
        }
        if let Some(p) = args.etc_root {
            roots.etc_root = p;
        }
        if let Some(p) = args.cargo_config {
            roots.cargo_config_path = Some(p);
        }
        if let Some(p) = args.docker_daemon_json {
            roots.docker_daemon_json_path = Some(p);
        }
        run_audit(&roots, &hw, args.fix, args.dry_run)
    };
    #[cfg(target_os = "macos")]
    let report = {
        let _ = (
            args.proc_root,
            args.sys_root,
            args.etc_root,
            args.cargo_config,
            args.docker_daemon_json,
        );
        run_macos_container_audit(&MacOsAuditRoots::default(), &hw, args.fix, args.dry_run)
    };
    #[cfg(target_os = "windows")]
    let report = {
        let _ = (
            args.proc_root,
            args.sys_root,
            args.etc_root,
            args.cargo_config,
            args.docker_daemon_json,
        );
        run_windows_container_audit(&WindowsAuditRoots::default(), &hw, args.fix, args.dry_run)
    };

    let report = match report {
        Ok(r) => r,
        Err(e) => {
            if args.json {
                println!(
                    "{}",
                    serde_json::json!({
                        "schema_version": 1,
                        "error": e.to_string(),
                    })
                );
            } else {
                eprintln!("audit failed: {e}");
            }
            return ExitCode::FAILURE;
        }
    };

    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).expect("AuditReport serializes")
        );
    } else {
        println!(
            "audit ({}): critical={} | warn={} | ok={}",
            if report.dry_run { "dry-run" } else { "fix" },
            report.critical_count,
            report.warn_count,
            report.ok_count
        );
        for f in &report.findings {
            let tag = match f.severity {
                AuditSeverity::Critical => "CRITICAL",
                AuditSeverity::Warn => "WARN",
                AuditSeverity::Ok => "OK",
            };
            println!(
                "  [{tag:<8}] {}: {} (current: {} | recommended: {})",
                f.id, f.message, f.current_value, f.recommended_value
            );
            if let Some(ref rem) = f.remediation {
                if !rem.diff.is_empty() {
                    println!("{}", rem.diff);
                }
            }
        }
    }

    ExitCode::SUCCESS
}

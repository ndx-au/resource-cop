#[cfg(unix)]
use std::path::Path;
use std::path::PathBuf;
use std::process::ExitCode;
#[cfg(unix)]
use std::time::Duration;

use clap::ValueEnum;
use rcop_core::{aggregate_processes, ProcessGroupBy, ProtectedAllowlist, DEFAULT_MAX_MCP_DUPES};
#[cfg(unix)]
use rcop_linux::cgroup::{EnforcementError, TerminationOutcome};
#[cfg(unix)]
use rcop_linux::processes::{safe_freeze_pid, safe_reap_pid, sample_processes_with_cpu_deltas};
use serde::Serialize;

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum ProcessGroupByArg {
    Signature,
    Cgroup,
    Mcp,
}

impl From<ProcessGroupByArg> for ProcessGroupBy {
    fn from(val: ProcessGroupByArg) -> Self {
        match val {
            ProcessGroupByArg::Signature => Self::Signature,
            ProcessGroupByArg::Cgroup => Self::Cgroup,
            ProcessGroupByArg::Mcp => Self::Mcp,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum ProcessActionArg {
    Freeze,
    Reap,
}

pub struct ProcessesArgs {
    pub group_by: ProcessGroupByArg,
    pub proc_root: Option<PathBuf>,
    pub max_dupes: Option<usize>,
    pub sample_window_ms: u64,
    pub action: Option<ProcessActionArg>,
    pub pid: Option<u32>,
    pub grace_ms: u64,
    pub json: bool,
}

#[derive(Debug, Serialize)]
struct ProcessActionResult {
    schema_version: u32,
    action: &'static str,
    pid: u32,
    allowed: bool,
    outcome: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[cfg(not(unix))]
pub fn execute_processes(args: ProcessesArgs) -> ExitCode {
    let _ = (args.proc_root, args.sample_window_ms, args.grace_ms);
    if let Some(action) = args.action {
        let Some(pid) = args.pid else {
            return print_proc_usage_error(
                "--pid is required when --action is specified",
                args.json,
            );
        };
        #[cfg(target_os = "windows")]
        {
            let allowlist = rcop_windows::restraint::WindowsProtectedAllowlist::default();
            match action {
                ProcessActionArg::Freeze => {
                    match rcop_windows::restraint::live::suspend_process(
                        pid,
                        &pid.to_string(),
                        &allowlist,
                    ) {
                        Ok(()) => {
                            if args.json {
                                println!(
                                    "{}",
                                    serde_json::to_string(&ProcessActionResult {
                                        schema_version: 1,
                                        action: "freeze",
                                        pid,
                                        allowed: true,
                                        outcome: "suspended".to_string(),
                                        error: None,
                                    })
                                    .unwrap()
                                );
                            }
                            return ExitCode::SUCCESS;
                        }
                        Err(e) => return print_proc_error(&e.to_string(), args.json),
                    }
                }
                ProcessActionArg::Reap => {
                    return print_proc_error(
                        "reap via cgroup is Linux-only; use Job Objects or Freeze on Windows",
                        args.json,
                    );
                }
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (action, pid);
            return ExitCode::FAILURE;
        }
    }
    #[cfg(target_os = "windows")]
    {
        let allowlist = ProtectedAllowlist::new(std::process::id());
        let samples = rcop_windows::telemetry::live::sample_windows_processes();
        let deltas = std::collections::HashMap::new();
        let max_dupes = args.max_dupes.unwrap_or(DEFAULT_MAX_MCP_DUPES);
        let report = aggregate_processes(
            &samples,
            &deltas,
            args.group_by.into(),
            max_dupes,
            &allowlist,
        );
        if args.json {
            println!(
                "{}",
                serde_json::to_string_pretty(&report).expect("ProcessReport serializes")
            );
        } else {
            println!(
                "group_by: {} | processes: {} | groups: {}",
                report.group_by, report.total_processes, report.total_groups
            );
        }
    }
    ExitCode::SUCCESS
}

#[cfg(unix)]
pub fn execute_processes(args: ProcessesArgs) -> ExitCode {
    let proc_root = args.proc_root.unwrap_or_else(|| PathBuf::from("/proc"));
    let allowlist = ProtectedAllowlist::new(std::process::id());

    if let Some(action) = args.action {
        let Some(pid) = args.pid else {
            return print_proc_usage_error(
                "--pid is required when --action is specified",
                args.json,
            );
        };
        return handle_action(
            action,
            pid,
            &proc_root,
            &allowlist,
            args.grace_ms,
            args.json,
        );
    }

    let window = Duration::from_millis(args.sample_window_ms);
    let (samples, deltas) = match sample_processes_with_cpu_deltas(&proc_root, window) {
        Ok(res) => res,
        Err(e) => {
            return print_proc_error(&format!("failed to scan processes: {e}"), args.json);
        }
    };

    let max_dupes = args.max_dupes.unwrap_or(DEFAULT_MAX_MCP_DUPES);
    let report = aggregate_processes(
        &samples,
        &deltas,
        args.group_by.into(),
        max_dupes,
        &allowlist,
    );

    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).expect("ProcessReport serializes")
        );
    } else {
        println!(
            "group_by: {} | processes: {} | groups: {} | total_impact: {:.1} MiB | duplicate_mcp: {} | orphans: {}",
            report.group_by,
            report.total_processes,
            report.total_groups,
            report.total_impact_bytes as f64 / (1024.0 * 1024.0),
            report.duplicate_mcp_groups,
            report.orphan_processes
        );
        for g in report.groups.iter().take(20) {
            let rss_mib = g.total_rss_bytes as f64 / (1024.0 * 1024.0);
            let swap_mib = g.total_swap_bytes as f64 / (1024.0 * 1024.0);
            let impact_mib = g.total_impact_bytes as f64 / (1024.0 * 1024.0);
            let flag = if g.duplicate_flagged {
                " [DUPE_MCP]"
            } else if !g.orphan_pids.is_empty() {
                " [ORPHAN]"
            } else if g.protected {
                " [PROTECTED]"
            } else {
                ""
            };
            println!(
                "  {:>3}x  {:>7.1} MiB (RSS {:>6.1} + Swap {:>6.1})  {}{}",
                g.instance_count, impact_mib, rss_mib, swap_mib, g.key, flag
            );
        }
    }

    ExitCode::SUCCESS
}

#[cfg(unix)]
fn handle_action(
    action: ProcessActionArg,
    pid: u32,
    proc_root: &Path,
    allowlist: &ProtectedAllowlist,
    grace_ms: u64,
    json: bool,
) -> ExitCode {
    match action {
        ProcessActionArg::Freeze => match safe_freeze_pid(pid, proc_root, allowlist) {
            Ok(()) => {
                let res = ProcessActionResult {
                    schema_version: 1,
                    action: "freeze",
                    pid,
                    allowed: true,
                    outcome: "frozen".to_string(),
                    error: None,
                };
                if json {
                    println!("{}", serde_json::to_string_pretty(&res).unwrap());
                } else {
                    println!("frozen pid {pid}");
                }
                ExitCode::SUCCESS
            }
            Err(e) => report_action_error("freeze", pid, e, json),
        },
        ProcessActionArg::Reap => {
            match safe_reap_pid(pid, proc_root, allowlist, Duration::from_millis(grace_ms)) {
                Ok(outcome) => {
                    let outcome_str = match outcome {
                        TerminationOutcome::ExitedGracefullyAfterTerm => "exited_after_sigterm",
                        TerminationOutcome::KilledAfterGrace => "killed_after_grace",
                        TerminationOutcome::AlreadyExited => "already_exited",
                    };
                    let res = ProcessActionResult {
                        schema_version: 1,
                        action: "reap",
                        pid,
                        allowed: true,
                        outcome: outcome_str.to_string(),
                        error: None,
                    };
                    if json {
                        println!("{}", serde_json::to_string_pretty(&res).unwrap());
                    } else {
                        println!("reaped pid {pid}: {outcome_str}");
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => report_action_error("reap", pid, e, json),
            }
        }
    }
}

#[cfg(unix)]
fn report_action_error(
    action: &'static str,
    pid: u32,
    err: EnforcementError,
    json: bool,
) -> ExitCode {
    let is_protected = matches!(err, EnforcementError::Protected(_));
    let exit_code = if is_protected {
        ExitCode::from(3)
    } else {
        ExitCode::FAILURE
    };
    if json {
        let res = ProcessActionResult {
            schema_version: 1,
            action,
            pid,
            allowed: false,
            outcome: if is_protected {
                "refused_protected".to_string()
            } else {
                "error".to_string()
            },
            error: Some(err.to_string()),
        };
        println!("{}", serde_json::to_string_pretty(&res).unwrap());
    } else {
        eprintln!("rcop processes --action {action} --pid {pid}: {err}");
    }
    exit_code
}

fn print_proc_usage_error(msg: &str, json: bool) -> ExitCode {
    if json {
        print_proc_error(msg, true)
    } else {
        eprintln!("error: {msg}");
        crate::print_human_usage(
            "processes [--action freeze|reap --pid PID] [--json]",
            "processes --group-by mcp --json",
        );
        ExitCode::FAILURE
    }
}

fn print_proc_error(msg: &str, json: bool) -> ExitCode {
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

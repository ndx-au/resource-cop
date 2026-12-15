mod audit;
mod disk;
#[cfg(target_os = "linux")]
mod incident_history;
mod install;
mod mcp;
mod processes;
mod run;
mod skill;
mod storage;
mod tui;

use std::io::{BufReader, BufWriter};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::ExitCode;

use std::time::{Duration, Instant};

use clap::{CommandFactory, FromArgMatches, Parser, Subcommand, ValueEnum};
use rcop_ipc::mesh::{encode_mesh_summary, map_snapshot_to_mesh_summary};
use rcop_ipc::snapshot::{
    offline_snapshot, snapshot_exit_code, validate_snapshot, SnapshotDocument, SnapshotQuery,
};
use rcop_ipc::{
    read_frame_line, resolve_client_socket_path, write_frame, BudgetKind, BudgetRequest,
    BudgetResult, FreezeThawRequest, FreezeThawResult, IncidentsRequest, IncidentsResult,
    IpcRequest, IpcResponse, LeaseAcquireRequest, LeaseAcquireResult, LeaseAcquireStatus,
    LeaseActionResult, LeaseListResult, LeaseReleaseRequest, LeaseRenewRequest, PingResult,
    RpcMethod, StatusResult, IPC_SCHEMA_VERSION,
};
use serde::de::DeserializeOwned;
use serde::Serialize;

#[derive(Debug, Parser)]
#[command(name = "rcop", version, about = "Workstation resource guard CLI")]
struct Cli {
    /// Optional Unix socket path override.
    #[arg(long, global = true, value_name = "PATH")]
    socket: Option<PathBuf>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Ping the running resource-copd daemon.
    Ping {
        /// Output structured JSON.
        #[arg(long)]
        json: bool,
    },
    /// Query daemon status, active profile, and platform capabilities.
    Status {
        /// Output schema v1 JSON.
        #[arg(long)]
        json: bool,
    },
    /// Print the versioned passive service restart and CPU observation.
    Services {
        /// Output schema v1 JSON.
        #[arg(long, required = true)]
        json: bool,
    },
    /// Print the versioned read-only observation snapshot.
    Snapshot {
        /// Print the schema v1 snapshot document. Required.
        #[arg(long, required = true)]
        json: bool,
        /// Fixture clock in Unix milliseconds. Hidden from operator help.
        #[arg(long, hide = true)]
        as_of_unix_ms: Option<u64>,
    },
    /// Passive local mesh summary export (disabled by default; requires --mesh opt-in).
    Mesh {
        #[command(subcommand)]
        action: MeshCommands,
    },
    /// Admission-control pre-flight check for RAM, disk, and build concurrency.
    Budget {
        #[command(flatten)]
        storage: storage::StorageArgs,
        /// Minimum RAM headroom needed (e.g. 4G, 512M, 2GiB).
        #[arg(long, value_name = "SIZE")]
        need_ram: Option<String>,
        /// Minimum disk headroom needed (e.g. 2G, 500M).
        #[arg(long, value_name = "SIZE")]
        need_disk: Option<String>,
        /// Workload classification.
        #[arg(long, value_enum)]
        kind: Option<CliBudgetKind>,
        /// Output schema v1 JSON.
        #[arg(long)]
        json: bool,
    },
    /// Manage daemon-backed concurrency leases (acquire, renew, release, list).
    Lease {
        #[command(subcommand)]
        action: LeaseCommands,
    },
    /// Atomically freeze an unprotected cgroup scope, slice, or process group.
    Freeze {
        /// Target cgroup path, PID, or process name.
        target: String,
        /// Output schema v1 JSON.
        #[arg(long)]
        json: bool,
    },
    /// Thaw a previously frozen cgroup scope, slice, or process group.
    Thaw {
        /// Target cgroup path, PID, or process name.
        target: String,
        /// Output schema v1 JSON.
        #[arg(long)]
        json: bool,
    },
    /// View containment snapshots or offline Linux observation history.
    Incidents {
        #[cfg(target_os = "linux")]
        #[command(flatten)]
        history: incident_history::Options,
        /// Maximum number of recent incidents to display.
        #[arg(long, default_value_t = 10)]
        last: usize,
        /// Output schema v1 JSON.
        #[arg(long)]
        json: bool,
    },
    /// Execute a command inside an isolated transient cgroup v2 scope with profile limits.
    Run {
        #[command(flatten)]
        storage: storage::StorageArgs,
        /// Workload resource profile.
        #[arg(long, value_enum)]
        profile: run::RunProfile,
        /// MemoryMax override (e.g. 4G, 64M).
        #[arg(long, value_name = "SIZE")]
        ram: Option<String>,
        /// CPUQuota override (e.g. 200%, 400%).
        #[arg(long, value_name = "PCT")]
        cpu: Option<String>,
        /// Acquire and hold the matching concurrency lease before running.
        #[arg(long)]
        wait_lease: bool,
        /// Emit schema v1 JSON telemetry report to stderr.
        #[arg(long)]
        report_json: bool,
        /// Command and arguments to execute.
        #[arg(last = true, required = true)]
        cmd: Vec<String>,
    },
    /// Launch the lightweight emergency Ratatui terminal UI (< 5 MiB RSS).
    Tui {
        /// Polling interval in milliseconds (minimum 200 ms).
        #[arg(long, default_value_t = 1000)]
        interval_ms: u64,
    },
    /// List, aggregate (`VmRSS + VmSwap`), and safely freeze/reap processes and duplicate MCPs.
    Processes {
        /// Grouping mode (`signature`, `cgroup`, or `mcp`).
        #[arg(long, value_enum, default_value_t = processes::ProcessGroupByArg::Signature)]
        group_by: processes::ProcessGroupByArg,
        /// Optional `/proc` root override for testing/fixtures.
        #[arg(long, value_name = "PATH", hide = true)]
        proc_root: Option<PathBuf>,
        /// Duplicate MCP/LSP instance threshold (default: 2).
        #[arg(long)]
        max_dupes: Option<usize>,
        /// CPU sampling window in milliseconds for orphan/idle detection.
        #[arg(long, default_value_t = 80)]
        sample_window_ms: u64,
        /// Optional containment action (`freeze` or `reap`) targeting `--pid`.
        #[arg(long, value_enum)]
        action: Option<processes::ProcessActionArg>,
        /// Target PID for `--action freeze|reap`.
        #[arg(long)]
        pid: Option<u32>,
        /// Grace period in milliseconds before SIGKILL during `--action reap`.
        #[arg(long, default_value_t = 5000)]
        grace_ms: u64,
        /// Output schema v1 JSON.
        #[arg(long)]
        json: bool,
    },
    /// Scan reclaimable caches, RAM-backed mounts, dev artifacts, Docker, and journald.
    Disk {
        #[command(subcommand)]
        action: DiskCommands,
    },
    /// Safely clean allowlisted caches after open-FD and symlink-escape verification (defaults to --dry-run).
    Clean {
        /// Explicit target paths to clean (defaults to scanning allowlisted roots).
        #[arg(long = "path", value_name = "PATH")]
        paths: Vec<PathBuf>,
        /// Additional cache root(s) to scan/allowlist.
        #[arg(long = "cache-root", value_name = "PATH")]
        cache_roots: Vec<PathBuf>,
        /// Developer workspace root(s) to scan/allowlist for regenerable artifacts.
        #[arg(long = "dev-root", value_name = "PATH")]
        dev_roots: Vec<PathBuf>,
        /// Preview deletions without removing any files (default).
        #[arg(long)]
        dry_run: bool,
        /// Restrict cleanup strictly to allowlisted regenerable categories.
        #[arg(long)]
        allowlist_only: bool,
        /// Confirm actual deletion of verified-safe, unopened allowlisted targets.
        #[arg(long)]
        yes: bool,
        /// Output schema v1 JSON.
        #[arg(long)]
        json: bool,
    },
    /// Audit OS and developer toolchain drift (`--fix`, `--dry-run`, `--json`).
    Audit {
        /// Apply recommended remediations with backups (unless `--dry-run` is also passed).
        #[arg(long)]
        fix: bool,
        /// Preview remediation diffs without mutating any files.
        #[arg(long)]
        dry_run: bool,
        /// Output schema v1 JSON.
        #[arg(long)]
        json: bool,
        /// Optional `/proc` root override for testing/fixtures.
        #[arg(long, value_name = "PATH", hide = true)]
        proc_root: Option<PathBuf>,
        /// Optional `/sys` root override for testing/fixtures.
        #[arg(long, value_name = "PATH", hide = true)]
        sys_root: Option<PathBuf>,
        /// Optional `/etc` root override for testing/fixtures.
        #[arg(long, value_name = "PATH", hide = true)]
        etc_root: Option<PathBuf>,
        /// Optional Cargo config path override for testing/fixtures.
        #[arg(long, value_name = "PATH", hide = true)]
        cargo_config: Option<PathBuf>,
        /// Optional Docker daemon.json path override for testing/fixtures.
        #[arg(long, value_name = "PATH", hide = true)]
        docker_daemon_json: Option<PathBuf>,
    },
    /// Manage or install the bundled workstation-agent skill.
    Skill {
        #[command(subcommand)]
        action: SkillCommands,
    },
    /// Run thin stdio JSON-RPC 2.0 MCP server for AI coding agents.
    Mcp,
    /// Install System Guard systemd units, slices, Polkit policy, and default config.
    InstallSystem {
        /// Preview planned file writes and systemctl actions without mutating the filesystem.
        #[arg(long)]
        dry_run: bool,
        /// Optional root prefix for staged/sandboxed installation (default `/`).
        #[arg(long, value_name = "PATH")]
        root: Option<PathBuf>,
        /// Output schema v1 JSON.
        #[arg(long)]
        json: bool,
    },
    /// Uninstall System Guard systemd units, slices, Polkit policy, and system config.
    UninstallSystem {
        /// Preview planned file removals and systemctl actions without mutating the filesystem.
        #[arg(long)]
        dry_run: bool,
        /// Optional root prefix for staged/sandboxed uninstallation (default `/`).
        #[arg(long, value_name = "PATH")]
        root: Option<PathBuf>,
        /// Output schema v1 JSON.
        #[arg(long)]
        json: bool,
    },
    /// Print CLI and IPC schema version information.
    Version {
        /// Output structured JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
enum DiskCommands {
    /// Inventory completed private build outputs without cleanup.
    #[cfg(target_os = "linux")]
    Inventory {
        #[arg(long)]
        destination: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Scan RAM-backed mounts, caches, dev artifacts, Docker, and journald.
    Scan {
        /// Additional cache root(s) to scan.
        #[arg(long = "cache-root", value_name = "PATH")]
        cache_roots: Vec<PathBuf>,
        /// Developer workspace root(s) to scan for regenerable artifacts.
        #[arg(long = "dev-root", value_name = "PATH")]
        dev_roots: Vec<PathBuf>,
        /// Minimum age in seconds for reported entries.
        #[arg(long, default_value_t = 0)]
        min_age_secs: u64,
        /// Output schema v1 JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
enum SkillCommands {
    /// Install the bundled skills/resource-cop/SKILL.md to an agent harness directory.
    Install {
        /// Target harness (agents, claude, codex, cursor, gemini, all) or custom directory path.
        #[arg(long, value_name = "TARGET")]
        target: Option<String>,
        /// Explicit destination directory override (installs to <DIR>/resource-cop/SKILL.md).
        #[arg(long, value_name = "PATH")]
        dir: Option<PathBuf>,
        /// Output schema v1 JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
enum LeaseCommands {
    /// Acquire a concurrency lease for a named slot (e.g. build, docker, heavy-test).
    Acquire {
        #[command(flatten)]
        storage: storage::StorageArgs,
        /// Slot name.
        #[arg(long, default_value = "build")]
        slot: String,
        /// Lease time-to-live (e.g. 15m, 60s, 1h).
        #[arg(long, default_value = "15m")]
        ttl: String,
        /// Human-readable owner label.
        #[arg(long, default_value = "rcop-caller")]
        owner: String,
        /// Holder PID monitored for auto-reap (defaults to parent PID).
        #[arg(long)]
        pid: Option<u32>,
        /// Poll until the lease is granted or --wait-timeout expires.
        #[arg(long)]
        wait: bool,
        /// Maximum time to wait when --wait is passed (e.g. 30s, 2m).
        #[arg(long, default_value = "30s")]
        wait_timeout: String,
        /// Output schema v1 JSON.
        #[arg(long)]
        json: bool,
    },
    /// Renew an existing lease's TTL.
    Renew {
        /// Lease ID to renew.
        #[arg(long)]
        id: String,
        /// New TTL (e.g. 15m, 60s).
        #[arg(long, default_value = "15m")]
        ttl: String,
        /// Output schema v1 JSON.
        #[arg(long)]
        json: bool,
    },
    /// Release an active lease immediately.
    Release {
        /// Lease ID to release.
        #[arg(long)]
        id: String,
        /// Output schema v1 JSON.
        #[arg(long)]
        json: bool,
    },
    /// List active leases.
    List {
        /// Optional slot filter.
        #[arg(long)]
        slot: Option<String>,
        /// Output schema v1 JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliBudgetKind {
    Build,
    Test,
    Container,
    Agent,
}

impl From<CliBudgetKind> for BudgetKind {
    fn from(val: CliBudgetKind) -> Self {
        match val {
            CliBudgetKind::Build => BudgetKind::Build,
            CliBudgetKind::Test => BudgetKind::Test,
            CliBudgetKind::Container => BudgetKind::Container,
            CliBudgetKind::Agent => BudgetKind::Agent,
        }
    }
}

fn main() -> ExitCode {
    let bin_name = invoked_bin_name("rcop");
    let mut cmd = attach_wiki_help(Cli::command());
    if bin_name != "rcop" {
        cmd = cmd.bin_name(&bin_name);
    }
    let matches = match cmd.try_get_matches() {
        Ok(m) => m,
        Err(err) => {
            if matches!(
                err.kind(),
                clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion
            ) {
                let _ = err.print();
                return ExitCode::SUCCESS;
            }
            let code = err.exit_code();
            let _ = err.print();
            let sub = std::env::args().nth(1);
            let sub_ref = sub.as_deref().filter(|s| !s.starts_with('-'));
            let (usage, example) = subcommand_usage_example(sub_ref);
            print_human_usage(usage, example);
            if sub_ref == Some("snapshot") {
                return ExitCode::FAILURE;
            }
            return ExitCode::from(u8::try_from(code).unwrap_or(1).max(1));
        }
    };
    let cli = match Cli::from_arg_matches(&matches) {
        Ok(cli) => cli,
        Err(err) => {
            let code = err.exit_code();
            let _ = err.print();
            let sub = std::env::args().nth(1);
            let sub_ref = sub.as_deref().filter(|s| !s.starts_with('-'));
            let (usage, example) = subcommand_usage_example(sub_ref);
            print_human_usage(usage, example);
            return ExitCode::from(u8::try_from(code).unwrap_or(1).max(1));
        }
    };

    #[cfg(unix)]
    if let Some(json) = match &cli.command {
        Commands::Disk { action } => Some(match action {
            DiskCommands::Scan { json, .. } => json,
            #[cfg(target_os = "linux")]
            DiskCommands::Inventory { json, .. } => json,
        }),
        Commands::Clean { json, .. } => Some(json),
        _ => None,
    } {
        if let Err(msg) = rcop_ipc::check_scan(cli.socket.as_ref()) {
            return print_cli_error(&msg, *json);
        }
    }

    match cli.command {
        Commands::Version { json } => {
            if json {
                let payload = serde_json::json!({
                    "cli_version": env!("CARGO_PKG_VERSION"),
                    "ipc_schema_version": IPC_SCHEMA_VERSION,
                });
                println!("{payload}");
            } else {
                println!(
                    "rcop {} (ipc schema v{})",
                    env!("CARGO_PKG_VERSION"),
                    IPC_SCHEMA_VERSION
                );
            }
            ExitCode::SUCCESS
        }
        Commands::Ping { json } => {
            let sock = match resolve_socket(cli.socket) {
                Ok(p) => p,
                Err(msg) => return print_offline_error(&msg, json),
            };
            match send_rpc::<PingResult>(&sock, RpcMethod::Ping) {
                Ok(res) => {
                    if json {
                        println!("{}", serde_json::to_string(&res).unwrap());
                    } else {
                        println!(
                            "pong (daemon {}, schema v{})",
                            res.daemon_version, res.schema_version
                        );
                    }
                    ExitCode::SUCCESS
                }
                Err(msg) => print_offline_error(&msg, json),
            }
        }
        Commands::Status { json } => {
            let sock = match resolve_socket(cli.socket) {
                Ok(p) => p,
                Err(msg) => return print_offline_error(&msg, json),
            };
            match send_rpc::<StatusResult>(&sock, RpcMethod::Status) {
                Ok(res) => {
                    if json {
                        println!("{}", serde_json::to_string_pretty(&res).unwrap());
                    } else {
                        println!(
                            "resource-copd {} ({:?}, profile: {})",
                            res.daemon_version,
                            res.mode,
                            res.active_profile.as_str()
                        );
                        println!("socket:   {}", res.socket_path);
                        println!(
                            "hardware: {} GiB RAM, {} CPU cores",
                            res.hardware.ram_gib(),
                            res.hardware.cpu_cores
                        );
                        println!("platform: {}", res.capabilities.platform);
                        println!("governor: {:?}", res.governor_level);
                        if let Some(ref tel) = res.telemetry {
                            println!(
                                "memory:   {:.1}% used ({} MiB avail)",
                                tel.memory.used_percent,
                                tel.memory.available_bytes / (1024 * 1024)
                            );
                            if let Some(ref psi) = tel.psi.memory {
                                println!(
                                    "psi-mem:  some avg10={:.2}% full avg10={:.2}%",
                                    psi.some.avg10,
                                    psi.full.map(|f| f.avg10).unwrap_or(0.0)
                                );
                            }
                            if let Some(ref tmp) = tel.tmpfs {
                                println!(
                                    "/tmp:     {:.1}% used ({} MiB avail)",
                                    tmp.used_percent,
                                    tmp.available_bytes / (1024 * 1024)
                                );
                            }
                        }
                        if let Some(ref root) = res.root_fs {
                            println!(
                                "/:        {:.1}% used ({} MiB avail)",
                                root.used_percent,
                                root.available_bytes / (1024 * 1024)
                            );
                        }
                        println!(
                            "leases:   {} active | frozen scopes: {}",
                            res.active_leases.len(),
                            res.active_frozen_scopes
                        );
                        if !res.top_memory_groups.is_empty() {
                            println!("top-mem:");
                            for g in &res.top_memory_groups {
                                println!(
                                    "  - {} ({} procs): {} MiB",
                                    g.name,
                                    g.process_count,
                                    g.total_bytes / (1024 * 1024)
                                );
                            }
                        }
                    }
                    ExitCode::SUCCESS
                }
                Err(msg) => print_offline_error(&msg, json),
            }
        }
        Commands::Services { json } => {
            match resolve_socket(cli.socket).and_then(|sock| {
                send_rpc::<serde_json::Value>(&sock, RpcMethod::ServiceObservation)
            }) {
                Ok(doc) => {
                    println!("{doc}");
                    ExitCode::SUCCESS
                }
                Err(msg) => print_offline_error(&msg, json),
            }
        }
        Commands::Snapshot {
            json,
            as_of_unix_ms,
        } => {
            if !json {
                print_snapshot_usage();
                return ExitCode::FAILURE;
            }
            handle_snapshot(cli.socket, as_of_unix_ms)
        }
        Commands::Mesh { action } => match action {
            MeshCommands::Summary {
                mesh,
                json,
                as_of_unix_ms,
            } => handle_mesh_summary(cli.socket, mesh, json, as_of_unix_ms),
        },
        Commands::Budget {
            storage,
            need_ram,
            need_disk,
            kind,
            json,
        } => {
            let need_ram_bytes = match need_ram.as_deref().map(parse_byte_size).transpose() {
                Ok(v) => v,
                Err(msg) => {
                    return print_cli_usage_error(
                        &msg,
                        "budget [--need-ram SIZE] [--need-disk SIZE] [--kind KIND] [--json]",
                        "budget --need-ram 2G --kind build --json",
                        json,
                    )
                }
            };
            let need_disk_bytes = match need_disk.as_deref().map(parse_byte_size).transpose() {
                Ok(v) => v,
                Err(msg) => {
                    return print_cli_usage_error(
                        &msg,
                        "budget [--need-ram SIZE] [--need-disk SIZE] [--kind KIND] [--json]",
                        "budget --need-disk 1G --kind build --json",
                        json,
                    )
                }
            };
            let sock = match resolve_socket(cli.socket) {
                Ok(p) => p,
                Err(msg) => return print_offline_error(&msg, json),
            };
            let dest = match storage.inspect(need_disk_bytes) {
                Ok(d) => d,
                Err(msg) => return print_cli_error(&msg, json),
            };
            let req_params = BudgetRequest {
                storage: dest.map(|d| d.request),
                need_ram_bytes,
                need_disk_bytes: need_disk_bytes.filter(|_| storage.destination.is_none()),
                kind: kind.map(Into::into),
            };
            match send_rpc_with_params::<BudgetRequest, BudgetResult>(
                &sock,
                RpcMethod::Budget,
                &req_params,
            ) {
                Ok(res) => {
                    if req_params.storage.is_some() && res.storage.is_none() {
                        return print_cli_error("daemon lacks destination admission", json);
                    }
                    if json {
                        println!("{}", serde_json::to_string(&res).unwrap());
                    } else {
                        if let Some(p) = &res.storage {
                            println!("destination={} filesystem={} reserved={} root_reserve={} remaining={}",
                                p.request.destination.display(),p.request.filesystem,p.reserved_bytes,p.root_reserve_bytes,p.remaining_bytes);
                        }
                        println!("decision: {:?} (level: {:?})", res.decision, res.level);
                        println!(
                            "headroom: {} MiB RAM, {} MiB disk",
                            res.headroom_ram_mib, res.headroom_disk_mib
                        );
                        println!(
                            "limits:   jobs={}, memory_max={} MiB, active_leases={}",
                            res.recommended_jobs,
                            res.recommended_memory_max_mib,
                            res.active_leases.len()
                        );
                        if !res.reasons.is_empty() {
                            println!("reasons:  {}", res.reasons.join(", "));
                        }
                    }
                    ExitCode::from(res.decision.exit_code())
                }
                Err(msg) => print_offline_error(&msg, json),
            }
        }
        Commands::Lease { action } => handle_lease_command(cli.socket, action),
        Commands::Freeze { target, json } => {
            handle_freeze_thaw_command(cli.socket, target, true, json)
        }
        Commands::Thaw { target, json } => {
            handle_freeze_thaw_command(cli.socket, target, false, json)
        }
        Commands::Incidents {
            last,
            json,
            #[cfg(target_os = "linux")]
            history,
        } => {
            #[cfg(target_os = "linux")]
            if history.history || history.previous_boot || history.incidents_dir.is_some() {
                return history.show(last, json);
            }
            handle_incidents_command(cli.socket, last, json)
        }
        Commands::Run {
            storage,
            profile,
            ram,
            cpu,
            wait_lease,
            report_json,
            cmd,
        } => run::execute_run(run::RunArgs {
            storage,
            socket: cli.socket,
            profile,
            ram,
            cpu,
            wait_lease,
            report_json,
            cmd,
        }),
        Commands::Processes {
            group_by,
            proc_root,
            max_dupes,
            sample_window_ms,
            action,
            pid,
            grace_ms,
            json,
        } => processes::execute_processes(processes::ProcessesArgs {
            group_by,
            proc_root,
            max_dupes,
            sample_window_ms,
            action,
            pid,
            grace_ms,
            json,
        }),
        Commands::Disk { action } => match action {
            #[cfg(target_os = "linux")]
            DiskCommands::Inventory { destination, json } => {
                disk::execute_inventory(&destination, json)
            }
            DiskCommands::Scan {
                cache_roots,
                dev_roots,
                min_age_secs,
                json,
            } => disk::execute_disk_scan(disk::DiskScanArgs {
                cache_roots,
                dev_roots,
                min_age_secs,
                json,
            }),
        },
        Commands::Clean {
            paths,
            cache_roots,
            dev_roots,
            dry_run,
            allowlist_only,
            yes,
            json,
        } => disk::execute_clean(disk::CleanArgs {
            paths,
            cache_roots,
            dev_roots,
            dry_run,
            allowlist_only,
            yes,
            json,
        }),
        Commands::Audit {
            fix,
            dry_run,
            json,
            proc_root,
            sys_root,
            etc_root,
            cargo_config,
            docker_daemon_json,
        } => audit::execute_audit(audit::AuditArgs {
            fix,
            dry_run,
            json,
            proc_root,
            sys_root,
            etc_root,
            cargo_config,
            docker_daemon_json,
        }),
        Commands::Tui { interval_ms } => tui::run_tui(cli.socket, interval_ms),
        Commands::Mcp => mcp::run_mcp(cli.socket),
        Commands::InstallSystem {
            dry_run,
            root,
            json,
        } => install::execute_install_system(dry_run, root, json),
        Commands::UninstallSystem {
            dry_run,
            root,
            json,
        } => install::execute_uninstall_system(dry_run, root, json),
        Commands::Skill { action } => match action {
            SkillCommands::Install { target, dir, json } => {
                skill::execute_skill_install(target, dir, json)
            }
        },
    }
}

fn handle_freeze_thaw_command(
    socket_override: Option<PathBuf>,
    target: String,
    is_freeze: bool,
    json: bool,
) -> ExitCode {
    let sock = match resolve_socket(socket_override) {
        Ok(p) => p,
        Err(msg) => return print_offline_error(&msg, json),
    };
    let method = if is_freeze {
        RpcMethod::Freeze
    } else {
        RpcMethod::Thaw
    };
    let req = FreezeThawRequest { target };
    match send_rpc_with_params::<FreezeThawRequest, FreezeThawResult>(&sock, method, &req) {
        Ok(res) => {
            if json {
                println!("{}", serde_json::to_string(&res).unwrap());
            } else if res.ok {
                println!(
                    "{} ok: {} ({})",
                    res.action, res.target, res.resolved_cgroup
                );
            } else {
                eprintln!(
                    "error ({}): {}",
                    res.action,
                    res.message.as_deref().unwrap_or("failed")
                );
            }
            if res.ok {
                ExitCode::SUCCESS
            } else if res.protected_rejected {
                ExitCode::from(3)
            } else {
                ExitCode::FAILURE
            }
        }
        Err(msg) => print_offline_error(&msg, json),
    }
}

fn handle_incidents_command(socket_override: Option<PathBuf>, last: usize, json: bool) -> ExitCode {
    let sock = match resolve_socket(socket_override) {
        Ok(p) => p,
        Err(msg) => return print_offline_error(&msg, json),
    };
    let req = IncidentsRequest { last };
    match send_rpc_with_params::<IncidentsRequest, IncidentsResult>(
        &sock,
        RpcMethod::Incidents,
        &req,
    ) {
        Ok(res) => {
            if json {
                println!("{}", serde_json::to_string(&res).unwrap());
            } else if res.incidents.is_empty() {
                println!("no recorded incidents");
            } else {
                for inc in &res.incidents {
                    println!(
                        "{}  level={}  action={}  target={}  trigger={}",
                        inc.timestamp_unix_ms, inc.level, inc.action, inc.target, inc.trigger
                    );
                }
            }
            ExitCode::SUCCESS
        }
        Err(msg) => print_offline_error(&msg, json),
    }
}

fn handle_lease_command(socket_override: Option<PathBuf>, action: LeaseCommands) -> ExitCode {
    match action {
        LeaseCommands::Acquire {
            storage,
            slot,
            ttl,
            owner,
            pid,
            wait,
            wait_timeout,
            json,
        } => {
            let ttl_s = match parse_duration_secs(&ttl) {
                Ok(s) => s,
                Err(msg) => {
                    return print_cli_usage_error(
                        &msg,
                        "lease acquire [--slot SLOT] [--ttl DUR] [--json]",
                        "lease acquire --slot build --ttl 15m --json",
                        json,
                    )
                }
            };
            let wait_secs = match parse_duration_secs(&wait_timeout) {
                Ok(s) => s,
                Err(msg) => {
                    return print_cli_usage_error(
                        &msg,
                        "lease acquire [--slot SLOT] [--wait] [--wait-timeout DUR] [--json]",
                        "lease acquire --slot build --wait --wait-timeout 30s --json",
                        json,
                    )
                }
            };
            let sock = match resolve_socket(socket_override) {
                Ok(p) => p,
                Err(msg) => return print_offline_error(&msg, json),
            };
            #[cfg(unix)]
            let holder_pid = pid.unwrap_or_else(std::os::unix::process::parent_id);
            #[cfg(not(unix))]
            let holder_pid = pid.unwrap_or_else(std::process::id);
            let mut req = LeaseAcquireRequest {
                storage: None,
                slot,
                owner,
                pid: holder_pid,
                ttl_s,
            };
            let deadline = Instant::now() + Duration::from_secs(wait_secs);
            loop {
                req.storage = match storage.inspect(None) {
                    Ok(d) => d.map(|d| d.request),
                    Err(msg) => return print_cli_error(&msg, json),
                };
                match send_rpc_with_params::<LeaseAcquireRequest, LeaseAcquireResult>(
                    &sock,
                    RpcMethod::LeaseAcquire,
                    &req,
                ) {
                    Ok(res) => match res.status {
                        LeaseAcquireStatus::Granted => {
                            if req.storage.is_some() && res.storage.is_none() {
                                if let Some(l) = res.lease {
                                    let _ = send_rpc_with_params::<_, LeaseActionResult>(
                                        &sock,
                                        RpcMethod::LeaseRelease,
                                        &LeaseReleaseRequest { id: l.id },
                                    );
                                }
                                return print_cli_error("daemon lacks destination admission", json);
                            }
                            if json {
                                println!("{}", serde_json::to_string(&res).unwrap());
                            } else if let Some(ref l) = res.lease {
                                println!(
                                    "granted lease {} (slot={}, owner={}, pid={}, ttl={}s)",
                                    l.id, l.slot, l.owner, l.pid, l.ttl_s
                                );
                            }
                            return ExitCode::SUCCESS;
                        }
                        LeaseAcquireStatus::DeniedStorage => {
                            if json {
                                println!("{}", serde_json::to_string(&res).unwrap());
                            } else {
                                eprintln!(
                                    "denied: {}",
                                    res.storage.and_then(|s| s.reason).unwrap_or_default()
                                );
                            }
                            return ExitCode::from(3);
                        }
                        LeaseAcquireStatus::DeferredIo => {
                            let Some(io) = res.io.as_ref() else {
                                return print_cli_error("missing storage contention details", json);
                            };
                            if !wait || Instant::now() >= deadline {
                                if json {
                                    println!("{}", serde_json::to_string(&res).unwrap());
                                } else {
                                    eprintln!("{}: retry after {} ms", io.reason, io.retry_ms);
                                }
                                return ExitCode::from(if wait { 2 } else { 3 });
                            }
                            std::thread::sleep(Duration::from_millis(io.retry_ms.clamp(50, 1000)));
                        }
                        LeaseAcquireStatus::DeniedSlotFull => {
                            if !wait {
                                if json {
                                    println!("{}", serde_json::to_string(&res).unwrap());
                                } else {
                                    eprintln!(
                                        "denied: slot '{}' full ({}/{})",
                                        req.slot, res.active_in_slot, res.capacity
                                    );
                                }
                                return ExitCode::from(3);
                            }
                            if Instant::now() >= deadline {
                                if json {
                                    println!("{}", serde_json::to_string(&res).unwrap());
                                } else {
                                    eprintln!(
                                        "timed out waiting for slot '{}' ({}/{})",
                                        req.slot, res.active_in_slot, res.capacity
                                    );
                                }
                                return ExitCode::from(2);
                            }
                            std::thread::sleep(Duration::from_millis(50));
                        }
                    },
                    Err(msg) => return print_offline_error(&msg, json),
                }
            }
        }
        LeaseCommands::Renew { id, ttl, json } => {
            let ttl_s = match parse_duration_secs(&ttl) {
                Ok(s) => s,
                Err(msg) => {
                    return print_cli_usage_error(
                        &msg,
                        "lease renew --id ID [--ttl DUR] [--json]",
                        "lease renew --id lease-1 --ttl 15m --json",
                        json,
                    )
                }
            };
            let sock = match resolve_socket(socket_override) {
                Ok(p) => p,
                Err(msg) => return print_offline_error(&msg, json),
            };
            let req = LeaseRenewRequest { id, ttl_s };
            match send_rpc_with_params::<LeaseRenewRequest, LeaseActionResult>(
                &sock,
                RpcMethod::LeaseRenew,
                &req,
            ) {
                Ok(res) => {
                    if json {
                        println!("{}", serde_json::to_string(&res).unwrap());
                    } else if res.ok {
                        if let Some(ref l) = res.lease {
                            println!("renewed lease {} (ttl={}s)", l.id, l.ttl_s);
                        }
                    } else {
                        eprintln!(
                            "error: {}",
                            res.message.as_deref().unwrap_or("renew failed")
                        );
                    }
                    if res.ok {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::FAILURE
                    }
                }
                Err(msg) => print_offline_error(&msg, json),
            }
        }
        LeaseCommands::Release { id, json } => {
            let sock = match resolve_socket(socket_override) {
                Ok(p) => p,
                Err(msg) => return print_offline_error(&msg, json),
            };
            let req = LeaseReleaseRequest { id };
            match send_rpc_with_params::<LeaseReleaseRequest, LeaseActionResult>(
                &sock,
                RpcMethod::LeaseRelease,
                &req,
            ) {
                Ok(res) => {
                    if json {
                        println!("{}", serde_json::to_string(&res).unwrap());
                    } else if res.ok {
                        if let Some(ref l) = res.lease {
                            println!("released lease {} (slot={})", l.id, l.slot);
                        }
                    } else {
                        eprintln!(
                            "error: {}",
                            res.message.as_deref().unwrap_or("release failed")
                        );
                    }
                    if res.ok {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::FAILURE
                    }
                }
                Err(msg) => print_offline_error(&msg, json),
            }
        }
        LeaseCommands::List { slot, json } => {
            let sock = match resolve_socket(socket_override) {
                Ok(p) => p,
                Err(msg) => return print_offline_error(&msg, json),
            };
            match send_rpc::<LeaseListResult>(&sock, RpcMethod::LeaseList) {
                Ok(mut res) => {
                    if let Some(ref filter) = slot {
                        res.leases.retain(|l| l.slot == *filter);
                    }
                    if json {
                        println!("{}", serde_json::to_string(&res).unwrap());
                    } else if res.leases.is_empty() {
                        println!("no active leases");
                    } else {
                        for l in &res.leases {
                            println!(
                                "{}  slot={}  owner={}  pid={}  ttl={}s",
                                l.id, l.slot, l.owner, l.pid, l.ttl_s
                            );
                        }
                    }
                    ExitCode::SUCCESS
                }
                Err(msg) => print_offline_error(&msg, json),
            }
        }
    }
}

fn parse_duration_secs(raw: &str) -> Result<u64, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("empty duration value".to_string());
    }
    let split_idx = trimmed
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(trimmed.len());
    let (num_part, unit_part) = trimmed.split_at(split_idx);
    let num: u64 = num_part
        .parse()
        .map_err(|_| format!("invalid duration '{raw}'"))?;
    let mult: u64 = match unit_part.trim().to_ascii_lowercase().as_str() {
        "" | "s" | "sec" | "secs" => 1,
        "m" | "min" | "mins" => 60,
        "h" | "hr" | "hrs" => 3600,
        other => return Err(format!("unsupported duration unit '{other}' in '{raw}'")),
    };
    num.checked_mul(mult)
        .filter(|v| *v > 0)
        .ok_or_else(|| format!("duration must be > 0 in '{raw}'"))
}

fn resolve_socket(override_path: Option<PathBuf>) -> Result<PathBuf, String> {
    match override_path {
        Some(p) => Ok(p),
        None => resolve_client_socket_path().map_err(|e| e.to_string()),
    }
}

fn send_rpc<T: DeserializeOwned>(
    socket_path: &std::path::Path,
    method: RpcMethod,
) -> Result<T, String> {
    let req = IpcRequest::new(1, method);
    send_raw_rpc(socket_path, &req)
}

fn send_rpc_with_params<P: Serialize, T: DeserializeOwned>(
    socket_path: &std::path::Path,
    method: RpcMethod,
    params: &P,
) -> Result<T, String> {
    let req = IpcRequest::with_params(1, method, params)
        .map_err(|e| format!("failed to encode IPC params: {e}"))?;
    send_raw_rpc(socket_path, &req)
}

fn send_raw_rpc<T: DeserializeOwned>(
    socket_path: &std::path::Path,
    req: &IpcRequest,
) -> Result<T, String> {
    #[cfg(unix)]
    let (mut writer, mut reader) = {
        let stream = UnixStream::connect(socket_path).map_err(|e| {
            format!(
                "cannot connect to resource-copd at {}: {e}",
                socket_path.display()
            )
        })?;
        let writer_stream = stream
            .try_clone()
            .map_err(|e| format!("failed to clone IPC stream: {e}"))?;
        (BufWriter::new(writer_stream), BufReader::new(stream))
    };

    #[cfg(target_os = "windows")]
    let (mut writer, mut reader) = {
        let pipe_str = socket_path.to_string_lossy();
        let pipe_name = if pipe_str.starts_with(r"\\.\pipe\") {
            pipe_str.to_string()
        } else {
            rcop_windows::service::live::current_user_sid_string()
                .map(|sid| rcop_windows::service::resolve_windows_pipe_name(Some(&sid)))
                .unwrap_or_else(|_| rcop_windows::service::WINDOWS_NAMED_PIPE_PATH.to_string())
        };
        let pipe_file = rcop_windows::service::live::connect_named_pipe_client(&pipe_name)
            .map_err(|e| {
                format!("cannot connect to resource-copd Named Pipe at {pipe_name}: {e}")
            })?;
        let writer_file = pipe_file
            .try_clone()
            .map_err(|e| format!("failed to clone Named Pipe handle: {e}"))?;
        (BufWriter::new(writer_file), BufReader::new(pipe_file))
    };

    write_frame(&mut writer, req).map_err(|e| format!("failed to send IPC request: {e}"))?;

    let line =
        read_frame_line(&mut reader).map_err(|e| format!("failed to read IPC response: {e}"))?;
    let resp: IpcResponse<T> =
        serde_json::from_str(&line).map_err(|e| format!("invalid IPC JSON response: {e}"))?;

    if let Some(err) = resp.error {
        return Err(format!(
            "daemon returned RPC error ({}): {}",
            err.code, err.message
        ));
    }
    resp.result
        .ok_or_else(|| "daemon returned empty RPC result".to_string())
}

fn parse_byte_size(raw: &str) -> Result<u64, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("empty size value".to_string());
    }
    let split_idx = trimmed
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(trimmed.len());
    let (num_part, unit_part) = trimmed.split_at(split_idx);
    let num: u64 = num_part
        .parse()
        .map_err(|_| format!("invalid size '{raw}'"))?;
    let multiplier: u64 = match unit_part.trim().to_ascii_lowercase().as_str() {
        "" | "b" => 1,
        "k" | "kb" | "kib" => 1024,
        "m" | "mb" | "mib" => 1024 * 1024,
        "g" | "gb" | "gib" => 1024 * 1024 * 1024,
        "t" | "tb" | "tib" => 1024 * 1024 * 1024 * 1024,
        other => return Err(format!("unsupported size unit '{other}' in '{raw}'")),
    };
    num.checked_mul(multiplier)
        .ok_or_else(|| format!("size overflow in '{raw}'"))
}

pub(crate) const WIKI_URL: &str = "https://github.com/ndx-au/resource-cop/wiki";
const WIKI_HELP: &str = "Documentation: https://github.com/ndx-au/resource-cop/wiki";

pub(crate) fn invoked_bin_name(default: &str) -> String {
    std::env::args_os()
        .next()
        .and_then(|arg0| {
            std::path::Path::new(&arg0)
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .map(ToOwned::to_owned)
        })
        .unwrap_or_else(|| default.to_string())
}

fn attach_wiki_help(cmd: clap::Command) -> clap::Command {
    cmd.after_help(WIKI_HELP).mut_subcommands(attach_wiki_help)
}

fn subcommand_usage_example(sub: Option<&str>) -> (&'static str, &'static str) {
    match sub {
        Some("ping") => ("ping [--json]", "ping --json"),
        Some("status") => ("status [--json]", "status --json"),
        Some("snapshot") => ("snapshot --json", "snapshot --json"),
        Some("mesh") => ("mesh summary --mesh [--json]", "mesh summary --mesh --json"),
        Some("budget") => (
            "budget [--need-ram SIZE] [--need-disk SIZE] [--kind KIND] [--json]",
            "budget --need-ram 2G --kind build --json",
        ),
        Some("lease") => (
            "lease <acquire|renew|release|list> [OPTIONS]",
            "lease list --json",
        ),
        Some("freeze") => ("freeze <TARGET> [--json]", "freeze 1234 --json"),
        Some("thaw") => ("thaw <TARGET> [--json]", "thaw 1234 --json"),
        Some("incidents") => (
            "incidents [--history] [--previous-boot] [--last N] [--json]",
            "incidents --last 10 --json",
        ),
        Some("run") => (
            "run --profile <PROFILE> [OPTIONS] -- <CMD>...",
            "run --profile rust-build -- cargo test",
        ),
        Some("tui") => ("tui [--interval-ms MS]", "tui --interval-ms 1000"),
        Some("processes") => (
            "processes [--group-by signature|cgroup|mcp] [--json]",
            "processes --group-by mcp --json",
        ),
        Some("disk") => ("disk scan [OPTIONS] [--json]", "disk scan --json"),
        Some("clean") => (
            "clean [--dry-run] [--yes] [--json]",
            "clean --dry-run --json",
        ),
        Some("audit") => (
            "audit [--dry-run] [--fix] [--json]",
            "audit --dry-run --json",
        ),
        Some("skill") => (
            "skill install [--target TARGET] [--dir PATH] [--json]",
            "skill install --target agents --json",
        ),
        Some("mcp") => ("mcp", "mcp"),
        Some("install-system") => (
            "install-system [--dry-run] [--root PATH] [--json]",
            "install-system --dry-run --json",
        ),
        Some("uninstall-system") => (
            "uninstall-system [--dry-run] [--root PATH] [--json]",
            "uninstall-system --dry-run --json",
        ),
        Some("version") => ("version [--json]", "version --json"),
        _ => ("<COMMAND> [OPTIONS]", "status --json"),
    }
}

pub(crate) fn print_human_usage(usage: &str, example: &str) {
    let bin = invoked_bin_name("rcop");
    eprintln!("usage: {bin} {usage}");
    eprintln!("example: {bin} {example}");
    eprintln!("{WIKI_URL}");
}

pub(crate) fn print_cli_usage_error(
    message: &str,
    usage: &str,
    example: &str,
    json: bool,
) -> ExitCode {
    if json {
        print_cli_error(message, true)
    } else {
        eprintln!("error: {message}");
        print_human_usage(usage, example);
        ExitCode::FAILURE
    }
}

fn print_cli_error(message: &str, json: bool) -> ExitCode {
    if json {
        let err = serde_json::json!({
            "schema_version": IPC_SCHEMA_VERSION,
            "error": "invalid_argument",
            "message": message,
        });
        eprintln!("{err}");
    } else {
        eprintln!("error: {message}");
    }
    ExitCode::FAILURE
}

fn print_snapshot_usage() {
    print_human_usage("snapshot --json", "snapshot --json");
}

enum SnapshotFetchError {
    Offline,
    Protocol(String),
}

fn fetch_snapshot(
    socket_path: &std::path::Path,
    query: &SnapshotQuery,
) -> Result<SnapshotDocument, SnapshotFetchError> {
    let req = IpcRequest::with_params(1, RpcMethod::Snapshot, query)
        .map_err(|e| SnapshotFetchError::Protocol(format!("failed to encode IPC params: {e}")))?;

    #[cfg(unix)]
    let (mut writer, mut reader) = {
        let stream = UnixStream::connect(socket_path).map_err(|_| SnapshotFetchError::Offline)?;
        let writer_stream = stream.try_clone().map_err(|e| {
            SnapshotFetchError::Protocol(format!("failed to clone IPC stream: {e}"))
        })?;
        (BufWriter::new(writer_stream), BufReader::new(stream))
    };

    #[cfg(target_os = "windows")]
    let (mut writer, mut reader) = {
        let pipe_str = socket_path.to_string_lossy();
        let pipe_name = if pipe_str.starts_with(r"\\.\pipe\") {
            pipe_str.to_string()
        } else {
            rcop_windows::service::live::current_user_sid_string()
                .map(|sid| rcop_windows::service::resolve_windows_pipe_name(Some(&sid)))
                .unwrap_or_else(|_| rcop_windows::service::WINDOWS_NAMED_PIPE_PATH.to_string())
        };
        let pipe_file = rcop_windows::service::live::connect_named_pipe_client(&pipe_name)
            .map_err(|_| SnapshotFetchError::Offline)?;
        let writer_file = pipe_file.try_clone().map_err(|e| {
            SnapshotFetchError::Protocol(format!("failed to clone Named Pipe handle: {e}"))
        })?;
        (BufWriter::new(writer_file), BufReader::new(pipe_file))
    };

    write_frame(&mut writer, &req)
        .map_err(|e| SnapshotFetchError::Protocol(format!("failed to send IPC request: {e}")))?;
    let line = read_frame_line(&mut reader)
        .map_err(|e| SnapshotFetchError::Protocol(format!("failed to read IPC response: {e}")))?;
    let resp: IpcResponse<SnapshotDocument> = serde_json::from_str(&line)
        .map_err(|e| SnapshotFetchError::Protocol(format!("invalid IPC JSON response: {e}")))?;
    if let Some(err) = resp.error {
        return Err(SnapshotFetchError::Protocol(format!(
            "daemon returned RPC error ({}): {}",
            err.code, err.message
        )));
    }
    resp.result
        .ok_or_else(|| SnapshotFetchError::Protocol("daemon returned empty RPC result".to_string()))
}

fn handle_snapshot(socket_override: Option<PathBuf>, as_of_unix_ms: Option<u64>) -> ExitCode {
    let query = SnapshotQuery { as_of_unix_ms };
    let doc = match resolve_socket(socket_override) {
        Ok(sock) => match fetch_snapshot(&sock, &query) {
            Ok(doc) => doc,
            Err(SnapshotFetchError::Offline) => offline_snapshot(),
            Err(SnapshotFetchError::Protocol(msg)) => {
                eprintln!("error: {msg}");
                return ExitCode::FAILURE;
            }
        },
        Err(_) => offline_snapshot(),
    };
    if let Err(err) = validate_snapshot(&doc) {
        eprintln!("error: invalid snapshot: {err}");
        return ExitCode::FAILURE;
    }
    println!("{}", serde_json::to_string(&doc).unwrap());
    ExitCode::from(snapshot_exit_code(&doc))
}

#[derive(Debug, Subcommand)]
enum MeshCommands {
    /// Emit a single redacted mesh-summary-v1 payload (requires --mesh opt-in).
    Summary {
        /// Explicitly opt in to mesh summary export (default: disabled).
        #[arg(long)]
        mesh: bool,
        /// Output schema v1 JSON.
        #[arg(long)]
        json: bool,
        /// Fixture clock in Unix milliseconds. Hidden from operator help.
        #[arg(long, hide = true)]
        as_of_unix_ms: Option<u64>,
    },
}

fn handle_mesh_summary(
    socket_override: Option<PathBuf>,
    mesh_opt_in: bool,
    json: bool,
    as_of_unix_ms: Option<u64>,
) -> ExitCode {
    if !mesh_opt_in {
        let msg = "mesh summary export is disabled by default; pass --mesh to opt in";
        if json {
            let err = serde_json::json!({
                "schema_version": IPC_SCHEMA_VERSION,
                "error": "mesh_disabled",
                "message": msg,
            });
            eprintln!("{err}");
        } else {
            eprintln!("error: {msg}");
            print_human_usage("mesh summary --mesh [--json]", "mesh summary --mesh --json");
        }
        return ExitCode::FAILURE;
    }

    let query = SnapshotQuery { as_of_unix_ms };
    let doc = match resolve_socket(socket_override) {
        Ok(sock) => match fetch_snapshot(&sock, &query) {
            Ok(doc) => doc,
            Err(SnapshotFetchError::Offline) => offline_snapshot(),
            Err(SnapshotFetchError::Protocol(msg)) => {
                eprintln!("error: {msg}");
                return ExitCode::FAILURE;
            }
        },
        Err(_) => offline_snapshot(),
    };

    const CLI_PEER_UUID: &str = "00000000-0000-4000-8000-000000000001";
    const CLI_SESSION_UUID: &str = "00000000-0000-4000-8000-000000000002";
    let summary = map_snapshot_to_mesh_summary(&doc, CLI_PEER_UUID, CLI_SESSION_UUID, 1);
    match encode_mesh_summary(&summary) {
        Ok(bytes) => {
            println!("{}", String::from_utf8_lossy(&bytes));
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error: invalid mesh summary: {err}");
            ExitCode::FAILURE
        }
    }
}

fn print_offline_error(message: &str, json: bool) -> ExitCode {
    if json {
        let err = serde_json::json!({
            "schema_version": IPC_SCHEMA_VERSION,
            "error": "daemon_offline",
            "message": message,
        });
        eprintln!("{err}");
    } else {
        eprintln!("error: resource-copd is offline: {message}");
    }
    ExitCode::FAILURE
}

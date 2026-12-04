use std::io::{BufReader, BufWriter};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use rcop_ipc::{
    read_frame_line, resolve_client_socket_path, write_frame, BudgetKind, BudgetRequest,
    BudgetResult, IpcRequest, IpcResponse, PingResult, RpcMethod, StatusResult, IPC_SCHEMA_VERSION,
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
    /// Admission-control pre-flight check for RAM, disk, and build concurrency.
    Budget {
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
    /// Print CLI and IPC schema version information.
    Version {
        /// Output structured JSON.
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
    let cli = Cli::parse();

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
        Commands::Budget {
            need_ram,
            need_disk,
            kind,
            json,
        } => {
            let need_ram_bytes = match need_ram.as_deref().map(parse_byte_size).transpose() {
                Ok(v) => v,
                Err(msg) => return print_cli_error(&msg, json),
            };
            let need_disk_bytes = match need_disk.as_deref().map(parse_byte_size).transpose() {
                Ok(v) => v,
                Err(msg) => return print_cli_error(&msg, json),
            };
            let sock = match resolve_socket(cli.socket) {
                Ok(p) => p,
                Err(msg) => return print_offline_error(&msg, json),
            };
            let req_params = BudgetRequest {
                need_ram_bytes,
                need_disk_bytes,
                kind: kind.map(Into::into),
            };
            match send_rpc_with_params::<BudgetRequest, BudgetResult>(
                &sock,
                RpcMethod::Budget,
                &req_params,
            ) {
                Ok(res) => {
                    if json {
                        println!("{}", serde_json::to_string(&res).unwrap());
                    } else {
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
    }
}

fn resolve_socket(override_path: Option<PathBuf>) -> Result<PathBuf, String> {
    match override_path {
        Some(p) => Ok(p),
        None => resolve_client_socket_path().map_err(|e| e.to_string()),
    }
}

fn send_rpc<T: DeserializeOwned>(socket_path: &PathBuf, method: RpcMethod) -> Result<T, String> {
    let req = IpcRequest::new(1, method);
    send_raw_rpc(socket_path, &req)
}

fn send_rpc_with_params<P: Serialize, T: DeserializeOwned>(
    socket_path: &PathBuf,
    method: RpcMethod,
    params: &P,
) -> Result<T, String> {
    let req = IpcRequest::with_params(1, method, params)
        .map_err(|e| format!("failed to encode IPC params: {e}"))?;
    send_raw_rpc(socket_path, &req)
}

fn send_raw_rpc<T: DeserializeOwned>(socket_path: &PathBuf, req: &IpcRequest) -> Result<T, String> {
    let stream = UnixStream::connect(socket_path).map_err(|e| {
        format!(
            "cannot connect to resource-copd at {}: {e}",
            socket_path.display()
        )
    })?;
    let writer_stream = stream
        .try_clone()
        .map_err(|e| format!("failed to clone IPC stream: {e}"))?;
    let mut writer = BufWriter::new(writer_stream);
    let mut reader = BufReader::new(stream);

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

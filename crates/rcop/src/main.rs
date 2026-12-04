use std::io::{BufReader, BufWriter};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use rcop_ipc::{
    read_frame_line, resolve_client_socket_path, write_frame, IpcRequest, IpcResponse, PingResult,
    RpcMethod, StatusResult, IPC_SCHEMA_VERSION,
};
use serde::de::DeserializeOwned;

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
    /// Print CLI and IPC schema version information.
    Version {
        /// Output structured JSON.
        #[arg(long)]
        json: bool,
    },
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
                        }
                    }
                    ExitCode::SUCCESS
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

    let req = IpcRequest::new(1, method);
    write_frame(&mut writer, &req).map_err(|e| format!("failed to send IPC request: {e}"))?;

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

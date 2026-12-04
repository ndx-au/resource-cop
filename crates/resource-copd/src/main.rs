use std::fs;
use std::io::{BufReader, BufWriter};
use std::os::unix::io::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};

use clap::Parser;
use rcop_core::{Config, HostHardware, PlatformBackend, SYSTEM_POLICY_PATH};
use rcop_ipc::{
    decode_and_validate_request, read_frame_line, resolve_user_socket_path, write_frame,
    DaemonMode, IpcErrorCode, IpcResponse, PingResult, RpcMethod, StatusResult, IPC_SCHEMA_VERSION,
};
use rcop_linux::hardening::{apply_mlockall, apply_oom_score_adj, HardeningStatus, ProcScanPool};
use rcop_linux::ipc::{
    authorize_peer, bind_secure_unix_listener, current_uid, extract_peer_credentials,
};
use rcop_linux::LinuxBackend;

static SHUTDOWN: AtomicBool = AtomicBool::new(false);

extern "C" fn handle_signal(_sig: libc::c_int) {
    SHUTDOWN.store(true, Ordering::SeqCst);
}

fn install_signal_handlers() {
    // SAFETY: `handle_signal` is async-signal-safe (only performs an atomic store).
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = handle_signal as *const () as usize;
        libc::sigemptyset(&mut sa.sa_mask);
        sa.sa_flags = 0;
        libc::sigaction(libc::SIGTERM, &sa, std::ptr::null_mut());
        libc::sigaction(libc::SIGINT, &sa, std::ptr::null_mut());
    }
}

#[derive(Debug, Parser)]
#[command(
    name = "resource-copd",
    version,
    about = "Hardened workstation resource watchdog daemon"
)]
struct Args {
    /// Optional explicit TOML configuration file path.
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,

    /// Optional Unix socket path override (defaults to $XDG_RUNTIME_DIR/resource-cop/daemon.sock).
    #[arg(long, value_name = "PATH")]
    socket: Option<PathBuf>,
}

fn main() -> ExitCode {
    let args = Args::parse();
    let backend = LinuxBackend::new();

    let hardware = match backend.host_hardware() {
        Ok(hw) => hw,
        Err(err) => {
            eprintln!("error: failed to detect host hardware: {err}");
            return ExitCode::FAILURE;
        }
    };

    let config = match load_config(args.config.as_deref(), hardware) {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!("error: configuration failed: {err}");
            return ExitCode::FAILURE;
        }
    };

    let socket_path = match args.socket {
        Some(p) => p,
        None => match resolve_user_socket_path() {
            Ok(p) => p,
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::FAILURE;
            }
        },
    };

    let listener = match bind_secure_unix_listener(&socket_path) {
        Ok(l) => l,
        Err(err) => {
            eprintln!(
                "error: failed to bind Unix socket at {}: {err}",
                socket_path.display()
            );
            return ExitCode::FAILURE;
        }
    };

    if let Err(err) = listener.set_nonblocking(true) {
        eprintln!("error: failed to set nonblocking socket: {err}");
        let _ = fs::remove_file(&socket_path);
        return ExitCode::FAILURE;
    }

    install_signal_handlers();

    let mlockall = apply_mlockall();
    let oom_score_adj = apply_oom_score_adj(-1000);
    let scan_pool = ProcScanPool::with_capacity(4096);
    let _hardening = HardeningStatus {
        mlockall,
        oom_score_adj,
        scan_pool_capacity: scan_pool.capacity(),
    };

    let expected_uid = current_uid();
    run_accept_loop(
        &listener,
        &socket_path,
        expected_uid,
        &config,
        hardware,
        &backend,
    );

    let _ = fs::remove_file(&socket_path);
    ExitCode::SUCCESS
}

fn load_config(explicit_path: Option<&Path>, hardware: HostHardware) -> Result<Config, String> {
    match explicit_path {
        Some(path) => Config::load_explicit_file(path, hardware).map_err(|e| e.to_string()),
        None => {
            let user_path = Config::default_user_config_path();
            Config::load_from_paths(
                user_path.as_deref(),
                Some(Path::new(SYSTEM_POLICY_PATH)),
                hardware,
            )
            .map_err(|e| e.to_string())
        }
    }
}

fn run_accept_loop(
    listener: &UnixListener,
    socket_path: &Path,
    expected_uid: u32,
    config: &Config,
    hardware: HostHardware,
    backend: &LinuxBackend,
) {
    let mut pollfd = libc::pollfd {
        fd: listener.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };

    while !SHUTDOWN.load(Ordering::SeqCst) {
        // SAFETY: `pollfd` points to a valid single `pollfd` struct.
        let ready = unsafe { libc::poll(&mut pollfd, 1, 200) };
        if ready <= 0 {
            continue;
        }
        match listener.accept() {
            Ok((stream, _addr)) => {
                handle_client(stream, socket_path, expected_uid, config, hardware, backend);
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => continue,
            Err(err) => {
                if !SHUTDOWN.load(Ordering::SeqCst) {
                    eprintln!("warning: accept error: {err}");
                }
            }
        }
    }
}

fn handle_client(
    stream: UnixStream,
    socket_path: &Path,
    expected_uid: u32,
    config: &Config,
    hardware: HostHardware,
    backend: &LinuxBackend,
) {
    let creds = match extract_peer_credentials(&stream) {
        Ok(c) => c,
        Err(err) => {
            eprintln!("warning: failed to read SO_PEERCRED: {err}");
            return;
        }
    };

    if let Err(auth_err) = authorize_peer(creds, expected_uid, true) {
        if let Ok(mut writer_stream) = stream.try_clone() {
            let resp: IpcResponse<serde_json::Value> =
                IpcResponse::err(0, IpcErrorCode::UnauthorizedPeer, auth_err.to_string());
            let _ = write_frame(&mut writer_stream, &resp);
        }
        return;
    }

    let writer_stream = match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    };
    let mut reader = BufReader::new(stream);
    let mut writer = BufWriter::new(writer_stream);

    let line = match read_frame_line(&mut reader) {
        Ok(l) => l,
        Err(_) => return,
    };

    let req = match decode_and_validate_request(&line) {
        Ok(r) => r,
        Err(err_resp) => {
            let _ = write_frame(&mut writer, &err_resp);
            return;
        }
    };

    match req.method {
        RpcMethod::Ping => {
            let resp = IpcResponse::ok(
                req.id,
                PingResult {
                    pong: true,
                    daemon_version: env!("CARGO_PKG_VERSION").to_string(),
                    schema_version: IPC_SCHEMA_VERSION,
                },
            );
            let _ = write_frame(&mut writer, &resp);
        }
        RpcMethod::Status => {
            let resp = IpcResponse::ok(
                req.id,
                StatusResult {
                    schema_version: IPC_SCHEMA_VERSION,
                    daemon_version: env!("CARGO_PKG_VERSION").to_string(),
                    mode: DaemonMode::User,
                    active_profile: config.profile,
                    socket_path: socket_path.display().to_string(),
                    hardware,
                    capabilities: backend.capabilities(),
                },
            );
            let _ = write_frame(&mut writer, &resp);
        }
    }
}

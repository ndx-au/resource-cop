use std::fs;
use std::io::{BufReader, BufWriter};
use std::os::unix::io::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use clap::Parser;
use rcop_core::{
    write_incident_snapshot, BlackBoxFrame, BlackBoxRingBuffer, Config, GovernorAction,
    GovernorStateMachine, GovernorThresholds, HardeningStatus, HostHardware, IncidentSnapshot,
    PlatformBackend, ProcessCandidate, ProtectedAllowlist, TelemetrySnapshot, TopMemoryGroup,
    SYSTEM_POLICY_PATH,
};
use rcop_ipc::{
    decode_and_validate_request, read_frame_line, resolve_user_socket_path, write_frame,
    DaemonMode, IpcErrorCode, IpcResponse, PingResult, RpcMethod, StatusResult, IPC_SCHEMA_VERSION,
};
use rcop_linux::cgroup::{
    freeze_cgroup, restore_memory_high, set_memory_high, surgical_terminate_pid, thaw_cgroup,
};
use rcop_linux::hardening::{apply_mlockall, apply_oom_score_adj, ProcScanPool};
use rcop_linux::ipc::{
    authorize_peer, bind_secure_unix_listener, current_uid, extract_peer_credentials,
};
use rcop_linux::psi::{PsiMonitor, DEFAULT_IO_PSI_TRIGGER, DEFAULT_MEMORY_PSI_TRIGGER};
use rcop_linux::telemetry::{collect_telemetry, SwapRateTracker};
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

    /// Optional directory for Black-Box JSON/Markdown incident snapshots.
    #[arg(long, value_name = "PATH")]
    incidents_dir: Option<PathBuf>,

    /// Optional target cgroup v2 directory to monitor/contain (used by chaos harness / scoped tests).
    #[arg(long, value_name = "PATH")]
    watch_cgroup: Option<PathBuf>,

    /// Disable governor containment actions (known-bad control 4a).
    #[arg(long)]
    disable_governor: bool,

    /// Override auto-thaw cooldown in milliseconds (default: 30000 ms).
    #[arg(long, default_value_t = 30_000)]
    thaw_cooldown_ms: u64,

    /// Override L2 PSI `some` avg10 threshold (default: 20.0).
    #[arg(long)]
    l2_psi_some: Option<f64>,
}

struct ThrottledScope {
    cgroup_dir: PathBuf,
    previous_memory_high: String,
    frozen: bool,
}

struct DaemonState {
    hardening: HardeningStatus,
    scan_pool: ProcScanPool,
    allowlist: ProtectedAllowlist,
    swap_tracker: SwapRateTracker,
    ring: BlackBoxRingBuffer,
    governor: GovernorStateMachine,
    latest_telemetry: Option<TelemetrySnapshot>,
    incidents_dir: PathBuf,
    watch_cgroup: Option<PathBuf>,
    throttled_scopes: Vec<ThrottledScope>,
    incidents_recorded: u64,
}

impl DaemonState {
    fn sample_and_evaluate(&mut self, now: Instant) {
        let cg_psi = self
            .watch_cgroup
            .as_ref()
            .map(|p| p.join("memory.pressure"));

        let Ok(snap) = collect_telemetry(Some(&mut self.swap_tracker), cg_psi.as_deref()) else {
            return;
        };

        let _ = self.scan_pool.scan_proc_root(Path::new("/proc"));
        let top_groups = build_top_groups(self.scan_pool.entries());
        self.ring
            .push(BlackBoxFrame::from_telemetry(&snap, top_groups));

        let action = self.governor.evaluate(&snap, now);
        self.latest_telemetry = Some(snap);

        match action {
            GovernorAction::None | GovernorAction::Advisory { .. } => {}
            GovernorAction::ContainL2 { reason } => {
                self.apply_l2_containment(&reason);
            }
            GovernorAction::EscalateL3 { reason } => {
                self.apply_l3_emergency(&reason);
            }
            GovernorAction::ThawToL0 { .. } => {
                self.thaw_all_scopes();
            }
        }
    }

    fn apply_l2_containment(&mut self, reason: &str) {
        let mut target_desc = "none".to_string();
        if let Some(ref cg_dir) = self.watch_cgroup {
            if !self.cgroup_contains_protected(cg_dir) {
                let already = self
                    .throttled_scopes
                    .iter()
                    .any(|s| s.cgroup_dir == *cg_dir);
                if !already {
                    let prev = set_memory_high(cg_dir, 64 * 1024 * 1024)
                        .unwrap_or_else(|_| "max".to_string());
                    let frozen = freeze_cgroup(cg_dir).is_ok();
                    self.throttled_scopes.push(ThrottledScope {
                        cgroup_dir: cg_dir.clone(),
                        previous_memory_high: prev,
                        frozen,
                    });
                    target_desc = cg_dir.display().to_string();
                }
            }
        }
        self.record_incident("L2", reason, "memory.high + cgroup.freeze", &target_desc);
    }

    fn apply_l3_emergency(&mut self, reason: &str) {
        let mut target_desc = "none".to_string();
        let candidates: Vec<ProcessCandidate> = self
            .scan_pool
            .entries()
            .iter()
            .map(|e| ProcessCandidate {
                pid: e.pid,
                comm: e.comm().to_string(),
                cgroup_path: e.cgroup_path().to_string(),
                total_mem_bytes: e.total_mem_bytes(),
                oom_score_adj: e.oom_score_adj,
            })
            .collect();

        if let Ok(target) = self.allowlist.select_l3_target(&candidates) {
            if let Some(ref cg_dir) = self.watch_cgroup {
                if cgroup_contains_pid(cg_dir, target.pid) {
                    let _ =
                        surgical_terminate_pid(target, &self.allowlist, Duration::from_millis(250));
                    target_desc = format!("pid={} ({})", target.pid, target.comm);
                }
            }
        }
        self.record_incident("L3", reason, "surgical_terminate_pid", &target_desc);
    }

    fn thaw_all_scopes(&mut self) {
        for scope in self.throttled_scopes.drain(..) {
            if scope.frozen {
                let _ = thaw_cgroup(&scope.cgroup_dir);
            }
            let _ = restore_memory_high(&scope.cgroup_dir, &scope.previous_memory_high);
        }
    }

    fn cgroup_contains_protected(&self, cg_dir: &Path) -> bool {
        let Ok(procs) = fs::read_to_string(cg_dir.join("cgroup.procs")) else {
            return false;
        };
        for line in procs.lines() {
            let Ok(pid) = line.trim().parse::<u32>() else {
                continue;
            };
            if let Some(entry) = self.scan_pool.entries().iter().find(|e| e.pid == pid) {
                if self
                    .allowlist
                    .is_protected(entry.pid, entry.comm(), entry.cgroup_path())
                {
                    return true;
                }
            }
        }
        false
    }

    fn record_incident(&mut self, level: &str, trigger: &str, action: &str, target: &str) {
        let ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let snapshot = IncidentSnapshot::capture(&self.ring, ts_ms, level, trigger, action, target);
        if write_incident_snapshot(&self.incidents_dir, &snapshot).is_ok() {
            self.incidents_recorded = self.incidents_recorded.saturating_add(1);
        }
    }
}

fn cgroup_contains_pid(cg_dir: &Path, target_pid: u32) -> bool {
    let Ok(procs) = fs::read_to_string(cg_dir.join("cgroup.procs")) else {
        return false;
    };
    procs
        .lines()
        .any(|l| l.trim().parse::<u32>().ok() == Some(target_pid))
}

fn build_top_groups(entries: &[rcop_linux::hardening::ProcEntry]) -> [TopMemoryGroup; 4] {
    let mut top = [TopMemoryGroup::default(); 4];
    let mut sorted: Vec<&rcop_linux::hardening::ProcEntry> = entries.iter().collect();
    sorted.sort_by_key(|b| std::cmp::Reverse(b.total_mem_bytes()));
    for (slot, entry) in top.iter_mut().zip(sorted.into_iter()) {
        *slot = TopMemoryGroup::new(entry.comm(), entry.total_mem_bytes(), 1);
    }
    top
}

fn default_incidents_dir() -> PathBuf {
    if let Ok(state_home) = std::env::var("XDG_STATE_HOME") {
        if !state_home.is_empty() {
            return PathBuf::from(state_home).join("resource-cop/incidents");
        }
    }
    if let Ok(runtime_dir) = std::env::var("XDG_RUNTIME_DIR") {
        if !runtime_dir.is_empty() {
            return PathBuf::from(runtime_dir).join("resource-cop/incidents");
        }
    }
    PathBuf::from(format!("/tmp/resource-cop-incidents-{}", current_uid()))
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

    // Pre-allocate fixed-capacity pools before attempting `mlockall`.
    let scan_pool = ProcScanPool::with_capacity(4096);
    let ring = BlackBoxRingBuffer::new();
    let mlockall = apply_mlockall();
    let oom_score_adj = apply_oom_score_adj(-1000);
    let hardening = HardeningStatus {
        mlockall,
        oom_score_adj,
        scan_pool_capacity: scan_pool.capacity(),
    };

    let mut thresholds = GovernorThresholds {
        enabled: !args.disable_governor,
        thaw_cooldown: Duration::from_millis(args.thaw_cooldown_ms),
        ..GovernorThresholds::default()
    };
    if let Some(l2_psi) = args.l2_psi_some {
        thresholds.l2_psi_some_avg10 = l2_psi;
    }

    let cg_pressure = args
        .watch_cgroup
        .as_ref()
        .map(|p| p.join("memory.pressure"));
    let mut psi_monitor = PsiMonitor::new(
        DEFAULT_MEMORY_PSI_TRIGGER,
        Some(DEFAULT_IO_PSI_TRIGGER),
        cg_pressure.as_deref(),
    )
    .ok();

    let mut state = DaemonState {
        hardening,
        scan_pool,
        allowlist: ProtectedAllowlist::new(std::process::id()),
        swap_tracker: SwapRateTracker::new(0),
        ring,
        governor: GovernorStateMachine::new(thresholds),
        latest_telemetry: None,
        incidents_dir: args.incidents_dir.unwrap_or_else(default_incidents_dir),
        watch_cgroup: args.watch_cgroup,
        throttled_scopes: Vec::new(),
        incidents_recorded: 0,
    };

    state.sample_and_evaluate(Instant::now());

    let expected_uid = current_uid();
    run_accept_loop(
        &listener,
        &socket_path,
        expected_uid,
        &config,
        hardware,
        &backend,
        &mut state,
        psi_monitor.as_mut(),
    );

    state.thaw_all_scopes();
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

#[allow(clippy::too_many_arguments)]
fn run_accept_loop(
    listener: &UnixListener,
    socket_path: &Path,
    expected_uid: u32,
    config: &Config,
    hardware: HostHardware,
    backend: &LinuxBackend,
    state: &mut DaemonState,
    mut psi_monitor: Option<&mut PsiMonitor>,
) {
    let mut pollfd = libc::pollfd {
        fd: listener.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let mut last_sample = Instant::now();
    let sample_interval = if state.watch_cgroup.is_some() {
        Duration::from_millis(100)
    } else {
        Duration::from_secs(5)
    };

    while !SHUTDOWN.load(Ordering::SeqCst) {
        // SAFETY: `pollfd` points to a valid single `pollfd` struct.
        let ready = unsafe { libc::poll(&mut pollfd, 1, 100) };

        if let Some(ref mut monitor) = psi_monitor {
            if let Ok(rcop_linux::psi::PsiWaitResult::Triggered(_)) = monitor.wait(0) {
                state.sample_and_evaluate(Instant::now());
                last_sample = Instant::now();
            }
        }

        let now = Instant::now();
        if now.duration_since(last_sample) >= sample_interval {
            state.sample_and_evaluate(now);
            last_sample = now;
        }

        if ready <= 0 {
            continue;
        }

        match listener.accept() {
            Ok((stream, _addr)) => {
                handle_client(
                    stream,
                    socket_path,
                    expected_uid,
                    config,
                    hardware,
                    backend,
                    state,
                );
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
    state: &DaemonState,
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
            let active_throttled_scopes = state.throttled_scopes.len();
            let active_frozen_scopes = state.throttled_scopes.iter().filter(|s| s.frozen).count();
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
                    governor_level: state.governor.level(),
                    telemetry: state.latest_telemetry.clone(),
                    hardening: Some(state.hardening.clone()),
                    active_throttled_scopes,
                    active_frozen_scopes,
                    incidents_recorded: state.incidents_recorded,
                },
            );
            let _ = write_frame(&mut writer, &resp);
        }
    }
}

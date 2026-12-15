#![cfg(target_os = "windows")]

use std::collections::HashMap;
use std::io::{BufReader, BufWriter};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use clap::Parser;
use rcop_core::{
    aggregate_processes, Config, GovernorLevel, GovernorStateMachine, GovernorThresholds,
    HardeningStatus, HostHardware, MlockStatus, OomScoreStatus, PlatformBackend, ProcessGroupBy,
    ProfileName, ProtectedAllowlist, TelemetrySnapshot, DEFAULT_MAX_MCP_DUPES,
};
use rcop_ipc::snapshot::{assemble, SnapshotParts, SnapshotQuery};
use rcop_ipc::{
    decode_and_validate_request, read_frame_line, write_frame, BudgetDecision, BudgetResult,
    DaemonMode, FreezeThawRequest, FreezeThawResult, IncidentsResult, IpcErrorCode, IpcResponse,
    LeaseAcquireRequest, LeaseAcquireResult, LeaseAcquireStatus, LeaseActionResult,
    LeaseListResult, LeaseReleaseRequest, LeaseRenewRequest, LeaseSummary, MemoryGroupSummary,
    PingResult, RpcMethod, SetProfileRequest, SetProfileResult, StatusResult, IPC_SCHEMA_VERSION,
};
use rcop_windows::restraint::WindowsProtectedAllowlist;
use rcop_windows::service::{
    resolve_windows_pipe_name, ServiceLifecycleState, WindowsServiceStateMachine,
    WINDOWS_NAMED_PIPE_PATH,
};
use rcop_windows::telemetry::{live as win_telemetry, WindowsPressureMonitor};
use rcop_windows::WindowsBackend;

#[derive(Debug, Parser)]
#[command(
    name = "resource-copd",
    version,
    about = "Hardened workstation resource watchdog daemon (Windows)",
    after_help = "Documentation: https://github.com/ndx-au/resource-cop/wiki"
)]
struct Args {
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,

    #[arg(long, value_name = "PATH")]
    socket: Option<PathBuf>,

    #[arg(long)]
    once: bool,

    #[arg(long)]
    foreground: bool,
}

struct WindowsLease {
    id: String,
    slot: String,
    owner: String,
    pid: u32,
    expires_at: Instant,
}

struct WindowsDaemonState {
    backend: WindowsBackend,
    hardware: HostHardware,
    config: Config,
    pipe_name: String,
    governor: GovernorStateMachine,
    pressure_monitor: WindowsPressureMonitor,
    latest_telemetry: TelemetrySnapshot,
    latest_sampled_unix_ms: Option<u64>,
    top_groups: Vec<MemoryGroupSummary>,
    allowlist: WindowsProtectedAllowlist,
    frozen_pids: HashMap<u32, String>,
    leases: Vec<WindowsLease>,
    next_lease_seq: u64,
    service_sm: WindowsServiceStateMachine,
}

impl WindowsDaemonState {
    fn new(
        backend: WindowsBackend,
        hardware: HostHardware,
        config: Config,
        pipe_name: String,
    ) -> Self {
        let mut pressure_monitor = WindowsPressureMonitor::new();
        let (latest_telemetry, latest_sampled_unix_ms) =
            match win_telemetry::collect_windows_telemetry(&mut pressure_monitor, 5.0) {
                Ok(snap) => (snap, Some(windows_unix_now_ms())),
                Err(_) => (TelemetrySnapshot::default(), None),
            };
        let mut service_sm = WindowsServiceStateMachine::default();
        service_sm.mark_running();
        Self {
            backend,
            hardware,
            config,
            pipe_name,
            governor: GovernorStateMachine::new(GovernorThresholds::default()),
            pressure_monitor,
            latest_telemetry,
            latest_sampled_unix_ms,
            top_groups: Vec::new(),
            allowlist: WindowsProtectedAllowlist::default(),
            frozen_pids: HashMap::new(),
            leases: Vec::new(),
            next_lease_seq: 1,
            service_sm,
        }
    }

    fn refresh(&mut self) {
        if let Ok(snap) = win_telemetry::collect_windows_telemetry(&mut self.pressure_monitor, 5.0)
        {
            let _ = self.governor.evaluate(&snap, Instant::now());
            self.latest_telemetry = snap;
            self.latest_sampled_unix_ms = Some(windows_unix_now_ms());
        }
        let samples = win_telemetry::sample_windows_processes();
        let deltas = HashMap::new();
        let core_allowlist = ProtectedAllowlist::new(std::process::id());
        let report = aggregate_processes(
            &samples,
            &deltas,
            ProcessGroupBy::Signature,
            DEFAULT_MAX_MCP_DUPES,
            &core_allowlist,
        );
        self.top_groups = report
            .groups
            .into_iter()
            .take(5)
            .map(|g| MemoryGroupSummary {
                name: g.key,
                total_bytes: g.total_rss_bytes,
                process_count: g.instance_count as u32,
            })
            .collect();
        let now = Instant::now();
        self.leases.retain(|l| now < l.expires_at);
    }

    fn lease_summaries(&self) -> Vec<LeaseSummary> {
        let now = Instant::now();
        self.leases
            .iter()
            .map(|l| LeaseSummary {
                id: l.id.clone(),
                slot: l.slot.clone(),
                owner: l.owner.clone(),
                pid: l.pid,
                ttl_s: l.expires_at.saturating_duration_since(now).as_secs(),
            })
            .collect()
    }

    fn handle_line(&mut self, line: &str) -> String {
        let req = match decode_and_validate_request(line) {
            Ok(r) => r,
            Err(err_resp) => {
                return serde_json::to_string(&err_resp).unwrap_or_default();
            }
        };
        let id = req.id;
        match req.method {
            RpcMethod::ServiceObservation => serde_json::to_string(&IpcResponse::ok(
                id,
                serde_json::json!({"schema_version": 1, "status": "unsupported", "services": []}),
            ))
            .unwrap_or_default(),
            RpcMethod::StartupLease => {
                serde_json::to_string(&IpcResponse::<serde_json::Value>::err(
                    id,
                    IpcErrorCode::MethodNotFound,
                    "startup leases require Linux",
                ))
                .unwrap_or_default()
            }
            RpcMethod::Ping => {
                let res = PingResult {
                    pong: true,
                    daemon_version: env!("CARGO_PKG_VERSION").to_string(),
                    schema_version: IPC_SCHEMA_VERSION,
                };
                serde_json::to_string(&IpcResponse::ok(id, res)).unwrap_or_default()
            }
            RpcMethod::Status => {
                self.refresh();
                let res = StatusResult {
                    schema_version: IPC_SCHEMA_VERSION,
                    daemon_version: env!("CARGO_PKG_VERSION").to_string(),
                    mode: DaemonMode::User,
                    active_profile: self.config.profile,
                    socket_path: self.pipe_name.clone(),
                    hardware: self.hardware,
                    capabilities: self.backend.capabilities(),
                    governor_level: self.governor.level(),
                    telemetry: Some(self.latest_telemetry.clone()),
                    root_fs: None,
                    hardening: Some(HardeningStatus {
                        mlockall: MlockStatus::UnprivilegedFallback {
                            errno: 0,
                            reason: "Windows Service / Job Object mode".to_string(),
                        },
                        oom_score_adj: OomScoreStatus::UnprivilegedFallback {
                            errno: 0,
                            reason: "Windows EcoQoS / PriorityClass".to_string(),
                        },
                        scan_pool_capacity: 512,
                    }),
                    active_throttled_scopes: 0,
                    active_frozen_scopes: self.frozen_pids.len(),
                    active_leases: self.lease_summaries(),
                    frozen_scopes: self
                        .frozen_pids
                        .iter()
                        .map(|(pid, name)| format!("{name}({pid})"))
                        .collect(),
                    top_memory_groups: self.top_groups.clone(),
                    incidents_recorded: 0,
                    evidence: None,
                    cost_telemetry: None,
                };
                serde_json::to_string(&IpcResponse::ok(id, res)).unwrap_or_default()
            }
            RpcMethod::Budget => {
                self.refresh();
                let level = self.governor.level();
                let decision = match level {
                    GovernorLevel::L0Healthy => BudgetDecision::Allow,
                    GovernorLevel::L1Advisory => BudgetDecision::AllowConstrained,
                    GovernorLevel::L2Containment | GovernorLevel::L3SurgicalEmergency => {
                        BudgetDecision::Deny
                    }
                };
                let avail_mib = self.latest_telemetry.memory.available_bytes / (1024 * 1024);
                let res = BudgetResult {
                    storage: None,
                    io: None,
                    schema_version: IPC_SCHEMA_VERSION,
                    decision,
                    level,
                    headroom_ram_mib: avail_mib,
                    headroom_disk_mib: 0,
                    recommended_jobs: match decision {
                        BudgetDecision::Allow => self.hardware.cpu_cores,
                        BudgetDecision::AllowConstrained => (self.hardware.cpu_cores / 2).max(1),
                        BudgetDecision::Deny => 1,
                    },
                    recommended_memory_max_mib: (avail_mib / 2).max(512),
                    active_leases: self.lease_summaries(),
                    reasons: vec![format!("Windows memory load evaluated at {level:?}")],
                };
                serde_json::to_string(&IpcResponse::ok(id, res)).unwrap_or_default()
            }
            RpcMethod::SetProfile => {
                let params: SetProfileRequest =
                    match req.params.and_then(|v| serde_json::from_value(v).ok()) {
                        Some(p) => p,
                        None => {
                            return serde_json::to_string(&IpcResponse::<serde_json::Value>::err(
                                id,
                                IpcErrorCode::InvalidRequest,
                                "missing profile parameter",
                            ))
                            .unwrap_or_default();
                        }
                    };
                let previous_profile = self.config.profile;
                self.config.profile = params.profile;
                let res = SetProfileResult {
                    schema_version: IPC_SCHEMA_VERSION,
                    previous_profile,
                    active_profile: self.config.profile,
                };
                serde_json::to_string(&IpcResponse::ok(id, res)).unwrap_or_default()
            }
            RpcMethod::Freeze | RpcMethod::Thaw => {
                let is_freeze = matches!(req.method, RpcMethod::Freeze);
                let params: FreezeThawRequest =
                    match req.params.and_then(|v| serde_json::from_value(v).ok()) {
                        Some(p) => p,
                        None => {
                            return serde_json::to_string(&IpcResponse::<serde_json::Value>::err(
                                id,
                                IpcErrorCode::InvalidRequest,
                                "missing freeze/thaw target",
                            ))
                            .unwrap_or_default();
                        }
                    };
                if let Ok(pid) = params.target.parse::<u32>() {
                    if is_freeze {
                        match rcop_windows::restraint::live::suspend_process(
                            pid,
                            &params.target,
                            &self.allowlist,
                        ) {
                            Ok(()) => {
                                self.frozen_pids.insert(pid, params.target.clone());
                                let res = FreezeThawResult {
                                    schema_version: IPC_SCHEMA_VERSION,
                                    ok: true,
                                    action: "freeze".to_string(),
                                    target: params.target.clone(),
                                    resolved_cgroup: format!("pid:{pid}"),
                                    frozen: true,
                                    protected_rejected: false,
                                    message: None,
                                };
                                serde_json::to_string(&IpcResponse::ok(id, res)).unwrap_or_default()
                            }
                            Err(e) => {
                                let protected = matches!(
                                    e,
                                    rcop_windows::restraint::WindowsRestraintError::ProtectedProcess { .. }
                                );
                                let res = FreezeThawResult {
                                    schema_version: IPC_SCHEMA_VERSION,
                                    ok: false,
                                    action: "freeze".to_string(),
                                    target: params.target,
                                    resolved_cgroup: format!("pid:{pid}"),
                                    frozen: false,
                                    protected_rejected: protected,
                                    message: Some(e.to_string()),
                                };
                                serde_json::to_string(&IpcResponse::ok(id, res)).unwrap_or_default()
                            }
                        }
                    } else {
                        let ok = rcop_windows::restraint::live::resume_process(pid).is_ok();
                        if ok {
                            self.frozen_pids.remove(&pid);
                        }
                        let res = FreezeThawResult {
                            schema_version: IPC_SCHEMA_VERSION,
                            ok,
                            action: "thaw".to_string(),
                            target: params.target,
                            resolved_cgroup: format!("pid:{pid}"),
                            frozen: false,
                            protected_rejected: false,
                            message: None,
                        };
                        serde_json::to_string(&IpcResponse::ok(id, res)).unwrap_or_default()
                    }
                } else {
                    let res = FreezeThawResult {
                        schema_version: IPC_SCHEMA_VERSION,
                        ok: false,
                        action: if is_freeze { "freeze" } else { "thaw" }.to_string(),
                        target: params.target,
                        resolved_cgroup: "windows-pid".to_string(),
                        frozen: false,
                        protected_rejected: false,
                        message: Some("Windows freeze/thaw requires a numeric PID".to_string()),
                    };
                    serde_json::to_string(&IpcResponse::ok(id, res)).unwrap_or_default()
                }
            }
            RpcMethod::Incidents => {
                let res = IncidentsResult {
                    schema_version: IPC_SCHEMA_VERSION,
                    incidents: Vec::new(),
                };
                serde_json::to_string(&IpcResponse::ok(id, res)).unwrap_or_default()
            }
            RpcMethod::LeaseList => {
                let res = LeaseListResult {
                    schema_version: IPC_SCHEMA_VERSION,
                    leases: self.lease_summaries(),
                };
                serde_json::to_string(&IpcResponse::ok(id, res)).unwrap_or_default()
            }
            RpcMethod::LeaseAcquire => {
                let params: LeaseAcquireRequest =
                    match req.params.and_then(|v| serde_json::from_value(v).ok()) {
                        Some(p) => p,
                        None => {
                            return serde_json::to_string(&IpcResponse::<serde_json::Value>::err(
                                id,
                                IpcErrorCode::InvalidRequest,
                                "missing lease_acquire params",
                            ))
                            .unwrap_or_default();
                        }
                    };
                let capacity = self.config.builds.max_concurrent_builds.max(1);
                let active_in_slot = self.leases.iter().filter(|l| l.slot == params.slot).count();
                if active_in_slot >= capacity {
                    let res = LeaseAcquireResult {
                        storage: None,
                        io: None,
                        schema_version: IPC_SCHEMA_VERSION,
                        status: LeaseAcquireStatus::DeniedSlotFull,
                        lease: None,
                        active_in_slot,
                        capacity,
                    };
                    return serde_json::to_string(&IpcResponse::ok(id, res)).unwrap_or_default();
                }
                let lease_id = format!("win-lease-{}", self.next_lease_seq);
                self.next_lease_seq += 1;
                let ttl = params.ttl_s.max(5);
                self.leases.push(WindowsLease {
                    id: lease_id.clone(),
                    slot: params.slot.clone(),
                    owner: params.owner.clone(),
                    pid: params.pid,
                    expires_at: Instant::now() + Duration::from_secs(ttl),
                });
                let res = LeaseAcquireResult {
                    storage: None,
                    io: None,
                    schema_version: IPC_SCHEMA_VERSION,
                    status: LeaseAcquireStatus::Granted,
                    lease: Some(LeaseSummary {
                        id: lease_id,
                        slot: params.slot,
                        owner: params.owner,
                        pid: params.pid,
                        ttl_s: ttl,
                    }),
                    active_in_slot: active_in_slot + 1,
                    capacity,
                };
                serde_json::to_string(&IpcResponse::ok(id, res)).unwrap_or_default()
            }
            RpcMethod::LeaseRenew => {
                let params: LeaseRenewRequest =
                    match req.params.and_then(|v| serde_json::from_value(v).ok()) {
                        Some(p) => p,
                        None => {
                            return serde_json::to_string(&IpcResponse::<serde_json::Value>::err(
                                id,
                                IpcErrorCode::InvalidRequest,
                                "missing lease_renew params",
                            ))
                            .unwrap_or_default();
                        }
                    };
                let mut found = None;
                for l in &mut self.leases {
                    if l.id == params.id {
                        l.expires_at = Instant::now() + Duration::from_secs(params.ttl_s.max(5));
                        found = Some(LeaseSummary {
                            id: l.id.clone(),
                            slot: l.slot.clone(),
                            owner: l.owner.clone(),
                            pid: l.pid,
                            ttl_s: params.ttl_s.max(5),
                        });
                        break;
                    }
                }
                let res = LeaseActionResult {
                    schema_version: IPC_SCHEMA_VERSION,
                    ok: found.is_some(),
                    lease: found,
                    message: None,
                };
                serde_json::to_string(&IpcResponse::ok(id, res)).unwrap_or_default()
            }
            RpcMethod::LeaseRelease => {
                let params: LeaseReleaseRequest =
                    match req.params.and_then(|v| serde_json::from_value(v).ok()) {
                        Some(p) => p,
                        None => {
                            return serde_json::to_string(&IpcResponse::<serde_json::Value>::err(
                                id,
                                IpcErrorCode::InvalidRequest,
                                "missing lease_release params",
                            ))
                            .unwrap_or_default();
                        }
                    };
                let before = self.leases.len();
                self.leases.retain(|l| l.id != params.id);
                let res = LeaseActionResult {
                    schema_version: IPC_SCHEMA_VERSION,
                    ok: self.leases.len() < before,
                    lease: None,
                    message: None,
                };
                serde_json::to_string(&IpcResponse::ok(id, res)).unwrap_or_default()
            }
            RpcMethod::Snapshot => {
                let query: SnapshotQuery = match req.params {
                    Some(val) => match serde_json::from_value(val) {
                        Ok(parsed) => parsed,
                        Err(err) => {
                            return serde_json::to_string(&IpcResponse::<serde_json::Value>::err(
                                id,
                                IpcErrorCode::InvalidRequest,
                                format!("invalid snapshot params: {err}"),
                            ))
                            .unwrap_or_default();
                        }
                    },
                    None => SnapshotQuery::default(),
                };
                let level = self.governor.level();
                let decision = match level {
                    GovernorLevel::L0Healthy => BudgetDecision::Allow,
                    GovernorLevel::L1Advisory => BudgetDecision::AllowConstrained,
                    GovernorLevel::L2Containment | GovernorLevel::L3SurgicalEmergency => {
                        BudgetDecision::Deny
                    }
                };
                let parts = SnapshotParts {
                    capabilities: self.backend.capabilities(),
                    governor: level,
                    sampled_unix_ms: self.latest_sampled_unix_ms,
                    as_of_unix_ms: query.as_of_unix_ms.unwrap_or_else(windows_unix_now_ms),
                    memory_some_avg10: None,
                    io_some_avg10: None,
                    build_slots: self.config.builds.max_concurrent_builds.max(1) as u64,
                    build_slots_used: self.leases.iter().filter(|l| l.slot == "build").count()
                        as u64,
                    startup_slots: 1,
                    startup_slots_used: self.leases.iter().filter(|l| l.slot == "startup").count()
                        as u64,
                    lease_count: self.leases.len() as u64,
                    reserved_bytes: 0,
                    available_ram_bytes: self
                        .latest_sampled_unix_ms
                        .map(|_| self.latest_telemetry.memory.available_bytes),
                    available_disk_bytes: None,
                    decision,
                    reasons: vec![match level {
                        GovernorLevel::L0Healthy => "io_clear",
                        GovernorLevel::L1Advisory => "governor_l1_advisory",
                        GovernorLevel::L2Containment => "governor_l2_containment",
                        GovernorLevel::L3SurgicalEmergency => "governor_l3_surgical_emergency",
                    }
                    .to_string()],
                    retry_ms: 0,
                    journal: None,
                };
                match assemble(&parts) {
                    Ok(doc) => serde_json::to_string(&IpcResponse::ok(id, doc)).unwrap_or_default(),
                    Err(err) => serde_json::to_string(&IpcResponse::<serde_json::Value>::err(
                        id,
                        IpcErrorCode::InternalError,
                        err,
                    ))
                    .unwrap_or_default(),
                }
            }
        }
    }
}

fn windows_unix_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn print_daemon_usage() {
    let bin = std::env::args_os()
        .next()
        .and_then(|arg0| {
            std::path::Path::new(&arg0)
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .map(ToOwned::to_owned)
        })
        .unwrap_or_else(|| "resource-copd".to_string());
    eprintln!("usage: {bin} [--config PATH] [--socket PATH] [--once] [--foreground]");
    eprintln!("example: {bin} --foreground");
    eprintln!("https://github.com/ndx-au/resource-cop/wiki");
}

pub fn main() -> ExitCode {
    let args = match Args::try_parse() {
        Ok(args) => args,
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
            print_daemon_usage();
            return ExitCode::from(u8::try_from(code).unwrap_or(1).max(1));
        }
    };
    let backend = WindowsBackend::new();
    let hardware = match backend.host_hardware() {
        Ok(hw) => hw,
        Err(err) => {
            eprintln!("error: failed to detect Windows hardware: {err}");
            return ExitCode::FAILURE;
        }
    };
    let config = if let Some(path) = args.config.as_deref() {
        match Config::load_explicit_file(path, hardware) {
            Ok(c) => c,
            Err(err) => {
                eprintln!("error: config error: {err}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        match Config::from_profile(ProfileName::Balanced, hardware) {
            Ok(c) => c,
            Err(err) => {
                eprintln!("error: config error: {err}");
                return ExitCode::FAILURE;
            }
        }
    };

    let pipe_name = args
        .socket
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| {
            rcop_windows::service::live::current_user_sid_string()
                .map(|sid| resolve_windows_pipe_name(Some(&sid)))
                .unwrap_or_else(|_| WINDOWS_NAMED_PIPE_PATH.to_string())
        });

    let mut state = WindowsDaemonState::new(backend, hardware, config, pipe_name.clone());
    if args.once {
        state.refresh();
        return ExitCode::SUCCESS;
    }

    while state.service_sm.state == ServiceLifecycleState::Running {
        match rcop_windows::service::live::create_and_accept_named_pipe(&pipe_name) {
            Ok(pipe_file) => {
                let Ok(write_file) = pipe_file.try_clone() else {
                    continue;
                };
                let mut reader = BufReader::new(pipe_file);
                let mut writer = BufWriter::new(write_file);
                if let Ok(line) = read_frame_line(&mut reader) {
                    let resp_line = state.handle_line(&line);
                    let _ = write_frame(
                        &mut writer,
                        &serde_json::from_str::<serde_json::Value>(&resp_line).unwrap_or_default(),
                    );
                }
            }
            Err(err) => {
                eprintln!("warn: Named Pipe accept error on {pipe_name}: {err}");
                std::thread::sleep(Duration::from_millis(250));
            }
        }
    }

    ExitCode::SUCCESS
}

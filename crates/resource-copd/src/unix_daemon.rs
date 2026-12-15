use crate::leases;
use crate::mesh_adapter::MeshAdapter;
use std::collections::HashMap;
use std::fs;
use std::io::{BufReader, BufWriter};
use std::os::unix::io::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use clap::Parser;
use rcop_core::{
    BlackBoxFrame, BlackBoxRingBuffer, Config, GovernorAction, GovernorLevel, GovernorStateMachine,
    GovernorThresholds, HardeningStatus, HostHardware, IncidentSnapshot, PlatformBackend,
    ProcessCandidate, ProtectedAllowlist, TelemetrySnapshot, TmpfsTelemetry, TopMemoryGroup,
    SYSTEM_POLICY_PATH,
};
use rcop_ipc::snapshot::{assemble, SnapshotDocument, SnapshotParts, SnapshotQuery};
use rcop_ipc::{
    decode_and_validate_request, read_frame_line, resolve_user_socket_path, write_frame,
    BudgetDecision, BudgetKind, BudgetRequest, BudgetResult, CostTelemetry, DaemonCostTelemetry,
    DaemonMode, FreezeThawRequest, FreezeThawResult, IncidentSummary, IncidentsRequest,
    IncidentsResult, IpcErrorCode, IpcResponse, LeaseAcquireRequest, LeaseListResult,
    LeaseReleaseRequest, LeaseRenewRequest, LeaseSummary, MemoryGroupSummary, PingResult,
    RpcMethod, SetProfileRequest, SetProfileResult, StatusResult, IPC_SCHEMA_VERSION,
};
use rcop_linux::cgroup::{
    freeze_cgroup, restore_memory_high, set_memory_high, surgical_terminate_pid, thaw_cgroup,
};
use rcop_linux::hardening::{apply_mlockall, apply_oom_score_adj, ProcScanPool};
use rcop_linux::ipc::{
    authorize_peer, bind_secure_unix_listener, current_uid, extract_peer_credentials,
};
#[cfg(target_os = "linux")]
use rcop_linux::psi::{PsiMonitor, DEFAULT_IO_PSI_TRIGGER, DEFAULT_MEMORY_PSI_TRIGGER};
#[cfg(target_os = "linux")]
use rcop_linux::telemetry::collect_telemetry_from_proc_root;
use rcop_linux::telemetry::{read_tmpfs_statvfs, SwapRateTracker};
#[cfg(not(target_os = "macos"))]
use rcop_linux::LinuxBackend;
#[cfg(target_os = "macos")]
use rcop_macos::MacOsBackend;

static SHUTDOWN: AtomicBool = AtomicBool::new(false);
static SIGNAL_WAKE_WRITE_FD: AtomicI32 = AtomicI32::new(-1);

extern "C" fn handle_signal(_sig: libc::c_int) {
    SHUTDOWN.store(true, Ordering::SeqCst);
    let fd = SIGNAL_WAKE_WRITE_FD.load(Ordering::Relaxed);
    if fd >= 0 {
        let byte: u8 = 1;
        // SAFETY: `write` on a nonblocking pipe fd is async-signal-safe per POSIX.
        unsafe {
            let _ = libc::write(fd, (&byte as *const u8).cast::<libc::c_void>(), 1);
        }
    }
}

fn create_signal_wake_pipe() -> Option<(OwnedFd, OwnedFd)> {
    let mut fds = [0 as libc::c_int; 2];
    // SAFETY: `fds` is a valid 2-element array for `pipe`.
    let rc = unsafe { libc::pipe(fds.as_mut_ptr()) };
    if rc != 0 {
        return None;
    }
    for fd in fds {
        unsafe {
            let _ = libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
            let flags = libc::fcntl(fd, libc::F_GETFL);
            if flags >= 0 {
                let _ = libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
            }
        }
    }
    // SAFETY: `pipe` succeeded and returned two valid owned file descriptors.
    let read_fd = unsafe { OwnedFd::from_raw_fd(fds[0]) };
    let write_fd = unsafe { OwnedFd::from_raw_fd(fds[1]) };
    SIGNAL_WAKE_WRITE_FD.store(write_fd.as_raw_fd(), Ordering::SeqCst);
    Some((read_fd, write_fd))
}

fn install_signal_handlers() {
    // SAFETY: `handle_signal` is async-signal-safe (atomic store + nonblocking pipe write).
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
    about = "Hardened workstation resource watchdog daemon",
    after_help = "Documentation: https://github.com/ndx-au/resource-cop/wiki"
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

    /// Optional `/proc` root override for deterministic telemetry/chaos testing.
    #[arg(long, value_name = "PATH")]
    proc_root: Option<PathBuf>,

    /// Disable governor containment actions (known-bad control 4a).
    #[arg(long)]
    disable_governor: bool,

    /// Override auto-thaw cooldown in milliseconds (default: 30000 ms).
    #[arg(long, default_value_t = 30_000)]
    thaw_cooldown_ms: u64,

    /// Override L2 PSI `some` avg10 threshold (default: 20.0).
    #[arg(long)]
    l2_psi_some: Option<f64>,

    /// Opt in to passive local `meshd` IPC summary export (default: disabled).
    #[arg(long)]
    mesh: bool,

    /// Override local `meshd` Unix domain socket path when `--mesh` is enabled.
    #[arg(long, value_name = "PATH")]
    mesh_socket: Option<PathBuf>,

    /// Observe a named systemd .service, up to 16 (Linux only, disabled by default).
    #[cfg(target_os = "linux")]
    #[arg(long, value_name = "UNIT")]
    observe_service: Vec<String>,

    /// Observe the user manager instead of the system manager.
    #[cfg(target_os = "linux")]
    #[arg(long, requires = "observe_service")]
    observe_user_services: bool,

    /// Override background sample/recorder interval in milliseconds.
    #[arg(long, value_name = "MS")]
    sample_interval_ms: Option<u64>,
}

struct ThrottledScope {
    cgroup_dir: PathBuf,
    previous_memory_high: String,
    frozen: bool,
}

#[cfg(target_os = "linux")]
mod services;
#[cfg(target_os = "linux")]
mod startup;

struct DaemonState {
    #[cfg(target_os = "linux")]
    service_observer: services::Observer,
    #[cfg(target_os = "linux")]
    startup: startup::Provider,
    hardening: HardeningStatus,
    scan_pool: ProcScanPool,
    allowlist: ProtectedAllowlist,
    #[allow(dead_code)]
    swap_tracker: SwapRateTracker,
    ring: BlackBoxRingBuffer,
    governor: GovernorStateMachine,
    latest_telemetry: Option<TelemetrySnapshot>,
    latest_sampled_unix_ms: Option<u64>,
    latest_root_fs: Option<TmpfsTelemetry>,
    latest_top_groups: Vec<MemoryGroupSummary>,
    incidents_dir: PathBuf,
    watch_cgroup: Option<PathBuf>,
    proc_root: PathBuf,
    throttled_scopes: Vec<ThrottledScope>,
    manually_frozen_scopes: Vec<PathBuf>,
    io: crate::io_pressure::IoPressure,
    leases: leases::LeaseManager,
    #[cfg(target_os = "linux")]
    history: crate::recorder::Recorder,
    #[cfg(not(target_os = "linux"))]
    incidents_recorded: u64,
    last_proc_scan: Instant,
    last_sample_latency_us: u64,
    max_sample_latency_us: u64,
}

fn unix_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn current_process_rss_bytes() -> u64 {
    #[cfg(target_os = "linux")]
    {
        if let Ok(statm) = fs::read_to_string("/proc/self/statm") {
            if let Some(rss_pages_str) = statm.split_whitespace().nth(1) {
                if let Ok(rss_pages) = rss_pages_str.parse::<u64>() {
                    // SAFETY: `sysconf(_SC_PAGESIZE)` is a standard POSIX query.
                    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
                    let page_bytes = if page_size > 0 {
                        page_size as u64
                    } else {
                        4096
                    };
                    return rss_pages.saturating_mul(page_bytes);
                }
            }
        }
    }
    0
}

fn current_open_fd_count() -> u64 {
    #[cfg(target_os = "linux")]
    {
        if let Ok(entries) = fs::read_dir("/proc/self/fd") {
            return entries.count() as u64;
        }
    }
    0
}

const IDLE_SAMPLE_INTERVAL: Duration = Duration::from_secs(15);
const IDLE_PROC_HYGIENE_INTERVAL: Duration = Duration::from_secs(60);

impl DaemonState {
    fn build_passive_snapshot(
        &self,
        config: &Config,
        backend: &dyn PlatformBackend,
        as_of_unix_ms: u64,
    ) -> Result<SnapshotDocument, String> {
        let now = Instant::now();
        let active_leases = self.leases.summaries_passive(now);
        #[cfg(target_os = "linux")]
        let adjusted = self
            .startup
            .available(self.latest_telemetry.as_ref(), &active_leases);
        #[cfg(not(target_os = "linux"))]
        let adjusted = self.latest_telemetry.clone();
        let mut budget = evaluate_budget(
            &BudgetRequest::default(),
            config,
            self.governor.level(),
            adjusted.as_ref(),
            self.latest_root_fs.as_ref(),
            &active_leases,
        );
        let io = self.io.preview(now);
        let retry_ms = if io.deferred {
            budget.decision = BudgetDecision::Deny;
            budget.reasons.push(io.reason.clone());
            io.retry_ms
        } else {
            if budget.reasons.is_empty() {
                budget.reasons.push(io.reason.clone());
            }
            0
        };
        #[cfg(target_os = "linux")]
        let journal = Some(self.history.journal_parts());
        #[cfg(not(target_os = "linux"))]
        let journal = None;
        let parts = SnapshotParts {
            capabilities: backend.capabilities(),
            governor: self.governor.level(),
            sampled_unix_ms: self.latest_sampled_unix_ms,
            as_of_unix_ms,
            memory_some_avg10: self
                .latest_telemetry
                .as_ref()
                .and_then(|t| t.psi.memory)
                .map(|p| p.some.avg10),
            io_some_avg10: self
                .latest_telemetry
                .as_ref()
                .and_then(|t| t.psi.io)
                .map(|p| p.some.avg10),
            build_slots: config.builds.max_concurrent_builds.max(1) as u64,
            build_slots_used: active_leases.iter().filter(|l| l.slot == "build").count() as u64,
            startup_slots: 1,
            startup_slots_used: active_leases.iter().filter(|l| l.slot == "startup").count() as u64,
            lease_count: active_leases.len() as u64,
            reserved_bytes: self.leases.reserved_bytes(),
            available_ram_bytes: adjusted.as_ref().map(|t| t.memory.available_bytes),
            available_disk_bytes: self.latest_root_fs.as_ref().map(|f| f.available_bytes),
            decision: budget.decision,
            reasons: budget.reasons,
            retry_ms,
            journal,
        };
        assemble(&parts)
    }

    fn io_admission(&mut self, now: Instant) -> rcop_ipc::IoAdmission {
        let result = self.io.admission(now);
        #[cfg(target_os = "linux")]
        let mut result = result;
        #[cfg(target_os = "linux")]
        if let Some(groups) = self.history.workloads() {
            result.attribution_available = true;
            for group in groups {
                if group.read_bytes.is_some_and(|n| n > 0) {
                    result.readers.push(group.id.clone());
                }
                if group.write_bytes.is_some_and(|n| n > 0) {
                    result.writers.push(group.id.clone());
                }
                if group.read_bytes == Some(0)
                    && group.write_bytes == Some(0)
                    && group.io_some_avg10.is_some_and(|v| v > 0.)
                {
                    result.waiters.push(group.id);
                }
            }
        }
        result
    }

    fn sample_and_evaluate(&mut self, now: Instant, force_proc_scan: bool) {
        let sample_t0 = Instant::now();
        #[cfg(target_os = "linux")]
        let snap = {
            let cg_psi = self
                .watch_cgroup
                .as_ref()
                .map(|p| p.join("memory.pressure"));
            let Ok(snap) = collect_telemetry_from_proc_root(
                &self.proc_root,
                Some(&mut self.swap_tracker),
                cg_psi.as_deref(),
            ) else {
                self.io.sample(now, None, None);
                return;
            };
            self.io.sample(
                now,
                snap.psi.io.map(|i| i.some.avg10),
                crate::io_pressure::queue_depth(&self.proc_root),
            );
            snap
        };
        #[cfg(target_os = "macos")]
        let snap = {
            let Ok(snap) = rcop_macos::telemetry::live::collect_macos_telemetry() else {
                return;
            };
            snap
        };

        let action = self.governor.evaluate(&snap, now);
        let need_proc_scan = force_proc_scan
            || self.watch_cgroup.is_some()
            || !matches!(self.governor.level(), GovernorLevel::L0Healthy)
            || !matches!(action, GovernorAction::None)
            || now.duration_since(self.last_proc_scan) >= IDLE_PROC_HYGIENE_INTERVAL;

        let (top_groups, top_five) = if need_proc_scan {
            let _ = self.scan_pool.scan_proc_root(&self.proc_root);
            self.last_proc_scan = now;
            (
                build_top_groups(self.scan_pool.entries()),
                build_top_five_groups(self.scan_pool.entries()),
            )
        } else {
            (
                [TopMemoryGroup::default(); 4],
                self.latest_top_groups.clone(),
            )
        };

        self.ring
            .push(BlackBoxFrame::from_telemetry(&snap, top_groups));
        #[cfg(target_os = "linux")]
        {
            use rcop_linux::history::Outcome;
            let (name, outcome) = match action {
                GovernorAction::ContainL2 { .. } => ("L2", Outcome::Proposed),
                GovernorAction::EscalateL3 { .. } => ("L3", Outcome::Proposed),
                GovernorAction::Advisory { .. } => ("advisory", Outcome::Observed),
                GovernorAction::ThawToL0 { .. } => ("thaw", Outcome::Proposed),
                _ if !self.governor.is_enabled() => ("containment", Outcome::Skipped),
                _ => ("none", Outcome::Observed),
            };
            self.history.sample(&snap, name, outcome);
        }
        self.latest_telemetry = Some(snap);
        self.latest_sampled_unix_ms = Some(unix_now_ms());
        self.latest_root_fs = read_tmpfs_statvfs(Path::new("/")).ok();
        self.latest_top_groups = top_five;
        let sample_latency_us = sample_t0.elapsed().as_micros() as u64;
        self.last_sample_latency_us = sample_latency_us;
        self.max_sample_latency_us = self.max_sample_latency_us.max(sample_latency_us);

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

    fn action_result(&mut self, action: &'static str, success: Option<bool>) {
        #[cfg(target_os = "linux")]
        if let Some(snap) = &self.latest_telemetry {
            use rcop_linux::history::Outcome;
            self.history.sample(
                snap,
                action,
                match success {
                    Some(true) => Outcome::Completed,
                    Some(false) => Outcome::Failed,
                    None => Outcome::Skipped,
                },
            );
        }
        #[cfg(not(target_os = "linux"))]
        let _ = (action, success);
    }

    fn apply_l2_containment(&mut self, reason: &str) {
        let mut success = None;
        let mut target_desc = "none".to_string();
        if let Some(ref cg_dir) = self.watch_cgroup {
            if !self.cgroup_contains_protected(cg_dir) {
                let already = self
                    .throttled_scopes
                    .iter()
                    .any(|s| s.cgroup_dir == *cg_dir);
                if !already {
                    let high = set_memory_high(cg_dir, 64 * 1024 * 1024);
                    let high_ok = high.is_ok();
                    let prev = high.unwrap_or_else(|_| "max".into());
                    let frozen = freeze_cgroup(cg_dir).is_ok();
                    success = Some(high_ok && frozen);
                    self.throttled_scopes.push(ThrottledScope {
                        cgroup_dir: cg_dir.clone(),
                        previous_memory_high: prev,
                        frozen,
                    });
                    target_desc = cg_dir.display().to_string();
                }
            }
        }
        self.action_result("L2", success);
        self.record_incident("L2", reason, "memory.high + cgroup.freeze", &target_desc);
    }

    fn apply_l3_emergency(&mut self, reason: &str) {
        let mut success = None;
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
                    success = Some(
                        surgical_terminate_pid(target, &self.allowlist, Duration::from_millis(250))
                            .is_ok(),
                    );
                    target_desc = format!("pid={} ({})", target.pid, target.comm);
                }
            }
        }
        self.action_result("L3", success);
        self.record_incident("L3", reason, "surgical_terminate_pid", &target_desc);
    }

    fn thaw_all_scopes(&mut self) {
        let any = !self.throttled_scopes.is_empty();
        let mut success = true;
        for scope in self.throttled_scopes.drain(..) {
            if scope.frozen {
                success &= thaw_cgroup(&scope.cgroup_dir).is_ok();
            }
            success &= restore_memory_high(&scope.cgroup_dir, &scope.previous_memory_high).is_ok();
        }
        self.action_result("thaw", any.then_some(success));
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
        #[cfg(target_os = "linux")]
        self.history.report(snapshot);
        #[cfg(not(target_os = "linux"))]
        if rcop_core::write_incident_snapshot(&self.incidents_dir, &snapshot).is_ok() {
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
    for (slot, entry) in top.iter_mut().zip(sorted) {
        *slot = TopMemoryGroup::new(entry.comm(), entry.total_mem_bytes(), 1);
    }
    top
}

fn build_top_five_groups(entries: &[rcop_linux::hardening::ProcEntry]) -> Vec<MemoryGroupSummary> {
    let mut by_name: HashMap<&str, (u64, u32)> = HashMap::new();
    for entry in entries {
        let name = entry.comm();
        let slot = by_name.entry(name).or_insert((0, 0));
        slot.0 = slot.0.saturating_add(entry.total_mem_bytes());
        slot.1 = slot.1.saturating_add(1);
    }
    let mut groups: Vec<MemoryGroupSummary> = by_name
        .into_iter()
        .map(|(name, (total_bytes, process_count))| MemoryGroupSummary {
            name: name.to_string(),
            total_bytes,
            process_count,
        })
        .collect();
    groups.sort_by(|a, b| {
        b.total_bytes
            .cmp(&a.total_bytes)
            .then_with(|| a.name.cmp(&b.name))
    });
    groups.truncate(5);
    groups
}

#[cfg(target_os = "linux")]
fn default_incidents_dir() -> PathBuf {
    rcop_linux::history::default_dir()
}

#[cfg(not(target_os = "linux"))]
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

fn invoked_bin_name(default: &str) -> String {
    std::env::args_os()
        .next()
        .and_then(|arg0| {
            Path::new(&arg0)
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .map(ToOwned::to_owned)
        })
        .unwrap_or_else(|| default.to_string())
}

fn print_daemon_usage() {
    let bin = invoked_bin_name("resource-copd");
    eprintln!(
        "usage: {bin} [--config PATH] [--socket PATH] [--incidents-dir PATH] [--disable-governor]"
    );
    eprintln!("example: {bin} --disable-governor");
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
    #[cfg(target_os = "linux")]
    if let Err(error) = services::validate(&args.observe_service) {
        eprintln!("error: {error}");
        return ExitCode::FAILURE;
    }
    #[cfg(not(target_os = "macos"))]
    let backend = LinuxBackend::new();
    #[cfg(target_os = "macos")]
    let backend = MacOsBackend::new();

    let hardware = match backend.host_hardware() {
        Ok(hw) => hw,
        Err(err) => {
            eprintln!("error: failed to detect host hardware: {err}");
            return ExitCode::FAILURE;
        }
    };

    let mut config = match load_config(args.config.as_deref(), hardware) {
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

    let _signal_wake_pipe = create_signal_wake_pipe();
    let signal_wake_read_fd = _signal_wake_pipe.as_ref().map(|(r, _)| r.as_raw_fd());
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

    #[cfg(target_os = "linux")]
    let cg_pressure = args
        .watch_cgroup
        .as_ref()
        .map(|p| p.join("memory.pressure"));
    #[cfg(target_os = "linux")]
    let mut psi_monitor = if args
        .proc_root
        .as_deref()
        .is_some_and(|root| root != Path::new("/proc"))
    {
        None
    } else {
        PsiMonitor::new(
            DEFAULT_MEMORY_PSI_TRIGGER,
            Some(DEFAULT_IO_PSI_TRIGGER),
            cg_pressure.as_deref(),
        )
        .ok()
    };

    let proc_root = args.proc_root.unwrap_or_else(|| PathBuf::from("/proc"));
    let incidents_dir = args.incidents_dir.unwrap_or_else(default_incidents_dir);
    let mut state = DaemonState {
        #[cfg(target_os = "linux")]
        service_observer: services::Observer::start(
            args.observe_service,
            args.observe_user_services,
        ),
        hardening,
        scan_pool,
        allowlist: ProtectedAllowlist::new(std::process::id()),
        swap_tracker: SwapRateTracker::new(0),
        ring,
        governor: GovernorStateMachine::new(thresholds),
        latest_telemetry: None,
        latest_sampled_unix_ms: None,
        latest_root_fs: None,
        latest_top_groups: Vec::new(),
        #[cfg(target_os = "linux")]
        history: crate::recorder::Recorder::start(proc_root.clone(), incidents_dir.clone()),
        incidents_dir,
        watch_cgroup: args.watch_cgroup,
        proc_root,
        throttled_scopes: Vec::new(),
        manually_frozen_scopes: Vec::new(),
        io: Default::default(),
        #[cfg(target_os = "linux")]
        startup: startup::Provider::default(),
        leases: leases::LeaseManager::new(),
        #[cfg(not(target_os = "linux"))]
        incidents_recorded: 0,
        last_proc_scan: Instant::now(),
        last_sample_latency_us: 0,
        max_sample_latency_us: 0,
    };

    let mut mesh_adapter = MeshAdapter::new(
        args.mesh || config.mesh.enabled,
        args.mesh_socket
            .or_else(|| config.mesh.meshd_socket.clone()),
        config.mesh.export_interval_ms,
    );

    state.sample_and_evaluate(Instant::now(), true);
    #[cfg(target_os = "linux")]
    {
        let _ = state.history.flush(Duration::from_secs(2));
    }
    if mesh_adapter.is_enabled() {
        if let Ok(doc) = state.build_passive_snapshot(&config, &backend, unix_now_ms()) {
            mesh_adapter.publish_snapshot(&doc);
        }
    }

    let expected_uid = current_uid();
    run_accept_loop(
        &listener,
        &socket_path,
        expected_uid,
        &mut config,
        hardware,
        &backend,
        &mut state,
        &mesh_adapter,
        args.sample_interval_ms,
        #[cfg(target_os = "linux")]
        psi_monitor.as_mut(),
        signal_wake_read_fd,
    );

    mesh_adapter.withdraw();

    SIGNAL_WAKE_WRITE_FD.store(-1, Ordering::SeqCst);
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
    config: &mut Config,
    hardware: HostHardware,
    backend: &dyn PlatformBackend,
    state: &mut DaemonState,
    mesh_adapter: &MeshAdapter,
    sample_interval_override_ms: Option<u64>,
    #[cfg(target_os = "linux")] mut psi_monitor: Option<&mut PsiMonitor>,
    signal_wake_read_fd: Option<RawFd>,
) {
    let mut last_sample = Instant::now();
    let idle_interval = if let Some(ms) = sample_interval_override_ms {
        Duration::from_millis(ms.max(10))
    } else if state.watch_cgroup.is_some() {
        Duration::from_millis(100)
    } else {
        IDLE_SAMPLE_INTERVAL
    };

    while !SHUTDOWN.load(Ordering::SeqCst) {
        let mut pollfds: Vec<libc::pollfd> = Vec::with_capacity(8);

        let listener_idx = pollfds.len();
        pollfds.push(libc::pollfd {
            fd: listener.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        });

        let wake_idx = signal_wake_read_fd.map(|fd| {
            let idx = pollfds.len();
            pollfds.push(libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            });
            idx
        });

        #[cfg(target_os = "linux")]
        let psi_idx = psi_monitor
            .as_ref()
            .filter(|m| m.watched_count() > 0)
            .map(|m| {
                let idx = pollfds.len();
                pollfds.push(libc::pollfd {
                    fd: m.epoll_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                });
                idx
            });

        let pidfd_start = pollfds.len();
        let pidfds = state.leases.active_pidfds();
        for fd in &pidfds {
            pollfds.push(libc::pollfd {
                fd: *fd,
                events: libc::POLLIN,
                revents: 0,
            });
        }

        let elapsed = Instant::now().duration_since(last_sample);
        let sample_interval = if sample_interval_override_ms.is_some() {
            idle_interval
        } else if state.io.active() || state.proc_root != Path::new("/proc") {
            idle_interval.min(Duration::from_millis(500))
        } else {
            idle_interval
        };
        let mut remaining = sample_interval.saturating_sub(elapsed);
        if !pidfds.is_empty() || !state.leases.is_empty() {
            remaining = remaining.min(Duration::from_millis(250));
        }
        let timeout_ms = (remaining.as_millis().clamp(1, i32::MAX as u128)) as libc::c_int;

        // SAFETY: `pollfds` points to `pollfds.len()` valid `pollfd` structs.
        let ready = unsafe {
            libc::poll(
                pollfds.as_mut_ptr(),
                pollfds.len() as libc::nfds_t,
                timeout_ms,
            )
        };

        if SHUTDOWN.load(Ordering::SeqCst) {
            break;
        }
        if let Some(idx) = wake_idx {
            if pollfds[idx].revents & libc::POLLIN != 0 {
                break;
            }
        }

        let pidfd_triggered = pollfds[pidfd_start..]
            .iter()
            .any(|p| p.revents & (libc::POLLIN | libc::POLLERR | libc::POLLHUP) != 0);
        if pidfd_triggered || !pidfds.is_empty() || !state.leases.is_empty() {
            state.leases.reap_dead_and_expired(Instant::now());
        }

        #[cfg(target_os = "linux")]
        if let Some(idx) = psi_idx {
            if pollfds[idx].revents & libc::POLLIN != 0 {
                if let Some(ref mut monitor) = psi_monitor {
                    if let Ok(rcop_linux::psi::PsiWaitResult::Triggered(sources)) = monitor.wait(0)
                    {
                        let now = Instant::now();
                        let memory_event =
                            sources.iter().any(|s| *s != rcop_linux::psi::PsiSource::Io);
                        state.sample_and_evaluate(now, memory_event);
                        if mesh_adapter.is_enabled() {
                            if let Ok(doc) =
                                state.build_passive_snapshot(config, backend, unix_now_ms())
                            {
                                mesh_adapter.publish_snapshot(&doc);
                            }
                        }
                        last_sample = now;
                    }
                }
            }
        }

        let now = Instant::now();
        if now.duration_since(last_sample) >= sample_interval {
            state.sample_and_evaluate(now, false);
            if mesh_adapter.is_enabled() {
                if let Ok(doc) = state.build_passive_snapshot(config, backend, unix_now_ms()) {
                    mesh_adapter.publish_snapshot(&doc);
                }
            }
            last_sample = now;
        }

        if ready <= 0 || (pollfds[listener_idx].revents & libc::POLLIN == 0) {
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
                    mesh_adapter,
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

#[allow(clippy::too_many_arguments)]
fn handle_client(
    stream: UnixStream,
    socket_path: &Path,
    expected_uid: u32,
    config: &mut Config,
    hardware: HostHardware,
    backend: &dyn PlatformBackend,
    state: &mut DaemonState,
    mesh_adapter: &MeshAdapter,
) {
    // On BSD/macOS, accepted sockets inherit `O_NONBLOCK` from the listening socket.
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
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
        RpcMethod::ServiceObservation => {
            #[cfg(target_os = "linux")]
            let doc = state.service_observer.snapshot();
            #[cfg(not(target_os = "linux"))]
            let doc =
                serde_json::json!({"schema_version": 1, "status": "unsupported", "services": []});
            let _ = write_frame(&mut writer, &IpcResponse::ok(req.id, doc));
        }
        RpcMethod::StartupLease => {
            #[cfg(target_os = "linux")]
            let resp = startup::handle(state, config, creds.pid.max(0) as u32, req);
            #[cfg(not(target_os = "linux"))]
            let resp = IpcResponse::<serde_json::Value>::err(
                req.id,
                IpcErrorCode::MethodNotFound,
                "startup leases require Linux",
            );
            let _ = write_frame(&mut writer, &resp);
        }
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
            let now = Instant::now();
            let active_leases = state.leases.summaries(now);
            let active_throttled_scopes = state.throttled_scopes.len();
            let mut frozen_scopes: Vec<String> = state
                .throttled_scopes
                .iter()
                .filter(|s| s.frozen)
                .map(|s| s.cgroup_dir.display().to_string())
                .collect();
            for p in &state.manually_frozen_scopes {
                let s = p.display().to_string();
                if !frozen_scopes.contains(&s) {
                    frozen_scopes.push(s);
                }
            }
            let active_frozen_scopes = frozen_scopes.len();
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
                    root_fs: state.latest_root_fs.clone(),
                    hardening: Some(state.hardening.clone()),
                    active_throttled_scopes,
                    active_frozen_scopes,
                    active_leases,
                    frozen_scopes,
                    top_memory_groups: state.latest_top_groups.clone(),
                    #[cfg(target_os = "linux")]
                    evidence: Some(state.history.status()),
                    #[cfg(not(target_os = "linux"))]
                    evidence: None,
                    #[cfg(target_os = "linux")]
                    incidents_recorded: state.history.reports(),
                    #[cfg(not(target_os = "linux"))]
                    incidents_recorded: state.incidents_recorded,
                    cost_telemetry: Some(CostTelemetry {
                        daemon: DaemonCostTelemetry {
                            cpu_time_us: crate::mesh_adapter::thread_cpu_time_us(),
                            rss_bytes: current_process_rss_bytes(),
                            open_handles: current_open_fd_count(),
                            sample_latency_us: state.last_sample_latency_us,
                            max_sample_latency_us: state.max_sample_latency_us,
                            upstream_sampler_count: 1,
                        },
                        exporter: mesh_adapter.cost_telemetry(),
                    }),
                },
            );
            let _ = write_frame(&mut writer, &resp);
        }
        RpcMethod::Budget => {
            let budget_req: BudgetRequest = match req.params {
                Some(val) => match serde_json::from_value(val) {
                    Ok(parsed) => parsed,
                    Err(err) => {
                        let resp: IpcResponse<serde_json::Value> = IpcResponse::err(
                            req.id,
                            IpcErrorCode::InvalidRequest,
                            format!("invalid budget params: {err}"),
                        );
                        let _ = write_frame(&mut writer, &resp);
                        return;
                    }
                },
                None => BudgetRequest::default(),
            };
            let active_leases = state.leases.summaries(Instant::now());
            #[cfg(target_os = "linux")]
            let adjusted = state
                .startup
                .available(state.latest_telemetry.as_ref(), &active_leases);
            #[cfg(not(target_os = "linux"))]
            let adjusted = state.latest_telemetry.clone();
            let mut result = evaluate_budget(
                &budget_req,
                config,
                state.governor.level(),
                adjusted.as_ref(),
                state.latest_root_fs.as_ref(),
                &active_leases,
            );
            if let Some(storage) = &budget_req.storage {
                let preview = state.leases.preview(storage);
                result.headroom_disk_mib = preview.remaining_bytes / (1 << 20);
                if let Some(reason) = &preview.reason {
                    result.reasons.push(reason.clone());
                    result.decision = BudgetDecision::Deny;
                    result.recommended_jobs = 0;
                    result.recommended_memory_max_mib = 0;
                }
                result.storage = Some(preview);
            }
            let io = state.io_admission(Instant::now());
            if io.deferred {
                result.decision = BudgetDecision::Deny;
                result.recommended_jobs = 0;
                result.recommended_memory_max_mib = 0;
                result.reasons.push(io.reason.clone());
            }
            result.io = Some(io);
            let resp = IpcResponse::ok(req.id, result);
            let _ = write_frame(&mut writer, &resp);
        }
        RpcMethod::Snapshot => {
            let query: SnapshotQuery = match req.params {
                Some(val) => match serde_json::from_value(val) {
                    Ok(parsed) => parsed,
                    Err(err) => {
                        let resp: IpcResponse<serde_json::Value> = IpcResponse::err(
                            req.id,
                            IpcErrorCode::InvalidRequest,
                            format!("invalid snapshot params: {err}"),
                        );
                        let _ = write_frame(&mut writer, &resp);
                        return;
                    }
                },
                None => SnapshotQuery::default(),
            };
            match state.build_passive_snapshot(
                config,
                backend,
                query.as_of_unix_ms.unwrap_or_else(unix_now_ms),
            ) {
                Ok(doc) => {
                    let resp = IpcResponse::ok(req.id, doc);
                    let _ = write_frame(&mut writer, &resp);
                }
                Err(err) => {
                    let resp: IpcResponse<serde_json::Value> =
                        IpcResponse::err(req.id, IpcErrorCode::InternalError, err);
                    let _ = write_frame(&mut writer, &resp);
                }
            }
        }
        RpcMethod::LeaseAcquire => {
            let Some(val) = req.params else {
                let resp: IpcResponse<serde_json::Value> = IpcResponse::err(
                    req.id,
                    IpcErrorCode::InvalidRequest,
                    "missing lease_acquire params",
                );
                let _ = write_frame(&mut writer, &resp);
                return;
            };
            let lease_req: LeaseAcquireRequest = match serde_json::from_value(val) {
                Ok(parsed) => parsed,
                Err(err) => {
                    let resp: IpcResponse<serde_json::Value> = IpcResponse::err(
                        req.id,
                        IpcErrorCode::InvalidRequest,
                        format!("invalid lease_acquire params: {err}"),
                    );
                    let _ = write_frame(&mut writer, &resp);
                    return;
                }
            };
            #[cfg(target_os = "linux")]
            if lease_req.slot == "startup" {
                let resp = IpcResponse::<serde_json::Value>::err(
                    req.id,
                    IpcErrorCode::InvalidRequest,
                    "use startup_lease for cold starts",
                );
                let _ = write_frame(&mut writer, &resp);
                return;
            }
            let holder_pid = if lease_req.pid == 0 {
                creds.pid.max(0) as u32
            } else {
                lease_req.pid
            };
            let now = Instant::now();
            let heavy = matches!(
                lease_req.slot.as_str(),
                "build"
                    | "scan"
                    | "heavy-test"
                    | "docker"
                    | "agent"
                    | "startup"
                    | "test"
                    | "container"
            );
            if heavy
                && !state
                    .io
                    .permit(&lease_req.slot, &lease_req.owner, holder_pid, now)
            {
                let active_in_slot = state
                    .leases
                    .summaries(now)
                    .iter()
                    .filter(|l| l.slot == lease_req.slot)
                    .count();
                let res = rcop_ipc::LeaseAcquireResult {
                    schema_version: IPC_SCHEMA_VERSION,
                    status: rcop_ipc::LeaseAcquireStatus::DeferredIo,
                    lease: None,
                    active_in_slot,
                    capacity: state.leases.slot_capacity(&lease_req.slot, config),
                    storage: None,
                    io: Some(state.io_admission(now)),
                };
                let _ = write_frame(&mut writer, &IpcResponse::ok(req.id, res));
                return;
            }
            let mut res = state.leases.acquire(&lease_req, holder_pid, config, now);
            if heavy && res.lease.is_some() {
                state.io.granted(now);
            }
            res.io = Some(state.io_admission(now));
            let resp = IpcResponse::ok(req.id, res);
            let _ = write_frame(&mut writer, &resp);
        }
        RpcMethod::LeaseRenew => {
            let Some(val) = req.params else {
                let resp: IpcResponse<serde_json::Value> = IpcResponse::err(
                    req.id,
                    IpcErrorCode::InvalidRequest,
                    "missing lease_renew params",
                );
                let _ = write_frame(&mut writer, &resp);
                return;
            };
            let renew_req: LeaseRenewRequest = match serde_json::from_value(val) {
                Ok(parsed) => parsed,
                Err(err) => {
                    let resp: IpcResponse<serde_json::Value> = IpcResponse::err(
                        req.id,
                        IpcErrorCode::InvalidRequest,
                        format!("invalid lease_renew params: {err}"),
                    );
                    let _ = write_frame(&mut writer, &resp);
                    return;
                }
            };
            let res = state
                .leases
                .renew(&renew_req.id, renew_req.ttl_s, Instant::now());
            let resp = IpcResponse::ok(req.id, res);
            let _ = write_frame(&mut writer, &resp);
        }
        RpcMethod::LeaseRelease => {
            let Some(val) = req.params else {
                let resp: IpcResponse<serde_json::Value> = IpcResponse::err(
                    req.id,
                    IpcErrorCode::InvalidRequest,
                    "missing lease_release params",
                );
                let _ = write_frame(&mut writer, &resp);
                return;
            };
            let rel_req: LeaseReleaseRequest = match serde_json::from_value(val) {
                Ok(parsed) => parsed,
                Err(err) => {
                    let resp: IpcResponse<serde_json::Value> = IpcResponse::err(
                        req.id,
                        IpcErrorCode::InvalidRequest,
                        format!("invalid lease_release params: {err}"),
                    );
                    let _ = write_frame(&mut writer, &resp);
                    return;
                }
            };
            let res = state.leases.release(&rel_req.id, Instant::now());
            let resp = IpcResponse::ok(req.id, res);
            let _ = write_frame(&mut writer, &resp);
        }
        RpcMethod::LeaseList => {
            let leases = state.leases.summaries(Instant::now());
            let resp = IpcResponse::ok(
                req.id,
                LeaseListResult {
                    schema_version: IPC_SCHEMA_VERSION,
                    leases,
                },
            );
            let _ = write_frame(&mut writer, &resp);
        }
        RpcMethod::Freeze | RpcMethod::Thaw => {
            let is_freeze = matches!(req.method, RpcMethod::Freeze);
            let action_name = if is_freeze { "freeze" } else { "thaw" };
            let Some(val) = req.params else {
                let resp: IpcResponse<serde_json::Value> = IpcResponse::err(
                    req.id,
                    IpcErrorCode::InvalidRequest,
                    format!("missing {action_name} params"),
                );
                let _ = write_frame(&mut writer, &resp);
                return;
            };
            let ft_req: FreezeThawRequest = match serde_json::from_value(val) {
                Ok(parsed) => parsed,
                Err(err) => {
                    let resp: IpcResponse<serde_json::Value> = IpcResponse::err(
                        req.id,
                        IpcErrorCode::InvalidRequest,
                        format!("invalid {action_name} params: {err}"),
                    );
                    let _ = write_frame(&mut writer, &resp);
                    return;
                }
            };
            let result = handle_freeze_thaw(state, &ft_req.target, is_freeze);
            let resp = IpcResponse::ok(req.id, result);
            let _ = write_frame(&mut writer, &resp);
        }
        RpcMethod::Incidents => {
            let inc_req: IncidentsRequest = match req.params {
                Some(val) => serde_json::from_value(val).unwrap_or(IncidentsRequest { last: 10 }),
                None => IncidentsRequest { last: 10 },
            };
            let incidents = collect_incidents(&state.incidents_dir, inc_req.last);
            let resp = IpcResponse::ok(
                req.id,
                IncidentsResult {
                    schema_version: IPC_SCHEMA_VERSION,
                    incidents,
                },
            );
            let _ = write_frame(&mut writer, &resp);
        }
        RpcMethod::SetProfile => {
            let Some(val) = req.params else {
                let resp: IpcResponse<serde_json::Value> = IpcResponse::err(
                    req.id,
                    IpcErrorCode::InvalidRequest,
                    "missing set_profile params",
                );
                let _ = write_frame(&mut writer, &resp);
                return;
            };
            let sp_req: SetProfileRequest = match serde_json::from_value(val) {
                Ok(parsed) => parsed,
                Err(err) => {
                    let resp: IpcResponse<serde_json::Value> = IpcResponse::err(
                        req.id,
                        IpcErrorCode::InvalidRequest,
                        format!("invalid set_profile params: {err}"),
                    );
                    let _ = write_frame(&mut writer, &resp);
                    return;
                }
            };
            let previous_profile = config.profile;
            match Config::from_profile(sp_req.profile, hardware) {
                Ok(new_cfg) => {
                    *config = new_cfg;
                    let resp = IpcResponse::ok(
                        req.id,
                        SetProfileResult {
                            schema_version: IPC_SCHEMA_VERSION,
                            previous_profile,
                            active_profile: config.profile,
                        },
                    );
                    let _ = write_frame(&mut writer, &resp);
                }
                Err(err) => {
                    let resp: IpcResponse<serde_json::Value> = IpcResponse::err(
                        req.id,
                        IpcErrorCode::InternalError,
                        format!("failed to apply profile: {err}"),
                    );
                    let _ = write_frame(&mut writer, &resp);
                }
            }
        }
    }
}

fn handle_freeze_thaw(state: &mut DaemonState, target: &str, is_freeze: bool) -> FreezeThawResult {
    let action = if is_freeze { "freeze" } else { "thaw" }.to_string();
    if !is_freeze && target.eq_ignore_ascii_case("all") {
        state.thaw_all_scopes();
        return FreezeThawResult {
            schema_version: IPC_SCHEMA_VERSION,
            ok: true,
            action,
            target: "all".to_string(),
            resolved_cgroup: "all".to_string(),
            frozen: false,
            protected_rejected: false,
            message: Some("all throttled/frozen scopes thawed".to_string()),
        };
    }
    let _ = state.scan_pool.scan_proc_root(Path::new("/proc"));

    let resolved = match resolve_target_cgroup(target, state) {
        Ok(path) => path,
        Err((protected_rejected, msg)) => {
            return FreezeThawResult {
                schema_version: IPC_SCHEMA_VERSION,
                ok: false,
                action,
                target: target.to_string(),
                resolved_cgroup: String::new(),
                frozen: false,
                protected_rejected,
                message: Some(msg),
            };
        }
    };

    if is_freeze && state.cgroup_contains_protected(&resolved) {
        return FreezeThawResult {
            schema_version: IPC_SCHEMA_VERSION,
            ok: false,
            action,
            target: target.to_string(),
            resolved_cgroup: resolved.display().to_string(),
            frozen: false,
            protected_rejected: true,
            message: Some(
                "refused to freeze cgroup containing protected desktop/session process".to_string(),
            ),
        };
    }

    let op_res = if is_freeze {
        freeze_cgroup(&resolved)
    } else {
        thaw_cgroup(&resolved)
    };

    match op_res {
        Ok(()) => {
            if is_freeze {
                if !state.manually_frozen_scopes.contains(&resolved) {
                    state.manually_frozen_scopes.push(resolved.clone());
                }
            } else {
                state.manually_frozen_scopes.retain(|p| p != &resolved);
            }
            FreezeThawResult {
                schema_version: IPC_SCHEMA_VERSION,
                ok: true,
                action,
                target: target.to_string(),
                resolved_cgroup: resolved.display().to_string(),
                frozen: is_freeze,
                protected_rejected: false,
                message: None,
            }
        }
        Err(err) => FreezeThawResult {
            schema_version: IPC_SCHEMA_VERSION,
            ok: false,
            action,
            target: target.to_string(),
            resolved_cgroup: resolved.display().to_string(),
            frozen: false,
            protected_rejected: false,
            message: Some(err.to_string()),
        },
    }
}

fn resolve_target_cgroup(target: &str, state: &DaemonState) -> Result<PathBuf, (bool, String)> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err((false, "empty target".to_string()));
    }

    let direct = Path::new(trimmed);
    if direct.is_dir() && direct.join("cgroup.freeze").exists() {
        return Ok(direct.to_path_buf());
    }

    let under_sys = Path::new("/sys/fs/cgroup").join(trimmed.trim_start_matches('/'));
    if under_sys.is_dir() && under_sys.join("cgroup.freeze").exists() {
        return Ok(under_sys);
    }

    if let Ok(pid) = trimmed.parse::<u32>() {
        if let Some(entry) = state.scan_pool.entries().iter().find(|e| e.pid == pid) {
            if state
                .allowlist
                .is_protected(entry.pid, entry.comm(), entry.cgroup_path())
            {
                return Err((
                    true,
                    format!(
                        "target pid {} ({}) is protected by desktop blast-radius allowlist",
                        entry.pid,
                        entry.comm()
                    ),
                ));
            }
            let cg = Path::new("/sys/fs/cgroup").join(entry.cgroup_path().trim_start_matches('/'));
            if cg.join("cgroup.freeze").exists() {
                return Ok(cg);
            }
            return Err((false, format!("cgroup for pid {pid} has no cgroup.freeze")));
        }
        return Err((false, format!("pid {pid} not found")));
    }

    // Match by process comm or cgroup path substring.
    let mut matched_unprotected: Option<PathBuf> = None;
    for entry in state.scan_pool.entries() {
        let comm = entry.comm();
        let cg_rel = entry.cgroup_path();
        if comm == trimmed || cg_rel.ends_with(trimmed) || cg_rel.contains(trimmed) {
            if state.allowlist.is_protected(entry.pid, comm, cg_rel) {
                return Err((
                    true,
                    format!(
                        "target '{trimmed}' matched protected process '{comm}' (pid {})",
                        entry.pid
                    ),
                ));
            }
            let cg = Path::new("/sys/fs/cgroup").join(cg_rel.trim_start_matches('/'));
            if cg.join("cgroup.freeze").exists() {
                matched_unprotected = Some(cg);
            }
        }
    }

    if let Some(cg) = matched_unprotected {
        return Ok(cg);
    }

    // Check if the target name itself is a protected process name even if not currently matched.
    if state.allowlist.is_protected(0, trimmed, trimmed) {
        return Err((
            true,
            format!("target '{trimmed}' is protected by desktop blast-radius allowlist"),
        ));
    }

    Err((false, format!("target '{trimmed}' not found")))
}

fn collect_incidents(incidents_dir: &Path, last: usize) -> Vec<IncidentSummary> {
    let Ok(entries) = fs::read_dir(incidents_dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
            continue;
        };
        out.push(IncidentSummary {
            timestamp_unix_ms: val["timestamp_unix_ms"].as_u64().unwrap_or(0),
            level: val["level"].as_str().unwrap_or("unknown").to_string(),
            trigger: val["trigger_signal"]
                .as_str()
                .or_else(|| val["trigger"].as_str())
                .unwrap_or("")
                .to_string(),
            action: val["action_taken"]
                .as_str()
                .or_else(|| val["action"].as_str())
                .unwrap_or("")
                .to_string(),
            target: val["target"].as_str().unwrap_or("").to_string(),
            file: path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string(),
        });
    }
    out.sort_by(|a, b| {
        b.timestamp_unix_ms
            .cmp(&a.timestamp_unix_ms)
            .then_with(|| b.file.cmp(&a.file))
    });
    if last > 0 {
        out.truncate(last);
    } else {
        out.clear();
    }
    out
}

fn evaluate_budget(
    req: &BudgetRequest,
    config: &Config,
    level: GovernorLevel,
    telemetry: Option<&TelemetrySnapshot>,
    root_fs: Option<&TmpfsTelemetry>,
    active_leases: &[LeaseSummary],
) -> BudgetResult {
    const MIB: u64 = 1024 * 1024;
    let available_ram_bytes = telemetry.map(|t| t.memory.available_bytes).unwrap_or(0);
    let headroom_ram_mib = available_ram_bytes / MIB;
    let available_disk_bytes = root_fs.map(|f| f.available_bytes).unwrap_or(0);
    let headroom_disk_mib = available_disk_bytes / MIB;

    let mut reasons = Vec::new();
    match level {
        GovernorLevel::L0Healthy => {}
        GovernorLevel::L1Advisory => reasons.push("governor_l1_advisory".to_string()),
        GovernorLevel::L2Containment => reasons.push("governor_l2_containment".to_string()),
        GovernorLevel::L3SurgicalEmergency => {
            reasons.push("governor_l3_surgical_emergency".to_string())
        }
    }

    if let Some(zram) = telemetry.and_then(|t| t.zram) {
        if zram.orig_data_bytes > 0 && zram.mem_used_total_bytes > 0 {
            let total_ram = telemetry.map(|t| t.memory.total_bytes).unwrap_or(1).max(1);
            let zram_pct = (zram.mem_used_total_bytes * 100) / total_ram;
            if zram_pct >= 25 {
                reasons.push(format!("zram_ram_share_{zram_pct}pct"));
            }
        }
    }

    let active_build_leases = active_leases.iter().filter(|l| l.slot == "build").count();
    if active_build_leases > 0 {
        reasons.push(format!("{active_build_leases}_active_build_lease"));
    }

    let ram_denied = req
        .need_ram_bytes
        .is_some_and(|need| need > available_ram_bytes);
    if ram_denied {
        reasons.push("insufficient_ram_headroom".to_string());
    }

    let disk_denied = req
        .need_disk_bytes
        .is_some_and(|need| need > available_disk_bytes);
    if disk_denied {
        reasons.push("insufficient_disk_headroom".to_string());
    }

    let build_slots_full = req.kind == Some(BudgetKind::Build)
        && active_build_leases >= config.builds.max_concurrent_builds.max(1);
    if build_slots_full {
        reasons.push("build_lease_slots_full".to_string());
    }

    let tight_ram = req
        .need_ram_bytes
        .is_some_and(|need| available_ram_bytes > 0 && need > (available_ram_bytes * 70) / 100);
    if tight_ram && !ram_denied {
        reasons.push("ram_headroom_tight".to_string());
    }

    let decision = if level >= GovernorLevel::L2Containment || ram_denied || disk_denied {
        BudgetDecision::Deny
    } else if level == GovernorLevel::L1Advisory || build_slots_full || tight_ram {
        BudgetDecision::AllowConstrained
    } else {
        BudgetDecision::Allow
    };

    let recommended_jobs = match decision {
        BudgetDecision::Allow => config.cargo.jobs.max(1),
        BudgetDecision::AllowConstrained => (config.cargo.jobs / 2).max(1),
        BudgetDecision::Deny => 0,
    };

    let profile_mem_mib = (config.builds.memory_high_bytes / MIB).max(256);
    let safe_headroom_mib = (headroom_ram_mib * 80) / 100;
    let recommended_memory_max_mib = match decision {
        BudgetDecision::Deny => 0,
        BudgetDecision::Allow | BudgetDecision::AllowConstrained => {
            profile_mem_mib.min(safe_headroom_mib.max(256))
        }
    };

    BudgetResult {
        storage: None,
        io: None,
        schema_version: IPC_SCHEMA_VERSION,
        decision,
        level,
        headroom_ram_mib,
        headroom_disk_mib,
        recommended_jobs,
        recommended_memory_max_mib,
        active_leases: active_leases.to_vec(),
        reasons,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rcop_core::{MemoryTelemetry, ProfileName};

    fn sample_config(max_concurrent_builds: usize) -> Config {
        let hw = HostHardware {
            ram_bytes: 16 * 1024 * 1024 * 1024,
            cpu_cores: 8,
        };
        let mut cfg = Config::from_profile(ProfileName::Balanced, hw).unwrap();
        cfg.builds.max_concurrent_builds = max_concurrent_builds;
        cfg
    }

    fn sample_telemetry(avail_gib: u64) -> TelemetrySnapshot {
        TelemetrySnapshot {
            memory: MemoryTelemetry {
                total_bytes: 16 * 1024 * 1024 * 1024,
                available_bytes: avail_gib * 1024 * 1024 * 1024,
                ..MemoryTelemetry::default()
            },
            ..TelemetrySnapshot::default()
        }
    }

    fn sample_root_fs(avail_gib: u64) -> TmpfsTelemetry {
        TmpfsTelemetry {
            mount_point: "/".to_string(),
            total_bytes: 100 * 1024 * 1024 * 1024,
            available_bytes: avail_gib * 1024 * 1024 * 1024,
            ..TmpfsTelemetry::default()
        }
    }

    #[test]
    fn evaluate_budget_decisions_and_exit_codes() {
        let cfg = sample_config(1);
        let tel = sample_telemetry(8);
        let root = sample_root_fs(50);

        let allow = evaluate_budget(
            &BudgetRequest::default(),
            &cfg,
            GovernorLevel::L0Healthy,
            Some(&tel),
            Some(&root),
            &[],
        );
        assert_eq!(allow.decision, BudgetDecision::Allow);
        assert_eq!(allow.decision.exit_code(), 0);
        assert!(allow.recommended_jobs >= 1);

        let l1 = evaluate_budget(
            &BudgetRequest::default(),
            &cfg,
            GovernorLevel::L1Advisory,
            Some(&tel),
            Some(&root),
            &[],
        );
        assert_eq!(l1.decision, BudgetDecision::AllowConstrained);
        assert_eq!(l1.decision.exit_code(), 2);

        let lease = LeaseSummary {
            id: "ls_1".to_string(),
            slot: "build".to_string(),
            owner: "agent-1".to_string(),
            pid: 1234,
            ttl_s: 300,
        };
        let slot_full = evaluate_budget(
            &BudgetRequest {
                kind: Some(BudgetKind::Build),
                ..BudgetRequest::default()
            },
            &cfg,
            GovernorLevel::L0Healthy,
            Some(&tel),
            Some(&root),
            &[lease],
        );
        assert_eq!(slot_full.decision, BudgetDecision::AllowConstrained);
        assert_eq!(slot_full.decision.exit_code(), 2);

        let l2 = evaluate_budget(
            &BudgetRequest::default(),
            &cfg,
            GovernorLevel::L2Containment,
            Some(&tel),
            Some(&root),
            &[],
        );
        assert_eq!(l2.decision, BudgetDecision::Deny);
        assert_eq!(l2.decision.exit_code(), 3);
        assert_eq!(l2.recommended_jobs, 0);

        let oom_req = evaluate_budget(
            &BudgetRequest {
                need_ram_bytes: Some(32 * 1024 * 1024 * 1024),
                ..BudgetRequest::default()
            },
            &cfg,
            GovernorLevel::L0Healthy,
            Some(&tel),
            Some(&root),
            &[],
        );
        assert_eq!(oom_req.decision, BudgetDecision::Deny);
        assert_eq!(oom_req.decision.exit_code(), 3);
    }
}

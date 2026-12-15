use std::collections::BTreeMap;
use std::fs;
#[cfg(not(target_os = "windows"))]
use std::path::Path;
use std::path::PathBuf;
use std::process::ExitCode;
#[cfg(not(target_os = "windows"))]
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use clap::ValueEnum;
use rcop_core::HostHardware;
use rcop_ipc::{
    LeaseAcquireRequest, LeaseAcquireResult, LeaseAcquireStatus, LeaseActionResult,
    LeaseReleaseRequest, RpcMethod, StatusResult, IPC_SCHEMA_VERSION,
};
use serde::Serialize;

use crate::{
    parse_byte_size, print_cli_error, print_cli_usage_error, print_offline_error, resolve_socket,
    send_rpc, send_rpc_with_params,
};

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum RunProfile {
    #[value(name = "rust-build")]
    RustBuild,
    #[value(name = "node-build")]
    NodeBuild,
    #[value(name = "python-build")]
    PythonBuild,
    #[value(name = "go-build")]
    GoBuild,
    #[value(name = "jvm-build")]
    JvmBuild,
    #[value(name = "cpp-build")]
    CppBuild,
    #[value(name = "bazel-build")]
    BazelBuild,
    #[value(name = "ai-local")]
    AiLocal,
    #[value(name = "docker-build")]
    DockerBuild,
    #[value(name = "test")]
    Test,
    #[value(name = "agent-worker")]
    AgentWorker,
}

impl RunProfile {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RustBuild => "rust-build",
            Self::NodeBuild => "node-build",
            Self::PythonBuild => "python-build",
            Self::GoBuild => "go-build",
            Self::JvmBuild => "jvm-build",
            Self::CppBuild => "cpp-build",
            Self::BazelBuild => "bazel-build",
            Self::AiLocal => "ai-local",
            Self::DockerBuild => "docker-build",
            Self::Test => "test",
            Self::AgentWorker => "agent-worker",
        }
    }

    pub fn lease_slot(self) -> &'static str {
        match self {
            Self::RustBuild
            | Self::NodeBuild
            | Self::PythonBuild
            | Self::GoBuild
            | Self::JvmBuild
            | Self::CppBuild
            | Self::BazelBuild => "build",
            Self::DockerBuild => "docker",
            Self::Test => "heavy-test",
            Self::AgentWorker | Self::AiLocal => "agent",
        }
    }
}

#[derive(Debug, Serialize)]
pub struct RunReport {
    pub schema_version: u32,
    pub profile: String,
    pub scope_name: String,
    pub cgroup_path: Option<String>,
    pub isolation_mode: String,
    pub memory_high_bytes: u64,
    pub memory_max_bytes: u64,
    pub cpu_quota_percent: u32,
    pub peak_rss_mib: u64,
    pub memory_events_high: u64,
    pub oom_killed: bool,
    pub duration_ms: u64,
    pub exit_code: i32,
    pub injected_env: BTreeMap<String, String>,
}

pub struct RunArgs {
    pub storage: crate::storage::StorageArgs,
    pub socket: Option<PathBuf>,
    pub profile: RunProfile,
    pub ram: Option<String>,
    pub cpu: Option<String>,
    pub wait_lease: bool,
    pub report_json: bool,
    pub cmd: Vec<String>,
}

/// Keep reservations alive through long builds and release even on setup errors.
struct HeldLease {
    socket: PathBuf,
    id: String,
    stop: std::sync::mpsc::Sender<()>,
}
impl HeldLease {
    fn new(socket: PathBuf, id: String) -> Self {
        let (stop, wait) = std::sync::mpsc::channel();
        let lease = Self {
            socket: socket.clone(),
            id: id.clone(),
            stop,
        };
        thread::spawn(move || {
            let renew = rcop_ipc::LeaseRenewRequest { id, ttl_s: 900 };
            while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
                wait.recv_timeout(Duration::from_secs(300))
            {
                match send_rpc_with_params::<_, LeaseActionResult>(
                    &socket,
                    RpcMethod::LeaseRenew,
                    &renew,
                ) {
                    Ok(res) if res.ok => {}
                    _ => {
                        eprintln!("warning: build lease renewal failed");
                        break;
                    }
                }
            }
        });
        lease
    }
}
impl Drop for HeldLease {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        let _ = send_rpc_with_params::<_, LeaseActionResult>(
            &self.socket,
            RpcMethod::LeaseRelease,
            &LeaseReleaseRequest {
                id: self.id.clone(),
            },
        );
    }
}

pub fn execute_run(args: RunArgs) -> ExitCode {
    if args.cmd.is_empty() {
        return print_cli_usage_error(
            "no command specified after --",
            "run --profile <PROFILE> [OPTIONS] -- <CMD>...",
            "run --profile rust-build -- cargo test",
            args.report_json,
        );
    }

    let ram_override = match args.ram.as_deref().map(parse_byte_size).transpose() {
        Ok(v) => v,
        Err(msg) => {
            return print_cli_usage_error(
                &msg,
                "run --profile <PROFILE> [--ram SIZE] [--cpu PCT] -- <CMD>...",
                "run --profile custom --ram 2G -- cargo test",
                args.report_json,
            )
        }
    };
    let cpu_override = match args.cpu.as_deref().map(parse_cpu_percent).transpose() {
        Ok(v) => v,
        Err(msg) => {
            return print_cli_usage_error(
                &msg,
                "run --profile <PROFILE> [--ram SIZE] [--cpu PCT] -- <CMD>...",
                "run --profile custom --cpu 200% -- cargo test",
                args.report_json,
            )
        }
    };

    let hw = detect_local_hardware();

    let mut recommended_jobs = (hw.ram_gib() as usize / 3).clamp(1, hw.cpu_cores.max(1));
    let mut default_mem_max_bytes = (hw.ram_bytes / 2).max(256 * 1024 * 1024);
    let mut default_cpu_pct = (hw.cpu_cores as u32).saturating_mul(80).max(100);
    let mut io_weight: u16 = 50;

    // Query live daemon if available for profile-tuned limits, without requiring it unless --wait-lease.
    let sock_opt = resolve_socket(args.socket.clone()).ok();
    if let Some(ref sock) = sock_opt {
        if let Ok(status) = send_rpc::<StatusResult>(sock, RpcMethod::Status) {
            let cfg = rcop_core::Config::from_profile(status.active_profile, status.hardware)
                .unwrap_or_else(|_| {
                    rcop_core::Config::from_profile(rcop_core::ProfileName::Balanced, hw)
                        .expect("balanced profile")
                });
            recommended_jobs = cfg.cargo.jobs.max(1);
            default_mem_max_bytes = cfg.builds.memory_high_bytes.max(256 * 1024 * 1024);
            default_cpu_pct =
                ((hw.cpu_cores as u32) * (cfg.builds.cpu_quota_percent as u32)).max(100);
            io_weight = cfg.builds.io_weight.clamp(1, 10000);
        }
    }

    let memory_max_bytes = ram_override.unwrap_or(default_mem_max_bytes);
    let memory_high_bytes = (memory_max_bytes * 90) / 100;
    let cpu_quota_percent = cpu_override.unwrap_or(default_cpu_pct);

    let destination = match args.storage.inspect(None) {
        Ok(d) => d,
        Err(msg) => return print_cli_error(&msg, args.report_json),
    };
    if let Some(d) = &destination {
        let Some(sock) = &sock_opt else {
            return print_offline_error("storage requires daemon", args.report_json);
        };
        let req = rcop_ipc::BudgetRequest {
            storage: Some(d.request.clone()),
            ..Default::default()
        };
        match send_rpc_with_params::<_, rcop_ipc::BudgetResult>(sock, RpcMethod::Budget, &req) {
            Ok(res) if res.storage.is_none() => {
                return print_cli_error("daemon lacks destination admission", args.report_json)
            }
            Ok(res)
                if res.decision == rcop_ipc::BudgetDecision::Deny
                    && !(args.wait_lease
                        && res.io.as_ref().is_some_and(|io| {
                            io.deferred
                                && res.reasons.as_slice() == std::slice::from_ref(&io.reason)
                        })) =>
            {
                return print_cli_error(&res.reasons.join(", "), args.report_json)
            }
            Err(err) => return print_offline_error(&err, args.report_json),
            _ => {}
        }
    }
    // Optional concurrency lease acquisition.
    let mut held_lease = None;
    let mut reservation = None;
    let online = cfg!(target_os = "linux") && sock_opt.as_ref().is_some_and(|s| s.exists());
    if args.wait_lease || destination.is_some() || online {
        let sock = match resolve_socket(args.socket) {
            Ok(p) => p,
            Err(msg) => return print_offline_error(&msg, args.report_json),
        };
        let req = LeaseAcquireRequest {
            storage: destination.as_ref().map(|d| d.request.clone()),
            slot: args.profile.lease_slot().to_string(),
            owner: format!("rcop-run-{}", args.profile.as_str()),
            pid: std::process::id(),
            ttl_s: 900,
        };
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            match send_rpc_with_params::<LeaseAcquireRequest, LeaseAcquireResult>(
                &sock,
                RpcMethod::LeaseAcquire,
                &req,
            ) {
                Ok(res) => match res.status {
                    LeaseAcquireStatus::Granted => {
                        let Some(l) = res.lease else {
                            return print_cli_error("missing lease", args.report_json);
                        };
                        held_lease = Some(HeldLease::new(sock.clone(), l.id));
                        if destination.is_some() && res.storage.is_none() {
                            return print_cli_error(
                                "daemon lacks storage reservations",
                                args.report_json,
                            );
                        }
                        reservation = res.storage;
                        break;
                    }
                    LeaseAcquireStatus::DeniedStorage => {
                        return print_cli_error(
                            &res.storage.and_then(|s| s.reason).unwrap_or_default(),
                            args.report_json,
                        );
                    }
                    LeaseAcquireStatus::DeferredIo => {
                        if !args.wait_lease || Instant::now() >= deadline {
                            return print_cli_error(
                                "storage contention: retry later",
                                args.report_json,
                            );
                        }
                        thread::sleep(Duration::from_millis(250));
                    }
                    LeaseAcquireStatus::DeniedSlotFull => {
                        if !args.wait_lease {
                            return print_cli_error("concurrency slot full", args.report_json);
                        }
                        if Instant::now() >= deadline {
                            return print_cli_error(
                                "timed out waiting for concurrency lease",
                                args.report_json,
                            );
                        }
                        thread::sleep(Duration::from_millis(50));
                    }
                },
                Err(msg) => return print_offline_error(&msg, args.report_json),
            }
        }
    }

    let injected_env = build_injected_env(args.profile, recommended_jobs, memory_max_bytes);

    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let scope_name = format!("rcop-run-{}-{ts}.scope", std::process::id());

    #[cfg(target_os = "linux")]
    let (injected_env, scratch) = if let Some(d) = &destination {
        let checked = match d.recheck(
            args.storage.destination.as_deref().unwrap(),
            args.storage.required_mount.as_deref(),
        ) {
            Ok(checked) => checked,
            Err(err) => return print_cli_error(&err.to_string(), args.report_json),
        };
        let p = reservation.as_ref().expect("storage lease checked");
        if let Some(reason) = checked
            .request
            .preview(p.reserved_bytes, p.root_reserved_bytes)
            .reason
        {
            return print_cli_error(&reason, args.report_json);
        }
        let scratch = match checked.prepare() {
            Ok(s) => s,
            Err(err) => {
                return print_cli_error(&format!("scratch setup failed: {err}"), args.report_json)
            }
        };
        let mut env = injected_env;
        scratch.inject(&mut env);
        (env, Some(scratch))
    } else {
        (injected_env, None)
    };
    #[cfg(not(target_os = "linux"))]
    let _ = reservation;
    let started = Instant::now();
    let outcome = run_in_transient_scope(
        &scope_name,
        memory_high_bytes,
        memory_max_bytes,
        cpu_quota_percent,
        io_weight,
        &injected_env,
        &args.cmd,
    );
    let duration_ms = started.elapsed().as_millis() as u64;

    #[cfg(target_os = "linux")]
    if let Some(scratch) = scratch {
        if let Err(err) = scratch.complete() {
            eprintln!("warning: could not mark scratch complete: {err}");
        }
    }
    drop(held_lease);

    let report = RunReport {
        schema_version: IPC_SCHEMA_VERSION,
        profile: args.profile.as_str().to_string(),
        scope_name,
        cgroup_path: outcome.cgroup_path,
        isolation_mode: outcome.isolation_mode,
        memory_high_bytes,
        memory_max_bytes,
        cpu_quota_percent,
        peak_rss_mib: outcome.peak_bytes / (1024 * 1024),
        memory_events_high: outcome.memory_events_high,
        oom_killed: outcome.oom_killed,
        duration_ms,
        exit_code: outcome.exit_code,
        injected_env,
    };

    if args.report_json {
        eprintln!("{}", serde_json::to_string(&report).unwrap());
    } else {
        eprintln!(
            "[rcop run] profile={} mode={} exit={} duration={}ms peak_rss={}MiB high_events={} oom_killed={}",
            report.profile,
            report.isolation_mode,
            report.exit_code,
            report.duration_ms,
            report.peak_rss_mib,
            report.memory_events_high,
            report.oom_killed,
        );
    }

    let code = u8::try_from(report.exit_code.clamp(0, 255)).unwrap_or(1);
    ExitCode::from(code)
}

struct ScopeOutcome {
    cgroup_path: Option<String>,
    isolation_mode: String,
    peak_bytes: u64,
    memory_events_high: u64,
    oom_killed: bool,
    exit_code: i32,
}

fn run_in_transient_scope(
    scope_name: &str,
    memory_high_bytes: u64,
    memory_max_bytes: u64,
    cpu_quota_percent: u32,
    io_weight: u16,
    injected_env: &BTreeMap<String, String>,
    cmd: &[String],
) -> ScopeOutcome {
    #[cfg(target_os = "windows")]
    {
        let _ = (scope_name, memory_high_bytes, io_weight, injected_env);
        let cfg = rcop_windows::job::JobObjectConfig {
            job_memory_limit_bytes: Some(memory_max_bytes),
            process_memory_limit_bytes: Some(memory_max_bytes),
            cpu_rate_pct: Some(cpu_quota_percent.clamp(1, 100) as u8),
            kill_on_job_close: true,
        };
        match rcop_windows::job::live::run_in_job_object(&cmd[0], &cmd[1..], &cfg) {
            Ok(out) => ScopeOutcome {
                cgroup_path: None,
                isolation_mode: "windows-job-object".to_string(),
                peak_bytes: out.peak_job_memory_bytes,
                memory_events_high: u64::from(out.memory_limit_breached),
                oom_killed: out.memory_limit_breached,
                exit_code: out.exit_code,
            },
            Err(err) => {
                eprintln!("error: Windows Job Object execution failed: {err}");
                ScopeOutcome {
                    cgroup_path: None,
                    isolation_mode: "windows-job-object".to_string(),
                    peak_bytes: 0,
                    memory_events_high: 0,
                    oom_killed: false,
                    exit_code: 1,
                }
            }
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        if systemd_user_scope_available() {
            let mut command = Command::new("systemd-run");
            command
                .arg("--user")
                .arg("--scope")
                .arg("--quiet")
                .arg(format!("--unit={scope_name}"))
                .arg(format!("-pMemoryHigh={memory_high_bytes}"))
                .arg(format!("-pMemoryMax={memory_max_bytes}"))
                .arg("-pMemorySwapMax=0")
                .arg(format!("-pCPUQuota={cpu_quota_percent}%"))
                .arg(format!("-pIOWeight={io_weight}"))
                .arg("-pOOMPolicy=kill")
                .arg("--");
            command.args(cmd);
            for (k, v) in injected_env {
                command.env(k, v);
            }
            command.stdin(Stdio::inherit());
            command.stdout(Stdio::inherit());
            command.stderr(Stdio::inherit());

            if let Ok(mut child) = command.spawn() {
                let mut cg_dir: Option<PathBuf> = None;
                let mut peak_bytes: u64 = 0;
                let mut high_events: u64 = 0;
                let mut oom_kill_events: u64 = 0;

                loop {
                    if cg_dir.is_none() {
                        cg_dir = find_scope_cgroup_dir(scope_name, child.id());
                    }
                    if let Some(ref dir) = cg_dir {
                        let (p, h, o) = sample_cgroup_telemetry(dir);
                        peak_bytes = peak_bytes.max(p);
                        high_events = high_events.max(h);
                        oom_kill_events = oom_kill_events.max(o);
                    }

                    match child.try_wait() {
                        Ok(Some(status)) => {
                            if let Some(ref dir) = cg_dir {
                                let (p, h, o) = sample_cgroup_telemetry(dir);
                                peak_bytes = peak_bytes.max(p);
                                high_events = high_events.max(h);
                                oom_kill_events = oom_kill_events.max(o);
                            }
                            let exit_code = status_to_exit_code(status);
                            // systemd-run --scope may exit 137 or 1 when OOMPolicy=kill terminates the scope.
                            let oom_killed = oom_kill_events > 0
                                || (exit_code == 137
                                    && peak_bytes >= (memory_max_bytes * 80) / 100);
                            return ScopeOutcome {
                                cgroup_path: cg_dir.map(|d| d.display().to_string()),
                                isolation_mode: "systemd-user-scope".to_string(),
                                peak_bytes,
                                memory_events_high: high_events,
                                oom_killed,
                                exit_code,
                            };
                        }
                        Ok(None) => thread::sleep(Duration::from_millis(15)),
                        Err(_) => break,
                    }
                }
            }
        }

        // Fallback when systemd --user is unavailable (e.g. minimal container CI).
        let mut command = Command::new(&cmd[0]);
        command.args(&cmd[1..]);
        for (k, v) in injected_env {
            command.env(k, v);
        }
        command.stdin(Stdio::inherit());
        command.stdout(Stdio::inherit());
        command.stderr(Stdio::inherit());

        let mut child = match command.spawn() {
            Ok(c) => c,
            Err(err) => {
                eprintln!("error: failed to spawn '{}': {err}", cmd[0]);
                return ScopeOutcome {
                    cgroup_path: None,
                    isolation_mode: "direct-fallback".to_string(),
                    peak_bytes: 0,
                    memory_events_high: 0,
                    oom_killed: false,
                    exit_code: 1,
                };
            }
        };

        let mut peak_bytes: u64 = 0;
        loop {
            if let Some(rss) = read_proc_rss_bytes(child.id()) {
                peak_bytes = peak_bytes.max(rss);
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    let exit_code = status_to_exit_code(status);
                    return ScopeOutcome {
                        cgroup_path: None,
                        isolation_mode: "direct-fallback".to_string(),
                        peak_bytes,
                        memory_events_high: 0,
                        oom_killed: false,
                        exit_code,
                    };
                }
                Ok(None) => thread::sleep(Duration::from_millis(15)),
                Err(_) => {
                    return ScopeOutcome {
                        cgroup_path: None,
                        isolation_mode: "direct-fallback".to_string(),
                        peak_bytes,
                        memory_events_high: 0,
                        oom_killed: false,
                        exit_code: 1,
                    };
                }
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn systemd_user_scope_available() -> bool {
    Command::new("systemd-run")
        .args(["--user", "--scope", "--quiet", "--", "true"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

#[cfg(not(target_os = "windows"))]
fn find_scope_cgroup_dir(scope_name: &str, pid: u32) -> Option<PathBuf> {
    if let Ok(cg) = fs::read_to_string(format!("/proc/{pid}/cgroup")) {
        for line in cg.lines() {
            if let Some((_, rel)) = line.rsplit_once("::") {
                let trimmed = rel.trim();
                if trimmed.contains(scope_name) {
                    let candidate =
                        Path::new("/sys/fs/cgroup").join(trimmed.trim_start_matches('/'));
                    if candidate.is_dir() {
                        return Some(candidate);
                    }
                }
            }
        }
    }
    let user_slice = Path::new("/sys/fs/cgroup/user.slice");
    find_dir_named(user_slice, scope_name, 4)
}

#[cfg(not(target_os = "windows"))]
fn find_dir_named(root: &Path, target: &str, depth: u8) -> Option<PathBuf> {
    if depth == 0 {
        return None;
    }
    let entries = fs::read_dir(root).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        if path.file_name().and_then(|n| n.to_str()) == Some(target) {
            return Some(path);
        }
        if let Some(found) = find_dir_named(&path, target, depth - 1) {
            return Some(found);
        }
    }
    None
}

#[cfg(not(target_os = "windows"))]
fn sample_cgroup_telemetry(cg_dir: &Path) -> (u64, u64, u64) {
    let peak = fs::read_to_string(cg_dir.join("memory.peak"))
        .or_else(|_| fs::read_to_string(cg_dir.join("memory.current")))
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0);

    let mut high = 0u64;
    let mut oom_kill = 0u64;
    if let Ok(events) = fs::read_to_string(cg_dir.join("memory.events")) {
        for line in events.lines() {
            let mut parts = line.split_whitespace();
            let Some(k) = parts.next() else { continue };
            let Some(v) = parts.next().and_then(|n| n.parse::<u64>().ok()) else {
                continue;
            };
            match k {
                "high" => high = v,
                "oom_kill" => oom_kill = v,
                _ => {}
            }
        }
    }
    (peak, high, oom_kill)
}

#[cfg(not(target_os = "windows"))]
fn read_proc_rss_bytes(pid: u32) -> Option<u64> {
    let raw = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let kib = rest.split_whitespace().next()?.parse::<u64>().ok()?;
            return Some(kib * 1024);
        }
    }
    None
}

#[cfg(not(target_os = "windows"))]
fn status_to_exit_code(status: std::process::ExitStatus) -> i32 {
    #[cfg(unix)]
    use std::os::unix::process::ExitStatusExt;
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    if let Some(sig) = status.signal() {
        return 128 + sig;
    }
    1
}

fn build_injected_env(
    profile: RunProfile,
    recommended_jobs: usize,
    memory_max_bytes: u64,
) -> BTreeMap<String, String> {
    build_injected_env_with_lookup(profile, recommended_jobs, memory_max_bytes, |k| {
        std::env::var_os(k).is_some()
    })
}

fn build_injected_env_with_lookup<F>(
    profile: RunProfile,
    recommended_jobs: usize,
    memory_max_bytes: u64,
    is_set: F,
) -> BTreeMap<String, String>
where
    F: Fn(&str) -> bool,
{
    let mut env = BTreeMap::new();
    let mem_mib = (memory_max_bytes / (1024 * 1024)).max(64);
    let jvm_mib = ((mem_mib * 75) / 100).max(256);
    let jobs = recommended_jobs.max(1);
    let libuv_threads = jobs.clamp(2, 8);
    let mut insert_if_unset = |k: &str, v: String| {
        if !is_set(k) {
            env.insert(k.to_string(), v);
        }
    };

    match profile {
        RunProfile::RustBuild => {
            insert_if_unset("CARGO_BUILD_JOBS", jobs.to_string());
            insert_if_unset("MAKEFLAGS", format!("-j{jobs}"));
        }
        RunProfile::NodeBuild => {
            insert_if_unset("NODE_OPTIONS", format!("--max-old-space-size={mem_mib}"));
            insert_if_unset("UV_THREADPOOL_SIZE", libuv_threads.to_string());
        }
        RunProfile::PythonBuild => {
            insert_if_unset("OMP_NUM_THREADS", jobs.to_string());
            insert_if_unset("OPENBLAS_NUM_THREADS", jobs.to_string());
            insert_if_unset("MKL_NUM_THREADS", jobs.to_string());
        }
        RunProfile::GoBuild => {
            insert_if_unset("GOMEMLIMIT", format!("{mem_mib}MiB"));
            insert_if_unset("GOMAXPROCS", jobs.to_string());
        }
        RunProfile::JvmBuild => {
            insert_if_unset(
                "GRADLE_OPTS",
                format!("-Xmx{jvm_mib}m -Dorg.gradle.daemon.idletimeout=300000"),
            );
            insert_if_unset("MAVEN_OPTS", format!("-Xmx{jvm_mib}m"));
        }
        RunProfile::CppBuild | RunProfile::BazelBuild => {
            insert_if_unset("CMAKE_BUILD_PARALLEL_LEVEL", jobs.to_string());
            insert_if_unset("MAKEFLAGS", format!("-j{jobs}"));
            insert_if_unset("CCACHE_MAXSIZE", "5G".to_string());
        }
        RunProfile::AiLocal => {
            insert_if_unset("OLLAMA_MAX_LOADED_MODELS", "1".to_string());
            insert_if_unset("OLLAMA_KEEP_ALIVE", "5m".to_string());
            insert_if_unset("OMP_NUM_THREADS", jobs.to_string());
        }
        RunProfile::DockerBuild => {
            insert_if_unset("GOMEMLIMIT", format!("{mem_mib}MiB"));
        }
        RunProfile::Test => {
            insert_if_unset("RUST_TEST_THREADS", jobs.to_string());
            insert_if_unset("CARGO_BUILD_JOBS", jobs.to_string());
        }
        RunProfile::AgentWorker => {
            insert_if_unset("OMP_NUM_THREADS", "2".to_string());
            insert_if_unset("GOMEMLIMIT", format!("{mem_mib}MiB"));
        }
    }
    env
}

fn detect_local_hardware() -> HostHardware {
    let cpu_cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    let ram_bytes = fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|raw| {
            raw.lines().find_map(|line| {
                line.strip_prefix("MemTotal:")
                    .and_then(|rest| rest.split_whitespace().next())
                    .and_then(|v| v.parse::<u64>().ok())
                    .map(|kib| kib * 1024)
            })
        })
        .unwrap_or(8 * 1024 * 1024 * 1024);
    HostHardware {
        ram_bytes,
        cpu_cores,
    }
}

fn parse_cpu_percent(raw: &str) -> Result<u32, String> {
    let trimmed = raw.trim().trim_end_matches('%');
    let val: u32 = trimmed
        .parse()
        .map_err(|_| format!("invalid cpu percentage '{raw}'"))?;
    if val == 0 {
        return Err("cpu percentage must be > 0".to_string());
    }
    Ok(val)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expanded_profiles_inject_expected_env_without_overriding_user_vars() {
        let mem = 4 * 1024 * 1024 * 1024u64;
        let node = build_injected_env_with_lookup(RunProfile::NodeBuild, 4, mem, |_| false);
        assert_eq!(
            node.get("NODE_OPTIONS").map(String::as_str),
            Some("--max-old-space-size=4096")
        );
        assert_eq!(
            node.get("UV_THREADPOOL_SIZE").map(String::as_str),
            Some("4")
        );

        let py = build_injected_env_with_lookup(RunProfile::PythonBuild, 4, mem, |_| false);
        assert_eq!(py.get("OMP_NUM_THREADS").map(String::as_str), Some("4"));
        assert_eq!(
            py.get("OPENBLAS_NUM_THREADS").map(String::as_str),
            Some("4")
        );
        assert_eq!(py.get("MKL_NUM_THREADS").map(String::as_str), Some("4"));

        let go = build_injected_env_with_lookup(RunProfile::GoBuild, 4, mem, |_| false);
        assert_eq!(go.get("GOMEMLIMIT").map(String::as_str), Some("4096MiB"));
        assert_eq!(go.get("GOMAXPROCS").map(String::as_str), Some("4"));

        let jvm = build_injected_env_with_lookup(RunProfile::JvmBuild, 4, mem, |_| false);
        assert_eq!(
            jvm.get("GRADLE_OPTS").map(String::as_str),
            Some("-Xmx3072m -Dorg.gradle.daemon.idletimeout=300000")
        );
        assert_eq!(jvm.get("MAVEN_OPTS").map(String::as_str), Some("-Xmx3072m"));

        let cpp = build_injected_env_with_lookup(RunProfile::CppBuild, 4, mem, |_| false);
        assert_eq!(
            cpp.get("CMAKE_BUILD_PARALLEL_LEVEL").map(String::as_str),
            Some("4")
        );
        assert_eq!(cpp.get("MAKEFLAGS").map(String::as_str), Some("-j4"));
        assert_eq!(cpp.get("CCACHE_MAXSIZE").map(String::as_str), Some("5G"));

        let ai = build_injected_env_with_lookup(RunProfile::AiLocal, 4, mem, |_| false);
        assert_eq!(
            ai.get("OLLAMA_MAX_LOADED_MODELS").map(String::as_str),
            Some("1")
        );
        assert_eq!(ai.get("OLLAMA_KEEP_ALIVE").map(String::as_str), Some("5m"));

        // Explicit user-supplied override must not be overwritten.
        let node_override =
            build_injected_env_with_lookup(RunProfile::NodeBuild, 4, mem, |k| k == "NODE_OPTIONS");
        assert!(!node_override.contains_key("NODE_OPTIONS"));
        assert_eq!(
            node_override.get("UV_THREADPOOL_SIZE").map(String::as_str),
            Some("4")
        );
    }
}

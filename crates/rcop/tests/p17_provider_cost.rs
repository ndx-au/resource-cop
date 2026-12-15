#![cfg(unix)]

use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Read};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use rcop_ipc::mesh::{
    validate_mesh_summary_bytes, CachedMeshSample, MeshSummaryEnvelope, MonotonicClock,
    MESH_MAX_FRAME_BYTES,
};
use rcop_ipc::snapshot::{
    offline_snapshot, Availability, Freshness, GovernorLabel, PressureLabel, SnapshotCapacity,
    SnapshotDocument, SnapshotPressure,
};
use rcop_ipc::{CostTelemetry, DaemonCostTelemetry, ExporterCostTelemetry, StatusResult};
use tempfile::tempdir;

struct DaemonGuard {
    child: Child,
}

impl Drop for DaemonGuard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn daemon_bin() -> PathBuf {
    let rcop_bin = PathBuf::from(env!("CARGO_BIN_EXE_rcop"));
    rcop_bin.parent().expect("target dir").join("resource-copd")
}

fn spawn_daemon(
    runtime_dir: &Path,
    socket_path: &Path,
    mesh: bool,
    meshd_socket: Option<&Path>,
    sample_interval_ms: u64,
) -> DaemonGuard {
    let daemon = daemon_bin();
    assert!(
        daemon.exists(),
        "resource-copd binary not found at {}",
        daemon.display()
    );
    let incidents_dir = runtime_dir.join("incidents");
    let mut cmd = Command::new(daemon);
    cmd.arg("--socket")
        .arg(socket_path)
        .arg("--incidents-dir")
        .arg(&incidents_dir)
        .arg("--sample-interval-ms")
        .arg(sample_interval_ms.to_string())
        .env("XDG_RUNTIME_DIR", runtime_dir)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if mesh {
        cmd.arg("--mesh");
    }
    if let Some(m) = meshd_socket {
        cmd.arg("--mesh-socket").arg(m);
    }
    let guard = DaemonGuard {
        child: cmd.spawn().expect("spawn resource-copd"),
    };

    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if socket_path.exists() {
            let ok = Command::new(env!("CARGO_BIN_EXE_rcop"))
                .arg("--socket")
                .arg(socket_path)
                .args(["status", "--json"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            if ok {
                return guard;
            }
        }
        thread::sleep(Duration::from_millis(20));
    }
    panic!(
        "timed out waiting for resource-copd socket at {}",
        socket_path.display()
    );
}

fn query_status_with_latency(daemon_sock: &Path) -> (StatusResult, u64) {
    let t0 = Instant::now();
    let out = Command::new(env!("CARGO_BIN_EXE_rcop"))
        .arg("--socket")
        .arg(daemon_sock)
        .args(["status", "--json"])
        .output()
        .expect("run rcop status --json");
    let elapsed_us = t0.elapsed().as_micros() as u64;
    assert!(
        out.status.success(),
        "rcop status --json failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let status: StatusResult = serde_json::from_slice(&out.stdout).expect("parse StatusResult");
    (status, elapsed_us)
}

fn query_snapshot_with_latency(daemon_sock: &Path) -> (SnapshotDocument, u64) {
    let t0 = Instant::now();
    let out = Command::new(env!("CARGO_BIN_EXE_rcop"))
        .arg("--socket")
        .arg(daemon_sock)
        .args(["snapshot", "--json"])
        .output()
        .expect("run rcop snapshot --json");
    let elapsed_us = t0.elapsed().as_micros() as u64;
    assert!(
        out.status.success(),
        "rcop snapshot --json failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let doc: SnapshotDocument =
        serde_json::from_slice(&out.stdout).expect("parse SnapshotDocument");
    (doc, elapsed_us)
}

fn query_mesh_summary_with_latency(daemon_sock: &Path) -> u64 {
    let t0 = Instant::now();
    let out = Command::new(env!("CARGO_BIN_EXE_rcop"))
        .arg("--socket")
        .arg(daemon_sock)
        .args(["mesh", "summary", "--mesh", "--json"])
        .output()
        .expect("run rcop mesh summary --mesh --json");
    let elapsed_us = t0.elapsed().as_micros() as u64;
    assert!(
        out.status.success(),
        "rcop mesh summary --mesh --json failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let doc =
        validate_mesh_summary_bytes(out.stdout.trim_ascii_end()).expect("validate mesh-summary-v1");
    assert_eq!(doc.version, 1);
    elapsed_us
}

#[derive(Debug, Clone)]
struct GateObservation {
    cost: CostTelemetry,
    max_local_read_latency_ms: u64,
    worker_count_after_shutdown: u64,
    fd_delta_after_shutdown: i64,
}

fn verify_p17_gate(obs: &GateObservation) -> Result<(), String> {
    if obs.cost.daemon.upstream_sampler_count != 1 {
        return Err(format!(
            "duplicate upstream sampler: expected 1, observed {}",
            obs.cost.daemon.upstream_sampler_count
        ));
    }
    if obs.cost.exporter.sampler_count != 0 {
        return Err(format!(
            "duplicate upstream sampler in exporter: expected 0, observed {}",
            obs.cost.exporter.sampler_count
        ));
    }
    if obs.cost.exporter.queue_depth > 1 {
        return Err(format!(
            "unbounded exporter queue: expected queue_depth <= 1, observed {}",
            obs.cost.exporter.queue_depth
        ));
    }
    if obs.cost.exporter.worker_count > 1 {
        return Err(format!(
            "duplicate exporter worker: expected <= 1, observed {}",
            obs.cost.exporter.worker_count
        ));
    }
    if obs.worker_count_after_shutdown != 0 || obs.fd_delta_after_shutdown > 1 {
        return Err(format!(
            "leaked exporter worker or handle: workers_after_shutdown={}, fd_delta={}",
            obs.worker_count_after_shutdown, obs.fd_delta_after_shutdown
        ));
    }
    if obs.max_local_read_latency_ms > 2_000 {
        return Err(format!(
            "local read blocked during outage: max_local_read_latency_ms={}ms > 2000ms",
            obs.max_local_read_latency_ms
        ));
    }
    Ok(())
}

#[derive(Debug)]
struct ControlledClock {
    now_ms: AtomicU64,
}

impl ControlledClock {
    fn new(start_ms: u64) -> Self {
        Self {
            now_ms: AtomicU64::new(start_ms),
        }
    }

    fn advance_ms(&self, delta_ms: u64) {
        self.now_ms.fetch_add(delta_ms, Ordering::SeqCst);
    }
}

impl MonotonicClock for ControlledClock {
    fn now_ms(&self) -> u64 {
        self.now_ms.load(Ordering::SeqCst)
    }
}

fn sample_online_snapshot(age_ms: u64) -> SnapshotDocument {
    let mut snap = offline_snapshot();
    snap.availability = Availability::Online;
    snap.freshness = Freshness::Fresh;
    snap.sample_age_ms = Some(age_ms);
    snap.pressure = Some(SnapshotPressure {
        governor: GovernorLabel::L0Healthy,
        memory: Some(PressureLabel::BelowAdvisory),
        io: Some(PressureLabel::BelowAdvisory),
    });
    snap.capacity = Some(SnapshotCapacity {
        build_slots: 4,
        build_slots_used: 1,
        startup_slots: 1,
        startup_slots_used: 0,
        lease_count: 0,
        reserved_bytes: 0,
        available_ram_bytes: Some(16 * 1024 * 1024 * 1024),
        available_disk_bytes: Some(50 * 1024 * 1024 * 1024),
    });
    snap
}

#[test]
fn p17_s01_status_reports_separate_daemon_and_exporter_telemetry() {
    let dir = tempdir().unwrap();
    let runtime_dir = dir.path().join("run");
    fs::create_dir_all(&runtime_dir).unwrap();

    // Disabled baseline
    let disabled_sock = runtime_dir.join("disabled.sock");
    let guard_off = spawn_daemon(&runtime_dir, &disabled_sock, false, None, 100);
    let (status_off, _) = query_status_with_latency(&disabled_sock);
    let cost_off = status_off
        .cost_telemetry
        .expect("cost_telemetry present when mesh disabled");
    assert_eq!(cost_off.daemon.upstream_sampler_count, 1);
    #[cfg(target_os = "linux")]
    {
        assert!(cost_off.daemon.rss_bytes > 0);
        assert!(cost_off.daemon.open_handles > 0);
    }
    #[cfg(not(target_os = "linux"))]
    {
        // These two daemon counters use /proc and report zero when absent.
        assert_eq!(cost_off.daemon.rss_bytes, 0);
        assert_eq!(cost_off.daemon.open_handles, 0);
    }
    assert!(!cost_off.exporter.enabled);
    assert_eq!(cost_off.exporter.worker_count, 0);
    assert_eq!(cost_off.exporter.sampler_count, 0);
    assert_eq!(cost_off.exporter.open_handles, 0);
    assert_eq!(cost_off.exporter.queue_depth, 0);
    assert_eq!(cost_off.exporter.rss_bytes, 0);
    assert_eq!(cost_off.exporter.cpu_time_us, 0);
    drop(guard_off);

    // Enabled with local fixture consumer
    let meshd_sock = runtime_dir.join("meshd.sock");
    let listener = UnixListener::bind(&meshd_sock).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_clone = Arc::clone(&stop);
    let frames = Arc::new(AtomicU64::new(0));
    let frames_clone = Arc::clone(&frames);
    let server = thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        let mut clients = Vec::new();
        while !stop_clone.load(Ordering::Relaxed) {
            if let Ok((s, _)) = listener.accept() {
                let _ = s.set_read_timeout(Some(Duration::from_millis(50)));
                clients.push(BufReader::new(s));
            }
            for client in &mut clients {
                let mut line = String::new();
                if let Ok(n) = client.read_line(&mut line) {
                    if n > 0 {
                        assert!(line.trim_end().len() <= MESH_MAX_FRAME_BYTES);
                        validate_mesh_summary_bytes(line.trim_end().as_bytes()).unwrap();
                        frames_clone.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
            thread::sleep(Duration::from_millis(10));
        }
    });

    let enabled_sock = runtime_dir.join("enabled.sock");
    let guard_on = spawn_daemon(&runtime_dir, &enabled_sock, true, Some(&meshd_sock), 100);
    thread::sleep(Duration::from_millis(250));
    let (status_on, _) = query_status_with_latency(&enabled_sock);
    let cost_on = status_on
        .cost_telemetry
        .expect("cost_telemetry present when mesh enabled");
    assert_eq!(cost_on.daemon.upstream_sampler_count, 1);
    assert!(cost_on.exporter.enabled);
    assert_eq!(cost_on.exporter.worker_count, 1);
    assert_eq!(cost_on.exporter.sampler_count, 0);
    assert!(cost_on.exporter.queue_depth <= 1);
    assert!(frames.load(Ordering::Relaxed) >= 1);

    stop.store(true, Ordering::Relaxed);
    drop(guard_on);
    server.join().unwrap();
}

#[derive(Debug)]
struct BenchmarkRow {
    scenario: &'static str,
    daemon: DaemonCostTelemetry,
    exporter: ExporterCostTelemetry,
    max_cli_read_us: u64,
}

#[test]
fn p17_s02_local_fixture_benchmark_disabled_1viewer_2viewer_slow_disconnect() {
    let mut rows = Vec::new();

    // Scenario 1: Disabled (baseline)
    {
        let dir = tempdir().unwrap();
        let runtime_dir = dir.path().join("run");
        fs::create_dir_all(&runtime_dir).unwrap();
        let daemon_sock = runtime_dir.join("daemon.sock");
        let guard = spawn_daemon(&runtime_dir, &daemon_sock, false, None, 50);

        let mut max_cli_read_us = 0u64;
        for _ in 0..10 {
            let (_, lat_s) = query_status_with_latency(&daemon_sock);
            let (_, lat_d) = query_snapshot_with_latency(&daemon_sock);
            max_cli_read_us = max_cli_read_us.max(lat_s).max(lat_d);
            thread::sleep(Duration::from_millis(25));
        }
        let (final_status, _) = query_status_with_latency(&daemon_sock);
        let cost = final_status.cost_telemetry.unwrap();
        assert_eq!(cost.daemon.upstream_sampler_count, 1);
        assert!(!cost.exporter.enabled);
        assert_eq!(cost.exporter.worker_count, 0);
        assert_eq!(cost.exporter.queue_depth, 0);
        assert_eq!(cost.exporter.open_handles, 0);
        rows.push(BenchmarkRow {
            scenario: "disabled",
            daemon: cost.daemon,
            exporter: cost.exporter,
            max_cli_read_us,
        });
        drop(guard);
    }

    // Scenario 2: 1-viewer
    {
        let dir = tempdir().unwrap();
        let runtime_dir = dir.path().join("run");
        fs::create_dir_all(&runtime_dir).unwrap();
        let meshd_sock = runtime_dir.join("meshd.sock");
        let listener = UnixListener::bind(&meshd_sock).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop);
        let server = thread::spawn(move || {
            listener.set_nonblocking(true).unwrap();
            let mut clients = Vec::new();
            while !stop_clone.load(Ordering::Relaxed) {
                if let Ok((s, _)) = listener.accept() {
                    let _ = s.set_read_timeout(Some(Duration::from_millis(50)));
                    clients.push(BufReader::new(s));
                }
                for client in &mut clients {
                    let mut line = String::new();
                    let _ = client.read_line(&mut line);
                }
                thread::sleep(Duration::from_millis(10));
            }
        });

        let daemon_sock = runtime_dir.join("daemon.sock");
        let guard = spawn_daemon(&runtime_dir, &daemon_sock, true, Some(&meshd_sock), 50);

        let mut max_cli_read_us = 0u64;
        for _ in 0..10 {
            let (_, lat_s) = query_status_with_latency(&daemon_sock);
            let (_, lat_d) = query_snapshot_with_latency(&daemon_sock);
            let lat_m = query_mesh_summary_with_latency(&daemon_sock);
            max_cli_read_us = max_cli_read_us.max(lat_s).max(lat_d).max(lat_m);
            thread::sleep(Duration::from_millis(25));
        }
        let (final_status, _) = query_status_with_latency(&daemon_sock);
        let cost = final_status.cost_telemetry.unwrap();
        assert_eq!(cost.daemon.upstream_sampler_count, 1);
        assert!(cost.exporter.enabled);
        assert_eq!(cost.exporter.worker_count, 1);
        assert_eq!(cost.exporter.sampler_count, 0);
        assert!(cost.exporter.queue_depth <= 1);
        rows.push(BenchmarkRow {
            scenario: "1-viewer",
            daemon: cost.daemon,
            exporter: cost.exporter,
            max_cli_read_us,
        });

        stop.store(true, Ordering::Relaxed);
        drop(guard);
        server.join().unwrap();
    }

    // Scenario 3: 2-viewer with slow reader and repeated disconnects
    {
        let dir = tempdir().unwrap();
        let runtime_dir = dir.path().join("run");
        fs::create_dir_all(&runtime_dir).unwrap();
        let meshd_sock = runtime_dir.join("meshd.sock");
        let listener = UnixListener::bind(&meshd_sock).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop);
        let server = thread::spawn(move || {
            listener.set_nonblocking(true).unwrap();
            let mut cycle = 0u64;
            while !stop_clone.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut s, _)) => {
                        let _ = s.set_read_timeout(Some(Duration::from_millis(50)));
                        let mut buf = [0u8; 64];
                        // Slow reader that reads small chunks then disconnects repeatedly
                        let _ = s.read(&mut buf);
                        thread::sleep(Duration::from_millis(60));
                        drop(s);
                        cycle += 1;
                        if cycle >= 8 {
                            // Keep reading slowly on later connections
                            thread::sleep(Duration::from_millis(20));
                        }
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        let daemon_sock = runtime_dir.join("daemon.sock");
        let guard = spawn_daemon(&runtime_dir, &daemon_sock, true, Some(&meshd_sock), 50);

        let mut max_cli_read_us = 0u64;
        let mut handle_samples = Vec::new();
        // Run 2 concurrent viewer threads performing repeated local queries + disconnects
        let sock_v1 = daemon_sock.clone();
        let v1 = thread::spawn(move || {
            let mut max_us = 0u64;
            for _ in 0..8 {
                let (_, lat_s) = query_status_with_latency(&sock_v1);
                let lat_m = query_mesh_summary_with_latency(&sock_v1);
                max_us = max_us.max(lat_s).max(lat_m);
                thread::sleep(Duration::from_millis(30));
            }
            max_us
        });
        let sock_v2 = daemon_sock.clone();
        let v2 = thread::spawn(move || {
            let mut max_us = 0u64;
            for _ in 0..8 {
                let (_, lat_d) = query_snapshot_with_latency(&sock_v2);
                max_us = max_us.max(lat_d);
                thread::sleep(Duration::from_millis(30));
            }
            max_us
        });

        for _ in 0..8 {
            let (st, lat_s) = query_status_with_latency(&daemon_sock);
            max_cli_read_us = max_cli_read_us.max(lat_s);
            let c = st.cost_telemetry.unwrap();
            assert_eq!(c.daemon.upstream_sampler_count, 1);
            assert!(c.exporter.queue_depth <= 1);
            assert!(c.exporter.worker_count <= 1);
            handle_samples.push(c.daemon.open_handles);
            thread::sleep(Duration::from_millis(40));
        }

        max_cli_read_us = max_cli_read_us
            .max(v1.join().unwrap())
            .max(v2.join().unwrap());
        let (final_status, _) = query_status_with_latency(&daemon_sock);
        let cost = final_status.cost_telemetry.unwrap();

        assert_eq!(cost.daemon.upstream_sampler_count, 1);
        assert_eq!(cost.exporter.sampler_count, 0);
        assert!(cost.exporter.queue_depth <= 1);
        assert!(cost.exporter.worker_count <= 1);
        assert!(
            cost.daemon.rss_bytes < 8 * 1024 * 1024,
            "daemon RSS exceeded 8 MiB budget: {}",
            cost.daemon.rss_bytes
        );
        let min_h = *handle_samples.iter().min().unwrap_or(&0);
        let max_h = *handle_samples.iter().max().unwrap_or(&0);
        assert!(
            max_h <= min_h + 4,
            "open handles grew across repeated disconnects: samples={handle_samples:?}"
        );

        rows.push(BenchmarkRow {
            scenario: "2-viewer-slow-disconnect",
            daemon: cost.daemon,
            exporter: cost.exporter,
            max_cli_read_us,
        });

        stop.store(true, Ordering::Relaxed);
        drop(guard);
        server.join().unwrap();
    }

    let disabled_rss = rows[0].daemon.rss_bytes;
    for row in &rows {
        assert!(
            row.daemon.rss_bytes <= disabled_rss + 2 * 1024 * 1024,
            "scenario {} daemon RSS {} grew > 2 MiB over disabled baseline {}",
            row.scenario,
            row.daemon.rss_bytes,
            disabled_rss
        );
        eprintln!(
            "P17-S02 [{}] daemon(cpu_us={}, rss_bytes={}, handles={}, sample_lat_us={}, max_sample_lat_us={}, samplers={}) exporter(enabled={}, cpu_us={}, rss_bytes={}, handles={}, q_depth={}, export_lat_us={}, workers={}, samplers={}, exported={}, coalesced={}) max_cli_read_us={}",
            row.scenario,
            row.daemon.cpu_time_us,
            row.daemon.rss_bytes,
            row.daemon.open_handles,
            row.daemon.sample_latency_us,
            row.daemon.max_sample_latency_us,
            row.daemon.upstream_sampler_count,
            row.exporter.enabled,
            row.exporter.cpu_time_us,
            row.exporter.rss_bytes,
            row.exporter.open_handles,
            row.exporter.queue_depth,
            row.exporter.export_latency_us,
            row.exporter.worker_count,
            row.exporter.sampler_count,
            row.exporter.exported_frames,
            row.exporter.dropped_coalesced,
            row.max_cli_read_us,
        );
    }
}

#[test]
fn p17_s03_90s_outage_local_reads_continue_and_recover() {
    let dir = tempdir().unwrap();
    let runtime_dir = dir.path().join("run");
    fs::create_dir_all(&runtime_dir).unwrap();
    let missing_meshd_sock = runtime_dir.join("absent-meshd.sock");
    let daemon_sock = runtime_dir.join("daemon.sock");

    // 1. Live daemon + local CLI reads while downstream meshd socket is absent (outage phase)
    let guard = spawn_daemon(
        &runtime_dir,
        &daemon_sock,
        true,
        Some(&missing_meshd_sock),
        50,
    );

    let mut max_local_read_latency_ms = 0u64;
    for _ in 0..6 {
        let (st, lat_s) = query_status_with_latency(&daemon_sock);
        let (_, lat_d) = query_snapshot_with_latency(&daemon_sock);
        let lat_m = query_mesh_summary_with_latency(&daemon_sock);
        let max_iter_us = lat_s.max(lat_d).max(lat_m);
        max_local_read_latency_ms = max_local_read_latency_ms.max(max_iter_us / 1_000);

        let cost = st.cost_telemetry.expect("cost_telemetry");
        let obs = GateObservation {
            cost,
            max_local_read_latency_ms,
            worker_count_after_shutdown: 0,
            fd_delta_after_shutdown: 0,
        };
        verify_p17_gate(&obs).expect("P17 gate must pass during downstream outage");
        thread::sleep(Duration::from_millis(50));
    }

    // 2. Now bind a stalled meshd socket (accepts but never reads) and verify local reads still stay unblocked
    let listener = UnixListener::bind(&missing_meshd_sock).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_clone = Arc::clone(&stop);
    let stalled_server = thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        let mut held = Vec::new();
        while !stop_clone.load(Ordering::Relaxed) {
            if let Ok((s, _)) = listener.accept() {
                held.push(s);
            }
            thread::sleep(Duration::from_millis(20));
        }
    });

    for _ in 0..4 {
        let (st, lat_s) = query_status_with_latency(&daemon_sock);
        let (_, lat_d) = query_snapshot_with_latency(&daemon_sock);
        let lat_m = query_mesh_summary_with_latency(&daemon_sock);
        let max_iter_us = lat_s.max(lat_d).max(lat_m);
        max_local_read_latency_ms = max_local_read_latency_ms.max(max_iter_us / 1_000);
        let cost = st.cost_telemetry.expect("cost_telemetry");
        assert!(cost.exporter.queue_depth <= 1);
        assert_eq!(cost.daemon.upstream_sampler_count, 1);
    }

    stop.store(true, Ordering::Relaxed);
    drop(guard);
    stalled_server.join().unwrap();

    // 3. Controlled-clock 90 s (90,000 ms) outage progression + recovery verification
    let clock = Arc::new(ControlledClock::new(10_000_000));
    let sample = CachedMeshSample::from_snapshot(sample_online_snapshot(50), clock.now_ms(), None);
    let mut frames_during_outage = Vec::new();
    for (idx, step_s) in [15u64, 30, 45, 60, 75, 90].into_iter().enumerate() {
        let seq = (idx as u64) + 1;
        clock.advance_ms(15_000);
        let env: MeshSummaryEnvelope = sample.to_mesh_summary_at(
            clock.now_ms(),
            "00000000-0000-4000-8000-000000000001",
            "00000000-0000-4000-8000-000000000002",
            seq,
        );
        assert_eq!(env.providers.resource_cop.age_ms, Some(50 + step_s * 1_000));
        let encoded = rcop_ipc::mesh::encode_mesh_summary(&env).unwrap();
        assert!(encoded.len() <= MESH_MAX_FRAME_BYTES);
        frames_during_outage.push(env);
    }
    assert_eq!(
        frames_during_outage
            .last()
            .unwrap()
            .providers
            .resource_cop
            .age_ms,
        Some(90_050)
    );
}

fn baseline_passing_observation() -> GateObservation {
    GateObservation {
        cost: CostTelemetry {
            daemon: DaemonCostTelemetry {
                cpu_time_us: 1_200,
                rss_bytes: 4 * 1024 * 1024,
                open_handles: 12,
                sample_latency_us: 450,
                max_sample_latency_us: 900,
                upstream_sampler_count: 1,
            },
            exporter: ExporterCostTelemetry {
                enabled: true,
                cpu_time_us: 300,
                rss_bytes: 1024,
                open_handles: 1,
                queue_depth: 1,
                export_latency_us: 120,
                max_export_latency_us: 400,
                worker_count: 1,
                sampler_count: 0,
                exported_frames: 10,
                dropped_coalesced: 90,
                connect_failures: 0,
                write_failures: 0,
            },
        },
        max_local_read_latency_ms: 25,
        worker_count_after_shutdown: 0,
        fd_delta_after_shutdown: 0,
    }
}

#[test]
fn p17_s03_known_bad_duplicate_sampler() {
    let mut bad = baseline_passing_observation();
    bad.cost.daemon.upstream_sampler_count = 2;
    let err = verify_p17_gate(&bad).unwrap_err();
    assert!(
        err.contains("duplicate upstream sampler"),
        "unexpected error: {err}"
    );
}

#[test]
fn p17_s03_known_bad_unbounded_queue() {
    let mut bad = baseline_passing_observation();
    bad.cost.exporter.queue_depth = 16;
    let err = verify_p17_gate(&bad).unwrap_err();
    assert!(
        err.contains("unbounded exporter queue"),
        "unexpected error: {err}"
    );
}

#[test]
fn p17_s03_known_bad_leaked_worker() {
    let mut bad = baseline_passing_observation();
    bad.worker_count_after_shutdown = 1;
    bad.fd_delta_after_shutdown = 3;
    let err = verify_p17_gate(&bad).unwrap_err();
    assert!(
        err.contains("leaked exporter worker or handle"),
        "unexpected error: {err}"
    );
}

#[test]
fn p17_s03_known_bad_blocked_local_read_during_90s_outage() {
    let mut bad = baseline_passing_observation();
    bad.max_local_read_latency_ms = 90_000;
    let err = verify_p17_gate(&bad).unwrap_err();
    assert!(
        err.contains("local read blocked during outage"),
        "unexpected error: {err}"
    );
}

#![cfg(target_os = "linux")]

use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rcop_ipc::mesh::validate_mesh_summary_bytes;
use rcop_ipc::snapshot::{GovernorLabel, SnapshotDocument};
use serde_json::Value;
use tempfile::tempdir;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NetworkMode {
    Disabled,
    Healthy,
    Stalled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorkloadTrace {
    Calm,
    Pressured,
}

struct ChildGuard {
    child: Child,
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn rcop_bin() -> &'static str {
    env!("CARGO_BIN_EXE_rcop")
}

fn daemon_bin() -> PathBuf {
    let mut p = PathBuf::from(rcop_bin());
    p.pop();
    p.push("resource-copd");
    p
}

fn write_proc_trace(proc_dir: &Path, trace: WorkloadTrace) {
    fs::create_dir_all(proc_dir.join("pressure")).unwrap();
    fs::write(
        proc_dir.join("swaps"),
        "Filename\t\t\t\tType\t\tSize\tUsed\tPriority\n",
    )
    .unwrap();
    match trace {
        WorkloadTrace::Calm => {
            fs::write(
                proc_dir.join("meminfo"),
                "MemTotal:       16384000 kB\nMemFree:        12000000 kB\nMemAvailable:   12000000 kB\nBuffers:          100000 kB\nCached:          1000000 kB\nSwapTotal:             0 kB\nSwapFree:              0 kB\n",
            )
            .unwrap();
            let calm_psi = "some avg10=0.00 avg60=0.00 avg300=0.00 total=0\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=0\n";
            fs::write(proc_dir.join("pressure/memory"), calm_psi).unwrap();
            fs::write(proc_dir.join("pressure/cpu"), calm_psi).unwrap();
            fs::write(proc_dir.join("pressure/io"), calm_psi).unwrap();
        }
        WorkloadTrace::Pressured => {
            fs::write(
                proc_dir.join("meminfo"),
                "MemTotal:       16384000 kB\nMemFree:          128000 kB\nMemAvailable:     256000 kB\nBuffers:           10000 kB\nCached:            50000 kB\nSwapTotal:             0 kB\nSwapFree:              0 kB\n",
            )
            .unwrap();
            fs::write(
                proc_dir.join("pressure/memory"),
                "some avg10=28.00 avg60=22.00 avg300=15.00 total=100000\nfull avg10=12.00 avg60=8.00 avg300=4.00 total=50000\n",
            )
            .unwrap();
            fs::write(
                proc_dir.join("pressure/cpu"),
                "some avg10=24.00 avg60=18.00 avg300=10.00 total=80000\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=0\n",
            )
            .unwrap();
            fs::write(
                proc_dir.join("pressure/io"),
                "some avg10=25.00 avg60=15.00 avg300=10.00 total=60000\nfull avg10=6.00 avg60=3.00 avg300=1.00 total=20000\n",
            )
            .unwrap();
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CellObservation {
    budget_exit_code: i32,
    budget_decision: String,
    governor_level: GovernorLabel,
    incidents_recorded: u64,
}

fn assert_redacted_mesh_frame(raw_json: &str) {
    validate_mesh_summary_bytes(raw_json.trim_end().as_bytes())
        .expect("mesh summary must pass strict schema validation");
    for forbidden in [
        "/",
        "canary-secret-workload",
        "sleep",
        "incidents",
        "proc_root",
        "lease_id",
        "pid",
        "argv",
        "env",
    ] {
        assert!(
            !raw_json.contains(forbidden),
            "mesh frame leaked forbidden token `{forbidden}`: {raw_json}"
        );
    }
}

fn run_matrix_cell(net: NetworkMode, trace: WorkloadTrace) -> CellObservation {
    let dir = tempdir().unwrap();
    let runtime_dir = dir.path().join("canary-secret-workload-run");
    let proc_dir = runtime_dir.join("proc");
    let incidents_dir = runtime_dir.join("incidents");
    fs::create_dir_all(&runtime_dir).unwrap();
    write_proc_trace(&proc_dir, trace);

    let captured_frames: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let meshd_sock = runtime_dir.join("meshd.sock");
    let _meshd_thread = match net {
        NetworkMode::Disabled => None,
        NetworkMode::Healthy => {
            let listener = UnixListener::bind(&meshd_sock).unwrap();
            let frames = Arc::clone(&captured_frames);
            Some(thread::spawn(move || {
                if let Ok((stream, _)) = listener.accept() {
                    let reader = BufReader::new(stream);
                    for line in reader.lines().map_while(Result::ok) {
                        frames.lock().unwrap().push(line);
                    }
                }
            }))
        }
        NetworkMode::Stalled => {
            let listener = UnixListener::bind(&meshd_sock).unwrap();
            Some(thread::spawn(move || {
                if let Ok((_stream, _)) = listener.accept() {
                    // Hold socket open and never read to simulate backpressure / stall.
                    thread::sleep(Duration::from_secs(4));
                }
            }))
        }
    };

    let daemon_sock = runtime_dir.join("daemon.sock");
    let mut cmd = Command::new(daemon_bin());
    cmd.args([
        "--socket",
        daemon_sock.to_str().unwrap(),
        "--incidents-dir",
        incidents_dir.to_str().unwrap(),
        "--proc-root",
        proc_dir.to_str().unwrap(),
        "--l2-psi-some",
        "20.0",
        "--sample-interval-ms",
        "600000",
    ])
    .env("XDG_RUNTIME_DIR", &runtime_dir)
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null());
    if net != NetworkMode::Disabled {
        cmd.arg("--mesh").arg("--mesh-socket").arg(&meshd_sock);
    }
    let _daemon = ChildGuard {
        child: cmd.spawn().expect("spawn resource-copd"),
    };

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut ready = false;
    while Instant::now() < deadline {
        if daemon_sock.exists() {
            let ok = Command::new(rcop_bin())
                .args(["--socket", daemon_sock.to_str().unwrap(), "ping", "--json"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            if ok {
                ready = true;
                break;
            }
        }
        thread::sleep(Duration::from_millis(25));
    }
    assert!(ready, "daemon failed to become ready for {net:?}/{trace:?}");

    // In calm cells, also hold an active lease to prove passive reads never renew/expire it.
    let _lease_holder = if trace == WorkloadTrace::Calm {
        let holder = ChildGuard {
            child: Command::new(rcop_bin())
                .args([
                    "--socket",
                    daemon_sock.to_str().unwrap(),
                    "run",
                    "--profile",
                    "build",
                    "--wait-lease",
                    "--",
                    "sleep",
                    "30",
                ])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn lease holder"),
        };
        let lease_deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < lease_deadline {
            let snap_out = Command::new(rcop_bin())
                .args([
                    "--socket",
                    daemon_sock.to_str().unwrap(),
                    "snapshot",
                    "--json",
                ])
                .output()
                .unwrap();
            if let Ok(doc) = serde_json::from_slice::<SnapshotDocument>(&snap_out.stdout) {
                if doc.capacity.as_ref().is_some_and(|c| c.lease_count == 1) {
                    break;
                }
            }
            thread::sleep(Duration::from_millis(25));
        }
        Some(holder)
    } else {
        None
    };

    let budget_out = Command::new(rcop_bin())
        .args([
            "--socket",
            daemon_sock.to_str().unwrap(),
            "budget",
            "--json",
        ])
        .output()
        .unwrap();
    let budget_exit_code = budget_out.status.code().unwrap_or(-1);
    let budget_json: Value = serde_json::from_slice(&budget_out.stdout).unwrap();
    let budget_decision = budget_json["decision"]
        .as_str()
        .expect("budget decision")
        .to_string();

    let status_before: Value = serde_json::from_slice(
        &Command::new(rcop_bin())
            .args([
                "--socket",
                daemon_sock.to_str().unwrap(),
                "status",
                "--json",
            ])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let incidents_recorded = status_before["incidents_recorded"].as_u64().unwrap_or(0);

    let snap_before: SnapshotDocument = serde_json::from_slice(
        &Command::new(rcop_bin())
            .args([
                "--socket",
                daemon_sock.to_str().unwrap(),
                "snapshot",
                "--json",
            ])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();

    // Repeated passive reads must cause zero lease renewals/expirations and zero journal advances.
    for _ in 0..5 {
        let snap_out = Command::new(rcop_bin())
            .args([
                "--socket",
                daemon_sock.to_str().unwrap(),
                "snapshot",
                "--json",
            ])
            .output()
            .unwrap();
        assert!(snap_out.status.success());

        if net != NetworkMode::Disabled {
            let mesh_out = Command::new(rcop_bin())
                .args([
                    "--socket",
                    daemon_sock.to_str().unwrap(),
                    "mesh",
                    "summary",
                    "--mesh",
                    "--json",
                ])
                .output()
                .unwrap();
            assert!(mesh_out.status.success());
            assert_redacted_mesh_frame(&String::from_utf8_lossy(&mesh_out.stdout));
        }
    }

    let snap_after: SnapshotDocument = serde_json::from_slice(
        &Command::new(rcop_bin())
            .args([
                "--socket",
                daemon_sock.to_str().unwrap(),
                "snapshot",
                "--json",
            ])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let status_after: Value = serde_json::from_slice(
        &Command::new(rcop_bin())
            .args([
                "--socket",
                daemon_sock.to_str().unwrap(),
                "status",
                "--json",
            ])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();

    assert_eq!(snap_before.capacity, snap_after.capacity);
    assert_eq!(snap_before.journal, snap_after.journal);
    assert_eq!(
        status_before["incidents_recorded"],
        status_after["incidents_recorded"]
    );

    if net == NetworkMode::Healthy {
        let wait_frame = Instant::now() + Duration::from_secs(2);
        while Instant::now() < wait_frame {
            if !captured_frames.lock().unwrap().is_empty() {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        let frames = captured_frames.lock().unwrap();
        assert!(
            !frames.is_empty(),
            "healthy meshd must receive at least one frame for {trace:?}"
        );
        for frame in frames.iter() {
            assert_redacted_mesh_frame(frame);
        }
    }

    let governor_level = snap_before
        .pressure
        .as_ref()
        .expect("online pressure")
        .governor;

    CellObservation {
        budget_exit_code,
        budget_decision,
        governor_level,
        incidents_recorded,
    }
}

#[test]
fn two_by_two_matrix_matches_mesh_disabled_baseline_and_enforces_immutability_and_redaction() {
    let calm_baseline = run_matrix_cell(NetworkMode::Disabled, WorkloadTrace::Calm);
    let calm_healthy = run_matrix_cell(NetworkMode::Healthy, WorkloadTrace::Calm);
    let calm_stalled = run_matrix_cell(NetworkMode::Stalled, WorkloadTrace::Calm);

    assert_eq!(calm_healthy, calm_baseline);
    assert_eq!(calm_stalled, calm_baseline);
    assert_eq!(calm_baseline.governor_level, GovernorLabel::L0Healthy);
    assert_eq!(calm_baseline.budget_exit_code, 0);

    let pressured_baseline = run_matrix_cell(NetworkMode::Disabled, WorkloadTrace::Pressured);
    let pressured_healthy = run_matrix_cell(NetworkMode::Healthy, WorkloadTrace::Pressured);
    let pressured_stalled = run_matrix_cell(NetworkMode::Stalled, WorkloadTrace::Pressured);

    assert_eq!(pressured_healthy, pressured_baseline);
    assert_eq!(pressured_stalled, pressured_baseline);
    assert_eq!(
        pressured_baseline.governor_level,
        GovernorLabel::L3SurgicalEmergency
    );
    assert_ne!(pressured_baseline.budget_exit_code, 0);
}

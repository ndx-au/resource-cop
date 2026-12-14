#![cfg(target_os = "linux")]
#![cfg(unix)]

use std::fs;
use std::io::{BufReader, BufWriter};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use rcop_core::{GovernorLevel, IncidentSnapshot, ProcessCandidate, ProtectedAllowlist};
use rcop_ipc::{
    read_frame_line, write_frame, IpcRequest, IpcResponse, PingResult, RpcMethod, StatusResult,
};
use rcop_linux::cgroup::{surgical_terminate_pid, EnforcementError};

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn daemon_bin() -> &'static str {
    env!("CARGO_BIN_EXE_resource-copd")
}

fn query_status(sock: &Path) -> StatusResult {
    let stream = UnixStream::connect(sock).expect("connect daemon socket");
    let writer_stream = stream.try_clone().unwrap();
    let mut reader = BufReader::new(stream);
    let mut writer = BufWriter::new(writer_stream);
    write_frame(&mut writer, &IpcRequest::new(1, RpcMethod::Status)).unwrap();
    let line = read_frame_line(&mut reader).unwrap();
    let resp: IpcResponse<StatusResult> = serde_json::from_str(&line).unwrap();
    resp.result.expect("status result")
}

fn query_ping(sock: &Path) -> PingResult {
    let stream = UnixStream::connect(sock).expect("connect daemon socket");
    let writer_stream = stream.try_clone().unwrap();
    let mut reader = BufReader::new(stream);
    let mut writer = BufWriter::new(writer_stream);
    write_frame(&mut writer, &IpcRequest::new(1, RpcMethod::Ping)).unwrap();
    let line = read_frame_line(&mut reader).unwrap();
    let resp: IpcResponse<PingResult> = serde_json::from_str(&line).unwrap();
    resp.result.expect("ping result")
}

fn wait_for_socket(sock: &Path, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if sock.exists() {
            return;
        }
        thread::sleep(Duration::from_millis(15));
    }
    panic!("daemon socket {} did not appear in time", sock.display());
}

fn setup_cgroup_fixture(cg_dir: &Path) {
    fs::create_dir_all(cg_dir).unwrap();
    fs::write(cg_dir.join("memory.high"), "max\n").unwrap();
    fs::write(cg_dir.join("cgroup.freeze"), "0\n").unwrap();
    fs::write(cg_dir.join("cgroup.procs"), "").unwrap();
    fs::write(
        cg_dir.join("memory.pressure"),
        "some avg10=0.00 avg60=0.00 avg300=0.00 total=0\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=0\n",
    )
    .unwrap();
}

fn setup_proc_fixture(proc_dir: &Path) {
    let pressure_dir = proc_dir.join("pressure");
    fs::create_dir_all(&pressure_dir).unwrap();
    fs::write(
        proc_dir.join("meminfo"),
        "MemTotal:       16384000 kB\n\
         MemFree:        12288000 kB\n\
         MemAvailable:   12288000 kB\n\
         Buffers:          512000 kB\n\
         Cached:          1024000 kB\n\
         SwapTotal:             0 kB\n\
         SwapFree:              0 kB\n",
    )
    .unwrap();
    fs::write(
        proc_dir.join("swaps"),
        "Filename\t\t\t\tType\t\tSize\t\tUsed\t\tPriority\n",
    )
    .unwrap();
    let zero_psi = "some avg10=0.00 avg60=0.00 avg300=0.00 total=0\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=0\n";
    fs::write(pressure_dir.join("memory"), zero_psi).unwrap();
    fs::write(pressure_dir.join("io"), zero_psi).unwrap();
    fs::write(pressure_dir.join("cpu"), zero_psi).unwrap();
}

#[test]
fn chaos_harness_l1_to_l2_containment_under_500ms_and_auto_thaw() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let sock = tmp.path().join("daemon.sock");
    let cg_dir = tmp.path().join("cgroup-hog.scope");
    let proc_dir = tmp.path().join("proc");
    let inc_dir = tmp.path().join("incidents");
    setup_cgroup_fixture(&cg_dir);
    setup_proc_fixture(&proc_dir);

    let daemon = Command::new(daemon_bin())
        .args([
            "--socket",
            sock.to_str().unwrap(),
            "--watch-cgroup",
            cg_dir.to_str().unwrap(),
            "--proc-root",
            proc_dir.to_str().unwrap(),
            "--incidents-dir",
            inc_dir.to_str().unwrap(),
            "--thaw-cooldown-ms",
            "150",
            "--l2-psi-some",
            "20.0",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn resource-copd");
    let _guard = ChildGuard(daemon);
    wait_for_socket(&sock, Duration::from_secs(3));

    let status = query_status(&sock);
    assert!(
        status.governor_level == GovernorLevel::L0Healthy
            || status.governor_level == GovernorLevel::L1Advisory,
        "unexpected initial governor level: {:?}",
        status.governor_level
    );

    // Drive synthetic PSI pressure spike and measure containment latency.
    let t_trigger = Instant::now();
    fs::write(
        cg_dir.join("memory.pressure"),
        "some avg10=28.50 avg60=10.00 avg300=2.00 total=500000\nfull avg10=8.00 avg60=2.00 avg300=0.50 total=100000\n",
    )
    .unwrap();

    let mut contained_ms = None;
    let deadline = Instant::now() + Duration::from_millis(1500);
    while Instant::now() < deadline {
        let freeze_val = fs::read_to_string(cg_dir.join("cgroup.freeze")).unwrap();
        let mem_high = fs::read_to_string(cg_dir.join("memory.high")).unwrap();
        if freeze_val.trim() == "1" && mem_high.trim() != "max" {
            contained_ms = Some(t_trigger.elapsed().as_millis());
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }

    let latency_ms =
        contained_ms.expect("L2 containment (memory.high + cgroup.freeze) did not trigger");
    assert!(
        latency_ms < 500,
        "L2 containment latency {latency_ms} ms exceeded 500 ms gate"
    );

    // Verify valid Black-Box incident JSON snapshot was emitted.
    // The incident worker writes after the action without blocking the watchdog.
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if fs::read_dir(&inc_dir)
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| {
                e.path().extension().is_some_and(|x| x == "json")
                    && fs::read(e.path())
                        .is_ok_and(|s| serde_json::from_slice::<IncidentSnapshot>(&s).is_ok())
            })
        {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    let json_files: Vec<_> = fs::read_dir(&inc_dir)
        .expect("incidents dir")
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("json"))
        .collect();
    assert!(
        !json_files.is_empty(),
        "expected Black-Box incident JSON snapshot"
    );
    let inc_raw = fs::read_to_string(&json_files[0]).unwrap();
    let inc: IncidentSnapshot = serde_json::from_str(&inc_raw).expect("valid incident JSON");
    assert_eq!(inc.level, "L2");

    // Drop PSI pressure and verify automatic thaw after cooldown.
    fs::write(
        cg_dir.join("memory.pressure"),
        "some avg10=1.00 avg60=1.00 avg300=0.50 total=500000\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=100000\n",
    )
    .unwrap();

    let thaw_deadline = Instant::now() + Duration::from_secs(2);
    let mut thawed = false;
    while Instant::now() < thaw_deadline {
        let freeze_val = fs::read_to_string(cg_dir.join("cgroup.freeze")).unwrap();
        let mem_high = fs::read_to_string(cg_dir.join("memory.high")).unwrap();
        if freeze_val.trim() == "0" && mem_high.trim() == "max" {
            thawed = true;
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(thawed, "governor did not auto-thaw after pressure subsided");
}

#[test]
fn known_bad_4a_governor_disabled_leaves_pressure_unmitigated() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let sock = tmp.path().join("daemon.sock");
    let cg_dir = tmp.path().join("cgroup-hog.scope");
    let proc_dir = tmp.path().join("proc");
    let inc_dir = tmp.path().join("incidents");
    setup_cgroup_fixture(&cg_dir);
    setup_proc_fixture(&proc_dir);

    let daemon = Command::new(daemon_bin())
        .args([
            "--socket",
            sock.to_str().unwrap(),
            "--watch-cgroup",
            cg_dir.to_str().unwrap(),
            "--proc-root",
            proc_dir.to_str().unwrap(),
            "--incidents-dir",
            inc_dir.to_str().unwrap(),
            "--disable-governor",
            "--l2-psi-some",
            "20.0",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn resource-copd");
    let _guard = ChildGuard(daemon);
    wait_for_socket(&sock, Duration::from_secs(3));

    // Cross the exact same PSI threshold with governor disabled.
    fs::write(
        cg_dir.join("memory.pressure"),
        "some avg10=28.50 avg60=10.00 avg300=2.00 total=500000\nfull avg10=8.00 avg60=2.00 avg300=0.50 total=100000\n",
    )
    .unwrap();

    thread::sleep(Duration::from_millis(350));

    // Known-bad observation: pressure threshold crossed, zero containment applied.
    assert_eq!(
        fs::read_to_string(cg_dir.join("cgroup.freeze"))
            .unwrap()
            .trim(),
        "0"
    );
    assert_eq!(
        fs::read_to_string(cg_dir.join("memory.high"))
            .unwrap()
            .trim(),
        "max"
    );

    let status = query_status(&sock);
    assert_eq!(status.governor_level, GovernorLevel::L0Healthy);
    assert_eq!(status.incidents_recorded, 0);
}

#[test]
fn known_bad_4b_protected_pid_in_l3_selector_fails_closed_against_live_daemon() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let sock = tmp.path().join("daemon.sock");

    let daemon = Command::new(daemon_bin())
        .args(["--socket", sock.to_str().unwrap()])
        .arg("--incidents-dir")
        .arg(tmp.path().join("incidents"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn resource-copd");
    let daemon_pid = daemon.id();
    let _guard = ChildGuard(daemon);
    wait_for_socket(&sock, Duration::from_secs(3));

    let allowlist = ProtectedAllowlist::new(daemon_pid);
    let target = ProcessCandidate {
        pid: daemon_pid,
        comm: "resource-copd".to_string(),
        cgroup_path: "/user.slice/resource-copd.service".to_string(),
        total_mem_bytes: 512 * 1024 * 1024,
        oom_score_adj: -1000,
    };

    let err = surgical_terminate_pid(&target, &allowlist, Duration::from_millis(50))
        .expect_err("protected daemon PID must fail closed");
    assert!(matches!(err, EnforcementError::Protected(_)));

    // Confirm daemon is completely unaffected and still answers ping.
    let ping = query_ping(&sock);
    assert!(ping.pong);
}

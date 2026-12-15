#![cfg(unix)]

use std::fs;
use std::io::{BufReader, BufWriter};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rcop_ipc::snapshot::{
    check_freshness, validate_snapshot, validate_snapshot_value, Availability, Freshness,
    SnapshotDocument,
};
#[cfg(target_os = "linux")]
use rcop_ipc::snapshot::{journal_coverage, JournalParts};
use rcop_ipc::{read_frame_line, write_frame, IpcErrorCode, IpcResponse};
use serde_json::{json, Value};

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

fn spawn_daemon(runtime_dir: &Path, socket_path: &Path, proc_root: Option<&Path>) -> DaemonGuard {
    let daemon = daemon_bin();
    assert!(
        daemon.exists(),
        "resource-copd binary not found at {}; build workspace first",
        daemon.display()
    );
    let incidents_dir = runtime_dir.join("incidents");
    let mut cmd = Command::new(daemon);
    cmd.arg("--socket")
        .arg(socket_path)
        .arg("--incidents-dir")
        .arg(&incidents_dir)
        .env("XDG_RUNTIME_DIR", runtime_dir)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(proc_root) = proc_root {
        cmd.arg("--proc-root").arg(proc_root);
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
                .arg("ping")
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);
            if ok {
                return guard;
            }
        }
        thread::sleep(Duration::from_millis(25));
    }
    panic!(
        "resource-copd did not become ready at {}",
        socket_path.display()
    );
}

fn run_snapshot(socket_path: &Path, as_of_unix_ms: Option<u64>) -> (i32, SnapshotDocument, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_rcop"));
    cmd.arg("--socket")
        .arg(socket_path)
        .args(["snapshot", "--json"]);
    if let Some(ts) = as_of_unix_ms {
        cmd.args(["--as-of-unix-ms", &ts.to_string()]);
    }
    let out = cmd.output().expect("run rcop snapshot --json");
    let code = out.status.code().unwrap_or(-1);
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        out.stderr.is_empty(),
        "rcop snapshot --json must not mix human output into stderr: {stderr}"
    );
    let stdout = String::from_utf8(out.stdout).expect("utf8 stdout");
    let doc: SnapshotDocument = serde_json::from_str(stdout.trim()).expect("valid snapshot JSON");
    validate_snapshot(&doc).expect("snapshot validates against schema rules");
    (code, doc, stdout)
}

#[test]
fn snapshot_usage_and_json_contract_and_zero_delta_over_20_queries() {
    let missing_flag = Command::new(env!("CARGO_BIN_EXE_rcop"))
        .arg("snapshot")
        .output()
        .unwrap();
    assert_eq!(missing_flag.status.code(), Some(1));
    assert!(missing_flag.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&missing_flag.stderr);
    assert!(stderr.contains("usage: rcop snapshot --json"), "{stderr}");
    assert!(stderr.contains("example: rcop snapshot --json"), "{stderr}");
    assert!(
        stderr.contains("https://github.com/ndx-au/resource-cop/wiki"),
        "{stderr}"
    );

    let tmp = tempfile::tempdir().unwrap();
    let socket_path = tmp.path().join("resource-cop/daemon.sock");
    let _daemon = spawn_daemon(tmp.path(), &socket_path, None);

    // Acquire a long-TTL lease held by this live test process.
    let lease_out = Command::new(env!("CARGO_BIN_EXE_rcop"))
        .arg("--socket")
        .arg(&socket_path)
        .args([
            "lease",
            "acquire",
            "--slot",
            "build",
            "--owner",
            "p13-test",
            "--ttl",
            "600s",
            "--pid",
            &std::process::id().to_string(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(lease_out.status.success(), "lease acquire failed");

    let status_before: Value = {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let val: Value = serde_json::from_slice(
                &Command::new(env!("CARGO_BIN_EXE_rcop"))
                    .arg("--socket")
                    .arg(&socket_path)
                    .args(["status", "--json"])
                    .output()
                    .unwrap()
                    .stdout,
            )
            .unwrap();
            if val["evidence"]["saved"] == val["evidence"]["samples"] || Instant::now() >= deadline
            {
                break val;
            }
            thread::sleep(Duration::from_millis(20));
        }
    };
    let ring_path = tmp.path().join("incidents/history-v1.ring");
    let ring_bytes_before = fs::metadata(&ring_path).map(|m| m.len()).unwrap_or(0);
    #[cfg(target_os = "linux")]
    let coverage_before = rcop_linux::history::coverage(&tmp.path().join("incidents")).unwrap();

    for _ in 0..20 {
        let (code, doc, _raw) = run_snapshot(&socket_path, None);
        assert_eq!(code, 0);
        assert_eq!(doc.availability, Availability::Online);
        let caps = doc.capabilities.as_ref().unwrap();
        #[cfg(target_os = "linux")]
        assert_eq!(caps.platform, "linux");
        #[cfg(target_os = "macos")]
        assert_eq!(caps.platform, "macos");
        let cap = doc.capacity.as_ref().unwrap();
        assert_eq!(cap.lease_count, 1);
        assert_eq!(cap.build_slots_used, 1);
        assert!(doc.admission.is_some());
        assert!(doc.pressure.is_some());
        #[cfg(target_os = "linux")]
        assert_eq!(doc.journal.as_ref().unwrap().capacity, 256);
        #[cfg(not(target_os = "linux"))]
        assert!(doc.journal.is_none());
    }

    let status_after: Value = serde_json::from_slice(
        &Command::new(env!("CARGO_BIN_EXE_rcop"))
            .arg("--socket")
            .arg(&socket_path)
            .args(["status", "--json"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let ring_bytes_after = fs::metadata(&ring_path).map(|m| m.len()).unwrap_or(0);
    #[cfg(target_os = "linux")]
    let coverage_after = rcop_linux::history::coverage(&tmp.path().join("incidents")).unwrap();

    assert_eq!(
        status_before["active_leases"],
        status_after["active_leases"]
    );
    assert_eq!(
        status_before["evidence"]["samples"],
        status_after["evidence"]["samples"]
    );
    assert_eq!(
        status_before["evidence"]["saved"],
        status_after["evidence"]["saved"]
    );
    assert_eq!(
        status_before["evidence"]["dropped"],
        status_after["evidence"]["dropped"]
    );
    assert_eq!(ring_bytes_before, ring_bytes_after);
    #[cfg(target_os = "linux")]
    assert_eq!(coverage_before, coverage_after);

    // IPC schema mismatch still returns UnsupportedSchemaVersion and creates no lease.
    let stream = UnixStream::connect(&socket_path).unwrap();
    let mut writer = BufWriter::new(stream.try_clone().unwrap());
    let mut reader = BufReader::new(stream);
    let bad_req = json!({"jsonrpc": "2.0", "schema_version": 99, "id": 7, "method": "snapshot"});
    write_frame(&mut writer, &bad_req).unwrap();
    let line = read_frame_line(&mut reader).unwrap();
    let resp: IpcResponse<Value> = serde_json::from_str(&line).unwrap();
    assert_eq!(
        resp.error.unwrap().code,
        IpcErrorCode::UnsupportedSchemaVersion.as_i32()
    );
}

#[test]
fn snapshot_freshness_boundaries_unknown_and_offline() {
    // 1. Offline: absent socket, writes no files, exits 0.
    let offline_dir = tempfile::tempdir().unwrap();
    let missing_sock = offline_dir.path().join("absent/daemon.sock");
    let (code, offline_doc, _) = run_snapshot(&missing_sock, None);
    assert_eq!(code, 0);
    assert_eq!(offline_doc.availability, Availability::Offline);
    assert_eq!(offline_doc.freshness, Freshness::Unknown);
    assert_eq!(offline_doc.sample_age_ms, None);
    assert!(offline_doc.capabilities.is_none());
    assert!(offline_doc.pressure.is_none());
    assert!(offline_doc.capacity.is_none());
    assert!(offline_doc.admission.is_none());
    assert!(offline_doc.journal.is_none());
    assert_eq!(fs::read_dir(offline_dir.path()).unwrap().count(), 0);

    // 2. Unsampled daemon: empty proc-root -> freshness unknown, sample_age_ms null.
    #[cfg(target_os = "linux")]
    {
        let empty_proc = tempfile::tempdir().unwrap();
        let unsampled_dir = tempfile::tempdir().unwrap();
        let unsampled_sock = unsampled_dir.path().join("resource-cop/daemon.sock");
        let _unsampled_daemon = spawn_daemon(
            unsampled_dir.path(),
            &unsampled_sock,
            Some(empty_proc.path()),
        );
        let (code, unsampled_doc, _) = run_snapshot(&unsampled_sock, None);
        assert_eq!(code, 0);
        assert_eq!(unsampled_doc.availability, Availability::Online);
        assert_eq!(unsampled_doc.freshness, Freshness::Unknown);
        assert_eq!(unsampled_doc.sample_age_ms, None);
    }

    // 3. Exact boundaries: 30000 fresh, 30001 stale, 60000 stale, 60001 expired.
    let tmp = tempfile::tempdir().unwrap();
    let socket_path = tmp.path().join("resource-cop/daemon.sock");
    let _daemon = spawn_daemon(tmp.path(), &socket_path, None);

    let probe_as_of = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
        + 10_000;
    let (_, probe_doc, _) = run_snapshot(&socket_path, Some(probe_as_of));
    let sampled_unix_ms = probe_as_of - probe_doc.sample_age_ms.expect("sampled age");

    for (age, expected) in [
        (30_000, Freshness::Fresh),
        (30_001, Freshness::Stale),
        (60_000, Freshness::Stale),
        (60_001, Freshness::Expired),
    ] {
        let (code, doc, _) = run_snapshot(&socket_path, Some(sampled_unix_ms + age));
        assert_eq!(code, 0);
        assert_eq!(doc.availability, Availability::Online);
        assert_eq!(doc.sample_age_ms, Some(age));
        assert_eq!(doc.freshness, expected);
    }

    // Known-bad controls.
    assert!(check_freshness(Some(30_001), Freshness::Fresh).is_err());
    let mut bad_zero = serde_json::to_value(&probe_doc).unwrap();
    bad_zero["freshness"] = json!("unknown");
    bad_zero["sample_age_ms"] = json!(0);
    assert!(validate_snapshot_value(&bad_zero).is_err());

    let mut bad_offline = serde_json::to_value(&offline_doc).unwrap();
    bad_offline["pressure"] = json!("normal");
    assert!(validate_snapshot_value(&bad_offline).is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn snapshot_journal_256_cap_vs_1000_event_fixture() {
    use rcop_core::TelemetrySnapshot;
    use rcop_linux::evidence::{Collector, Observation};
    use rcop_linux::history::{coverage, Journal, Outcome, Record, SLOT, SLOTS};

    let tmp = tempfile::tempdir().unwrap();
    let incidents_dir = tmp.path().join("incidents");
    let mut journal = Journal::start(&incidents_dir).unwrap();
    let mut collector = Collector::new(Path::new("/nonexistent-proc"));
    let snap = TelemetrySnapshot::default();

    for seq in 1..=256 {
        let mut rec = Record {
            sequence: 0,
            onset: false,
            action: "none".into(),
            outcome: Outcome::Observed,
            dropped: 0,
            frame: collector.sample(Observation::from(&snap), seq, seq),
        };
        journal.append(&mut rec).unwrap();
    }
    assert_eq!(coverage(&incidents_dir).unwrap(), (256, 256));
    let exact = journal_coverage(JournalParts {
        retained: 256,
        observed: 256,
        dropped: 0,
        saved: 256,
        samples: 256,
    });
    assert_eq!(exact.capacity, 256);
    assert_eq!(exact.retained, 256);
    assert!(!exact.truncated);
    assert_eq!(exact.omitted, 0);

    for seq in 257..=1000 {
        let mut rec = Record {
            sequence: 0,
            onset: false,
            action: "none".into(),
            outcome: Outcome::Observed,
            dropped: 0,
            frame: collector.sample(Observation::from(&snap), seq, seq),
        };
        journal.append(&mut rec).unwrap();
    }
    drop(journal);
    assert_eq!(coverage(&incidents_dir).unwrap(), (256, 1000));
    let ring_size_before = fs::metadata(incidents_dir.join("history-v1.ring"))
        .unwrap()
        .len();
    assert!(ring_size_before <= (SLOTS * SLOT) as u64);

    let socket_path = tmp.path().join("resource-cop/daemon.sock");
    let _daemon = spawn_daemon(tmp.path(), &socket_path, None);
    let (code, doc, _) = run_snapshot(&socket_path, None);
    assert_eq!(code, 0);
    let j = doc.journal.as_ref().expect("linux journal");
    assert_eq!(j.capacity, 256);
    assert_eq!(j.retained, 256);
    assert!(j.truncated);
    assert!(j.omitted >= 744);
    assert_ne!(j.retained, 1000);

    // Loading the 1,000-event fixture does not alter the ring or live journal.retained.
    let fixture: Value = serde_json::from_str(include_str!(
        "../../../docs/contracts/examples/full-history-1000-events.json"
    ))
    .unwrap();
    assert_eq!(fixture["event_count"], 1000);
    assert_eq!(fixture["not_live_journal"], true);
    assert!(validate_snapshot_value(&fixture).is_err());

    let mut bad_retained = serde_json::to_value(&doc).unwrap();
    bad_retained["journal"]["retained"] = json!(1000);
    assert!(validate_snapshot_value(&bad_retained).is_err());

    let mut bad_truncated = serde_json::to_value(&doc).unwrap();
    bad_truncated["journal"]["truncated"] = json!(false);
    bad_truncated["journal"]["omitted"] = json!(744);
    assert!(validate_snapshot_value(&bad_truncated).is_err());
}

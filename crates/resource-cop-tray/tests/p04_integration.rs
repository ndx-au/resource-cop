#![cfg(unix)]
#![cfg_attr(not(target_os = "linux"), allow(dead_code, unused_imports))]

use std::ffi::OsString;
use std::fs;
use std::io::{BufReader, BufWriter};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use rcop_core::{launch_tmog_with_path_env, TmogLaunchOutcome};
use rcop_ipc::{
    read_frame_line, write_frame, IpcRequest, IpcResponse, LeaseAcquireRequest, LeaseAcquireResult,
    LeaseListResult, PingResult, RpcMethod,
};

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_for_socket(sock: &Path, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if sock.exists() {
            return;
        }
        thread::sleep(Duration::from_millis(20));
    }
    panic!("daemon socket {} did not appear in time", sock.display());
}

fn find_workspace_bin(name: &str) -> std::path::PathBuf {
    let tray_bin = std::path::PathBuf::from(env!("CARGO_BIN_EXE_resource-cop-tray"));
    tray_bin.with_file_name(name)
}

fn daemon_ping(sock: &Path) -> PingResult {
    let stream = UnixStream::connect(sock).unwrap();
    let writer_stream = stream.try_clone().unwrap();
    let mut reader = BufReader::new(stream);
    let mut writer = BufWriter::new(writer_stream);
    write_frame(&mut writer, &IpcRequest::new(1, RpcMethod::Ping)).unwrap();
    let line = read_frame_line(&mut reader).unwrap();
    let resp: IpcResponse<PingResult> = serde_json::from_str(&line).unwrap();
    resp.result.expect("ping result")
}

fn acquire_build_lease(sock: &Path) -> LeaseAcquireResult {
    let stream = UnixStream::connect(sock).unwrap();
    let writer_stream = stream.try_clone().unwrap();
    let mut reader = BufReader::new(stream);
    let mut writer = BufWriter::new(writer_stream);
    let req = IpcRequest::with_params(
        2,
        RpcMethod::LeaseAcquire,
        &LeaseAcquireRequest {
            storage: None,
            slot: "build".to_string(),
            owner: "p04-s05-test".to_string(),
            pid: std::process::id(),
            ttl_s: 30,
        },
    )
    .unwrap();
    write_frame(&mut writer, &req).unwrap();
    let line = read_frame_line(&mut reader).unwrap();
    let resp: IpcResponse<LeaseAcquireResult> = serde_json::from_str(&line).unwrap();
    resp.result.expect("lease_acquire result")
}

fn list_leases(sock: &Path) -> LeaseListResult {
    let stream = UnixStream::connect(sock).unwrap();
    let writer_stream = stream.try_clone().unwrap();
    let mut reader = BufReader::new(stream);
    let mut writer = BufWriter::new(writer_stream);
    write_frame(&mut writer, &IpcRequest::new(3, RpcMethod::LeaseList)).unwrap();
    let line = read_frame_line(&mut reader).unwrap();
    let resp: IpcResponse<LeaseListResult> = serde_json::from_str(&line).unwrap();
    resp.result.expect("lease_list result")
}

#[cfg(target_os = "linux")]
#[test]
fn gate_4a_sigkill_tray_leaves_daemon_and_active_lease_intact() {
    let tmp = tempfile::tempdir().unwrap();
    let sock = tmp.path().join("daemon.sock");
    let incidents = tmp.path().join("incidents");
    let daemon_bin = find_workspace_bin("resource-copd");
    assert!(
        daemon_bin.is_file(),
        "expected resource-copd binary at {}",
        daemon_bin.display()
    );

    let daemon = Command::new(&daemon_bin)
        .arg("--socket")
        .arg(&sock)
        .arg("--incidents-dir")
        .arg(&incidents)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn resource-copd");
    let _daemon_guard = ChildGuard(daemon);
    wait_for_socket(&sock, Duration::from_secs(5));

    let acquired = acquire_build_lease(&sock);
    let lease_id = acquired
        .lease
        .expect("expected build lease to be granted")
        .id;

    // Run tray inside dbus-run-session and SIGKILL it mid-flight.
    let tray_bin = env!("CARGO_BIN_EXE_resource-cop-tray");
    let status = Command::new("dbus-run-session")
        .args([
            "--",
            "bash",
            "-c",
            &format!(
                "\"{}\" --socket \"{}\" --poll-ms 200 & TPID=$!; sleep 0.5; kill -KILL $TPID; wait $TPID || true",
                tray_bin,
                sock.display()
            ),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("run dbus-run-session sigkill test");
    assert!(status.success());

    // Daemon must still respond to Ping and retain the active lease.
    let ping = daemon_ping(&sock);
    assert!(ping.pong);
    let leases = list_leases(&sock);
    assert!(
        leases.leases.iter().any(|l| l.id == lease_id),
        "active lease {lease_id} should survive tray SIGKILL"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn gate_4b_tray_handles_daemon_offline_and_recovers_over_dbus() {
    let tmp = tempfile::tempdir().unwrap();
    let sock = tmp.path().join("daemon.sock");
    let incidents = tmp.path().join("incidents");
    let tray_bin = env!("CARGO_BIN_EXE_resource-cop-tray");
    let daemon_bin = find_workspace_bin("resource-copd");

    let script = format!(
        r#"set -euo pipefail
"{tray}" --socket "{sock}" --poll-ms 200 &
TPID=$!
trap "kill -KILL $TPID 2>/dev/null || true" EXIT
sleep 0.6
SVC=$(dbus-send --session --dest=org.freedesktop.DBus --type=method_call --print-reply /org/freedesktop/DBus org.freedesktop.DBus.ListNames | grep -oE "org\.kde\.StatusNotifierItem-[0-9]+-[0-9]+" | head -n1)
test -n "$SVC"
OFFLINE_TITLE=$(gdbus call --session --dest "$SVC" --object-path /StatusNotifierItem --method org.freedesktop.DBus.Properties.Get org.kde.StatusNotifierItem Title)
echo "OFFLINE: $OFFLINE_TITLE"
echo "$OFFLINE_TITLE" | grep -q "Daemon Offline"

"{daemon}" --socket "{sock}" --incidents-dir "{inc}" &
DPID=$!
trap "kill -KILL $TPID $DPID 2>/dev/null || true" EXIT
sleep 0.8
ONLINE_TITLE=$(gdbus call --session --dest "$SVC" --object-path /StatusNotifierItem --method org.freedesktop.DBus.Properties.Get org.kde.StatusNotifierItem Title)
echo "ONLINE: $ONLINE_TITLE"
echo "$ONLINE_TITLE" | grep -qE "L0 Healthy|L1 Advisory|L2 Containment|L3 Emergency"
"#,
        tray = tray_bin,
        daemon = daemon_bin.display(),
        sock = sock.display(),
        inc = incidents.display()
    );

    let out = Command::new("dbus-run-session")
        .args(["--", "bash", "-c", &script])
        .output()
        .expect("run dbus-run-session offline/online test");
    assert!(
        out.status.success(),
        "Gate 4b failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn gate_3_tmog_handoff_and_missing_fallback() {
    let missing = launch_tmog_with_path_env(None, Some(&OsString::from("")));
    assert_eq!(
        missing,
        TmogLaunchOutcome::NotInstalled {
            install_url: "https://tmog.org".to_string()
        }
    );

    let tmp = tempfile::tempdir().unwrap();
    let mock_tmog = tmp.path().join("tmog");
    fs::write(&mock_tmog, "#!/bin/sh\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&mock_tmog).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&mock_tmog, perms).unwrap();
    }

    let path_env = OsString::from(tmp.path().as_os_str());
    let launched = launch_tmog_with_path_env(None, Some(&path_env));
    assert!(
        matches!(launched, TmogLaunchOutcome::Launched { .. }),
        "{launched:?}"
    );
}

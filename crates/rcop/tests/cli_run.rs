#![cfg(target_os = "linux")]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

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

fn spawn_daemon(runtime_dir: &Path, socket_path: &Path) -> DaemonGuard {
    let daemon = daemon_bin();
    let incidents_dir = runtime_dir.join("incidents");
    let guard = DaemonGuard {
        child: Command::new(daemon)
            .arg("--socket")
            .arg(socket_path)
            .arg("--incidents-dir")
            .arg(&incidents_dir)
            .env("XDG_RUNTIME_DIR", runtime_dir)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn resource-copd"),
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
        thread::sleep(Duration::from_millis(20));
    }
    panic!(
        "resource-copd did not become ready at {}",
        socket_path.display()
    );
}

#[test]
fn gate_2_rcop_run_injects_env_acquires_releases_lease_and_reports_telemetry() {
    let tmp = tempfile::tempdir().unwrap();
    let socket_path = tmp.path().join("resource-cop/daemon.sock");
    let _daemon = spawn_daemon(tmp.path(), &socket_path);

    let out = Command::new(env!("CARGO_BIN_EXE_rcop"))
        .arg("--socket")
        .arg(&socket_path)
        .args([
            "run",
            "--profile",
            "rust-build",
            "--wait-lease",
            "--report-json",
            "--",
            "env",
        ])
        .env_remove("CARGO_BUILD_JOBS")
        .env_remove("MAKEFLAGS")
        .output()
        .unwrap();

    assert_eq!(out.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("CARGO_BUILD_JOBS="));
    assert!(stdout.contains("MAKEFLAGS=-j"));

    let stderr = String::from_utf8_lossy(&out.stderr);
    let report: serde_json::Value =
        serde_json::from_str(stderr.trim()).expect("valid RunReport JSON on stderr");
    assert_eq!(report["schema_version"], 1);
    assert_eq!(report["profile"], "rust-build");
    assert_eq!(report["oom_killed"], false);
    assert_eq!(report["exit_code"], 0);
    assert!(report["peak_rss_mib"].is_number());
    assert!(report["memory_events_high"].is_number());
    assert!(report["duration_ms"].is_number());

    // Lease must be released on completion.
    let list_out = Command::new(env!("CARGO_BIN_EXE_rcop"))
        .arg("--socket")
        .arg(&socket_path)
        .args(["lease", "list", "--json"])
        .output()
        .unwrap();
    let list_json: serde_json::Value = serde_json::from_slice(&list_out.stdout).unwrap();
    assert!(list_json["leases"].as_array().unwrap().is_empty());
}

#[test]
fn gate_5a_known_bad_memory_max_oom_kills_only_child_scope() {
    let has_systemd_scope = Command::new("systemd-run")
        .args(["--user", "--scope", "--quiet", "--", "true"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !has_systemd_scope {
        return;
    }

    let tmp = tempfile::tempdir().unwrap();
    let socket_path = tmp.path().join("resource-cop/daemon.sock");
    let _daemon = spawn_daemon(tmp.path(), &socket_path);

    let out = Command::new(env!("CARGO_BIN_EXE_rcop"))
        .arg("--socket")
        .arg(&socket_path)
        .args([
            "run",
            "--profile",
            "test",
            "--ram",
            "16M",
            "--report-json",
            "--",
            "python3",
            "-c",
            "a = []\nfor _ in range(32): a.append(bytearray(1024 * 1024))",
        ])
        .output()
        .unwrap();

    assert!(!out.status.success(), "child exceeding 64M must fail");
    let stderr = String::from_utf8_lossy(&out.stderr);
    let last_line = stderr.lines().last().unwrap_or("");
    let report: serde_json::Value =
        serde_json::from_str(last_line).expect("valid RunReport JSON on stderr");
    assert_eq!(report["isolation_mode"], "systemd-user-scope");
    assert_eq!(report["oom_killed"], true);

    // Caller and resource-copd must remain healthy.
    let status_out = Command::new(env!("CARGO_BIN_EXE_rcop"))
        .arg("--socket")
        .arg(&socket_path)
        .args(["status", "--json"])
        .output()
        .unwrap();
    assert!(status_out.status.success());
}

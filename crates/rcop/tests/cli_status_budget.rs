#![cfg(unix)]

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
    assert!(
        daemon.exists(),
        "resource-copd binary not found at {}; build workspace first",
        daemon.display()
    );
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
        thread::sleep(Duration::from_millis(25));
    }
    panic!(
        "resource-copd did not become ready at {}",
        socket_path.display()
    );
}

#[test]
fn status_and_budget_json_and_exit_codes_against_live_daemon() {
    let tmp = tempfile::tempdir().unwrap();
    let socket_path = tmp.path().join("resource-cop/daemon.sock");
    let _daemon = spawn_daemon(tmp.path(), &socket_path);

    let status_out = Command::new(env!("CARGO_BIN_EXE_rcop"))
        .arg("--socket")
        .arg(&socket_path)
        .args(["status", "--json"])
        .output()
        .unwrap();
    assert!(status_out.status.success(), "rcop status --json failed");
    let status_json: serde_json::Value =
        serde_json::from_slice(&status_out.stdout).expect("valid status JSON");
    assert_eq!(status_json["schema_version"], 1);
    assert!(status_json["governor_level"].is_string());
    assert!(status_json["telemetry"]["memory"]["available_bytes"].is_number());
    assert!(status_json["telemetry"]["tmpfs"]["available_bytes"].is_number());
    assert!(status_json["root_fs"]["available_bytes"].is_number());
    assert!(status_json["active_leases"].is_array());
    assert!(status_json["frozen_scopes"].is_array());
    assert!(status_json["top_memory_groups"].is_array());
    assert!(status_json["top_memory_groups"].as_array().unwrap().len() <= 5);

    let budget_ok = Command::new(env!("CARGO_BIN_EXE_rcop"))
        .arg("--socket")
        .arg(&socket_path)
        .args(["budget", "--need-ram", "64M", "--kind", "test", "--json"])
        .output()
        .unwrap();
    let budget_json: serde_json::Value =
        serde_json::from_slice(&budget_ok.stdout).expect("valid budget JSON");
    assert_eq!(budget_json["schema_version"], 1);
    let expected_code = match budget_json["decision"].as_str().unwrap() {
        "allow" => 0,
        "allow_constrained" => 2,
        "deny" => 3,
        other => panic!("unexpected decision for 64M request: {other}"),
    };
    assert_eq!(budget_ok.status.code(), Some(expected_code));
    assert!(budget_json["headroom_ram_mib"].is_number());
    assert!(budget_json["headroom_disk_mib"].is_number());
    if expected_code == 3 {
        assert_eq!(budget_json["recommended_jobs"].as_u64().unwrap(), 0);
    } else {
        assert!(budget_json["recommended_jobs"].as_u64().unwrap() >= 1);
    }

    let budget_deny = Command::new(env!("CARGO_BIN_EXE_rcop"))
        .arg("--socket")
        .arg(&socket_path)
        .args(["budget", "--need-ram", "999999G", "--json"])
        .output()
        .unwrap();
    assert_eq!(budget_deny.status.code(), Some(3));
    let deny_json: serde_json::Value =
        serde_json::from_slice(&budget_deny.stdout).expect("valid deny JSON");
    assert_eq!(deny_json["decision"], "deny");

    let budget_bad_arg = Command::new(env!("CARGO_BIN_EXE_rcop"))
        .arg("--socket")
        .arg(&socket_path)
        .args(["budget", "--need-ram", "not-a-size", "--json"])
        .output()
        .unwrap();
    assert_eq!(budget_bad_arg.status.code(), Some(1));
}

#![cfg(unix)]

use std::fs;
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

struct ChildGuard {
    child: Child,
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn daemon_bin() -> PathBuf {
    let rcop_bin = PathBuf::from(env!("CARGO_BIN_EXE_rcop"));
    rcop_bin.parent().expect("target dir").join("resource-copd")
}

fn spawn_daemon(runtime_dir: &Path, socket_path: &Path, config_path: &Path) -> DaemonGuard {
    let daemon = daemon_bin();
    let incidents_dir = runtime_dir.join("incidents");
    let guard = DaemonGuard {
        child: Command::new(daemon)
            .arg("--socket")
            .arg(socket_path)
            .arg("--config")
            .arg(config_path)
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
fn lease_lifecycle_and_known_bad_5b_single_slot_denial() {
    let tmp = tempfile::tempdir().unwrap();
    let socket_path = tmp.path().join("resource-cop/daemon.sock");
    let config_path = tmp.path().join("policy.toml");
    fs::write(
        &config_path,
        "[general]\nprofile = \"agent-swarm\"\n[builds]\nmax_concurrent_builds = 1\n",
    )
    .unwrap();
    let _daemon = spawn_daemon(tmp.path(), &socket_path, &config_path);

    let acq = Command::new(env!("CARGO_BIN_EXE_rcop"))
        .arg("--socket")
        .arg(&socket_path)
        .args([
            "lease", "acquire", "--slot", "build", "--ttl", "15m", "--owner", "agent-1", "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(acq.status.code(), Some(0));
    let acq_json: serde_json::Value = serde_json::from_slice(&acq.stdout).unwrap();
    assert_eq!(acq_json["status"], "granted");
    let lease_id = acq_json["lease"]["id"].as_str().unwrap().to_string();

    // Known-bad 5b: second build lease when max_concurrent_builds=1 must be denied (exit 3).
    let deny = Command::new(env!("CARGO_BIN_EXE_rcop"))
        .arg("--socket")
        .arg(&socket_path)
        .args([
            "lease", "acquire", "--slot", "build", "--owner", "agent-2", "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(deny.status.code(), Some(3));
    let deny_json: serde_json::Value = serde_json::from_slice(&deny.stdout).unwrap();
    assert_eq!(deny_json["status"], "denied_slot_full");

    // Known-bad 5b with --wait and short timeout must exit 2.
    let wait_timeout = Command::new(env!("CARGO_BIN_EXE_rcop"))
        .arg("--socket")
        .arg(&socket_path)
        .args([
            "lease",
            "acquire",
            "--slot",
            "build",
            "--wait",
            "--wait-timeout",
            "1s",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(wait_timeout.status.code(), Some(2));

    let list = Command::new(env!("CARGO_BIN_EXE_rcop"))
        .arg("--socket")
        .arg(&socket_path)
        .args(["lease", "list", "--json"])
        .output()
        .unwrap();
    assert!(list.status.success());
    let list_json: serde_json::Value = serde_json::from_slice(&list.stdout).unwrap();
    assert_eq!(list_json["leases"].as_array().unwrap().len(), 1);

    let renew = Command::new(env!("CARGO_BIN_EXE_rcop"))
        .arg("--socket")
        .arg(&socket_path)
        .args([
            "lease", "renew", "--id", &lease_id, "--ttl", "30m", "--json",
        ])
        .output()
        .unwrap();
    assert!(renew.status.success());
    let renew_json: serde_json::Value = serde_json::from_slice(&renew.stdout).unwrap();
    assert_eq!(renew_json["ok"], true);
    assert_eq!(renew_json["lease"]["ttl_s"], 1800);

    let rel = Command::new(env!("CARGO_BIN_EXE_rcop"))
        .arg("--socket")
        .arg(&socket_path)
        .args(["lease", "release", "--id", &lease_id, "--json"])
        .output()
        .unwrap();
    assert!(rel.status.success());

    let list_after = Command::new(env!("CARGO_BIN_EXE_rcop"))
        .arg("--socket")
        .arg(&socket_path)
        .args(["lease", "list", "--json"])
        .output()
        .unwrap();
    let list_after_json: serde_json::Value = serde_json::from_slice(&list_after.stdout).unwrap();
    assert!(list_after_json["leases"].as_array().unwrap().is_empty());
}

#[test]
fn gate_3_sigkill_of_lease_holder_auto_reaps_under_2s_and_unblocks_waiter() {
    let tmp = tempfile::tempdir().unwrap();
    let socket_path = tmp.path().join("resource-cop/daemon.sock");
    let config_path = tmp.path().join("policy.toml");
    fs::write(
        &config_path,
        "[general]\nprofile = \"agent-swarm\"\n[builds]\nmax_concurrent_builds = 1\n",
    )
    .unwrap();
    let _daemon = spawn_daemon(tmp.path(), &socket_path, &config_path);

    let mut holder = ChildGuard {
        child: Command::new("sleep")
            .arg("60")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn sleep holder"),
    };
    let holder_pid = holder.child.id();

    let acq = Command::new(env!("CARGO_BIN_EXE_rcop"))
        .arg("--socket")
        .arg(&socket_path)
        .args([
            "lease",
            "acquire",
            "--slot",
            "build",
            "--pid",
            &holder_pid.to_string(),
            "--owner",
            "doomed-holder",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(acq.status.code(), Some(0));

    let sock_clone = socket_path.clone();
    let waiter = thread::spawn(move || {
        Command::new(env!("CARGO_BIN_EXE_rcop"))
            .arg("--socket")
            .arg(&sock_clone)
            .args([
                "lease",
                "acquire",
                "--slot",
                "build",
                "--owner",
                "waiting-agent",
                "--wait",
                "--wait-timeout",
                "5s",
                "--json",
            ])
            .output()
            .unwrap()
    });

    // Give waiter a moment to enter its wait loop, then SIGKILL holder.
    thread::sleep(Duration::from_millis(120));
    let kill_started = Instant::now();
    holder.child.kill().expect("SIGKILL holder");
    let _ = holder.child.wait();

    let waiter_out = waiter.join().expect("waiter thread");
    let elapsed = kill_started.elapsed();
    assert_eq!(
        waiter_out.status.code(),
        Some(0),
        "waiter should succeed after SIGKILL auto-reap: {}",
        String::from_utf8_lossy(&waiter_out.stderr)
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "auto-reap took {elapsed:?}, expected < 2s"
    );
}

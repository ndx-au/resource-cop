#![cfg(target_os = "linux")]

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

fn daemon_bin() -> PathBuf {
    let rcop_bin = PathBuf::from(env!("CARGO_BIN_EXE_rcop"));
    rcop_bin.parent().expect("target dir").join("resource-copd")
}

fn spawn_daemon(runtime_dir: &Path, socket_path: &Path, incidents_dir: &Path) -> DaemonGuard {
    let daemon = daemon_bin();
    let guard = DaemonGuard {
        child: Command::new(daemon)
            .arg("--socket")
            .arg(socket_path)
            .arg("--incidents-dir")
            .arg(incidents_dir)
            .arg("--disable-governor")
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
fn freeze_thaw_protected_rejection_and_incidents_ordering() {
    let tmp = tempfile::tempdir().unwrap();
    let socket_path = tmp.path().join("resource-cop/daemon.sock");
    let incidents_dir = tmp.path().join("incidents");
    fs::create_dir_all(&incidents_dir).unwrap();

    // Seed 7 incident JSON files.
    for i in 1..=7u64 {
        let ts = 1_700_000_000_000 + i * 1000;
        let payload = serde_json::json!({
            "timestamp_unix_ms": ts,
            "level": "L2",
            "trigger": format!("test-trigger-{i}"),
            "action": "memory.high + cgroup.freeze",
            "target": format!("scope-{i}.scope"),
        });
        fs::write(
            incidents_dir.join(format!("incident-{ts}.json")),
            serde_json::to_string(&payload).unwrap(),
        )
        .unwrap();
    }

    // Create a fixture cgroup directory with `cgroup.freeze`.
    let fake_cg = tmp.path().join("fake-scope.scope");
    fs::create_dir_all(&fake_cg).unwrap();
    fs::write(fake_cg.join("cgroup.freeze"), "0\n").unwrap();
    fs::write(fake_cg.join("cgroup.procs"), "").unwrap();

    let daemon = spawn_daemon(tmp.path(), &socket_path, &incidents_dir);

    // 1. Freeze unprotected fixture scope.
    let freeze_out = Command::new(env!("CARGO_BIN_EXE_rcop"))
        .arg("--socket")
        .arg(&socket_path)
        .args(["freeze", &fake_cg.display().to_string(), "--json"])
        .output()
        .unwrap();
    assert_eq!(freeze_out.status.code(), Some(0));
    let freeze_json: serde_json::Value = serde_json::from_slice(&freeze_out.stdout).unwrap();
    assert_eq!(freeze_json["schema_version"], 1);
    assert_eq!(freeze_json["ok"], true);
    assert_eq!(freeze_json["frozen"], true);
    assert_eq!(
        fs::read_to_string(fake_cg.join("cgroup.freeze"))
            .unwrap()
            .trim(),
        "1"
    );

    // 2. Thaw it back.
    let thaw_out = Command::new(env!("CARGO_BIN_EXE_rcop"))
        .arg("--socket")
        .arg(&socket_path)
        .args(["thaw", &fake_cg.display().to_string(), "--json"])
        .output()
        .unwrap();
    assert_eq!(thaw_out.status.code(), Some(0));
    let thaw_json: serde_json::Value = serde_json::from_slice(&thaw_out.stdout).unwrap();
    assert_eq!(thaw_json["ok"], true);
    assert_eq!(thaw_json["frozen"], false);
    assert_eq!(
        fs::read_to_string(fake_cg.join("cgroup.freeze"))
            .unwrap()
            .trim(),
        "0"
    );

    // 3. Protected target (resource-copd PID and name) must fail closed with exit 3.
    let prot_pid_out = Command::new(env!("CARGO_BIN_EXE_rcop"))
        .arg("--socket")
        .arg(&socket_path)
        .args(["freeze", &daemon.child.id().to_string(), "--json"])
        .output()
        .unwrap();
    assert_eq!(prot_pid_out.status.code(), Some(3));
    let prot_json: serde_json::Value = serde_json::from_slice(&prot_pid_out.stdout).unwrap();
    assert_eq!(prot_json["ok"], false);
    assert_eq!(prot_json["protected_rejected"], true);

    let prot_name_out = Command::new(env!("CARGO_BIN_EXE_rcop"))
        .arg("--socket")
        .arg(&socket_path)
        .args(["freeze", "gnome-shell", "--json"])
        .output()
        .unwrap();
    assert_eq!(prot_name_out.status.code(), Some(3));

    // 4. Incidents --last 5 --json returns 5 newest-first.
    let inc_out = Command::new(env!("CARGO_BIN_EXE_rcop"))
        .arg("--socket")
        .arg(&socket_path)
        .args(["incidents", "--last", "5", "--json"])
        .output()
        .unwrap();
    assert_eq!(inc_out.status.code(), Some(0));
    let inc_json: serde_json::Value = serde_json::from_slice(&inc_out.stdout).unwrap();
    assert_eq!(inc_json["schema_version"], 1);
    let arr = inc_json["incidents"].as_array().unwrap();
    assert_eq!(arr.len(), 5);
    assert_eq!(arr[0]["trigger"], "test-trigger-7");
    assert_eq!(arr[4]["trigger"], "test-trigger-3");
}

#![cfg(target_os = "linux")]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

fn rcop_bin() -> &'static str {
    env!("CARGO_BIN_EXE_rcop")
}

fn daemon_bin() -> PathBuf {
    let mut p = PathBuf::from(rcop_bin());
    p.pop();
    p.push("resource-copd");
    p
}

struct DaemonGuard {
    child: Child,
}

impl Drop for DaemonGuard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start_daemon(runtime_dir: &Path, socket: &Path, config_path: &Path) -> DaemonGuard {
    let incidents_dir = runtime_dir.join("incidents");
    let proc_dir = runtime_dir.join("proc");
    fs::create_dir_all(proc_dir.join("pressure")).unwrap();
    fs::write(
        proc_dir.join("meminfo"),
        "MemTotal:       16384000 kB\nMemFree:        12000000 kB\nMemAvailable:   12000000 kB\nBuffers:          100000 kB\nCached:          1000000 kB\nSwapTotal:             0 kB\nSwapFree:              0 kB\n",
    )
    .unwrap();
    fs::write(
        proc_dir.join("swaps"),
        "Filename\t\t\t\tType\t\tSize\tUsed\tPriority\n",
    )
    .unwrap();
    let zero_psi = "some avg10=0.00 avg60=0.00 avg300=0.00 total=0\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=0\n";
    fs::write(proc_dir.join("pressure/memory"), zero_psi).unwrap();
    fs::write(proc_dir.join("pressure/cpu"), zero_psi).unwrap();
    fs::write(proc_dir.join("pressure/io"), zero_psi).unwrap();

    let child = Command::new(daemon_bin())
        .args([
            "--socket",
            socket.to_str().unwrap(),
            "--incidents-dir",
            incidents_dir.to_str().unwrap(),
            "--proc-root",
            proc_dir.to_str().unwrap(),
            "--config",
            config_path.to_str().unwrap(),
        ])
        .env("XDG_RUNTIME_DIR", runtime_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn resource-copd");

    let guard = DaemonGuard { child };

    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if socket.exists() {
            let out = Command::new(rcop_bin())
                .args(["--socket", socket.to_str().unwrap(), "ping", "--json"])
                .output();
            if let Ok(o) = out {
                if o.status.success() {
                    return guard;
                }
            }
        }
        thread::sleep(Duration::from_millis(25));
    }
    panic!("resource-copd did not become ready in time");
}

#[test]
fn gate_1_multi_agent_parallel_build_stress_harness_zero_oomd_wipes() {
    let sandbox = tempfile::tempdir().expect("tempdir");
    let socket = sandbox.path().join("daemon.sock");
    let config_path = sandbox.path().join("config.toml");
    // Use agent-swarm profile: max_concurrent_builds = 1 so concurrent workers serialize cleanly.
    fs::write(&config_path, "[general]\nprofile = \"agent-swarm\"\n").unwrap();

    let _daemon = start_daemon(sandbox.path(), &socket, &config_path);

    // 1. Pre-flight admission check.
    let budget = Command::new(rcop_bin())
        .args([
            "--socket",
            socket.to_str().unwrap(),
            "budget",
            "--need-ram",
            "64M",
            "--kind",
            "build",
            "--json",
        ])
        .output()
        .expect("rcop budget");
    assert!(
        budget.status.success() || budget.status.code() == Some(2),
        "unexpected budget exit: {:?}",
        budget.status.code()
    );

    // 2. Spawn 4 concurrent simulated agent build workers using `rcop run --profile rust-build --wait-lease`.
    let worker_count = 4usize;
    let mut handles = Vec::with_capacity(worker_count);
    for idx in 0..worker_count {
        let sock_str = socket.to_string_lossy().into_owned();
        handles.push(thread::spawn(move || {
            let out = Command::new(rcop_bin())
                .args([
                    "--socket",
                    &sock_str,
                    "run",
                    "--profile",
                    "rust-build",
                    "--ram",
                    "128M",
                    "--cpu",
                    "200%",
                    "--wait-lease",
                    "--report-json",
                    "--",
                    "python3",
                    "-c",
                    &format!(
                        "import os, time; assert int(os.environ.get('CARGO_BUILD_JOBS', '0')) >= 1; b = bytearray(4 * 1024 * 1024); b[0] = {idx}; time.sleep(0.05)"
                    ),
                ])
                .output()
                .expect("run guarded worker");
            (idx, out)
        }));
    }

    for h in handles {
        let (idx, out) = h.join().expect("worker thread join");
        assert!(
            out.status.success(),
            "worker {idx} failed: stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stderr_str = String::from_utf8_lossy(&out.stderr);
        let report_line = stderr_str
            .lines()
            .rev()
            .find(|l| l.trim().starts_with('{'))
            .expect("JSON telemetry line on stderr");
        let report: Value = serde_json::from_str(report_line).expect("valid telemetry JSON");
        assert_eq!(report["schema_version"], 1);
        assert_eq!(report["oom_killed"], false);
    }

    // 3. Verify 0 leaked leases.
    let leases = Command::new(rcop_bin())
        .args([
            "--socket",
            socket.to_str().unwrap(),
            "lease",
            "list",
            "--json",
        ])
        .output()
        .expect("lease list");
    assert!(leases.status.success());
    let ljson: Value = serde_json::from_slice(&leases.stdout).unwrap();
    assert_eq!(ljson["leases"].as_array().unwrap().len(), 0);

    // 4. Verify 0 systemd-oomd kills in rcop incidents & daemon still healthy.
    let incidents = Command::new(rcop_bin())
        .args([
            "--socket",
            socket.to_str().unwrap(),
            "incidents",
            "--last",
            "10",
            "--json",
        ])
        .output()
        .expect("incidents");
    assert!(incidents.status.success());
    let ijson: Value = serde_json::from_slice(&incidents.stdout).unwrap();
    assert_eq!(ijson["incidents"].as_array().unwrap().len(), 0);

    // 5. Known-bad control: an over-limit workload (allocating 48 MiB inside a 16 MiB cap)
    // crosses the ceiling and fails inside its isolated scope without harming the parent or daemon.
    let over_limit = Command::new(rcop_bin())
        .args([
            "--socket",
            socket.to_str().unwrap(),
            "run",
            "--profile",
            "rust-build",
            "--ram",
            "16M",
            "--report-json",
            "--",
            "python3",
            "-c",
            "b = bytearray(48 * 1024 * 1024)\nfor i in range(0, len(b), 4096): b[i] = 1",
        ])
        .output()
        .expect("run known-bad over-limit child");
    assert!(
        !over_limit.status.success(),
        "known-bad over-limit child must fail under 16M cap"
    );

    // Confirm daemon is still alive after known-bad control.
    let ping_after = Command::new(rcop_bin())
        .args(["--socket", socket.to_str().unwrap(), "ping", "--json"])
        .output()
        .expect("ping after known-bad");
    assert!(ping_after.status.success());
}

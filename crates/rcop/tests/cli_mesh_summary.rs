#![cfg(unix)]

#[cfg(target_os = "linux")]
use std::collections::HashSet;
use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use rcop_ipc::mesh::{
    validate_mesh_summary_bytes, MeshCapacityBands, MeshGovernorLevel, MeshPressureBand,
    MESH_MAX_FRAME_BYTES,
};
use rcop_ipc::snapshot::SnapshotDocument;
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
) -> DaemonGuard {
    spawn_daemon_with_interval(runtime_dir, socket_path, mesh, meshd_socket, Some(600_000))
}

fn spawn_daemon_with_interval(
    runtime_dir: &Path,
    socket_path: &Path,
    mesh: bool,
    meshd_socket: Option<&Path>,
    sample_interval_ms: Option<u64>,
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
        .env("XDG_RUNTIME_DIR", runtime_dir)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if mesh {
        cmd.arg("--mesh");
    }
    if let Some(m) = meshd_socket {
        cmd.arg("--mesh-socket").arg(m);
    }
    if let Some(ms) = sample_interval_ms {
        cmd.arg("--sample-interval-ms").arg(ms.to_string());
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
        thread::sleep(Duration::from_millis(25));
    }
    panic!(
        "timed out waiting for resource-copd socket at {}",
        socket_path.display()
    );
}

#[cfg(target_os = "linux")]
fn assert_zero_inet_sockets(pid: u32) {
    let mut proc_socket_inodes = HashSet::new();
    let fd_dir = format!("/proc/{pid}/fd");
    for entry in fs::read_dir(&fd_dir).expect("read /proc/<pid>/fd") {
        let entry = entry.expect("fd entry");
        if let Ok(target) = fs::read_link(entry.path()) {
            let s = target.to_string_lossy();
            if let Some(rest) = s.strip_prefix("socket:[") {
                if let Some(inode) = rest.strip_suffix(']') {
                    proc_socket_inodes.insert(inode.to_string());
                }
            }
        }
    }

    for table in [
        "/proc/net/tcp",
        "/proc/net/tcp6",
        "/proc/net/udp",
        "/proc/net/udp6",
    ] {
        let Ok(contents) = fs::read_to_string(table) else {
            continue;
        };
        for line in contents.lines().skip(1) {
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.len() > 9 && proc_socket_inodes.contains(cols[9]) {
                panic!(
                    "resource-copd (pid {pid}) unexpectedly holds INET socket inode {} in {table}",
                    cols[9]
                );
            }
        }
    }
}

#[test]
fn default_off_emits_zero_mesh_traffic_and_binds_zero_inet_sockets() {
    let dir = tempdir().unwrap();
    let runtime_dir = dir.path().join("run");
    let ndu_dir = runtime_dir.join("ndu");
    fs::create_dir_all(&ndu_dir).unwrap();
    let meshd_sock = ndu_dir.join("meshd.sock");
    let listener = UnixListener::bind(&meshd_sock).unwrap();
    listener.set_nonblocking(true).unwrap();

    let daemon_sock = runtime_dir.join("daemon.sock");
    let guard = spawn_daemon(&runtime_dir, &daemon_sock, false, None);

    #[cfg(target_os = "linux")]
    assert_zero_inet_sockets(guard.child.id());

    // CLI without --mesh must fail closed
    let out = Command::new(env!("CARGO_BIN_EXE_rcop"))
        .arg("--socket")
        .arg(&daemon_sock)
        .args(["mesh", "summary", "--json"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("mesh_disabled"));

    // Simulated meshd must receive zero connections in default mode
    thread::sleep(Duration::from_millis(150));
    assert!(
        listener.accept().is_err(),
        "default-off daemon unexpectedly connected to meshd"
    );
    drop(guard);
}

#[test]
fn opted_in_daemon_exports_redacted_mesh_summary_with_zero_inet_sockets_and_zero_side_effects() {
    let dir = tempdir().unwrap();
    let runtime_dir = dir.path().join("run");
    fs::create_dir_all(&runtime_dir).unwrap();
    let meshd_sock = runtime_dir.join("meshd.sock");
    let listener = UnixListener::bind(&meshd_sock).unwrap();

    let (tx, rx) = std::sync::mpsc::channel();
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        tx.send(line).unwrap();
    });

    let daemon_sock = runtime_dir.join("daemon.sock");
    let guard = spawn_daemon(&runtime_dir, &daemon_sock, true, Some(&meshd_sock));

    #[cfg(target_os = "linux")]
    assert_zero_inet_sockets(guard.child.id());

    let received = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(received.trim_end().len() <= MESH_MAX_FRAME_BYTES);
    let doc = validate_mesh_summary_bytes(received.trim_end().as_bytes()).unwrap();
    assert_ne!(doc.providers.resource_cop.age_ms, None);

    // Snapshot before & after repeated CLI mesh queries must show zero lease/journal side effects
    let snap_before: SnapshotDocument = serde_json::from_slice(
        &Command::new(env!("CARGO_BIN_EXE_rcop"))
            .arg("--socket")
            .arg(&daemon_sock)
            .args(["snapshot", "--json"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();

    for _ in 0..3 {
        let out = Command::new(env!("CARGO_BIN_EXE_rcop"))
            .arg("--socket")
            .arg(&daemon_sock)
            .args(["mesh", "summary", "--mesh", "--json"])
            .output()
            .unwrap();
        assert!(out.status.success());
        let cli_doc = validate_mesh_summary_bytes(out.stdout.trim_ascii_end()).unwrap();
        assert_eq!(cli_doc.version, 1);
    }

    let snap_after: SnapshotDocument = serde_json::from_slice(
        &Command::new(env!("CARGO_BIN_EXE_rcop"))
            .arg("--socket")
            .arg(&daemon_sock)
            .args(["snapshot", "--json"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();

    assert_eq!(snap_before.capacity, snap_after.capacity);
    if let (Some(j1), Some(j2)) = (&snap_before.journal, &snap_after.journal) {
        assert_eq!(j1.retained, 1);
        assert_eq!(j1.saved, 1);
        assert_eq!(j1.retained, j2.retained);
        assert_eq!(j1.omitted, j2.omitted);
        assert_eq!(j1.saved, j2.saved);
    }

    server.join().unwrap();
    drop(guard);
}

#[cfg(target_os = "linux")]
#[test]
fn negative_control_unisolated_background_tick_reproduces_retained_count_race() {
    let dir = tempdir().unwrap();
    let runtime_dir = dir.path().join("run");
    fs::create_dir_all(&runtime_dir).unwrap();
    let daemon_sock = runtime_dir.join("daemon.sock");
    // Force frequent background recorder ticks (50 ms) between passive reads.
    let guard = spawn_daemon_with_interval(&runtime_dir, &daemon_sock, true, None, Some(50));

    let snap_before: SnapshotDocument = serde_json::from_slice(
        &Command::new(env!("CARGO_BIN_EXE_rcop"))
            .arg("--socket")
            .arg(&daemon_sock)
            .args(["snapshot", "--json"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();

    // Allow unisolated background recorder ticks to advance journal state between reads.
    let j1 = snap_before.journal.expect("journal before");
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut j2 = j1.clone();
    while Instant::now() < deadline {
        thread::sleep(Duration::from_millis(50));
        let out = Command::new(env!("CARGO_BIN_EXE_rcop"))
            .arg("--socket")
            .arg(&daemon_sock)
            .args(["mesh", "summary", "--mesh", "--json"])
            .output()
            .unwrap();
        assert!(out.status.success());

        let snap_after: SnapshotDocument = serde_json::from_slice(
            &Command::new(env!("CARGO_BIN_EXE_rcop"))
                .arg("--socket")
                .arg(&daemon_sock)
                .args(["snapshot", "--json"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap();
        j2 = snap_after.journal.expect("journal after");
        if j2.retained > j1.retained && j2.saved > j1.saved {
            break;
        }
    }

    assert!(
        j2.retained > j1.retained && j2.saved > j1.saved,
        "expected unisolated background ticks to mutate retained/saved counts (before={j1:?}, after={j2:?})"
    );

    drop(guard);
}

#[test]
fn offline_daemon_produces_unknown_mesh_summary_without_fabricating_healthy() {
    let dir = tempdir().unwrap();
    let missing_sock = dir.path().join("missing-daemon.sock");
    let out = Command::new(env!("CARGO_BIN_EXE_rcop"))
        .arg("--socket")
        .arg(&missing_sock)
        .args(["mesh", "summary", "--mesh", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let doc = validate_mesh_summary_bytes(out.stdout.trim_ascii_end()).unwrap();
    assert_eq!(doc.providers.resource_cop.age_ms, None);
    assert_eq!(
        doc.providers.resource_cop.pressure,
        MeshPressureBand::Unknown
    );
    assert_eq!(
        doc.providers.resource_cop.governor_level,
        MeshGovernorLevel::Unknown
    );
    assert_eq!(
        doc.providers.resource_cop.capacity,
        MeshCapacityBands::unknown()
    );
}

#[test]
fn governor_and_cli_stay_responsive_when_meshd_is_absent_or_stalled() {
    let dir = tempdir().unwrap();
    let runtime_dir = dir.path().join("run");
    fs::create_dir_all(&runtime_dir).unwrap();
    let stalled_sock = runtime_dir.join("stalled-meshd.sock");
    let listener = UnixListener::bind(&stalled_sock).unwrap();

    // Accept and never read from the socket
    let _held = thread::spawn(move || {
        let (_stream, _) = listener.accept().unwrap();
        thread::sleep(Duration::from_secs(3));
    });

    let daemon_sock = runtime_dir.join("daemon.sock");
    let guard = spawn_daemon(&runtime_dir, &daemon_sock, true, Some(&stalled_sock));

    let start = Instant::now();
    for _ in 0..5 {
        let budget = Command::new(env!("CARGO_BIN_EXE_rcop"))
            .arg("--socket")
            .arg(&daemon_sock)
            .args(["budget", "--json"])
            .output()
            .unwrap();
        assert!(budget.status.success());

        let snap = Command::new(env!("CARGO_BIN_EXE_rcop"))
            .arg("--socket")
            .arg(&daemon_sock)
            .args(["snapshot", "--json"])
            .output()
            .unwrap();
        assert!(snap.status.success());
    }
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "rcop budget/snapshot slowed down under stalled meshd"
    );

    drop(guard);
}

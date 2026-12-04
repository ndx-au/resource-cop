#![cfg(unix)]
//! Integration tests for `rcop-macos` (cross-platform fixtures + live macOS `#[cfg(target_os = "macos")]` checks).

use rcop_core::{PlatformBackend, ProcessCandidate};
use rcop_macos::restraint::{freeze_process_group, thaw_process_group, MacOsProtectedAllowlist};
use rcop_macos::MacOsBackend;

#[test]
fn gate_3a_and_capability_matrix_integration() {
    let backend = MacOsBackend::new();
    let caps = backend.capabilities();
    assert_eq!(caps.platform, "macos");
    assert!(!caps.memory_caps.hard_cap);
    assert!(!caps.freeze_thaw.cgroup_freeze);
    assert!(caps.freeze_thaw.process_group_signal);
    assert!(caps.container_caps.vm_config_audit);
    assert!(caps.tray_support.menu_bar);

    let err = backend
        .request_cgroup_hard_cap(1024 * 1024 * 1024)
        .expect_err("Gate 3a: cgroup hard cap must be rejected on macOS");
    assert!(err.to_string().contains("unsupported capability on macOS"));
}

#[test]
fn protected_macos_allowlist_integration_refuses_critical_targets() {
    let allowlist = MacOsProtectedAllowlist::new(std::process::id());
    let cand = ProcessCandidate {
        pid: 1,
        comm: "launchd".to_string(),
        cgroup_path: String::new(),
        total_mem_bytes: 0,
        oom_score_adj: 0,
    };
    assert!(freeze_process_group(&allowlist, &cand, 1, false).is_err());
    assert!(thaw_process_group(&allowlist, &cand, 1, false).is_err());
}

#[cfg(target_os = "macos")]
#[test]
fn live_macos_taskpolicy_sigstop_sigcont_and_dispatch_pressure() {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    use rcop_macos::restraint::apply_taskpolicy_background;
    use rcop_macos::telemetry::live::{collect_macos_telemetry, DispatchMemoryPressureMonitor};

    let monitor = DispatchMemoryPressureMonitor::new()
        .expect("DISPATCH_SOURCE_TYPE_MEMORYPRESSURE should initialize");
    let _level = monitor.level();

    let snap = collect_macos_telemetry().expect("live macOS telemetry should succeed");
    assert!(snap.memory.total_bytes > 0);

    // Spawn a sacrificial child in its own process group (`setpgid(0, 0)`).
    let mut child = unsafe {
        Command::new("sleep")
            .arg("15")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .pre_exec(|| {
                libc::setpgid(0, 0);
                Ok(())
            })
            .spawn()
            .expect("spawn sacrificial sleep child")
    };
    let pid = child.id();

    let allowlist = MacOsProtectedAllowlist::new(std::process::id());
    let cand = ProcessCandidate {
        pid,
        comm: "sleep".to_string(),
        cgroup_path: String::new(),
        total_mem_bytes: 1024 * 1024,
        oom_score_adj: 0,
    };

    apply_taskpolicy_background(&allowlist, &cand, 10)
        .expect("taskpolicy -b + renice should succeed on sacrificial child");
    freeze_process_group(&allowlist, &cand, pid, true)
        .expect("SIGSTOP process group should succeed on sacrificial child");
    thaw_process_group(&allowlist, &cand, pid, true)
        .expect("SIGCONT process group should succeed on sacrificial child");

    let _ = child.kill();
    let _ = child.wait();
}

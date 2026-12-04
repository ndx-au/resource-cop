//! Integration tests for `rcop-windows` (cross-platform fixtures + live Windows `#[cfg(target_os = "windows")]` gates).

use rcop_core::{HostHardware, PlatformBackend};
use rcop_windows::audit::{run_windows_container_audit, WindowsAuditRoots};
use rcop_windows::restraint::WindowsProtectedAllowlist;
use rcop_windows::WindowsBackend;
use tempfile::tempdir;

#[test]
fn windows_capability_matrix_and_protected_allowlist_invariants() {
    let backend = WindowsBackend::new();
    let caps = backend.capabilities();
    assert_eq!(caps.platform, "windows");
    assert!(caps.memory_caps.hard_cap);
    assert!(caps.memory_caps.soft_throttle);
    assert!(caps.cpu_io_restraint.cpu_quota);
    assert!(caps.freeze_thaw.process_group_signal);
    assert!(caps.container_caps.vm_config_audit);
    assert!(caps.tray_support.notification_area);

    let allowlist = WindowsProtectedAllowlist::default();
    assert!(allowlist.is_protected(4, "System"));
    assert!(allowlist.is_protected(500, "dwm.exe"));
    assert!(allowlist.is_protected(600, "explorer.exe"));
    assert!(allowlist.is_protected(700, "lsass.exe"));
    assert!(allowlist.is_protected(800, "resource-copd.exe"));
    assert!(allowlist.is_protected(900, "tmog.exe"));
    assert!(!allowlist.is_protected(12345, "cargo.exe"));
}

#[test]
fn gate_3_wslconfig_audit_detects_missing_and_applies_idempotent_fix() {
    let dir = tempdir().unwrap();
    let roots = WindowsAuditRoots {
        user_profile: dir.path().to_path_buf(),
        app_data: dir.path().join("AppData"),
        wslconfig_override: None,
        docker_settings_store_override: None,
        docker_settings_override: None,
    };
    let hw = HostHardware {
        ram_bytes: 32 * 1024 * 1024 * 1024,
        cpu_cores: 16,
    };
    let dry = run_windows_container_audit(&roots, &hw, false, true).unwrap();
    assert_eq!(dry.critical_count, 1);

    let applied = run_windows_container_audit(&roots, &hw, true, false).unwrap();
    assert_eq!(applied.applied_fixes.len(), 1);

    let clean = run_windows_container_audit(&roots, &hw, false, true).unwrap();
    assert_eq!(clean.critical_count, 0);
    assert_eq!(clean.warn_count, 0);
    assert_eq!(clean.ok_count, 1);
}

#[cfg(target_os = "windows")]
mod live_windows {
    use std::fs;
    use std::io::{Read, Write};
    use std::os::windows::fs::OpenOptionsExt;

    use rcop_core::{AllowlistRoot, CacheCategory, SafetyGateError};
    use rcop_windows::hygiene::safe_delete_windows_path;
    use rcop_windows::job::live::run_in_job_object;
    use rcop_windows::job::JobObjectConfig;
    use rcop_windows::service::live::{
        connect_named_pipe_client, create_and_accept_named_pipe, current_user_sid_string,
    };
    use rcop_windows::telemetry::live::{collect_windows_telemetry, sample_windows_processes};
    use rcop_windows::telemetry::WindowsPressureMonitor;

    use super::*;

    #[test]
    fn live_windows_hardware_telemetry_and_process_sampling() {
        let backend = WindowsBackend::new();
        let hw = backend.host_hardware().expect("host_hardware");
        assert!(hw.ram_bytes > 0);
        assert!(hw.cpu_cores >= 1);

        let mut monitor = WindowsPressureMonitor::new();
        let snap = collect_windows_telemetry(&mut monitor, 5.0).expect("collect_windows_telemetry");
        assert_eq!(snap.memory.total_bytes, hw.ram_bytes);

        let procs = sample_windows_processes();
        assert!(!procs.is_empty());
    }

    #[test]
    fn gate_2_and_gate_4a_live_job_object_enforcement_and_breach_control() {
        let ok_cfg = JobObjectConfig {
            job_memory_limit_bytes: Some(128 * 1024 * 1024),
            process_memory_limit_bytes: Some(128 * 1024 * 1024),
            cpu_rate_pct: Some(50),
            kill_on_job_close: true,
        };
        let ok_out = run_in_job_object(
            "cmd",
            &["/C".to_string(), "echo".to_string(), "ok".to_string()],
            &ok_cfg,
        )
        .expect("run ok command in Job Object");
        assert_eq!(ok_out.exit_code, 0);
        assert!(!ok_out.memory_limit_breached);

        // Gate 4a (known-bad control): synthetic allocator breaching JobMemoryLimit (64 MiB)
        // must fail cleanly inside the Job Object while the test host remains healthy.
        let breach_cfg = JobObjectConfig {
            job_memory_limit_bytes: Some(64 * 1024 * 1024),
            process_memory_limit_bytes: Some(64 * 1024 * 1024),
            cpu_rate_pct: Some(50),
            kill_on_job_close: true,
        };
        let breach_out = run_in_job_object(
            "powershell",
            &[
                "-NoProfile".to_string(),
                "-Command".to_string(),
                "$x = New-Object byte[] 134217728".to_string(),
            ],
            &breach_cfg,
        )
        .expect("run allocator inside Job Object");
        assert_ne!(
            breach_out.exit_code, 0,
            "allocator breaching 64 MiB JobMemoryLimit must fail"
        );
    }

    #[test]
    fn gate_4b_live_locked_handle_cleanup_fails_closed() {
        let dir = tempdir().unwrap();
        let cache_dir = dir.path().join("Temp");
        fs::create_dir_all(&cache_dir).unwrap();
        let locked_file = cache_dir.join("locked-artifact.bin");
        let payload = b"critical-in-use-payload";
        fs::write(&locked_file, payload).unwrap();

        let roots = vec![AllowlistRoot::cache_root(&cache_dir, CacheCategory::Tmp)];

        // Hold an exclusive Windows file handle (`dwShareMode = 0`) open while attempting cleanup.
        let _held = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&locked_file)
            .expect("open exclusive file handle");

        let res = safe_delete_windows_path(&locked_file, &roots, false);
        assert!(
            matches!(res, Err(SafetyGateError::OpenFileDescriptor { .. })),
            "expected fail-closed OpenFileDescriptor error, got {res:?}"
        );
        assert!(locked_file.exists());
        drop(_held);
        assert_eq!(fs::read(&locked_file).unwrap(), payload);
    }

    #[test]
    fn live_windows_named_pipe_ipc_roundtrip() {
        let sid = current_user_sid_string().expect("current_user_sid_string");
        assert!(sid.starts_with("S-1-"));

        let pipe_name = format!(r"\\.\pipe\resource-cop-test-{}", std::process::id());
        let pipe_srv = pipe_name.clone();
        let handle = std::thread::spawn(move || {
            let mut srv = create_and_accept_named_pipe(&pipe_srv).expect("accept pipe");
            let mut buf = [0u8; 4];
            srv.read_exact(&mut buf).expect("read ping");
            assert_eq!(&buf, b"ping");
            srv.write_all(b"pong").expect("write pong");
        });

        // Brief retry loop while server creates the named pipe instance.
        let mut client = None;
        for _ in 0..20 {
            if let Ok(c) = connect_named_pipe_client(&pipe_name) {
                client = Some(c);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        let mut client = client.expect("connect to named pipe");
        client.write_all(b"ping").expect("send ping");
        let mut resp = [0u8; 4];
        client.read_exact(&mut resp).expect("read pong");
        assert_eq!(&resp, b"pong");
        handle.join().unwrap();
    }
}

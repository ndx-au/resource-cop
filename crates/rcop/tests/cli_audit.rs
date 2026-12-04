#![cfg(target_os = "linux")]

use std::fs;
use std::process::Command;

use serde_json::Value;

fn rcop_bin() -> &'static str {
    env!("CARGO_BIN_EXE_rcop")
}

#[test]
fn gate_3_rcop_audit_detects_os_cargo_docker_drift_and_applies_idempotent_fix() {
    let sandbox = tempfile::tempdir().expect("tempdir");
    let proc_root = sandbox.path().join("proc");
    let sys_root = sandbox.path().join("sys");
    let etc_root = sandbox.path().join("etc");
    let cargo_cfg = sandbox.path().join("cargo/config.toml");
    let docker_json = etc_root.join("docker/daemon.json");

    fs::create_dir_all(proc_root.join("sys/vm")).unwrap();
    fs::create_dir_all(sys_root.join("block/zram0")).unwrap();
    fs::create_dir_all(etc_root.join("systemd")).unwrap();
    fs::create_dir_all(cargo_cfg.parent().unwrap()).unwrap();
    fs::create_dir_all(docker_json.parent().unwrap()).unwrap();

    fs::write(proc_root.join("swaps"), "/dev/zram0 partition 4096 0 -2\n").unwrap();
    fs::write(proc_root.join("sys/vm/swappiness"), "10\n").unwrap();
    fs::write(
        proc_root.join("meminfo"),
        "MemTotal:       16000000 kB\nMemFree:        8000000 kB\nMemAvailable:   10000000 kB\n",
    )
    .unwrap();
    fs::write(
        proc_root.join("mounts"),
        "tmpfs /tmp tmpfs rw,nosuid,nodev 0 0\n",
    )
    .unwrap();
    fs::write(
        etc_root.join("systemd/oomd.conf"),
        "[OOM]\nDefaultMemoryPressureLimit=50%\n",
    )
    .unwrap();
    fs::write(&cargo_cfg, "[alias]\nb = \"build\"\n").unwrap();
    fs::write(&docker_json, "{}\n").unwrap();

    let base_args = [
        "audit",
        "--proc-root",
        proc_root.to_str().unwrap(),
        "--sys-root",
        sys_root.to_str().unwrap(),
        "--etc-root",
        etc_root.to_str().unwrap(),
        "--cargo-config",
        cargo_cfg.to_str().unwrap(),
        "--docker-daemon-json",
        docker_json.to_str().unwrap(),
    ];

    // 1. Dry-run detects all 4+ drifted items and mutates zero files.
    let dry_out = Command::new(rcop_bin())
        .env("HOME", sandbox.path())
        .current_dir(sandbox.path())
        .args(base_args)
        .args(["--fix", "--dry-run", "--json"])
        .output()
        .expect("run audit dry-run");
    assert!(
        dry_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&dry_out.stderr)
    );
    let dry_json: Value = serde_json::from_slice(&dry_out.stdout).expect("valid audit JSON");
    assert_eq!(dry_json["schema_version"], 1);
    assert_eq!(dry_json["dry_run"], true);
    assert!(dry_json["applied_fixes"].as_array().unwrap().is_empty());

    let findings = dry_json["findings"].as_array().unwrap();
    for expected_id in [
        "os.zram_swappiness",
        "os.tmpfs_tmp_cap",
        "os.systemd_oomd_user_slice",
        "toolchain.cargo_guardrails",
        "toolchain.docker_daemon_json",
        "toolchain.docker_slice",
    ] {
        let f = findings
            .iter()
            .find(|f| f["id"] == expected_id)
            .unwrap_or_else(|| panic!("missing finding {expected_id}"));
        assert_ne!(f["severity"], "OK", "{expected_id} should report drift");
        assert!(
            f["remediation"]["diff"]
                .as_str()
                .is_some_and(|d| !d.is_empty()),
            "{expected_id} should have non-empty diff"
        );
    }
    // Verify --dry-run did not mutate cargo_cfg.
    assert_eq!(
        fs::read_to_string(&cargo_cfg).unwrap(),
        "[alias]\nb = \"build\"\n"
    );

    // 2. Apply --fix with backups.
    let fix_out = Command::new(rcop_bin())
        .env("HOME", sandbox.path())
        .current_dir(sandbox.path())
        .args(base_args)
        .args(["--fix", "--json"])
        .output()
        .expect("run audit --fix");
    assert!(fix_out.status.success());
    let fix_json: Value = serde_json::from_slice(&fix_out.stdout).unwrap();
    assert_eq!(fix_json["dry_run"], false);
    assert_eq!(fix_json["applied_fixes"].as_array().unwrap().len(), 6);
    assert!(PathBuf_bak(&cargo_cfg).exists());
    assert!(PathBuf_bak(&docker_json).exists());

    // Verify merged Cargo config preserved [alias] and added [build] jobs.
    let new_cargo: toml::Table =
        toml::from_str(&fs::read_to_string(&cargo_cfg).unwrap()).expect("valid TOML");
    assert!(new_cargo.get("alias").is_some());
    assert!(new_cargo["build"]["jobs"].as_integer().unwrap() >= 2);

    // Verify Docker daemon.json is valid JSON with cgroup-parent.
    let new_docker: Value =
        serde_json::from_str(&fs::read_to_string(&docker_json).unwrap()).expect("valid JSON");
    assert_eq!(new_docker["cgroup-parent"], "/workstation-containers.slice");

    // 3. Re-running audit reports OK across all findings with empty diffs.
    let after_out = Command::new(rcop_bin())
        .env("HOME", sandbox.path())
        .current_dir(sandbox.path())
        .args(base_args)
        .args(["--json"])
        .output()
        .expect("run audit after fix");
    assert!(after_out.status.success());
    let after_json: Value = serde_json::from_slice(&after_out.stdout).unwrap();
    assert_eq!(after_json["critical_count"], 0);
    assert_eq!(after_json["warn_count"], 0);
}

#[allow(non_snake_case)]
fn PathBuf_bak(p: &std::path::Path) -> std::path::PathBuf {
    std::path::PathBuf::from(format!("{}.bak", p.display()))
}

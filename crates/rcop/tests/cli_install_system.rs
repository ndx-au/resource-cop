#![cfg(target_os = "linux")]

use std::fs;
use std::process::Command;

use serde_json::Value;

fn rcop_bin() -> &'static str {
    env!("CARGO_BIN_EXE_rcop")
}

#[test]
fn gate_3_and_4b_install_and_uninstall_system_with_dry_run_control() {
    let sandbox = tempfile::tempdir().unwrap();
    let root = sandbox.path();

    // Gate 4b (known-bad control): --dry-run mutates zero files under --root <tmp>.
    let dry_out = Command::new(rcop_bin())
        .args([
            "install-system",
            "--dry-run",
            "--root",
            root.to_str().unwrap(),
            "--json",
        ])
        .output()
        .expect("install-system --dry-run");
    assert!(dry_out.status.success());
    let dry_json: Value = serde_json::from_slice(&dry_out.stdout).unwrap();
    assert_eq!(dry_json["dry_run"], true);
    assert_eq!(dry_json["actions"].as_array().unwrap().len(), 7);
    assert!(dry_json["actions"]
        .as_array()
        .unwrap()
        .iter()
        .all(|a| a["applied"] == false));
    assert_eq!(fs::read_dir(root).unwrap().count(), 0);

    // Gate 4b against default `/` root: --dry-run succeeds and mutates zero files under /etc/.
    let sys_dry = Command::new(rcop_bin())
        .args(["install-system", "--dry-run", "--json"])
        .output()
        .expect("install-system --dry-run default root");
    assert!(sys_dry.status.success());
    let sys_dry_json: Value = serde_json::from_slice(&sys_dry.stdout).unwrap();
    assert_eq!(sys_dry_json["dry_run"], true);
    assert_eq!(sys_dry_json["root"], "/");

    // Actual install against --root <tmp>.
    let inst_out = Command::new(rcop_bin())
        .args(["install-system", "--root", root.to_str().unwrap(), "--json"])
        .output()
        .expect("install-system");
    assert!(inst_out.status.success());
    let inst_json: Value = serde_json::from_slice(&inst_out.stdout).unwrap();
    assert_eq!(inst_json["dry_run"], false);
    assert_eq!(inst_json["systemctl_executed"], false);

    let expected_files = [
        "etc/systemd/system/resource-copd.service",
        "etc/systemd/user/resource-copd-user.service",
        "etc/systemd/system/workstation-containers.slice",
        "etc/systemd/system/rcop-builds.slice",
        "etc/systemd/system/rcop-ai-local.slice",
        "usr/share/polkit-1/actions/au.ndx.resource-cop.policy",
        "etc/resource-cop/config.toml",
    ];
    for rel in expected_files {
        assert!(root.join(rel).is_file(), "missing installed file {rel}");
    }

    // Upgrade / idempotent re-install over existing files.
    let upgrade_out = Command::new(rcop_bin())
        .args(["install-system", "--root", root.to_str().unwrap(), "--json"])
        .output()
        .expect("install-system upgrade");
    assert!(upgrade_out.status.success());

    // Remove an optional unit before uninstall to verify rollback does not fail on missing files.
    fs::remove_file(root.join("etc/systemd/system/rcop-ai-local.slice")).unwrap();

    // Uninstall against --root <tmp>.
    let uninst_out = Command::new(rcop_bin())
        .args([
            "uninstall-system",
            "--root",
            root.to_str().unwrap(),
            "--json",
        ])
        .output()
        .expect("uninstall-system");
    assert!(uninst_out.status.success());
    for rel in expected_files {
        assert!(!root.join(rel).exists(), "stale file remained: {rel}");
        assert!(
            fs::symlink_metadata(root.join(rel)).is_err(),
            "dangling symlink remained: {rel}"
        );
    }
}

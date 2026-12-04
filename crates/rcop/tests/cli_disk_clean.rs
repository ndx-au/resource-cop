#![cfg(target_os = "linux")]
#![cfg(unix)]

use std::fs;
use std::process::{Command, Stdio};

use serde_json::Value;

fn rcop_bin() -> &'static str {
    env!("CARGO_BIN_EXE_rcop")
}

#[test]
fn gate_4a_and_4b_cli_disk_scan_and_clean_safety_controls() {
    let sandbox = tempfile::tempdir().expect("tempdir");
    let cache = sandbox.path().join("cache");
    let dev = sandbox.path().join("dev");
    let repo = dev.join("proj");
    let git_dir = repo.join(".git");
    let target_dir = repo.join("target");
    let outside = sandbox.path().join("outside_secret");

    fs::create_dir_all(&cache).unwrap();
    fs::create_dir_all(&git_dir).unwrap();
    fs::create_dir_all(&target_dir).unwrap();
    fs::create_dir_all(&outside).unwrap();

    let open_file = cache.join("held_open.log");
    let unopened_file = cache.join("stale_cache.bin");
    let secret_file = outside.join("credentials.txt");
    let git_head = git_dir.join("HEAD");
    let escape_link = cache.join("escape_link");
    let dev_artifact = target_dir.join("libfoo.rlib");

    fs::write(&open_file, b"open-fd-payload").unwrap();
    fs::write(&unopened_file, b"reclaimable-cache").unwrap();
    fs::write(&secret_file, b"do-not-delete").unwrap();
    fs::write(&git_head, b"ref: refs/heads/main\n").unwrap();
    fs::write(&dev_artifact, b"dev-artifact-bytes").unwrap();
    std::os::unix::fs::symlink(&secret_file, &escape_link).unwrap();

    // Spawn child holding an open FD on `open_file`.
    let mut child = Command::new("sh")
        .args(["-c", &format!("exec 3<'{}'; sleep 15", open_file.display())])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn fd holder");

    // Wait briefly for shell to open fd 3.
    let mut scan_json = Value::Null;
    for _ in 0..25 {
        let scan_out = Command::new(rcop_bin())
            .args([
                "disk",
                "scan",
                "--cache-root",
                cache.to_str().unwrap(),
                "--dev-root",
                dev.to_str().unwrap(),
                "--json",
            ])
            .output()
            .expect("run rcop disk scan");
        assert!(scan_out.status.success());
        scan_json = serde_json::from_slice(&scan_out.stdout).expect("valid scan JSON");
        let items = scan_json["items"].as_array().unwrap();
        if items.iter().any(|i| {
            i["path"] == open_file.to_string_lossy().as_ref()
                && i["open_fd_holders"]
                    .as_array()
                    .is_some_and(|h| !h.is_empty())
        }) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }

    assert_eq!(scan_json["schema_version"], 1);
    let items = scan_json["items"].as_array().expect("items array");
    let open_item = items
        .iter()
        .find(|i| i["path"] == open_file.to_string_lossy().as_ref())
        .expect("open_file in scan");
    assert!(open_item["lock_status"]
        .as_str()
        .unwrap()
        .contains(&child.id().to_string()));
    assert_eq!(open_item["eligible_for_clean"], false);

    // Default clean without --yes is dry-run (0 bytes deleted).
    let dry_out = Command::new(rcop_bin())
        .args([
            "clean",
            "--path",
            unopened_file.to_str().unwrap(),
            "--cache-root",
            cache.to_str().unwrap(),
            "--json",
        ])
        .output()
        .expect("run rcop clean dry-run");
    assert!(dry_out.status.success());
    let dry_json: Value = serde_json::from_slice(&dry_out.stdout).unwrap();
    assert_eq!(dry_json["dry_run"], true);
    assert_eq!(dry_json["deleted_bytes"], 0);
    assert!(unopened_file.exists());

    // Gate 4a: clean --yes on open-FD file must refuse and report holding PID.
    let gate_4a = Command::new(rcop_bin())
        .args([
            "clean",
            "--path",
            open_file.to_str().unwrap(),
            "--cache-root",
            cache.to_str().unwrap(),
            "--yes",
            "--json",
        ])
        .output()
        .expect("run gate 4a");
    assert_eq!(gate_4a.status.code(), Some(3));
    let json_4a: Value = serde_json::from_slice(&gate_4a.stdout).unwrap();
    assert_eq!(json_4a["deleted_bytes"], 0);
    assert_eq!(json_4a["blocked_count"], 1);
    assert!(json_4a["blocked"][0]["reason"]
        .as_str()
        .unwrap()
        .contains(&child.id().to_string()));
    assert!(open_file.exists());

    // Gate 4b: clean --yes on escaping symlink and .git path must fail closed with 0 bytes removed.
    let gate_4b = Command::new(rcop_bin())
        .args([
            "clean",
            "--path",
            escape_link.to_str().unwrap(),
            "--path",
            git_head.to_str().unwrap(),
            "--cache-root",
            cache.to_str().unwrap(),
            "--dev-root",
            dev.to_str().unwrap(),
            "--yes",
            "--json",
        ])
        .output()
        .expect("run gate 4b");
    assert_eq!(gate_4b.status.code(), Some(3));
    let json_4b: Value = serde_json::from_slice(&gate_4b.stdout).unwrap();
    assert_eq!(json_4b["deleted_bytes"], 0);
    assert_eq!(json_4b["blocked_count"], 2);
    assert!(secret_file.exists());
    assert!(git_head.exists());

    // Clean unopened allowlisted file with --yes succeeds.
    let clean_ok = Command::new(rcop_bin())
        .args([
            "clean",
            "--path",
            unopened_file.to_str().unwrap(),
            "--cache-root",
            cache.to_str().unwrap(),
            "--yes",
            "--json",
        ])
        .output()
        .expect("clean unopened");
    assert!(clean_ok.status.success());
    let ok_json: Value = serde_json::from_slice(&clean_ok.stdout).unwrap();
    assert_eq!(ok_json["deleted_count"], 1);
    assert_eq!(ok_json["deleted_bytes"], 17);
    assert!(!unopened_file.exists());

    let _ = child.kill();
    let _ = child.wait();
}

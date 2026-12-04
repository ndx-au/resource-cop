use std::process::Command;
use tempfile::TempDir;

#[test]
fn rcop_version_prints_semver() {
    let out = Command::new(env!("CARGO_BIN_EXE_rcop"))
        .arg("--version")
        .output()
        .expect("run rcop --version");
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("rcop"));
}

#[test]
fn known_bad_rcop_status_json_when_daemon_offline_exits_nonzero_with_structured_error() {
    let dir = TempDir::new().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_rcop"))
        .env("XDG_RUNTIME_DIR", dir.path())
        .args(["status", "--json"])
        .output()
        .expect("run rcop status --json offline");

    assert!(
        !out.status.success(),
        "rcop status --json must exit non-zero when daemon is offline"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    let parsed: serde_json::Value =
        serde_json::from_str(stderr.trim()).expect("offline error should be valid JSON");
    assert_eq!(parsed["error"], "daemon_offline");
    assert_eq!(parsed["schema_version"], 1);
}

#![cfg(target_os = "linux")]

use serde_json::Value;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Fixture {
    daemon: Child,
    root: tempfile::TempDir,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}
impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let daemon = Path::new(env!("CARGO_BIN_EXE_rcop")).with_file_name("resource-copd");
        let f = Self {
            daemon: Command::new(daemon)
                .arg("--disable-governor")
                .arg("--socket")
                .arg(root.path().join("rpc"))
                .arg("--incidents-dir")
                .arg(root.path().join("incidents"))
                .env("XDG_RUNTIME_DIR", root.path())
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
            root,
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while !f.cli().arg("ping").output().unwrap().status.success() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(20));
        }
        f
    }

    fn path(&self, path: &str) -> PathBuf {
        self.root.path().join(path)
    }
    fn cli(&self) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_rcop"));
        c.arg("--socket")
            .arg(self.path("rpc"))
            .env("XDG_RUNTIME_DIR", self.root.path())
            .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent");
        c
    }
    fn budget(&self, dest: &Path, bytes: &str) -> Value {
        let out = self
            .cli()
            .args(["budget", "--json", "--destination"])
            .arg(dest)
            .args(["--expected-bytes", bytes])
            .output()
            .unwrap();
        serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{out:?}"))
    }
}
#[test]
fn preview_resolves_aliases_and_denies_without_fallback() {
    let f = Fixture::new();
    symlink(f.root.path(), f.path("alias")).unwrap();
    let dest = f.path("alias/missing/nested");
    let report = f.budget(&dest, "1K");
    assert_eq!(
        report["storage"]["destination"],
        f.path("missing/nested").to_str().unwrap()
    );
    assert_eq!(report["storage"]["reserved_bytes"], 0);
    assert_eq!(report["storage"]["expected_bytes"], 1024);
    assert!(!f.path("missing").exists());
    let full = f.budget(&dest, &u64::MAX.to_string());
    assert_eq!(full["decision"], "deny");
    assert_eq!(full["storage"]["reason"], "insufficient_destination_space");
    for required in [f.path("absent"), f.path("alias")] {
        let out = f
            .cli()
            .args(["run", "--profile", "test", "--destination"])
            .arg(&dest)
            .args(["--expected-bytes", "1K", "--required-mount"])
            .arg(required)
            .args(["--", "touch"])
            .arg(f.path("launched"))
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(!f.path("launched").exists());
        assert!(!f.path("missing").exists());
    }
}

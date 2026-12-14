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

#[test]
fn concurrent_alias_reservations_release_expire_and_reap() {
    let f = Fixture::new();
    let a = f.path("real");
    let b = f.path("alias");
    fs::create_dir(&a).unwrap();
    symlink(&a, &b).unwrap();
    let preview = f.budget(&a, "1");
    let free = preview["storage"]["remaining_bytes"].as_u64().unwrap();
    let estimate = free / 2 + free / 8;
    let bytes = estimate.to_string();
    assert!(estimate > 0 && estimate.saturating_mul(2) > free);
    let acquire = |dest: &Path, slot: &str, pid: u32, ttl: &str| {
        let mut cmd = f.cli();
        cmd.args([
            "lease",
            "acquire",
            "--json",
            "--slot",
            slot,
            "--pid",
            &pid.to_string(),
            "--ttl",
            ttl,
            "--destination",
        ])
        .arg(dest)
        .args(["--expected-bytes", &bytes])
        .stdout(Stdio::piped());
        cmd
    };
    let pid = std::process::id();
    // Different slots ensure the byte pool is the only shared constraint.
    let first = acquire(&a, "build", pid, "30s").spawn().unwrap();
    let second = acquire(&b, "agent", pid, "30s").spawn().unwrap();
    let mut replies = [first, second].map(|child| {
        let out = child.wait_with_output().unwrap();
        serde_json::from_slice::<Value>(&out.stdout).unwrap_or_else(|_| panic!("{out:?}"))
    });
    replies.sort_by_key(|v| v["status"].as_str().unwrap().to_owned());
    assert_eq!(replies[0]["status"], "denied_storage", "{replies:?}");
    assert_eq!(replies[1]["status"], "granted");
    let preview = f.budget(&b, &bytes);
    assert_eq!(preview["storage"]["reserved_bytes"], estimate);
    assert_eq!(preview["decision"], "deny");
    let id = replies[1]["lease"]["id"].as_str().unwrap();
    assert!(f
        .cli()
        .args(["lease", "release", "--id", id])
        .output()
        .unwrap()
        .status
        .success());
    let wait_free = || {
        let deadline = Instant::now() + Duration::from_secs(4);
        while f.budget(&a, "1")["storage"]["reserved_bytes"] != 0 {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    wait_free();
    assert!(acquire(&b, "build", pid, "1s")
        .output()
        .unwrap()
        .status
        .success());
    assert_eq!(f.budget(&a, "1")["storage"]["reserved_bytes"], estimate);
    wait_free();
    let mut owner = Command::new("sleep").arg("5").spawn().unwrap();
    let held = acquire(&a, "agent", owner.id(), "30s").output().unwrap();
    assert!(held.status.success(), "{held:?}");
    assert_eq!(f.budget(&b, "1")["storage"]["reserved_bytes"], estimate);
    owner.kill().unwrap();
    owner.wait().unwrap();
    wait_free();
    assert!(acquire(&b, "build", pid, "1s")
        .output()
        .unwrap()
        .status
        .success());
}

#[test]
fn private_jobs_override_inherited_outputs_and_release_on_exit() {
    use std::os::unix::fs::MetadataExt;
    let f = Fixture::new();
    let dest = f.path("new/nested");
    let probe = || {
        let out=f.cli().args(["run","--profile","test","--report-json","--destination"])
            .arg(&dest).args(["--expected-bytes","1M","--","/bin/sh","-ec",
                r#"for key in TMPDIR TMP TEMP GOTMPDIR CARGO_TARGET_DIR CARGO_BUILD_TARGET_DIR CARGO_BUILD_BUILD_DIR GOCACHE TEST_TMPDIR CARGO_TARGET_TMPDIR RCOP_TEST_OUTPUT_DIR; do
                    eval "dir=\$$key"
                    case "$dir" in "$RCOP_SCRATCH"/*) ;; *) exit 42;; esac
                    printf 'probe' > "$dir/$key"
                done
                printf '%s' "$RCOP_SCRATCH""#])
            .env("PATH","").env("CARGO_TARGET_DIR",f.path("fallback"))
            .env("GOCACHE",f.path("fallback")).env("TEST_TMPDIR",f.path("fallback"))
            .output().unwrap();
        assert!(out.status.success(), "{out:?}");
        let job = PathBuf::from(String::from_utf8(out.stdout).unwrap());
        assert_eq!(job.parent(), Some(dest.as_path()));
        assert!(job.join(".rcop-complete").is_file());
        let meta = job.metadata().unwrap();
        assert_eq!(meta.mode() & 0o777, 0o700);
        assert_eq!(meta.uid(), f.root.path().metadata().unwrap().uid());
        for p in [
            "tmp/TMPDIR",
            "target/CARGO_TARGET_DIR",
            "go-cache/GOCACHE",
            "tests/TEST_TMPDIR",
        ] {
            assert_eq!(fs::read(job.join(p)).unwrap(), b"probe");
        }
        assert_eq!(f.budget(&dest, "1")["storage"]["reserved_bytes"], 0);
        job
    };
    let first = probe();
    let second = probe();
    assert_ne!(first, second);
    assert!(!f.path("fallback").exists());
    fs::write(f.path("file"), b"unchanged").unwrap();
    let rejected = f
        .cli()
        .args(["run", "--profile", "test", "--destination"])
        .arg(f.path("file"))
        .args(["--expected-bytes", "1M", "--", "touch"])
        .arg(f.path("launched"))
        .output()
        .unwrap();
    assert!(!rejected.status.success());
    assert!(!f.path("launched").exists());
}

#[test]
fn inventory_preserves_active_and_protected_artifacts() {
    use rcop_linux::storage::Destination;
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let scratch = Destination::inspect(root.path(), None, 1)
        .unwrap()
        .prepare()
        .unwrap();
    let deps = scratch.path.join("target/debug/deps");
    fs::create_dir_all(&deps).unwrap();
    let paths = [
        "idle.rmeta",
        "held.o",
        "deployed.o",
        "evidence.json",
        "linked.rlib",
    ]
    .map(|s| deps.join(s));
    for p in &paths {
        fs::write(p, b"unchanged").unwrap();
    }
    let held = fs::File::open(&paths[1]).unwrap();
    fs::set_permissions(&paths[2], fs::Permissions::from_mode(0o755)).unwrap();
    fs::hard_link(&paths[4], root.path().join("linked")).unwrap();
    let outside = root.path().join("evidence");
    fs::write(&outside, b"private").unwrap();
    symlink(&outside, deps.join("escape.o")).unwrap();
    let scan = || {
        let out = Command::new(env!("CARGO_BIN_EXE_rcop"))
            .args(["disk", "inventory", "--json", "--destination"])
            .arg(root.path())
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    assert_eq!(scan()["reclaimable_bytes"], 0);
    scratch.complete().unwrap();
    let report = scan();
    let items = report["items"].as_array().unwrap();
    assert_eq!(items.len(), 6);
    assert_eq!(report["reclaimable_bytes"], 9, "{report}");
    for item in items {
        let name = Path::new(item["path"].as_str().unwrap())
            .file_name()
            .unwrap()
            .to_str()
            .unwrap();
        let expected = match name {
            "held.o" => "in_use",
            "idle.rmeta" => "reclaimable",
            _ => "protected_artifact",
        };
        assert_eq!(item["classification"], expected, "{name}");
    }
    drop(held);
    assert_eq!(scan()["reclaimable_bytes"], 18);
    fs::write(scratch.path.join(".git"), b"gitdir: elsewhere").unwrap();
    assert_eq!(scan()["reclaimable_bytes"], 0);
    for p in paths {
        assert_eq!(fs::read(p).unwrap(), b"unchanged");
    }
    assert_eq!(fs::read(&outside).unwrap(), b"private");
    assert_eq!(fs::read_link(deps.join("escape.o")).unwrap(), outside);
}

#[test]
fn destination_changed_while_waiting_cannot_launch() {
    let f = Fixture::new();
    let original = f.path("original");
    let replacement = f.path("replacement");
    let alias = f.path("alias");
    fs::create_dir(&original).unwrap();
    fs::create_dir(&replacement).unwrap();
    symlink(&original, &alias).unwrap();
    let held = f
        .cli()
        .args([
            "lease",
            "acquire",
            "--slot",
            "heavy-test",
            "--json",
            "--ttl",
            "10s",
        ])
        .output()
        .unwrap();
    assert!(held.status.success(), "{held:?}");
    let lease: Value = serde_json::from_slice(&held.stdout).unwrap();
    let child = f
        .cli()
        .args(["run", "--profile", "test", "--wait-lease", "--destination"])
        .arg(alias.join("build"))
        .args(["--expected-bytes", "1M", "--", "/usr/bin/touch"])
        .arg(f.path("launched"))
        .env("PATH", "")
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Synchronize on the wrapper actually pinning the original directory.
    let deadline = Instant::now() + Duration::from_secs(5);
    while !fs::read_dir(format!("/proc/{}/fd", child.id()))
        .unwrap()
        .flatten()
        .any(|e| fs::read_link(e.path()).ok().as_ref() == Some(&original))
    {
        assert!(
            Instant::now() < deadline,
            "wrapper never pinned original directory"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    symlink(&replacement, f.path("next")).unwrap();
    fs::rename(f.path("next"), &alias).unwrap();
    assert!(f
        .cli()
        .args([
            "lease",
            "release",
            "--id",
            lease["lease"]["id"].as_str().unwrap()
        ])
        .output()
        .unwrap()
        .status
        .success());
    let out = child.wait_with_output().unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("changed during admission"),
        "{out:?}"
    );
    for path in [
        original.join("build"),
        replacement.join("build"),
        f.path("launched"),
    ] {
        assert!(!path.exists());
    }
    assert_eq!(f.budget(&original, "1")["storage"]["reserved_bytes"], 0);
}

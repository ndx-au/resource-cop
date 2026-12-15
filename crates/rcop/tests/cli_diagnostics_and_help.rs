#![cfg(unix)]

use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

const WIKI_URL: &str = "https://github.com/ndx-au/resource-cop/wiki";

fn rcop_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_rcop"))
}

fn daemon_bin() -> PathBuf {
    rcop_bin()
        .parent()
        .expect("target dir")
        .join("resource-copd")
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

fn spawn_bare_daemon(runtime_dir: &Path, socket_path: &Path) -> DaemonGuard {
    let daemon = daemon_bin();
    assert!(
        daemon.exists(),
        "resource-copd binary missing at {}",
        daemon.display()
    );
    let mut cmd = Command::new(daemon);
    cmd.arg("--socket")
        .arg(socket_path)
        .env("XDG_RUNTIME_DIR", runtime_dir)
        .env("XDG_STATE_HOME", runtime_dir.join("state"))
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let guard = DaemonGuard {
        child: cmd.spawn().expect("spawn resource-copd"),
    };

    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if socket_path.exists() {
            let ok = Command::new(rcop_bin())
                .arg("--socket")
                .arg(socket_path)
                .args(["ping", "--json"])
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);
            if ok {
                return guard;
            }
        }
        thread::sleep(Duration::from_millis(25));
    }
    panic!(
        "resource-copd did not become ready at {}",
        socket_path.display()
    );
}

fn assert_unusable_human_diag(out: &std::process::Output, expected_bin: &str, context: &str) {
    assert!(
        !out.status.success(),
        "{context}: expected non-zero exit, got {:?}",
        out.status.code()
    );
    assert!(
        out.stdout.is_empty(),
        "{context}: stdout must be empty on unusable human invocation, got: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(&format!("usage: {expected_bin} ")),
        "{context}: stderr missing 'usage: {expected_bin} ': {stderr}"
    );
    assert!(
        stderr.contains(&format!("example: {expected_bin} ")),
        "{context}: stderr missing 'example: {expected_bin} ': {stderr}"
    );
    assert!(
        stderr.contains(WIKI_URL),
        "{context}: stderr missing wiki URL: {stderr}"
    );
}

#[test]
fn unusable_human_invocations_emit_usage_example_and_wiki_on_stderr() {
    let cases: &[&[&str]] = &[
        &[],
        &["nonexistent-subcommand"],
        &["status", "--bogus-flag"],
        &["snapshot"],
        &["budget", "--need-ram", "not-a-size"],
        &["lease", "acquire", "--ttl", "bogus"],
        &["processes", "--action", "freeze"],
        &[
            "run",
            "--profile",
            "custom",
            "--ram",
            "badsize",
            "--",
            "true",
        ],
        &["mesh", "summary"],
        &["skill", "install", "--target", "unknown-harness"],
    ];

    for args in cases {
        let out = Command::new(rcop_bin())
            .args(*args)
            .output()
            .expect("run rcop");
        assert_unusable_human_diag(&out, "rcop", &format!("rcop {args:?}"));
    }

    // Also verify resource-copd unusable human invocations.
    let daemon_cases: &[&[&str]] = &[&["--bogus-flag"], &["--socket"]];
    for args in daemon_cases {
        let out = Command::new(daemon_bin())
            .args(*args)
            .output()
            .expect("run resource-copd");
        assert_unusable_human_diag(&out, "resource-copd", &format!("resource-copd {args:?}"));
    }
}

#[test]
fn alias_argv0_invocation_uses_alias_name_in_diagnostics() {
    let dir = tempfile::tempdir().unwrap();
    let alias_path = dir.path().join("resource-cop");
    symlink(rcop_bin(), &alias_path).unwrap();

    let out = Command::new(&alias_path)
        .arg("snapshot")
        .output()
        .expect("run alias resource-cop");
    assert_unusable_human_diag(&out, "resource-cop", "alias resource-cop snapshot");

    let out_bad = Command::new(&alias_path)
        .arg("--unknown")
        .output()
        .expect("run alias resource-cop --unknown");
    assert_unusable_human_diag(&out_bad, "resource-cop", "alias resource-cop --unknown");
}

#[test]
fn help_parity_across_rcop_subcommands_and_daemon() {
    let subcommands: &[&[&str]] = &[
        &["--help"],
        &["ping", "--help"],
        &["status", "--help"],
        &["snapshot", "--help"],
        &["mesh", "--help"],
        &["mesh", "summary", "--help"],
        &["budget", "--help"],
        &["lease", "--help"],
        &["lease", "acquire", "--help"],
        &["freeze", "--help"],
        &["thaw", "--help"],
        &["incidents", "--help"],
        &["run", "--help"],
        &["tui", "--help"],
        &["processes", "--help"],
        &["disk", "--help"],
        &["disk", "scan", "--help"],
        &["clean", "--help"],
        &["audit", "--help"],
        &["skill", "--help"],
        &["skill", "install", "--help"],
        &["mcp", "--help"],
        &["install-system", "--help"],
        &["uninstall-system", "--help"],
        &["version", "--help"],
    ];

    for args in subcommands {
        let out = Command::new(rcop_bin())
            .args(*args)
            .output()
            .expect("run rcop --help");
        assert!(out.status.success(), "rcop {args:?} failed");
        assert!(
            out.stderr.is_empty(),
            "rcop {args:?} wrote to stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(stdout.contains("Usage:"), "rcop {args:?} missing Usage:");
        assert!(
            stdout.contains(WIKI_URL),
            "rcop {args:?} missing wiki URL: {stdout}"
        );
    }

    let daemon_help = Command::new(daemon_bin())
        .arg("--help")
        .output()
        .expect("run resource-copd --help");
    assert!(daemon_help.status.success());
    assert!(daemon_help.stderr.is_empty());
    let d_stdout = String::from_utf8_lossy(&daemon_help.stdout);
    assert!(d_stdout.contains("Usage:"));
    assert!(d_stdout.contains(WIKI_URL));
}

#[test]
fn valid_json_outputs_are_pure_without_human_prose_or_wiki_urls() {
    let tmp = tempfile::tempdir().unwrap();
    let socket_path = tmp.path().join("resource-cop/daemon.sock");
    let _daemon = spawn_bare_daemon(tmp.path(), &socket_path);

    let json_commands: &[&[&str]] = &[
        &["version", "--json"],
        &["ping", "--json"],
        &["status", "--json"],
        &["snapshot", "--json"],
        &["budget", "--json"],
        &["mesh", "summary", "--mesh", "--json"],
        &["lease", "list", "--json"],
        &["incidents", "--json"],
        &["audit", "--dry-run", "--json"],
        &["disk", "scan", "--json"],
        &["clean", "--dry-run", "--json"],
        &["install-system", "--dry-run", "--json"],
    ];

    for args in json_commands {
        let out = Command::new(rcop_bin())
            .arg("--socket")
            .arg(&socket_path)
            .env("XDG_RUNTIME_DIR", tmp.path())
            .args(*args)
            .output()
            .expect("run rcop --json");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.is_empty(),
            "rcop {args:?} must have empty stderr on valid run, got: {stderr}"
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            !stdout.contains(WIKI_URL)
                && !stdout.contains("usage:")
                && !stdout.contains("example:"),
            "rcop {args:?} mixed human diagnostics into stdout: {stdout}"
        );
        let parsed: Value = serde_json::from_str(stdout.trim())
            .unwrap_or_else(|e| panic!("rcop {args:?} emitted invalid JSON: {e}\n{stdout}"));
        assert!(parsed.is_object(), "rcop {args:?} JSON must be an object");
    }
}

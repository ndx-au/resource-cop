#![cfg(unix)]

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

fn rcop_bin() -> &'static str {
    env!("CARGO_BIN_EXE_rcop")
}

fn daemon_bin() -> PathBuf {
    let rcop = PathBuf::from(rcop_bin());
    rcop.parent().unwrap().join("resource-copd")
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

fn wait_for_socket(sock: &Path) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if sock.exists() {
            return;
        }
        thread::sleep(Duration::from_millis(25));
    }
    panic!("daemon socket did not appear at {}", sock.display());
}

#[test]
fn gate_2_and_4a_rcop_mcp_lifecycle_tools_errors_and_eof_cleanup() {
    let sandbox = tempfile::tempdir().unwrap();
    let sock = sandbox.path().join("daemon.sock");
    let incidents = sandbox.path().join("incidents");
    let daemon = Command::new(daemon_bin())
        .args([
            "--socket",
            sock.to_str().unwrap(),
            "--incidents-dir",
            incidents.to_str().unwrap(),
        ])
        .env("XDG_RUNTIME_DIR", sandbox.path())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn resource-copd");
    let _guard = DaemonGuard { child: daemon };
    wait_for_socket(&sock);

    let mut mcp = Command::new(rcop_bin())
        .args(["--socket", sock.to_str().unwrap(), "mcp"])
        .env("HOME", sandbox.path())
        .current_dir(sandbox.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn rcop mcp");

    let mut stdin = mcp.stdin.take().unwrap();
    let stdout = mcp.stdout.take().unwrap();
    let mut reader = BufReader::new(stdout);

    let mut send_and_read = |line: &str| -> Value {
        writeln!(stdin, "{line}").unwrap();
        stdin.flush().unwrap();
        let mut resp = String::new();
        reader.read_line(&mut resp).unwrap();
        serde_json::from_str(&resp).unwrap_or_else(|e| panic!("invalid JSON resp '{resp}': {e}"))
    };

    // 1. Initialize + notification + tools/list (< 4 KiB).
    let init = send_and_read(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}"#,
    );
    assert_eq!(init["result"]["serverInfo"]["name"], "resource-cop");

    let list = send_and_read(
        "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\"}",
    );
    let list_bytes = serde_json::to_string(&list["result"]).unwrap().len();
    assert!(list_bytes < 4096, "tools/list too large: {list_bytes}");
    let tool_names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        tool_names,
        vec![
            "get_budget",
            "acquire_lease",
            "release_lease",
            "scan_disk",
            "audit_system"
        ]
    );

    // 2. Call all 5 tools.
    let budget = send_and_read(
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"get_budget","arguments":{"need_ram":"1G","kind":"build"}}}"#,
    );
    assert_eq!(budget["result"]["isError"], false);
    let budget_json: Value =
        serde_json::from_str(budget["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(budget_json["schema_version"], 1);

    let acq = send_and_read(
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"acquire_lease","arguments":{"slot":"build","ttl":"5m","owner":"mcp-test"}}}"#,
    );
    assert_eq!(acq["result"]["isError"], false);
    let acq_json: Value =
        serde_json::from_str(acq["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(acq_json["status"], "granted");
    let lease_id = acq_json["lease"]["id"].as_str().unwrap().to_string();

    let rel = send_and_read(
        &json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"release_lease","arguments":{"lease_id":lease_id}}})
            .to_string(),
    );
    assert_eq!(rel["result"]["isError"], false);

    let disk = send_and_read(
        r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"scan_disk","arguments":{"allowlist_only":true}}}"#,
    );
    assert_eq!(disk["result"]["isError"], false);

    let audit = send_and_read(
        r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"audit_system","arguments":{}}}"#,
    );
    assert_eq!(audit["result"]["isError"], false);

    // 3. Known-bad control (Gate 4a): malformed JSON, unknown method, invalid params.
    let bad_json = send_and_read("{bad json");
    assert_eq!(bad_json["error"]["code"], -32700);

    let bad_method = send_and_read(r#"{"jsonrpc":"2.0","id":8,"method":"tools/nonexistent"}"#);
    assert_eq!(bad_method["error"]["code"], -32601);

    let bad_params = send_and_read(
        r#"{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"acquire_lease","arguments":{}}}"#,
    );
    assert_eq!(bad_params["error"]["code"], -32602);

    // Acquire a second lease and leave it open across stdin EOF to verify auto-release.
    let acq2 = send_and_read(
        r#"{"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"acquire_lease","arguments":{"slot":"build"}}}"#,
    );
    assert_eq!(acq2["result"]["isError"], false);

    // 4. Close stdin EOF and verify clean exit < 1s + lease released.
    let eof_start = Instant::now();
    drop(stdin);
    let status = mcp.wait().expect("wait rcop mcp");
    assert!(status.success(), "rcop mcp exited with {status:?}");
    assert!(
        eof_start.elapsed() < Duration::from_secs(1),
        "rcop mcp took too long to exit on EOF"
    );

    let list_out = Command::new(rcop_bin())
        .args([
            "--socket",
            sock.to_str().unwrap(),
            "lease",
            "list",
            "--json",
        ])
        .output()
        .expect("rcop lease list");
    assert!(list_out.status.success());
    let lease_list: Value = serde_json::from_slice(&list_out.stdout).unwrap();
    assert_eq!(lease_list["leases"].as_array().unwrap().len(), 0);
}

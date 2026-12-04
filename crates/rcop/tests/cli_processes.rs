#![cfg(target_os = "linux")]

use std::fs;
use std::process::{Command, Stdio};

use serde_json::Value;

fn rcop_bin() -> &'static str {
    env!("CARGO_BIN_EXE_rcop")
}

#[test]
fn gate_2_rcop_processes_mcp_aggregation_includes_vmswap_and_flags_duplicates() {
    let tmp = tempfile::tempdir().expect("tempdir");
    for (idx, (rss_kb, swap_kb)) in [(10_000u64, 25_000u64), (12_000, 18_000), (8_000, 7_000)]
        .iter()
        .enumerate()
    {
        let pid = 7001 + idx;
        let pid_dir = tmp.path().join(pid.to_string());
        fs::create_dir_all(&pid_dir).unwrap();
        fs::write(
            pid_dir.join("status"),
            format!("Name:\tnode\nPPid:\t1\nVmRSS:\t{rss_kb} kB\nVmSwap:\t{swap_kb} kB\n"),
        )
        .unwrap();
        fs::write(
            pid_dir.join("stat"),
            format!(
                "{pid} (node) S 1 {pid} {pid} 0 -1 4194304 10 0 0 0 0 0 0 0 20 0 1 0 100 0 0 0\n"
            ),
        )
        .unwrap();
        fs::write(
            pid_dir.join("cmdline"),
            b"/usr/bin/node\0/opt/mcp/playwright/server.js\0",
        )
        .unwrap();
        fs::write(pid_dir.join("cgroup"), "0::/user.slice/app.scope\n").unwrap();
    }

    let out = Command::new(rcop_bin())
        .args([
            "processes",
            "--group-by",
            "mcp",
            "--proc-root",
            tmp.path().to_str().unwrap(),
            "--sample-window-ms",
            "10",
            "--json",
        ])
        .output()
        .expect("run rcop processes");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let json: Value = serde_json::from_slice(&out.stdout).expect("valid JSON");
    assert_eq!(json["schema_version"], 1);
    assert_eq!(json["group_by"], "mcp");
    assert_eq!(json["duplicate_mcp_groups"], 1);

    let groups = json["groups"].as_array().expect("groups array");
    assert_eq!(groups.len(), 1);
    let g = &groups[0];
    assert_eq!(g["key"], "playwright");
    assert_eq!(g["instance_count"], 3);
    assert_eq!(g["duplicate_flagged"], true);
    assert_eq!(g["total_rss_bytes"], (10_000 + 12_000 + 8_000) * 1024);
    assert_eq!(g["total_swap_bytes"], (25_000 + 18_000 + 7_000) * 1024);
    assert_eq!(g["total_impact_bytes"], 80_000 * 1024);
}

#[test]
fn live_duplicate_mcp_children_and_safe_reap_and_protected_refusal() {
    // Spawn 3 synthetic duplicate MCP-like child processes.
    let mut children = Vec::new();
    for _ in 0..3 {
        let child = Command::new("sh")
            .args(["-c", "sleep 20 # context7-mcp-test"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn synthetic mcp child");
        children.push(child);
    }

    let out = Command::new(rcop_bin())
        .args([
            "processes",
            "--group-by",
            "mcp",
            "--sample-window-ms",
            "20",
            "--json",
        ])
        .output()
        .expect("run rcop processes live");
    assert!(out.status.success());
    let json: Value = serde_json::from_slice(&out.stdout).expect("valid JSON");
    let groups = json["groups"].as_array().expect("groups");
    let ctx_group = groups
        .iter()
        .find(|g| g["key"] == "context7")
        .expect("should detect live context7 synthetic group");
    assert!(ctx_group["instance_count"].as_u64().unwrap() >= 3);
    assert_eq!(ctx_group["duplicate_flagged"], true);
    assert!(ctx_group["total_impact_bytes"].as_u64().unwrap() > 0);

    // Safety / negative check: refuse freeze/reap on protected PID 1.
    for action in ["freeze", "reap"] {
        let refused = Command::new(rcop_bin())
            .args(["processes", "--action", action, "--pid", "1", "--json"])
            .output()
            .expect("run protected refusal check");
        assert_eq!(refused.status.code(), Some(3));
        let rjson: Value = serde_json::from_slice(&refused.stdout).expect("refusal JSON");
        assert_eq!(rjson["allowed"], false);
        assert_eq!(rjson["outcome"], "refused_protected");
    }

    // Reap one unprotected synthetic child cleanly, and clean up the rest.
    let target_pid = children[0].id();
    let reap_out = Command::new(rcop_bin())
        .args([
            "processes",
            "--action",
            "reap",
            "--pid",
            &target_pid.to_string(),
            "--grace-ms",
            "200",
            "--json",
        ])
        .output()
        .expect("reap synthetic child");
    assert!(
        reap_out.status.success(),
        "reap stderr: {}",
        String::from_utf8_lossy(&reap_out.stderr)
    );
    let reap_json: Value = serde_json::from_slice(&reap_out.stdout).expect("reap JSON");
    assert_eq!(reap_json["allowed"], true);

    for mut c in children {
        let _ = c.kill();
        let _ = c.wait();
    }
}

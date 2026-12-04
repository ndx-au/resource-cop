//! Process signature aggregation, `VmRSS + VmSwap` accounting, duplicate MCP/LSP
//! detection, and orphan/idle session analysis (PRD Section 7, Pillar 4).

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};

use crate::allowlist::ProtectedAllowlist;

/// Default duplicate threshold for MCP and language-server instances.
pub const DEFAULT_MAX_MCP_DUPES: usize = 2;

/// Combined `VmRSS + VmSwap` threshold (1 GiB) above which an MCP/LSP group is flagged.
pub const DEFAULT_MCP_MEM_THRESHOLD_BYTES: u64 = 1024 * 1024 * 1024;

/// Idle agent/helper memory threshold (500 MiB) for idle session detection.
pub const DEFAULT_IDLE_AGENT_MEM_BYTES: u64 = 500 * 1024 * 1024;

/// Idle heavy daemon memory threshold (300 MiB) for `ollama`, `libvirtd`, `qemu`, `dockerd`, `containerd`.
pub const DEFAULT_IDLE_DAEMON_MEM_BYTES: u64 = 300 * 1024 * 1024;

/// Built-in MCP server and LSP signature patterns (PRD Section 7, Pillar 4).
pub const BUILTIN_MCP_LSP_SIGNATURES: &[&str] = &[
    "playwright",
    "context7",
    "filesystem",
    "postgres",
    "github",
    "npm exec",
    "npx",
    "uvx",
    "rust-analyzer",
    "typescript-language-server",
    "pyright",
    "clangd",
    "gopls",
];

/// Grouping mode for `rcop processes`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessGroupBy {
    Signature,
    Cgroup,
    Mcp,
}

impl ProcessGroupBy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Signature => "signature",
            Self::Cgroup => "cgroup",
            Self::Mcp => "mcp",
        }
    }
}

/// Raw sampled process metadata from `/proc/<pid>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessSample {
    pub pid: u32,
    pub ppid: u32,
    pub comm: String,
    pub exe_path: String,
    pub cmdline: Vec<String>,
    pub cgroup_path: String,
    pub vm_rss_bytes: u64,
    pub vm_swap_bytes: u64,
    pub cpu_ticks: u64,
    pub state: char,
    pub oom_score_adj: i32,
}

impl ProcessSample {
    /// Returns `VmRSS + VmSwap` so zram-compressed swap is never hidden.
    pub fn total_mem_bytes(&self) -> u64 {
        self.vm_rss_bytes.saturating_add(self.vm_swap_bytes)
    }
}

/// Aggregated process group in `rcop processes --json` (schema v1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AggregatedProcessGroup {
    pub key: String,
    pub exe_path: String,
    pub signature: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cgroup_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp_server: Option<String>,
    pub instance_count: usize,
    pub total_rss_bytes: u64,
    pub total_swap_bytes: u64,
    pub total_impact_bytes: u64,
    pub pids: Vec<u32>,
    pub duplicate_flagged: bool,
    pub orphan_pids: Vec<u32>,
    pub idle_pids: Vec<u32>,
    pub protected: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recommendation: Option<String>,
    pub reasons: Vec<String>,
}

/// Schema v1 JSON report for `rcop processes`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessReport {
    pub schema_version: u32,
    pub group_by: String,
    pub total_processes: usize,
    pub total_groups: usize,
    pub total_impact_bytes: u64,
    pub duplicate_mcp_groups: usize,
    pub orphan_processes: usize,
    pub groups: Vec<AggregatedProcessGroup>,
}

/// Normalizes `(exe_path, cmdline, comm)` into `(normalized_signature, mcp_server_name)`.
pub fn normalize_process_signature(
    exe_path: &str,
    cmdline: &[String],
    comm: &str,
) -> (String, Option<String>) {
    let exe_base = exe_path
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(comm)
        .trim();

    let mcp_match = detect_mcp_lsp_name(exe_base, cmdline, comm);

    let sig = if cmdline.is_empty() {
        format!("{exe_base} [{comm}]")
    } else {
        let normalized_args = normalize_argv(cmdline);
        if normalized_args.is_empty() {
            exe_base.to_string()
        } else {
            format!("{exe_base} {}", normalized_args.join(" "))
        }
    };

    (sig, mcp_match)
}

fn normalize_argv(cmdline: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let args = if cmdline.len() > 1 {
        &cmdline[1..]
    } else {
        &[][..]
    };

    for arg in args.iter().take(4) {
        let trimmed = arg.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Strip ephemeral temp/session paths or numeric port/pid flags so identical
        // MCP/LSP servers collapse into one signature.
        if trimmed.starts_with("/tmp/")
            || trimmed.starts_with("/run/")
            || trimmed.starts_with("--port=")
            || trimmed.starts_with("--pid=")
        {
            continue;
        }
        // Collapse full script paths to their last two components for readability.
        if trimmed.starts_with('/') && trimmed.matches('/').count() > 2 {
            let parts: Vec<&str> = trimmed.rsplit('/').take(2).collect();
            out.push(format!(".../{}/{}", parts[1], parts[0]));
        } else {
            out.push(trimmed.to_string());
        }
    }
    out
}

/// Detects whether a process matches a built-in MCP server or LSP signature.
pub fn detect_mcp_lsp_name(exe_base: &str, cmdline: &[String], comm: &str) -> Option<String> {
    let joined = if cmdline.is_empty() {
        format!("{exe_base} {comm}").to_lowercase()
    } else {
        format!("{exe_base} {} {comm}", cmdline.join(" ")).to_lowercase()
    };

    // Check specific MCP/LSP names before generic wrappers (`npx`, `npm exec`, `uvx`).
    for &pat in BUILTIN_MCP_LSP_SIGNATURES {
        if matches!(pat, "npx" | "npm exec" | "uvx") {
            continue;
        }
        if joined.contains(pat) {
            return Some(pat.to_string());
        }
    }
    for &wrapper in &["npm exec", "npx", "uvx"] {
        if joined.contains(wrapper) {
            return Some(wrapper.to_string());
        }
    }
    None
}

/// Returns `true` if a process appears orphaned (reparented to PID 1 or `systemd --user`
/// with zero CPU progress over the sample window).
pub fn is_orphan_process(
    sample: &ProcessSample,
    cpu_delta_ticks: Option<u64>,
    systemd_user_pids: &[u32],
) -> bool {
    if sample.pid <= 1 {
        return false;
    }
    let reparented = sample.ppid == 1 || systemd_user_pids.contains(&sample.ppid);
    if !reparented {
        return false;
    }
    // Never classify systemd itself or kernel threads as orphans.
    if sample.comm == "systemd" || sample.exe_path.is_empty() && sample.vm_rss_bytes == 0 {
        return false;
    }
    match cpu_delta_ticks {
        Some(delta) => delta == 0,
        None => sample.state == 'S',
    }
}

/// Returns `true` if a process is an idle high-memory process (`> threshold`, 0 CPU delta).
pub fn is_idle_high_mem_process(
    sample: &ProcessSample,
    cpu_delta_ticks: Option<u64>,
    mem_threshold_bytes: u64,
) -> bool {
    if sample.total_mem_bytes() < mem_threshold_bytes {
        return false;
    }
    matches!(cpu_delta_ticks, Some(0))
}

/// Returns `true` if `comm` is a known heavy local AI, VM, or container daemon.
pub fn is_known_heavy_daemon(comm: &str) -> bool {
    matches!(comm, "ollama" | "libvirtd" | "dockerd" | "containerd")
        || comm == "qemu"
        || comm.starts_with("qemu-system")
}

/// Returns `true` when a heavy daemon has active CPU usage or active workload child/peer processes.
pub fn daemon_has_active_workload(
    sample: &ProcessSample,
    all_samples: &[ProcessSample],
    cpu_delta: Option<u64>,
) -> bool {
    if cpu_delta.is_some_and(|d| d > 0) {
        return true;
    }
    match sample.comm.as_str() {
        "ollama" => all_samples.iter().any(|s| {
            s.pid != sample.pid
                && (s.ppid == sample.pid
                    || s.comm == "llama-server"
                    || s.cmdline.iter().any(|a| a == "runner"))
        }),
        "libvirtd" => all_samples.iter().any(|s| {
            s.pid != sample.pid && (s.comm == "qemu" || s.comm.starts_with("qemu-system"))
        }),
        "dockerd" | "containerd" => all_samples.iter().any(|s| {
            s.pid != sample.pid && (s.comm.starts_with("containerd-shim") || s.comm == "runc")
        }),
        _ => false,
    }
}

/// Aggregates sampled processes by `group_by`, computing `VmRSS + VmSwap`, duplicate MCPs,
/// orphans, idle sessions, and safe freeze/reap recommendations.
pub fn aggregate_processes(
    samples: &[ProcessSample],
    cpu_deltas: &HashMap<u32, u64>,
    group_by: ProcessGroupBy,
    max_mcp_dupes: usize,
    allowlist: &ProtectedAllowlist,
) -> ProcessReport {
    let systemd_user_pids: Vec<u32> = samples
        .iter()
        .filter(|s| s.comm == "systemd" && s.pid > 1)
        .map(|s| s.pid)
        .collect();

    struct Bucket {
        exe_path: String,
        signature: String,
        cgroup_path: Option<String>,
        mcp_server: Option<String>,
        total_rss_bytes: u64,
        total_swap_bytes: u64,
        pids: Vec<u32>,
        orphan_pids: Vec<u32>,
        idle_pids: Vec<u32>,
        protected: bool,
    }

    let mut buckets: BTreeMap<String, Bucket> = BTreeMap::new();
    let mut total_impact_bytes = 0u64;

    for sample in samples {
        let (signature, mcp_server) =
            normalize_process_signature(&sample.exe_path, &sample.cmdline, &sample.comm);

        if group_by == ProcessGroupBy::Mcp && mcp_server.is_none() {
            continue;
        }

        let key = match group_by {
            ProcessGroupBy::Signature => {
                if sample.exe_path.is_empty() {
                    format!("comm:{}|{}", sample.comm, signature)
                } else {
                    format!("{}|{}", sample.exe_path, signature)
                }
            }
            ProcessGroupBy::Cgroup => {
                if sample.cgroup_path.is_empty() {
                    "<unknown-cgroup>".to_string()
                } else {
                    sample.cgroup_path.clone()
                }
            }
            ProcessGroupBy::Mcp => mcp_server
                .clone()
                .unwrap_or_else(|| "unknown-mcp".to_string()),
        };

        let cpu_delta = cpu_deltas.get(&sample.pid).copied();
        let orphan =
            mcp_server.is_some() && is_orphan_process(sample, cpu_delta, &systemd_user_pids);
        let idle_daemon = is_known_heavy_daemon(&sample.comm)
            && sample.total_mem_bytes() > DEFAULT_IDLE_DAEMON_MEM_BYTES
            && !daemon_has_active_workload(sample, samples, cpu_delta);
        let idle = idle_daemon
            || is_idle_high_mem_process(sample, cpu_delta, DEFAULT_IDLE_AGENT_MEM_BYTES);
        let is_prot = allowlist.is_protected(sample.pid, &sample.comm, &sample.cgroup_path);

        total_impact_bytes = total_impact_bytes.saturating_add(sample.total_mem_bytes());

        let bucket = buckets.entry(key).or_insert_with(|| Bucket {
            exe_path: sample.exe_path.clone(),
            signature: signature.clone(),
            cgroup_path: if sample.cgroup_path.is_empty() {
                None
            } else {
                Some(sample.cgroup_path.clone())
            },
            mcp_server: mcp_server.clone(),
            total_rss_bytes: 0,
            total_swap_bytes: 0,
            pids: Vec::new(),
            orphan_pids: Vec::new(),
            idle_pids: Vec::new(),
            protected: false,
        });

        bucket.total_rss_bytes = bucket.total_rss_bytes.saturating_add(sample.vm_rss_bytes);
        bucket.total_swap_bytes = bucket.total_swap_bytes.saturating_add(sample.vm_swap_bytes);
        bucket.pids.push(sample.pid);
        if orphan {
            bucket.orphan_pids.push(sample.pid);
        }
        if idle {
            bucket.idle_pids.push(sample.pid);
        }
        if is_prot {
            bucket.protected = true;
        }
    }

    let mut groups: Vec<AggregatedProcessGroup> = buckets
        .into_iter()
        .map(|(key, b)| {
            let instance_count = b.pids.len();
            let total_impact = b.total_rss_bytes.saturating_add(b.total_swap_bytes);
            let is_mcp_dupe = b.mcp_server.is_some()
                && (instance_count > max_mcp_dupes
                    || total_impact >= DEFAULT_MCP_MEM_THRESHOLD_BYTES);

            let mut reasons = Vec::new();
            if is_mcp_dupe {
                reasons.push(format!(
                    "duplicate_mcp_instances:{instance_count}>max:{max_mcp_dupes}"
                ));
            }
            if !b.orphan_pids.is_empty() {
                reasons.push(format!("orphaned_instances:{}", b.orphan_pids.len()));
            }
            if !b.idle_pids.is_empty() {
                reasons.push(format!("idle_high_mem_instances:{}", b.idle_pids.len()));
            }

            let recommendation = if b.protected {
                None
            } else if !b.orphan_pids.is_empty() {
                Some("reap".to_string())
            } else if is_mcp_dupe || !b.idle_pids.is_empty() {
                Some("freeze".to_string())
            } else {
                None
            };

            AggregatedProcessGroup {
                key,
                exe_path: b.exe_path,
                signature: b.signature,
                cgroup_path: b.cgroup_path,
                mcp_server: b.mcp_server,
                instance_count,
                total_rss_bytes: b.total_rss_bytes,
                total_swap_bytes: b.total_swap_bytes,
                total_impact_bytes: total_impact,
                pids: b.pids,
                duplicate_flagged: is_mcp_dupe,
                orphan_pids: b.orphan_pids,
                idle_pids: b.idle_pids,
                protected: b.protected,
                recommendation,
                reasons,
            }
        })
        .collect();

    groups.sort_by_key(|b| std::cmp::Reverse(b.total_impact_bytes));

    let duplicate_mcp_groups = groups.iter().filter(|g| g.duplicate_flagged).count();
    let orphan_processes = groups.iter().map(|g| g.orphan_pids.len()).sum();

    ProcessReport {
        schema_version: 1,
        group_by: group_by.as_str().to_string(),
        total_processes: samples.len(),
        total_groups: groups.len(),
        total_impact_bytes,
        duplicate_mcp_groups,
        orphan_processes,
        groups,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_mcp(pid: u32, ppid: u32, rss_kib: u64, swap_kib: u64) -> ProcessSample {
        ProcessSample {
            pid,
            ppid,
            comm: "node".to_string(),
            exe_path: "/usr/bin/node".to_string(),
            cmdline: vec![
                "node".to_string(),
                "/usr/lib/node_modules/@playwright/mcp/cli.js".to_string(),
            ],
            cgroup_path: "/user.slice/user-1000.slice/session.scope".to_string(),
            vm_rss_bytes: rss_kib * 1024,
            vm_swap_bytes: swap_kib * 1024,
            cpu_ticks: 42,
            state: 'S',
            oom_score_adj: 0,
        }
    }

    #[test]
    fn aggregates_mcp_duplicates_and_includes_vm_swap() {
        let samples = vec![
            sample_mcp(1001, 500, 100_000, 50_000),
            sample_mcp(1002, 500, 110_000, 40_000),
            sample_mcp(1003, 1, 90_000, 60_000),
        ];
        let mut deltas = HashMap::new();
        deltas.insert(1001, 5);
        deltas.insert(1002, 2);
        deltas.insert(1003, 0);

        let allowlist = ProtectedAllowlist::new(9999);
        let report = aggregate_processes(
            &samples,
            &deltas,
            ProcessGroupBy::Mcp,
            DEFAULT_MAX_MCP_DUPES,
            &allowlist,
        );

        assert_eq!(report.schema_version, 1);
        assert_eq!(report.duplicate_mcp_groups, 1);
        assert_eq!(report.orphan_processes, 1);
        assert_eq!(report.groups.len(), 1);
        let g = &report.groups[0];
        assert_eq!(g.key, "playwright");
        assert_eq!(g.instance_count, 3);
        assert!(g.duplicate_flagged);
        assert_eq!(g.orphan_pids, vec![1003]);
        assert_eq!(g.total_rss_bytes, 300_000 * 1024);
        assert_eq!(g.total_swap_bytes, 150_000 * 1024);
        assert_eq!(g.total_impact_bytes, 450_000 * 1024);
        assert_eq!(g.recommendation.as_deref(), Some("reap"));
    }

    #[test]
    fn protected_process_is_never_recommended_for_reap_or_freeze() {
        let mut protected_proc = sample_mcp(2001, 1, 200_000, 10_000);
        protected_proc.comm = "gnome-shell".to_string();
        let mut deltas = HashMap::new();
        deltas.insert(2001, 0);

        let allowlist = ProtectedAllowlist::new(9999);
        let report = aggregate_processes(
            &[protected_proc],
            &deltas,
            ProcessGroupBy::Mcp,
            0,
            &allowlist,
        );
        assert_eq!(report.groups.len(), 1);
        assert!(report.groups[0].protected);
        assert_eq!(report.groups[0].recommendation, None);
    }

    #[test]
    fn idle_daemon_detection_flags_idle_and_skips_active() {
        let idle_ollama = ProcessSample {
            pid: 3001,
            ppid: 1,
            comm: "ollama".to_string(),
            exe_path: "/usr/bin/ollama".to_string(),
            cmdline: vec!["ollama".to_string(), "serve".to_string()],
            cgroup_path: "/system.slice/ollama.service".to_string(),
            vm_rss_bytes: 350 * 1024 * 1024,
            vm_swap_bytes: 0,
            cpu_ticks: 100,
            state: 'S',
            oom_score_adj: 0,
        };
        let active_libvirtd = ProcessSample {
            pid: 3002,
            ppid: 1,
            comm: "libvirtd".to_string(),
            exe_path: "/usr/sbin/libvirtd".to_string(),
            cmdline: vec!["libvirtd".to_string()],
            cgroup_path: "/system.slice/libvirtd.service".to_string(),
            vm_rss_bytes: 350 * 1024 * 1024,
            vm_swap_bytes: 0,
            cpu_ticks: 100,
            state: 'S',
            oom_score_adj: 0,
        };
        let active_qemu = ProcessSample {
            pid: 3003,
            ppid: 1,
            comm: "qemu-system-x86_64".to_string(),
            exe_path: "/usr/bin/qemu-system-x86_64".to_string(),
            cmdline: vec!["qemu-system-x86_64".to_string()],
            cgroup_path: "/machine.slice/vm.scope".to_string(),
            vm_rss_bytes: 512 * 1024 * 1024,
            vm_swap_bytes: 0,
            cpu_ticks: 500,
            state: 'R',
            oom_score_adj: 0,
        };

        let mut deltas = HashMap::new();
        deltas.insert(3001, 0);
        deltas.insert(3002, 0);
        deltas.insert(3003, 42);

        let allowlist = ProtectedAllowlist::new(9999);
        let report = aggregate_processes(
            &[idle_ollama, active_libvirtd, active_qemu],
            &deltas,
            ProcessGroupBy::Signature,
            DEFAULT_MAX_MCP_DUPES,
            &allowlist,
        );

        let ollama_grp = report
            .groups
            .iter()
            .find(|g| g.exe_path == "/usr/bin/ollama")
            .unwrap();
        assert_eq!(ollama_grp.idle_pids, vec![3001]);

        let libvirt_grp = report
            .groups
            .iter()
            .find(|g| g.exe_path == "/usr/sbin/libvirtd")
            .unwrap();
        assert!(libvirt_grp.idle_pids.is_empty());

        let qemu_grp = report
            .groups
            .iter()
            .find(|g| g.exe_path == "/usr/bin/qemu-system-x86_64")
            .unwrap();
        assert!(qemu_grp.idle_pids.is_empty());
    }
}

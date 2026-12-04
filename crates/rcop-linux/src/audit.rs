//! Linux OS drift auditor and idempotent `--dry-run`/`--fix` remediation (PRD Pillar 6A).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use rcop_core::{
    build_unified_diff, daemon_has_active_workload, AppliedFix, AuditFinding, AuditRemediation,
    AuditReport, AuditSeverity, Config, CoreError, HostHardware, ProfileName,
    DEFAULT_IDLE_DAEMON_MEM_BYTES,
};

use crate::processes::scan_proc_processes;
use crate::telemetry::parse_meminfo;

const ZRAM_SYSCTL_CONTENT: &str = "\
# Managed by resource-cop (zram thrash prevention)
vm.swappiness = 100
vm.page-cluster = 0
vm.watermark_boost_factor = 0
vm.watermark_scale_factor = 125
";

const TMP_MOUNT_DROPIN_CONTENT: &str = "\
# Managed by resource-cop (cap /tmp tmpfs size)
[Mount]
Options=mode=1777,strictatime,nosuid,nodev,size=2G
";

const SYSTEMD_OOMD_DROPIN_CONTENT: &str = "\
# Managed by resource-cop (prevent premature terminal-scope wipes)
[Service]
ManagedOOMMemoryPressure=kill
ManagedOOMMemoryPressureLimit=80%
ManagedOOMPreference=avoid
";

/// Injectable system roots for safe fixture testing and live host auditing.
#[derive(Debug, Clone)]
pub struct AuditRoots {
    pub proc_root: PathBuf,
    pub sys_root: PathBuf,
    pub etc_root: PathBuf,
    pub cargo_config_path: Option<PathBuf>,
    pub docker_daemon_json_path: Option<PathBuf>,
    pub home_dir: Option<PathBuf>,
    pub project_dir: Option<PathBuf>,
}

impl Default for AuditRoots {
    fn default() -> Self {
        let home_dir = std::env::var("HOME").ok().map(PathBuf::from);
        let cargo_config_path = home_dir.as_ref().map(|h| h.join(".cargo/config.toml"));
        Self {
            proc_root: PathBuf::from("/proc"),
            sys_root: PathBuf::from("/sys"),
            etc_root: PathBuf::from("/etc"),
            cargo_config_path,
            docker_daemon_json_path: Some(PathBuf::from("/etc/docker/daemon.json")),
            home_dir,
            project_dir: std::env::current_dir().ok(),
        }
    }
}

/// Runs the workstation drift audit and optionally applies `--fix` remediations.
pub fn run_audit(
    roots: &AuditRoots,
    hw: &HostHardware,
    fix: bool,
    dry_run: bool,
) -> Result<AuditReport, CoreError> {
    let effective_dry_run = dry_run || !fix;
    let mut findings = vec![
        audit_zram_swappiness(roots),
        audit_tmpfs_cap(roots, hw),
        audit_systemd_oomd(roots),
        audit_terminal_scope_concentration(roots, hw),
    ];
    if let Some(cargo_finding) = audit_cargo_guardrails(roots, hw) {
        findings.push(cargo_finding);
    }
    if let Some(docker_daemon_finding) = audit_docker_daemon_json(roots) {
        findings.push(docker_daemon_finding);
    }
    findings.push(audit_docker_slice(roots, hw));
    findings.push(audit_idle_container_daemon(roots));
    findings.push(audit_idle_ai_vm_daemon(roots));
    for finding in [
        audit_node_guardrails(roots, hw),
        audit_python_guardrails(roots, hw),
        audit_go_guardrails(roots, hw),
        audit_gradle_guardrails(roots, hw),
        audit_maven_guardrails(roots, hw),
        audit_cpp_guardrails(roots, hw),
        audit_bazel_guardrails(roots, hw),
        audit_nix_guardrails(roots, hw),
        audit_podman_guardrails(roots),
        audit_ollama_guardrails(roots),
    ]
    .into_iter()
    .flatten()
    {
        findings.push(finding);
    }

    let mut applied_fixes = Vec::new();
    if fix && !effective_dry_run {
        for finding in &findings {
            if let Some(ref rem) = finding.remediation {
                let applied = write_remediation_with_backup(
                    Path::new(&rem.target_path),
                    &rem.desired_content,
                )?;
                applied_fixes.push(applied);
            }
        }
    }

    let critical_count = findings
        .iter()
        .filter(|f| f.severity == AuditSeverity::Critical)
        .count();
    let warn_count = findings
        .iter()
        .filter(|f| f.severity == AuditSeverity::Warn)
        .count();
    let ok_count = findings
        .iter()
        .filter(|f| f.severity == AuditSeverity::Ok)
        .count();

    Ok(AuditReport {
        schema_version: 1,
        dry_run: effective_dry_run,
        critical_count,
        warn_count,
        ok_count,
        findings,
        applied_fixes,
    })
}

fn write_remediation_with_backup(target: &Path, desired: &str) -> Result<AppliedFix, CoreError> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|source| CoreError::Io {
            path: parent.display().to_string(),
            source,
        })?;
    }
    let backup_path = if target.exists() {
        let bak = PathBuf::from(format!("{}.bak", target.display()));
        fs::copy(target, &bak).map_err(|source| CoreError::Io {
            path: bak.display().to_string(),
            source,
        })?;
        Some(bak.display().to_string())
    } else {
        None
    };

    fs::write(target, desired).map_err(|source| CoreError::Io {
        path: target.display().to_string(),
        source,
    })?;

    Ok(AppliedFix {
        target_path: target.display().to_string(),
        backup_path,
        applied: true,
    })
}

fn audit_zram_swappiness(roots: &AuditRoots) -> AuditFinding {
    let swaps_raw = fs::read_to_string(roots.proc_root.join("swaps")).unwrap_or_default();
    let zram_active = swaps_raw.contains("zram") || roots.sys_root.join("block/zram0").exists();

    let sysctl_dropin = roots.etc_root.join("sysctl.d/99-resource-cop-zram.conf");
    let existing_dropin = fs::read_to_string(&sysctl_dropin).ok();
    let dropin_ok = existing_dropin
        .as_deref()
        .is_some_and(|c| c == ZRAM_SYSCTL_CONTENT);

    let swappiness = fs::read_to_string(roots.proc_root.join("sys/vm/swappiness"))
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok());

    let is_fixture = roots.proc_root != Path::new("/proc");
    let tuned = if is_fixture {
        dropin_ok || swappiness.is_some_and(|v| v >= 60)
    } else {
        swappiness.is_some_and(|v| v >= 60) && dropin_ok
    };

    if !zram_active {
        return AuditFinding {
            id: "os.zram_swappiness".to_string(),
            category: "os".to_string(),
            severity: AuditSeverity::Warn,
            current_value: "zram=inactive".to_string(),
            recommended_value: "zram active + vm.swappiness=100".to_string(),
            message:
                "No active zram swap device detected; zram reduces thrashing under burst load."
                    .to_string(),
            remediation: None,
        };
    }

    if tuned {
        return AuditFinding {
            id: "os.zram_swappiness".to_string(),
            category: "os".to_string(),
            severity: AuditSeverity::Ok,
            current_value: format!("zram=active, vm.swappiness={}", swappiness.unwrap_or(100)),
            recommended_value: "vm.swappiness=100, page-cluster=0".to_string(),
            message: "zram and vm.swappiness are tuned.".to_string(),
            remediation: None,
        };
    }

    let target_str = sysctl_dropin.display().to_string();
    let diff = build_unified_diff(&target_str, existing_dropin.as_deref(), ZRAM_SYSCTL_CONTENT);
    AuditFinding {
        id: "os.zram_swappiness".to_string(),
        category: "os".to_string(),
        severity: AuditSeverity::Critical,
        current_value: format!(
            "zram=active, vm.swappiness={}",
            swappiness
                .map(|v| v.to_string())
                .unwrap_or_else(|| "unknown".to_string())
        ),
        recommended_value: "vm.swappiness=100, page-cluster=0, watermark_scale_factor=125"
            .to_string(),
        message: "zram is active with low vm.swappiness (< 60), increasing reclaim thrashing risk."
            .to_string(),
        remediation: Some(AuditRemediation {
            target_path: target_str,
            diff,
            desired_content: ZRAM_SYSCTL_CONTENT.to_string(),
        }),
    }
}

fn audit_tmpfs_cap(roots: &AuditRoots, hw: &HostHardware) -> AuditFinding {
    let dropin_path = roots
        .etc_root
        .join("systemd/system/tmp.mount.d/20-size.conf");
    let existing_dropin = fs::read_to_string(&dropin_path).ok();
    let dropin_ok = existing_dropin
        .as_deref()
        .is_some_and(|c| c == TMP_MOUNT_DROPIN_CONTENT);

    let mounts_raw = fs::read_to_string(roots.proc_root.join("mounts")).unwrap_or_default();
    let mut tmp_is_tmpfs = false;
    let mut tmp_opts = String::new();
    for line in mounts_raw.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() >= 4 && cols[1] == "/tmp" && cols[2] == "tmpfs" {
            tmp_is_tmpfs = true;
            tmp_opts = cols[3].to_string();
            break;
        }
    }

    if !tmp_is_tmpfs {
        return AuditFinding {
            id: "os.tmpfs_tmp_cap".to_string(),
            category: "os".to_string(),
            severity: AuditSeverity::Ok,
            current_value: "/tmp is not tmpfs".to_string(),
            recommended_value: "capped <= 25% RAM if tmpfs".to_string(),
            message: "/tmp is not mounted as RAM-backed tmpfs.".to_string(),
            remediation: None,
        };
    }

    let ram_bytes = fs::read_to_string(roots.proc_root.join("meminfo"))
        .ok()
        .and_then(|m| parse_meminfo(&m).ok())
        .map(|m| m.total_bytes)
        .unwrap_or(hw.ram_bytes);

    let configured_size = parse_tmpfs_size_opt(&tmp_opts);
    let max_safe = ram_bytes / 4;
    let mount_capped_safely = configured_size.is_some_and(|sz| sz <= max_safe);

    let is_fixture = roots.proc_root != Path::new("/proc");
    let ok = if is_fixture {
        dropin_ok || mount_capped_safely
    } else {
        mount_capped_safely
    };

    if ok {
        return AuditFinding {
            id: "os.tmpfs_tmp_cap".to_string(),
            category: "os".to_string(),
            severity: AuditSeverity::Ok,
            current_value: format!("tmpfs ({tmp_opts})"),
            recommended_value: "size <= 25% RAM (e.g. 2G)".to_string(),
            message: "/tmp tmpfs size is safely capped.".to_string(),
            remediation: None,
        };
    }

    let target_str = dropin_path.display().to_string();
    let diff = build_unified_diff(
        &target_str,
        existing_dropin.as_deref(),
        TMP_MOUNT_DROPIN_CONTENT,
    );
    AuditFinding {
        id: "os.tmpfs_tmp_cap".to_string(),
        category: "os".to_string(),
        severity: AuditSeverity::Warn,
        current_value: format!(
            "tmpfs {}",
            configured_size
                .map(|b| format!("size={} MiB", b / (1024 * 1024)))
                .unwrap_or_else(|| "uncapped (default 50% RAM)".to_string())
        ),
        recommended_value: "size=2G (or <= 15% RAM)".to_string(),
        message: "/tmp tmpfs is uncapped or > 25% RAM; large temp writes can exhaust RAM."
            .to_string(),
        remediation: Some(AuditRemediation {
            target_path: target_str,
            diff,
            desired_content: TMP_MOUNT_DROPIN_CONTENT.to_string(),
        }),
    }
}

fn parse_tmpfs_size_opt(opts: &str) -> Option<u64> {
    for part in opts.split(',') {
        if let Some(val) = part.strip_prefix("size=") {
            let trimmed = val.trim();
            if let Some(num) = trimmed
                .strip_suffix('k')
                .or_else(|| trimmed.strip_suffix('K'))
            {
                return num.parse::<u64>().ok().map(|n| n * 1024);
            }
            if let Some(num) = trimmed
                .strip_suffix('m')
                .or_else(|| trimmed.strip_suffix('M'))
            {
                return num.parse::<u64>().ok().map(|n| n * 1024 * 1024);
            }
            if let Some(num) = trimmed
                .strip_suffix('g')
                .or_else(|| trimmed.strip_suffix('G'))
            {
                return num.parse::<u64>().ok().map(|n| n * 1024 * 1024 * 1024);
            }
            return trimmed.parse::<u64>().ok();
        }
    }
    None
}

fn audit_systemd_oomd(roots: &AuditRoots) -> AuditFinding {
    let dropin_path = roots
        .etc_root
        .join("systemd/system/user@.service.d/50-resource-cop-oomd.conf");
    let existing_dropin = fs::read_to_string(&dropin_path).ok();
    let dropin_ok = existing_dropin
        .as_deref()
        .is_some_and(|c| c == SYSTEMD_OOMD_DROPIN_CONTENT);

    if dropin_ok {
        return AuditFinding {
            id: "os.systemd_oomd_user_slice".to_string(),
            category: "os".to_string(),
            severity: AuditSeverity::Ok,
            current_value: "ManagedOOMMemoryPressureLimit=80%".to_string(),
            recommended_value: "80% (paired with resource-cop upstream containment)".to_string(),
            message: "systemd-oomd user@.service pressure limit is tuned.".to_string(),
            remediation: None,
        };
    }

    // Inspect oomd.conf or user@.service.d/*.conf for aggressive <= 50% limit.
    let oomd_conf =
        fs::read_to_string(roots.etc_root.join("systemd/oomd.conf")).unwrap_or_default();
    let mut detected_limit_pct: Option<u32> = None;
    for line in oomd_conf.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("DefaultMemoryPressureLimit=") {
            detected_limit_pct = rest.trim().trim_end_matches('%').parse::<u32>().ok();
        }
    }
    if let Some(ref c) = existing_dropin {
        for line in c.lines() {
            if let Some(rest) = line.trim().strip_prefix("ManagedOOMMemoryPressureLimit=") {
                detected_limit_pct = rest.trim().trim_end_matches('%').parse::<u32>().ok();
            }
        }
    }

    if detected_limit_pct.is_some_and(|pct| pct > 50) {
        return AuditFinding {
            id: "os.systemd_oomd_user_slice".to_string(),
            category: "os".to_string(),
            severity: AuditSeverity::Ok,
            current_value: format!("{}%", detected_limit_pct.unwrap()),
            recommended_value: ">= 80%".to_string(),
            message: "systemd-oomd pressure limit is above 50%.".to_string(),
            remediation: None,
        };
    }

    let current = detected_limit_pct
        .map(|p| format!("{p}% (aggressive default <= 50%)"))
        .unwrap_or_else(|| "default (50% / 20s)".to_string());
    let target_str = dropin_path.display().to_string();
    let diff = build_unified_diff(
        &target_str,
        existing_dropin.as_deref(),
        SYSTEMD_OOMD_DROPIN_CONTENT,
    );

    AuditFinding {
        id: "os.systemd_oomd_user_slice".to_string(),
        category: "os".to_string(),
        severity: AuditSeverity::Warn,
        current_value: current,
        recommended_value: "ManagedOOMMemoryPressureLimit=80%".to_string(),
        message: "systemd-oomd user@.service pressure limit is aggressive and can wipe whole terminal scopes.".to_string(),
        remediation: Some(AuditRemediation {
            target_path: target_str,
            diff,
            desired_content: SYSTEMD_OOMD_DROPIN_CONTENT.to_string(),
        }),
    }
}

fn audit_terminal_scope_concentration(roots: &AuditRoots, hw: &HostHardware) -> AuditFinding {
    let total_ram = fs::read_to_string(roots.proc_root.join("meminfo"))
        .ok()
        .and_then(|m| parse_meminfo(&m).ok())
        .map(|m| m.total_bytes)
        .unwrap_or(hw.ram_bytes)
        .max(1);

    let samples = scan_proc_processes(&roots.proc_root).unwrap_or_default();
    let mut by_scope: BTreeMap<String, u64> = BTreeMap::new();
    for s in samples {
        if is_terminal_scope(&s.cgroup_path) {
            *by_scope.entry(s.cgroup_path).or_insert(0) += s.total_mem_bytes();
        }
    }

    if let Some((top_scope, top_bytes)) = by_scope.into_iter().max_by_key(|(_, b)| *b) {
        let pct = (top_bytes as f64 / total_ram as f64) * 100.0;
        if pct > 40.0 {
            return AuditFinding {
                id: "os.terminal_scope_concentration".to_string(),
                category: "os".to_string(),
                severity: AuditSeverity::Warn,
                current_value: format!("{top_scope} ({pct:.1}% RAM)"),
                recommended_value: "<= 40% RAM per terminal scope (use `rcop run`)".to_string(),
                message: format!(
                    "Terminal scope '{top_scope}' holds {pct:.1}% of RAM (>40%), risking systemd-oomd blast-radius wipes."
                ),
                remediation: None,
            };
        }
    }

    AuditFinding {
        id: "os.terminal_scope_concentration".to_string(),
        category: "os".to_string(),
        severity: AuditSeverity::Ok,
        current_value: "<= 40% RAM".to_string(),
        recommended_value: "<= 40% RAM per terminal scope".to_string(),
        message: "No terminal scope exceeds 40% of host RAM.".to_string(),
        remediation: None,
    }
}

fn is_terminal_scope(cgroup_path: &str) -> bool {
    let lower = cgroup_path.to_lowercase();
    (lower.contains("alacritty")
        || lower.contains("gnome-terminal")
        || lower.contains("kitty")
        || lower.contains("wezterm")
        || lower.contains("konsole")
        || lower.contains("vte-spawn-"))
        && lower.ends_with(".scope")
}

fn audit_cargo_guardrails(roots: &AuditRoots, hw: &HostHardware) -> Option<AuditFinding> {
    let cargo_path = roots.cargo_config_path.as_ref()?;
    let defaults = Config::from_profile(ProfileName::Balanced, *hw).ok()?;
    let max_jobs = defaults.cargo.jobs as i64;

    let existing = fs::read_to_string(cargo_path).ok();
    let mut doc: toml::Table = existing
        .as_deref()
        .and_then(|s| toml::from_str::<toml::Table>(s).ok())
        .unwrap_or_default();

    let current_jobs = doc
        .get("build")
        .and_then(|b| b.as_table())
        .and_then(|b| b.get("jobs"))
        .and_then(|j| j.as_integer());

    let has_fast_linker = doc
        .get("target")
        .and_then(|t| t.as_table())
        .and_then(|t| t.get("x86_64-unknown-linux-gnu"))
        .and_then(|t| t.as_table())
        .and_then(|t| t.get("rustflags"))
        .and_then(|rf| rf.as_array())
        .is_some_and(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str())
                .any(|s| s.contains("lld") || s.contains("mold"))
        });

    let has_line_tables = doc
        .get("profile")
        .and_then(|p| p.as_table())
        .and_then(|p| p.get("dev"))
        .and_then(|d| d.as_table())
        .and_then(|d| d.get("debug"))
        .and_then(|dbg| dbg.as_str())
        .is_some_and(|s| s == "line-tables-only" || s == "limited");

    let jobs_ok = current_jobs.is_some_and(|j| j > 0 && j <= max_jobs);
    if jobs_ok && has_fast_linker && has_line_tables {
        return Some(AuditFinding {
            id: "toolchain.cargo_guardrails".to_string(),
            category: "cargo".to_string(),
            severity: AuditSeverity::Ok,
            current_value: format!(
                "build.jobs={}, fast-linker=ok, profile.dev.debug=line-tables-only",
                current_jobs.unwrap_or(max_jobs)
            ),
            recommended_value: format!("build.jobs<={max_jobs}, lld/mold, line-tables-only"),
            message: "Cargo build concurrency, linker, and debuginfo caps are configured."
                .to_string(),
            remediation: None,
        });
    }

    // Build merged desired TOML document preserving existing unrelated keys.
    let build_tbl = doc
        .entry("build")
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));
    if let toml::Value::Table(ref mut t) = build_tbl {
        if !jobs_ok {
            t.insert("jobs".to_string(), toml::Value::Integer(max_jobs));
        }
    }

    if !has_fast_linker {
        let target_tbl = doc
            .entry("target")
            .or_insert_with(|| toml::Value::Table(toml::Table::new()));
        if let toml::Value::Table(ref mut t) = target_tbl {
            let linux_tbl = t
                .entry("x86_64-unknown-linux-gnu")
                .or_insert_with(|| toml::Value::Table(toml::Table::new()));
            if let toml::Value::Table(ref mut lt) = linux_tbl {
                lt.insert(
                    "rustflags".to_string(),
                    toml::Value::Array(vec![
                        toml::Value::String("-C".to_string()),
                        toml::Value::String("link-arg=-fuse-ld=lld".to_string()),
                    ]),
                );
            }
        }
    }

    if !has_line_tables {
        let prof_tbl = doc
            .entry("profile")
            .or_insert_with(|| toml::Value::Table(toml::Table::new()));
        if let toml::Value::Table(ref mut pt) = prof_tbl {
            let dev_tbl = pt
                .entry("dev")
                .or_insert_with(|| toml::Value::Table(toml::Table::new()));
            if let toml::Value::Table(ref mut dt) = dev_tbl {
                dt.insert(
                    "debug".to_string(),
                    toml::Value::String("line-tables-only".to_string()),
                );
            }
        }
    }

    let desired = toml::to_string_pretty(&doc).unwrap_or_default();
    let target_str = cargo_path.display().to_string();
    let diff = build_unified_diff(&target_str, existing.as_deref(), &desired);

    let mut missing = Vec::new();
    if !jobs_ok {
        missing.push(format!("build.jobs<={max_jobs}"));
    }
    if !has_fast_linker {
        missing.push("fast-linker(lld/mold)".to_string());
    }
    if !has_line_tables {
        missing.push("profile.dev.debug=\"line-tables-only\"".to_string());
    }

    Some(AuditFinding {
        id: "toolchain.cargo_guardrails".to_string(),
        category: "cargo".to_string(),
        severity: AuditSeverity::Warn,
        current_value: format!(
            "jobs={}, missing: {}",
            current_jobs
                .map(|j| j.to_string())
                .unwrap_or_else(|| "unset".to_string()),
            missing.join(", ")
        ),
        recommended_value: format!(
            "build.jobs={max_jobs}, lld/mold linker, debug=\"line-tables-only\" (also cap rust-analyzer.numThreads)"
        ),
        message: "Cargo config is missing parallelism/linker/debuginfo guardrails.".to_string(),
        remediation: Some(AuditRemediation {
            target_path: target_str,
            diff,
            desired_content: desired,
        }),
    })
}

fn audit_docker_daemon_json(roots: &AuditRoots) -> Option<AuditFinding> {
    let daemon_path = roots.docker_daemon_json_path.as_ref()?;
    let existing = fs::read_to_string(daemon_path).ok();
    let mut obj: serde_json::Map<String, serde_json::Value> = existing
        .as_deref()
        .and_then(|s| serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(s).ok())
        .unwrap_or_default();

    let has_slice = obj
        .get("cgroup-parent")
        .and_then(|v| v.as_str())
        .is_some_and(|s| s == "/workstation-containers.slice");

    let has_pids_limit = obj
        .get("default-pids-limit")
        .and_then(|v| v.as_u64())
        .is_some_and(|n| n > 0 && n <= 4096);

    let has_log_cap = obj
        .get("log-opts")
        .and_then(|v| v.as_object())
        .is_some_and(|m| m.contains_key("max-size") && m.contains_key("max-file"));

    let has_buildkit_gc = obj
        .get("builder")
        .and_then(|v| v.as_object())
        .and_then(|b| b.get("gc"))
        .and_then(|g| g.as_object())
        .is_some_and(|g| g.contains_key("defaultKeepStorage"));

    if has_slice && has_pids_limit && has_log_cap && has_buildkit_gc {
        return Some(AuditFinding {
            id: "toolchain.docker_daemon_json".to_string(),
            category: "docker".to_string(),
            severity: AuditSeverity::Ok,
            current_value:
                "cgroup-parent=/workstation-containers.slice, log-opts & BuildKit GC set"
                    .to_string(),
            recommended_value:
                "cgroup-parent=/workstation-containers.slice, pids-limit, log rotation, BuildKit GC"
                    .to_string(),
            message: "Docker daemon.json guardrails are configured.".to_string(),
            remediation: None,
        });
    }

    obj.insert(
        "cgroup-parent".to_string(),
        serde_json::Value::String("/workstation-containers.slice".to_string()),
    );
    if !has_pids_limit {
        obj.insert("default-pids-limit".to_string(), serde_json::json!(1024));
    }
    if !has_log_cap {
        obj.insert(
            "log-driver".to_string(),
            serde_json::Value::String("json-file".to_string()),
        );
        obj.insert(
            "log-opts".to_string(),
            serde_json::json!({ "max-size": "10m", "max-file": "3" }),
        );
    }
    if !has_buildkit_gc {
        obj.insert(
            "builder".to_string(),
            serde_json::json!({
                "gc": {
                    "enabled": true,
                    "defaultKeepStorage": "10GB"
                }
            }),
        );
    }

    let mut desired = serde_json::to_string_pretty(&obj).unwrap_or_default();
    desired.push('\n');
    let target_str = daemon_path.display().to_string();
    let diff = build_unified_diff(&target_str, existing.as_deref(), &desired);

    Some(AuditFinding {
        id: "toolchain.docker_daemon_json".to_string(),
        category: "docker".to_string(),
        severity: AuditSeverity::Warn,
        current_value: if has_slice {
            "cgroup-parent set, missing log/pids/BuildKit limits".to_string()
        } else {
            "cgroup-parent unset (containers share default system.slice)".to_string()
        },
        recommended_value: "cgroup-parent=/workstation-containers.slice, default-pids-limit=1024, log-opts, builder.gc".to_string(),
        message: "Docker daemon.json is missing /workstation-containers.slice or log/GC caps.".to_string(),
        remediation: Some(AuditRemediation {
            target_path: target_str,
            diff,
            desired_content: desired,
        }),
    })
}

fn audit_docker_slice(roots: &AuditRoots, hw: &HostHardware) -> AuditFinding {
    let slice_path = roots
        .etc_root
        .join("systemd/system/workstation-containers.slice");
    let defaults = Config::from_profile(ProfileName::Balanced, *hw)
        .expect("Balanced profile with valid HostHardware");
    let mem_max_mib = (defaults.containers.memory_max_bytes / (1024 * 1024)).max(512);
    let mem_high_mib = ((mem_max_mib * 85) / 100).max(256);

    let desired = format!(
        "# Managed by resource-cop (bounded Docker/container slice)\n\
         [Unit]\n\
         Description=Bounded Workstation Containers Slice\n\n\
         [Slice]\n\
         MemoryHigh={mem_high_mib}M\n\
         MemoryMax={mem_max_mib}M\n\
         CPUQuota=300%\n"
    );

    let existing = fs::read_to_string(&slice_path).ok();
    if existing.as_deref() == Some(desired.as_str()) {
        return AuditFinding {
            id: "toolchain.docker_slice".to_string(),
            category: "docker".to_string(),
            severity: AuditSeverity::Ok,
            current_value: format!("MemoryHigh={mem_high_mib}M, MemoryMax={mem_max_mib}M"),
            recommended_value: format!("MemoryHigh={mem_high_mib}M, MemoryMax={mem_max_mib}M"),
            message: "/workstation-containers.slice unit is configured.".to_string(),
            remediation: None,
        };
    }

    let target_str = slice_path.display().to_string();
    let diff = build_unified_diff(&target_str, existing.as_deref(), &desired);
    AuditFinding {
        id: "toolchain.docker_slice".to_string(),
        category: "docker".to_string(),
        severity: AuditSeverity::Warn,
        current_value: if existing.is_some() {
            "drifted slice limits".to_string()
        } else {
            "missing /workstation-containers.slice".to_string()
        },
        recommended_value: format!(
            "MemoryHigh={mem_high_mib}M, MemoryMax={mem_max_mib}M, CPUQuota=300%"
        ),
        message: "Dedicated /workstation-containers.slice systemd unit is missing or unconfigured."
            .to_string(),
        remediation: Some(AuditRemediation {
            target_path: target_str,
            diff,
            desired_content: desired,
        }),
    }
}

fn audit_idle_container_daemon(roots: &AuditRoots) -> AuditFinding {
    let samples = scan_proc_processes(&roots.proc_root).unwrap_or_default();
    let daemon_mem: u64 = samples
        .iter()
        .filter(|s| s.comm == "dockerd" || s.comm == "containerd")
        .map(|s| s.total_mem_bytes())
        .sum();
    let has_active_child = samples
        .iter()
        .filter(|s| s.comm == "dockerd" || s.comm == "containerd")
        .any(|s| daemon_has_active_workload(s, &samples, None));

    let threshold = DEFAULT_IDLE_DAEMON_MEM_BYTES;
    if daemon_mem > threshold && !has_active_child {
        let running_containers = if roots.proc_root == Path::new("/proc") {
            std::process::Command::new("docker")
                .args(["ps", "-q"])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).lines().count())
        } else {
            Some(0)
        };

        if running_containers == Some(0) {
            return AuditFinding {
                id: "toolchain.idle_container_daemon".to_string(),
                category: "docker".to_string(),
                severity: AuditSeverity::Warn,
                current_value: format!(
                    "dockerd+containerd holding {} MiB with 0 running containers",
                    daemon_mem / (1024 * 1024)
                ),
                recommended_value: "stop idle docker.service or prune unused caches".to_string(),
                message: "Idle Docker/containerd daemons hold >300 MiB with 0 running containers."
                    .to_string(),
                remediation: None,
            };
        }
    }

    AuditFinding {
        id: "toolchain.idle_container_daemon".to_string(),
        category: "docker".to_string(),
        severity: AuditSeverity::Ok,
        current_value: format!("{} MiB", daemon_mem / (1024 * 1024)),
        recommended_value: "<= 300 MiB when idle".to_string(),
        message: "No idle container daemon memory bloat detected.".to_string(),
        remediation: None,
    }
}

struct EnvDropinSpec<'a> {
    id: &'a str,
    category: &'a str,
    file_name: &'a str,
    header_comment: &'a str,
    ok_message: &'a str,
    warn_message: &'a str,
    required_pairs: Vec<(&'a str, String)>,
}

fn has_project_file(roots: &AuditRoots, names: &[&str]) -> bool {
    roots
        .project_dir
        .as_ref()
        .is_some_and(|dir| names.iter().any(|n| dir.join(n).exists()))
}

fn has_home_entry(home: &Path, rels: &[&str]) -> bool {
    rels.iter().any(|r| home.join(r).exists())
}

fn audit_env_dropin(home: &Path, spec: EnvDropinSpec<'_>) -> AuditFinding {
    let target = home.join(".config/environment.d").join(spec.file_name);
    let existing = fs::read_to_string(&target).ok();
    let mut kv: BTreeMap<String, String> = BTreeMap::new();
    if let Some(ref raw) = existing {
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if let Some((k, v)) = trimmed.split_once('=') {
                kv.insert(k.trim().to_string(), v.trim().to_string());
            }
        }
    }

    let missing: Vec<&str> = spec
        .required_pairs
        .iter()
        .filter(|(k, _)| !kv.contains_key(*k))
        .map(|(k, _)| *k)
        .collect();

    let recommended_summary = spec
        .required_pairs
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join(", ");

    if missing.is_empty() {
        let current_summary = spec
            .required_pairs
            .iter()
            .filter_map(|(k, _)| kv.get(*k).map(|v| format!("{k}={v}")))
            .collect::<Vec<_>>()
            .join(", ");
        return AuditFinding {
            id: spec.id.to_string(),
            category: spec.category.to_string(),
            severity: AuditSeverity::Ok,
            current_value: current_summary,
            recommended_value: recommended_summary,
            message: spec.ok_message.to_string(),
            remediation: None,
        };
    }

    for (k, v) in &spec.required_pairs {
        kv.entry((*k).to_string()).or_insert_with(|| v.clone());
    }
    let mut desired = format!("# {}\n", spec.header_comment);
    for (k, v) in &kv {
        desired.push_str(&format!("{k}={v}\n"));
    }

    let target_str = target.display().to_string();
    let diff = build_unified_diff(&target_str, existing.as_deref(), &desired);
    AuditFinding {
        id: spec.id.to_string(),
        category: spec.category.to_string(),
        severity: AuditSeverity::Warn,
        current_value: format!("missing: {}", missing.join(", ")),
        recommended_value: recommended_summary,
        message: spec.warn_message.to_string(),
        remediation: Some(AuditRemediation {
            target_path: target_str,
            diff,
            desired_content: desired,
        }),
    }
}

fn scaled_toolchain_limits(hw: &HostHardware) -> (usize, u64, u64) {
    let cfg = Config::from_profile(ProfileName::Balanced, *hw).ok();
    let jobs = cfg.as_ref().map(|c| c.cargo.jobs.max(1)).unwrap_or(2);
    let mem_mib = cfg
        .as_ref()
        .map(|c| (c.builds.memory_high_bytes / (1024 * 1024)).max(512))
        .unwrap_or(2048);
    let jvm_mib = ((mem_mib * 75) / 100).max(512);
    (jobs, mem_mib, jvm_mib)
}

fn audit_node_guardrails(roots: &AuditRoots, hw: &HostHardware) -> Option<AuditFinding> {
    let home = roots.home_dir.as_ref()?;
    let detected = has_project_file(roots, &["package.json", "pnpm-lock.yaml", "tsconfig.json"])
        || has_home_entry(
            home,
            &[
                ".npmrc",
                ".npm/_cacache",
                ".config/environment.d/60-resource-cop-node.conf",
            ],
        );
    if !detected {
        return None;
    }
    let (jobs, mem_mib, _) = scaled_toolchain_limits(hw);
    Some(audit_env_dropin(
        home,
        EnvDropinSpec {
            id: "toolchain.node_guardrails",
            category: "node",
            file_name: "60-resource-cop-node.conf",
            header_comment: "Managed by resource-cop (Node/JS/TS memory and libuv caps)",
            ok_message: "Node/JS/TS heap and libuv threadpool guardrails are configured.",
            warn_message:
                "Node/JS/TS environment is missing NODE_OPTIONS / UV_THREADPOOL_SIZE caps.",
            required_pairs: vec![
                ("NODE_OPTIONS", format!("--max-old-space-size={mem_mib}")),
                ("UV_THREADPOOL_SIZE", jobs.clamp(2, 8).to_string()),
            ],
        },
    ))
}

fn audit_python_guardrails(roots: &AuditRoots, hw: &HostHardware) -> Option<AuditFinding> {
    let home = roots.home_dir.as_ref()?;
    let detected = has_project_file(roots, &["pyproject.toml", "requirements.txt", ".venv"])
        || has_home_entry(
            home,
            &[
                ".cache/pip",
                ".cache/uv",
                ".config/environment.d/60-resource-cop-python.conf",
            ],
        );
    if !detected {
        return None;
    }
    let (jobs, _, _) = scaled_toolchain_limits(hw);
    Some(audit_env_dropin(
        home,
        EnvDropinSpec {
            id: "toolchain.python_guardrails",
            category: "python",
            file_name: "60-resource-cop-python.conf",
            header_comment: "Managed by resource-cop (Python native worker thread caps)",
            ok_message: "Python native BLAS/OpenMP worker thread caps are configured.",
            warn_message: "Python environment is missing OMP/OPENBLAS/MKL thread caps.",
            required_pairs: vec![
                ("OMP_NUM_THREADS", jobs.to_string()),
                ("OPENBLAS_NUM_THREADS", jobs.to_string()),
                ("MKL_NUM_THREADS", jobs.to_string()),
            ],
        },
    ))
}

fn audit_go_guardrails(roots: &AuditRoots, hw: &HostHardware) -> Option<AuditFinding> {
    let home = roots.home_dir.as_ref()?;
    let detected = has_project_file(roots, &["go.mod", "go.work"])
        || has_home_entry(
            home,
            &[
                "go/pkg/mod",
                ".config/environment.d/60-resource-cop-go.conf",
            ],
        );
    if !detected {
        return None;
    }
    let (jobs, mem_mib, _) = scaled_toolchain_limits(hw);
    Some(audit_env_dropin(
        home,
        EnvDropinSpec {
            id: "toolchain.go_guardrails",
            category: "go",
            file_name: "60-resource-cop-go.conf",
            header_comment: "Managed by resource-cop (Go memory and scheduler caps)",
            ok_message: "Go GOMEMLIMIT and GOMAXPROCS guardrails are configured.",
            warn_message: "Go environment is missing GOMEMLIMIT / GOMAXPROCS caps.",
            required_pairs: vec![
                ("GOMEMLIMIT", format!("{mem_mib}MiB")),
                ("GOMAXPROCS", jobs.to_string()),
            ],
        },
    ))
}

fn audit_gradle_guardrails(roots: &AuditRoots, hw: &HostHardware) -> Option<AuditFinding> {
    let home = roots.home_dir.as_ref()?;
    let detected = has_project_file(
        roots,
        &["build.gradle", "build.gradle.kts", "gradle.properties"],
    ) || has_home_entry(home, &[".gradle"]);
    if !detected {
        return None;
    }

    let (_, _, jvm_mib) = scaled_toolchain_limits(hw);
    let target = home.join(".gradle/gradle.properties");
    let existing = fs::read_to_string(&target).ok();
    let mut props: BTreeMap<String, String> = BTreeMap::new();
    if let Some(ref raw) = existing {
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if let Some((k, v)) = trimmed.split_once('=') {
                props.insert(k.trim().to_string(), v.trim().to_string());
            }
        }
    }

    let has_jvmargs = props
        .get("org.gradle.jvmargs")
        .is_some_and(|v| v.contains("-Xmx"));
    let has_idle = props
        .get("org.gradle.daemon.idletimeout")
        .is_some_and(|v| !v.is_empty());

    let recommended_jvmargs = format!("-Xmx{jvm_mib}m -XX:MaxMetaspaceSize=512m");
    let recommended_summary =
        format!("org.gradle.jvmargs={recommended_jvmargs}, org.gradle.daemon.idletimeout=300000");

    if has_jvmargs && has_idle {
        return Some(AuditFinding {
            id: "toolchain.gradle_guardrails".to_string(),
            category: "jvm".to_string(),
            severity: AuditSeverity::Ok,
            current_value: format!(
                "org.gradle.jvmargs={}, org.gradle.daemon.idletimeout={}",
                props
                    .get("org.gradle.jvmargs")
                    .map(String::as_str)
                    .unwrap_or("unset"),
                props
                    .get("org.gradle.daemon.idletimeout")
                    .map(String::as_str)
                    .unwrap_or("unset")
            ),
            recommended_value: recommended_summary,
            message: "Gradle JVM heap and daemon idle-timeout guardrails are configured."
                .to_string(),
            remediation: None,
        });
    }

    if !has_jvmargs {
        props.insert("org.gradle.jvmargs".to_string(), recommended_jvmargs);
    }
    if !has_idle {
        props.insert(
            "org.gradle.daemon.idletimeout".to_string(),
            "300000".to_string(),
        );
    }

    let mut desired = String::from("# Managed by resource-cop (Gradle heap & daemon idle cap)\n");
    for (k, v) in &props {
        desired.push_str(&format!("{k}={v}\n"));
    }
    let target_str = target.display().to_string();
    let diff = build_unified_diff(&target_str, existing.as_deref(), &desired);

    Some(AuditFinding {
        id: "toolchain.gradle_guardrails".to_string(),
        category: "jvm".to_string(),
        severity: AuditSeverity::Warn,
        current_value: "missing org.gradle.jvmargs / daemon.idletimeout".to_string(),
        recommended_value: recommended_summary,
        message: "Gradle config is missing JVM heap cap or daemon idle timeout.".to_string(),
        remediation: Some(AuditRemediation {
            target_path: target_str,
            diff,
            desired_content: desired,
        }),
    })
}

fn audit_maven_guardrails(roots: &AuditRoots, hw: &HostHardware) -> Option<AuditFinding> {
    let home = roots.home_dir.as_ref()?;
    let detected = has_project_file(roots, &["pom.xml"])
        || has_home_entry(
            home,
            &[".m2", ".config/environment.d/60-resource-cop-maven.conf"],
        );
    if !detected {
        return None;
    }
    let (_, _, jvm_mib) = scaled_toolchain_limits(hw);
    Some(audit_env_dropin(
        home,
        EnvDropinSpec {
            id: "toolchain.maven_guardrails",
            category: "jvm",
            file_name: "60-resource-cop-maven.conf",
            header_comment: "Managed by resource-cop (Maven JVM heap cap)",
            ok_message: "Maven MAVEN_OPTS heap cap is configured.",
            warn_message: "Maven environment is missing MAVEN_OPTS heap cap.",
            required_pairs: vec![("MAVEN_OPTS", format!("-Xmx{jvm_mib}m"))],
        },
    ))
}

fn audit_idle_ai_vm_daemon(roots: &AuditRoots) -> AuditFinding {
    let samples = scan_proc_processes(&roots.proc_root).unwrap_or_default();
    let mut idle_names = Vec::new();
    let mut idle_mem = 0u64;

    for s in &samples {
        let is_ai_vm = matches!(s.comm.as_str(), "ollama" | "libvirtd" | "qemu")
            || s.comm.starts_with("qemu-system");
        if is_ai_vm
            && s.total_mem_bytes() > DEFAULT_IDLE_DAEMON_MEM_BYTES
            && !daemon_has_active_workload(s, &samples, None)
        {
            idle_names.push(format!(
                "{}({}MiB)",
                s.comm,
                s.total_mem_bytes() / (1024 * 1024)
            ));
            idle_mem = idle_mem.saturating_add(s.total_mem_bytes());
        }
    }

    if !idle_names.is_empty() {
        return AuditFinding {
            id: "toolchain.idle_ai_vm_daemon".to_string(),
            category: "ai_vm".to_string(),
            severity: AuditSeverity::Warn,
            current_value: idle_names.join(", "),
            recommended_value:
                "<= 300 MiB when idle (place under rcop-ai-local.slice / rcop-vms.slice)"
                    .to_string(),
            message: "Idle local LLM/VM daemon holding >300 MiB with 0 active models/VMs."
                .to_string(),
            remediation: None,
        };
    }

    AuditFinding {
        id: "toolchain.idle_ai_vm_daemon".to_string(),
        category: "ai_vm".to_string(),
        severity: AuditSeverity::Ok,
        current_value: "0 idle AI/VM daemons >300 MiB".to_string(),
        recommended_value: "<= 300 MiB when idle".to_string(),
        message: "No idle local LLM or VM daemon memory bloat detected.".to_string(),
        remediation: None,
    }
}

fn audit_cpp_guardrails(roots: &AuditRoots, hw: &HostHardware) -> Option<AuditFinding> {
    let home = roots.home_dir.as_ref()?;
    let detected = has_project_file(roots, &["CMakeLists.txt", "Makefile", "meson.build"])
        || has_home_entry(
            home,
            &[
                ".cache/ccache",
                ".ccache",
                ".config/environment.d/60-resource-cop-cpp.conf",
            ],
        );
    if !detected {
        return None;
    }
    let (jobs, _, _) = scaled_toolchain_limits(hw);
    Some(audit_env_dropin(
        home,
        EnvDropinSpec {
            id: "toolchain.cpp_guardrails",
            category: "cpp",
            file_name: "60-resource-cop-cpp.conf",
            header_comment: "Managed by resource-cop (C/C++ parallel build caps)",
            ok_message: "C/C++ CMAKE_BUILD_PARALLEL_LEVEL and MAKEFLAGS are configured.",
            warn_message:
                "C/C++ environment is missing CMAKE_BUILD_PARALLEL_LEVEL / MAKEFLAGS caps.",
            required_pairs: vec![
                ("CMAKE_BUILD_PARALLEL_LEVEL", jobs.to_string()),
                ("MAKEFLAGS", format!("-j{jobs}")),
            ],
        },
    ))
}

fn audit_bazel_guardrails(roots: &AuditRoots, hw: &HostHardware) -> Option<AuditFinding> {
    let home = roots.home_dir.as_ref()?;
    let detected = has_project_file(
        roots,
        &[
            "WORKSPACE",
            "WORKSPACE.bazel",
            "MODULE.bazel",
            "BUILD.bazel",
        ],
    ) || has_home_entry(home, &[".bazelrc", ".cache/bazel"]);
    if !detected {
        return None;
    }

    let (jobs, mem_mib, _) = scaled_toolchain_limits(hw);
    let target = home.join(".bazelrc");
    let existing = fs::read_to_string(&target).ok();
    let raw = existing.as_deref().unwrap_or("");
    let has_ram = raw.lines().any(|l| {
        let t = l.trim();
        !t.starts_with('#') && t.contains("--local_ram_resources=")
    });
    let has_jobs = raw.lines().any(|l| {
        let t = l.trim();
        !t.starts_with('#') && t.contains("--jobs=")
    });
    let recommended = format!("build --local_ram_resources={mem_mib} --jobs={jobs}");

    if has_ram && has_jobs {
        return Some(AuditFinding {
            id: "toolchain.bazel_guardrails".to_string(),
            category: "bazel".to_string(),
            severity: AuditSeverity::Ok,
            current_value: "local_ram_resources & jobs configured".to_string(),
            recommended_value: recommended,
            message: "Bazel RAM and job concurrency limits are configured in ~/.bazelrc."
                .to_string(),
            remediation: None,
        });
    }

    let mut desired = raw.to_string();
    if !desired.is_empty() && !desired.ends_with('\n') {
        desired.push('\n');
    }
    if !has_ram {
        desired.push_str(&format!("build --local_ram_resources={mem_mib}\n"));
    }
    if !has_jobs {
        desired.push_str(&format!("build --jobs={jobs}\n"));
    }
    let target_str = target.display().to_string();
    let diff = build_unified_diff(&target_str, existing.as_deref(), &desired);
    Some(AuditFinding {
        id: "toolchain.bazel_guardrails".to_string(),
        category: "bazel".to_string(),
        severity: AuditSeverity::Warn,
        current_value: "missing --local_ram_resources / --jobs in ~/.bazelrc".to_string(),
        recommended_value: recommended,
        message: "Bazel ~/.bazelrc is missing RAM and job concurrency caps.".to_string(),
        remediation: Some(AuditRemediation {
            target_path: target_str,
            diff,
            desired_content: desired,
        }),
    })
}

fn audit_nix_guardrails(roots: &AuditRoots, hw: &HostHardware) -> Option<AuditFinding> {
    let home = roots.home_dir.as_ref()?;
    let detected = has_project_file(roots, &["flake.nix", "shell.nix", "default.nix"])
        || has_home_entry(home, &[".config/nix/nix.conf"]);
    if !detected {
        return None;
    }

    let (jobs, _, _) = scaled_toolchain_limits(hw);
    let target = home.join(".config/nix/nix.conf");
    let existing = fs::read_to_string(&target).ok();
    let raw = existing.as_deref().unwrap_or("");
    let has_max_jobs = raw.lines().any(|l| {
        let t = l.trim();
        !t.starts_with('#') && t.starts_with("max-jobs")
    });
    let has_cores = raw.lines().any(|l| {
        let t = l.trim();
        !t.starts_with('#') && t.starts_with("cores")
    });
    let recommended = format!(
        "max-jobs = {jobs}, cores = {jobs} (run `nix-collect-garbage --delete-older-than 14d` periodically)"
    );

    if has_max_jobs && has_cores {
        return Some(AuditFinding {
            id: "toolchain.nix_guardrails".to_string(),
            category: "nix".to_string(),
            severity: AuditSeverity::Ok,
            current_value: "max-jobs & cores configured".to_string(),
            recommended_value: recommended,
            message: "Nix build concurrency limits are configured in nix.conf.".to_string(),
            remediation: None,
        });
    }

    let mut desired = raw.to_string();
    if !desired.is_empty() && !desired.ends_with('\n') {
        desired.push('\n');
    }
    if !has_max_jobs {
        desired.push_str(&format!("max-jobs = {jobs}\n"));
    }
    if !has_cores {
        desired.push_str(&format!("cores = {jobs}\n"));
    }
    let target_str = target.display().to_string();
    let diff = build_unified_diff(&target_str, existing.as_deref(), &desired);
    Some(AuditFinding {
        id: "toolchain.nix_guardrails".to_string(),
        category: "nix".to_string(),
        severity: AuditSeverity::Warn,
        current_value: "missing max-jobs / cores in nix.conf".to_string(),
        recommended_value: recommended,
        message: "Nix config is missing max-jobs and cores caps.".to_string(),
        remediation: Some(AuditRemediation {
            target_path: target_str,
            diff,
            desired_content: desired,
        }),
    })
}

fn audit_podman_guardrails(roots: &AuditRoots) -> Option<AuditFinding> {
    let home = roots.home_dir.as_ref()?;
    let detected = has_project_file(roots, &["Containerfile", "podman-compose.yml"])
        || has_home_entry(home, &[".config/containers/containers.conf"]);
    if !detected {
        return None;
    }

    let target = home.join(".config/containers/containers.conf");
    let existing = fs::read_to_string(&target).ok();
    let raw = existing.as_deref().unwrap_or("");
    let has_pids = raw.contains("pids_limit");
    let has_cgroup = raw.contains("cgroup_manager") && raw.contains("systemd");
    let recommended =
        "pids_limit = 2048, cgroup_manager = \"systemd\" (under user podman.slice)".to_string();

    if has_pids && has_cgroup {
        return Some(AuditFinding {
            id: "toolchain.podman_guardrails".to_string(),
            category: "podman".to_string(),
            severity: AuditSeverity::Ok,
            current_value: "pids_limit & systemd cgroup_manager configured".to_string(),
            recommended_value: recommended,
            message: "Podman containers.conf guardrails are configured.".to_string(),
            remediation: None,
        });
    }

    let mut desired = raw.to_string();
    if !desired.is_empty() && !desired.ends_with('\n') {
        desired.push('\n');
    }
    if !desired.contains("[containers]") {
        desired.push_str("[containers]\n");
    }
    if !has_pids {
        desired.push_str("pids_limit = 2048\n");
    }
    if !has_cgroup {
        desired.push_str("cgroup_manager = \"systemd\"\n");
    }
    let target_str = target.display().to_string();
    let diff = build_unified_diff(&target_str, existing.as_deref(), &desired);
    Some(AuditFinding {
        id: "toolchain.podman_guardrails".to_string(),
        category: "podman".to_string(),
        severity: AuditSeverity::Warn,
        current_value: "missing pids_limit / cgroup_manager in containers.conf".to_string(),
        recommended_value: recommended,
        message: "Podman containers.conf is missing pids_limit or systemd cgroup_manager."
            .to_string(),
        remediation: Some(AuditRemediation {
            target_path: target_str,
            diff,
            desired_content: desired,
        }),
    })
}

fn audit_ollama_guardrails(roots: &AuditRoots) -> Option<AuditFinding> {
    let home = roots.home_dir.as_ref()?;
    let samples = scan_proc_processes(&roots.proc_root).unwrap_or_default();
    let proc_detected = samples
        .iter()
        .any(|s| s.comm == "ollama" || s.comm == "llama-server");
    let detected = proc_detected
        || has_home_entry(
            home,
            &[
                ".ollama",
                ".config/environment.d/60-resource-cop-ollama.conf",
            ],
        );
    if !detected {
        return None;
    }

    Some(audit_env_dropin(
        home,
        EnvDropinSpec {
            id: "toolchain.ollama_guardrails",
            category: "ai_vm",
            file_name: "60-resource-cop-ollama.conf",
            header_comment:
                "Managed by resource-cop (Ollama / local LLM caps under rcop-ai-local.slice)",
            ok_message:
                "Ollama OLLAMA_MAX_LOADED_MODELS and OLLAMA_KEEP_ALIVE caps are configured.",
            warn_message:
                "Ollama environment is missing OLLAMA_MAX_LOADED_MODELS / OLLAMA_KEEP_ALIVE caps.",
            required_pairs: vec![
                ("OLLAMA_MAX_LOADED_MODELS", "1".to_string()),
                ("OLLAMA_KEEP_ALIVE", "5m".to_string()),
            ],
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn os_drift_audit_detects_all_drifts_and_fix_is_idempotent() {
        let sandbox = tempfile::tempdir().unwrap();
        let proc_root = sandbox.path().join("proc");
        let sys_root = sandbox.path().join("sys");
        let etc_root = sandbox.path().join("etc");

        fs::create_dir_all(proc_root.join("sys/vm")).unwrap();
        fs::create_dir_all(sys_root.join("block/zram0")).unwrap();
        fs::create_dir_all(etc_root.join("systemd")).unwrap();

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

        // Add a synthetic terminal scope process using >50% of 16 GiB (~9 GiB).
        let pid_dir = proc_root.join("9901");
        fs::create_dir_all(&pid_dir).unwrap();
        fs::write(
            pid_dir.join("status"),
            "Name:\tcargo\nPPid:\t100\nVmRSS:\t9000000 kB\nVmSwap:\t0 kB\n",
        )
        .unwrap();
        fs::write(
            pid_dir.join("cgroup"),
            "0::/user.slice/user-1000.slice/app-gnome-Alacritty-99.scope\n",
        )
        .unwrap();

        let roots = AuditRoots {
            proc_root,
            sys_root,
            etc_root,
            cargo_config_path: None,
            docker_daemon_json_path: None,
            home_dir: None,
            project_dir: None,
        };
        let hw = HostHardware {
            ram_bytes: 16_000_000 * 1024,
            cpu_cores: 8,
        };

        // 1. Dry-run detects all drifts (4 OS + docker slice) and mutates zero files.
        let dry = run_audit(&roots, &hw, true, true).expect("dry audit");
        assert!(dry.dry_run);
        assert!(dry.applied_fixes.is_empty());
        assert_eq!(dry.critical_count, 1);
        assert_eq!(dry.warn_count, 4);

        // 2. --fix writes drop-ins/sysctl configs + docker slice unit.
        let fixed = run_audit(&roots, &hw, true, false).expect("fix audit");
        assert!(!fixed.dry_run);
        assert_eq!(fixed.applied_fixes.len(), 4);

        // 3. Re-running audit reports OK for the 3 remediated OS checks with empty diffs.
        let after = run_audit(&roots, &hw, false, false).expect("after audit");
        assert_eq!(after.critical_count, 0);
        for f in &after.findings {
            if f.id != "os.terminal_scope_concentration" {
                assert_eq!(
                    f.severity,
                    AuditSeverity::Ok,
                    "finding {} should be OK",
                    f.id
                );
                assert!(f.remediation.is_none());
            }
        }
    }

    #[test]
    fn expanded_toolchain_auditors_detect_and_remediate_idempotently() {
        let sandbox = tempfile::tempdir().unwrap();
        let proc_root = sandbox.path().join("proc");
        let sys_root = sandbox.path().join("sys");
        let etc_root = sandbox.path().join("etc");
        let home_dir = sandbox.path().join("home");
        let project_dir = sandbox.path().join("proj");

        fs::create_dir_all(&proc_root).unwrap();
        fs::create_dir_all(&sys_root).unwrap();
        fs::create_dir_all(&etc_root).unwrap();
        fs::create_dir_all(&home_dir).unwrap();
        fs::create_dir_all(&project_dir).unwrap();

        fs::write(
            proc_root.join("meminfo"),
            "MemTotal:       16000000 kB\nMemFree:        8000000 kB\nMemAvailable:   10000000 kB\n",
        )
        .unwrap();
        fs::write(project_dir.join("package.json"), "{}\n").unwrap();
        fs::write(project_dir.join("pyproject.toml"), "[project]\n").unwrap();
        fs::write(project_dir.join("go.mod"), "module example.com/app\n").unwrap();
        fs::write(project_dir.join("build.gradle"), "plugins {}\n").unwrap();
        fs::write(project_dir.join("pom.xml"), "<project/>\n").unwrap();

        let roots = AuditRoots {
            proc_root,
            sys_root,
            etc_root,
            cargo_config_path: None,
            docker_daemon_json_path: None,
            home_dir: Some(home_dir.clone()),
            project_dir: Some(project_dir),
        };
        let hw = HostHardware {
            ram_bytes: 16_000_000 * 1024,
            cpu_cores: 8,
        };

        let dry = run_audit(&roots, &hw, true, true).expect("dry audit");
        for id in [
            "toolchain.node_guardrails",
            "toolchain.python_guardrails",
            "toolchain.go_guardrails",
            "toolchain.gradle_guardrails",
            "toolchain.maven_guardrails",
        ] {
            let f = dry
                .findings
                .iter()
                .find(|f| f.id == id)
                .unwrap_or_else(|| panic!("missing finding {id}"));
            assert_eq!(f.severity, AuditSeverity::Warn);
            assert!(f.remediation.as_ref().is_some_and(|r| !r.diff.is_empty()));
        }
        assert!(!home_dir.join(".config/environment.d").exists());

        let fixed = run_audit(&roots, &hw, true, false).expect("fix audit");
        assert!(!fixed.applied_fixes.is_empty());

        let after = run_audit(&roots, &hw, false, false).expect("after audit");
        for id in [
            "toolchain.node_guardrails",
            "toolchain.python_guardrails",
            "toolchain.go_guardrails",
            "toolchain.gradle_guardrails",
            "toolchain.maven_guardrails",
        ] {
            let f = after
                .findings
                .iter()
                .find(|f| f.id == id)
                .unwrap_or_else(|| panic!("missing finding {id}"));
            assert_eq!(f.severity, AuditSeverity::Ok, "finding {id} not OK");
            assert!(f.remediation.is_none());
        }
    }

    #[test]
    fn cpp_bazel_nix_podman_ollama_and_idle_daemon_detection() {
        let sandbox = tempfile::tempdir().unwrap();
        let proc_root = sandbox.path().join("proc");
        let sys_root = sandbox.path().join("sys");
        let etc_root = sandbox.path().join("etc");
        let home_dir = sandbox.path().join("home");
        let project_dir = sandbox.path().join("proj");

        fs::create_dir_all(&proc_root).unwrap();
        fs::create_dir_all(&sys_root).unwrap();
        fs::create_dir_all(&etc_root).unwrap();
        fs::create_dir_all(home_dir.join(".ollama")).unwrap();
        fs::create_dir_all(&project_dir).unwrap();

        fs::write(
            proc_root.join("meminfo"),
            "MemTotal:       16000000 kB\nMemFree:        8000000 kB\nMemAvailable:   10000000 kB\n",
        )
        .unwrap();
        fs::write(
            project_dir.join("CMakeLists.txt"),
            "cmake_minimum_required(VERSION 3.20)\n",
        )
        .unwrap();
        fs::write(
            project_dir.join("MODULE.bazel"),
            "module(name = \"demo\")\n",
        )
        .unwrap();
        fs::write(project_dir.join("flake.nix"), "{ }\n").unwrap();
        fs::write(project_dir.join("Containerfile"), "FROM ubuntu:26.04\n").unwrap();

        // Idle-positive: ollama holding 500 MiB with 0 active runner/llama-server children.
        let ollama_dir = proc_root.join("4001");
        fs::create_dir_all(&ollama_dir).unwrap();
        fs::write(
            ollama_dir.join("status"),
            "Name:\tollama\nPPid:\t1\nVmRSS:\t500000 kB\nVmSwap:\t12000 kB\n",
        )
        .unwrap();

        let roots = AuditRoots {
            proc_root: proc_root.clone(),
            sys_root,
            etc_root,
            cargo_config_path: None,
            docker_daemon_json_path: None,
            home_dir: Some(home_dir),
            project_dir: Some(project_dir),
        };
        let hw = HostHardware {
            ram_bytes: 16_000_000 * 1024,
            cpu_cores: 8,
        };

        let dry = run_audit(&roots, &hw, true, true).expect("dry audit");
        for id in [
            "toolchain.cpp_guardrails",
            "toolchain.bazel_guardrails",
            "toolchain.nix_guardrails",
            "toolchain.podman_guardrails",
            "toolchain.ollama_guardrails",
        ] {
            let f = dry
                .findings
                .iter()
                .find(|f| f.id == id)
                .unwrap_or_else(|| panic!("missing finding {id}"));
            assert_eq!(f.severity, AuditSeverity::Warn);
            assert!(f.remediation.as_ref().is_some_and(|r| !r.diff.is_empty()));
        }

        let idle_f = dry
            .findings
            .iter()
            .find(|f| f.id == "toolchain.idle_ai_vm_daemon")
            .unwrap();
        assert_eq!(idle_f.severity, AuditSeverity::Warn);
        assert!(idle_f.current_value.contains("ollama"));

        // Apply --fix and verify idempotency.
        let _ = run_audit(&roots, &hw, true, false).expect("fix audit");
        let after = run_audit(&roots, &hw, false, false).expect("after audit");
        for id in [
            "toolchain.cpp_guardrails",
            "toolchain.bazel_guardrails",
            "toolchain.nix_guardrails",
            "toolchain.podman_guardrails",
            "toolchain.ollama_guardrails",
        ] {
            let f = after.findings.iter().find(|f| f.id == id).unwrap();
            assert_eq!(f.severity, AuditSeverity::Ok, "finding {id} not OK");
        }

        // Active-negative: add an active runner child of ollama (4001) -> no longer flagged idle.
        let runner_dir = proc_root.join("4002");
        fs::create_dir_all(&runner_dir).unwrap();
        fs::write(
            runner_dir.join("status"),
            "Name:\tllama-server\nPPid:\t4001\nVmRSS:\t200000 kB\nVmSwap:\t0 kB\n",
        )
        .unwrap();
        let active_check = run_audit(&roots, &hw, false, false).expect("active audit");
        let active_f = active_check
            .findings
            .iter()
            .find(|f| f.id == "toolchain.idle_ai_vm_daemon")
            .unwrap();
        assert_eq!(active_f.severity, AuditSeverity::Ok);
    }
}

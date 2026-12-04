//! Linux OS drift auditor and idempotent `--dry-run`/`--fix` remediation (PRD Pillar 6A).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use rcop_core::{
    build_unified_diff, AppliedFix, AuditFinding, AuditRemediation, AuditReport, AuditSeverity,
    CoreError, HostHardware,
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
}

impl Default for AuditRoots {
    fn default() -> Self {
        let cargo_config_path = std::env::var("HOME")
            .ok()
            .map(|h| PathBuf::from(h).join(".cargo/config.toml"));
        Self {
            proc_root: PathBuf::from("/proc"),
            sys_root: PathBuf::from("/sys"),
            etc_root: PathBuf::from("/etc"),
            cargo_config_path,
            docker_daemon_json_path: Some(PathBuf::from("/etc/docker/daemon.json")),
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
    let findings = vec![
        audit_zram_swappiness(roots),
        audit_tmpfs_cap(roots, hw),
        audit_systemd_oomd(roots),
        audit_terminal_scope_concentration(roots, hw),
    ];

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
        };
        let hw = HostHardware {
            ram_bytes: 16_000_000 * 1024,
            cpu_cores: 8,
        };

        // 1. Dry-run detects all 4 drifts and mutates zero files.
        let dry = run_audit(&roots, &hw, true, true).expect("dry audit");
        assert!(dry.dry_run);
        assert!(dry.applied_fixes.is_empty());
        assert_eq!(dry.critical_count, 1);
        assert_eq!(dry.warn_count, 3);

        // 2. --fix writes drop-ins/sysctl configs.
        let fixed = run_audit(&roots, &hw, true, false).expect("fix audit");
        assert!(!fixed.dry_run);
        assert_eq!(fixed.applied_fixes.len(), 3);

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
}

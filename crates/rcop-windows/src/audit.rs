//! Windows container & WSL2 guardrail auditors (`.wslconfig` and Docker Desktop for Windows).

use std::fs;
use std::path::{Path, PathBuf};

use rcop_core::{
    build_unified_diff, AppliedFix, AuditFinding, AuditRemediation, AuditReport, AuditSeverity,
    CoreError, HostHardware,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Filesystem roots for Windows `.wslconfig` and Docker Desktop audits.
#[derive(Debug, Clone)]
pub struct WindowsAuditRoots {
    pub user_profile: PathBuf,
    pub app_data: PathBuf,
    pub wslconfig_override: Option<PathBuf>,
    pub docker_settings_store_override: Option<PathBuf>,
    pub docker_settings_override: Option<PathBuf>,
}

impl Default for WindowsAuditRoots {
    fn default() -> Self {
        let user_profile = std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let app_data = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| user_profile.join("AppData").join("Roaming"));
        Self {
            user_profile,
            app_data,
            wslconfig_override: None,
            docker_settings_store_override: None,
            docker_settings_override: None,
        }
    }
}

impl WindowsAuditRoots {
    pub fn wslconfig_path(&self) -> PathBuf {
        self.wslconfig_override
            .clone()
            .unwrap_or_else(|| self.user_profile.join(".wslconfig"))
    }

    pub fn docker_desktop_paths(&self) -> Vec<PathBuf> {
        let mut out = Vec::with_capacity(2);
        if let Some(ref p) = self.docker_settings_store_override {
            out.push(p.clone());
        } else {
            out.push(self.app_data.join("Docker").join("settings-store.json"));
        }
        if let Some(ref p) = self.docker_settings_override {
            out.push(p.clone());
        } else {
            out.push(self.app_data.join("Docker").join("settings.json"));
        }
        out
    }
}

/// Hardware-proportional `.wslconfig` and Docker Desktop VM cap recommendations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WslCapRecommendation {
    pub memory_gib: u64,
    pub swap_gib: u64,
    pub processors: usize,
}

impl WslCapRecommendation {
    pub fn from_hardware(hw: HostHardware) -> Self {
        let memory_gib = (hw.ram_gib() / 2).clamp(2, 16);
        let swap_gib = 2;
        let processors = (hw.cpu_cores / 2).max(2);
        Self {
            memory_gib,
            swap_gib,
            processors,
        }
    }
}

/// Parsed `[wsl2]` keys from `%USERPROFILE%\.wslconfig`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ParsedWslConfig {
    pub memory_bytes: Option<u64>,
    pub swap_bytes: Option<u64>,
    pub processors: Option<usize>,
    pub auto_memory_reclaim: Option<String>,
}

/// Parses a `.wslconfig` size string such as `8GB`, `2048MB`, `4GiB`, or `0`.
pub fn parse_wsl_size_bytes(raw: &str) -> Option<u64> {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }
    if s == "0" {
        return Some(0);
    }
    let (num_str, mult) = if let Some(n) = s.strip_suffix("gib").or_else(|| s.strip_suffix("gb")) {
        (n.trim(), 1024u64 * 1024 * 1024)
    } else if let Some(n) = s.strip_suffix("mib").or_else(|| s.strip_suffix("mb")) {
        (n.trim(), 1024u64 * 1024)
    } else if let Some(n) = s.strip_suffix("kib").or_else(|| s.strip_suffix("kb")) {
        (n.trim(), 1024u64)
    } else if let Some(n) = s.strip_suffix('g') {
        (n.trim(), 1024u64 * 1024 * 1024)
    } else if let Some(n) = s.strip_suffix('m') {
        (n.trim(), 1024u64 * 1024)
    } else {
        (s.as_str(), 1u64)
    };
    num_str.parse::<u64>().ok().map(|v| v.saturating_mul(mult))
}

/// Parses `[wsl2]` section settings from `.wslconfig` INI text.
pub fn parse_wslconfig_ini(content: &str) -> ParsedWslConfig {
    let mut parsed = ParsedWslConfig::default();
    let mut in_wsl2 = false;
    for raw_line in content.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_wsl2 = line[1..line.len() - 1].trim().eq_ignore_ascii_case("wsl2");
            continue;
        }
        if !in_wsl2 {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            match key.as_str() {
                "memory" => parsed.memory_bytes = parse_wsl_size_bytes(val),
                "swap" => parsed.swap_bytes = parse_wsl_size_bytes(val),
                "processors" => parsed.processors = val.parse::<usize>().ok(),
                "automemoryreclaim" => parsed.auto_memory_reclaim = Some(val.to_string()),
                _ => {}
            }
        }
    }
    parsed
}

/// Builds an idempotent `.wslconfig` INI document enforcing bounded `[wsl2]` limits.
pub fn build_wslconfig_remediation(existing: &str, rec: WslCapRecommendation) -> String {
    let parsed = parse_wslconfig_ini(existing);
    let rec_mem_bytes = rec.memory_gib * 1024 * 1024 * 1024;
    let rec_swap_bytes = rec.swap_gib * 1024 * 1024 * 1024;

    let need_mem = parsed
        .memory_bytes
        .is_none_or(|m| m == 0 || m > rec_mem_bytes);
    let need_swap = parsed.swap_bytes.is_none_or(|s| s > rec_swap_bytes);
    let need_proc = parsed
        .processors
        .is_none_or(|p| p == 0 || p > rec.processors);
    let need_reclaim = parsed.auto_memory_reclaim.is_none();

    if !need_mem && !need_swap && !need_proc && !need_reclaim {
        return existing.to_string();
    }

    let mut out_lines: Vec<String> = Vec::new();
    let mut in_wsl2 = false;
    let mut saw_wsl2 = false;
    let mut wrote_mem = false;
    let mut wrote_swap = false;
    let mut wrote_proc = false;
    let mut wrote_reclaim = false;

    for raw_line in existing.lines() {
        let trimmed = raw_line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if in_wsl2 {
                if need_mem && !wrote_mem {
                    out_lines.push(format!("memory={}GB", rec.memory_gib));
                    wrote_mem = true;
                }
                if need_swap && !wrote_swap {
                    out_lines.push(format!("swap={}GB", rec.swap_gib));
                    wrote_swap = true;
                }
                if need_proc && !wrote_proc {
                    out_lines.push(format!("processors={}", rec.processors));
                    wrote_proc = true;
                }
                if need_reclaim && !wrote_reclaim {
                    out_lines.push("autoMemoryReclaim=gradual".to_string());
                    wrote_reclaim = true;
                }
            }
            in_wsl2 = trimmed[1..trimmed.len() - 1]
                .trim()
                .eq_ignore_ascii_case("wsl2");
            if in_wsl2 {
                saw_wsl2 = true;
            }
            out_lines.push(raw_line.to_string());
            continue;
        }

        if in_wsl2 {
            if let Some((k, _)) = trimmed.split_once('=') {
                let key = k.trim().to_ascii_lowercase();
                if key == "memory" && need_mem {
                    out_lines.push(format!("memory={}GB", rec.memory_gib));
                    wrote_mem = true;
                    continue;
                }
                if key == "swap" && need_swap {
                    out_lines.push(format!("swap={}GB", rec.swap_gib));
                    wrote_swap = true;
                    continue;
                }
                if key == "processors" && need_proc {
                    out_lines.push(format!("processors={}", rec.processors));
                    wrote_proc = true;
                    continue;
                }
                if key == "automemoryreclaim" && need_reclaim {
                    out_lines.push("autoMemoryReclaim=gradual".to_string());
                    wrote_reclaim = true;
                    continue;
                }
            }
        }
        out_lines.push(raw_line.to_string());
    }

    if !saw_wsl2 {
        if !out_lines.is_empty() && !out_lines.last().is_some_and(|l| l.is_empty()) {
            out_lines.push(String::new());
        }
        out_lines.push("[wsl2]".to_string());
        in_wsl2 = true;
    }

    if in_wsl2 {
        if need_mem && !wrote_mem {
            out_lines.push(format!("memory={}GB", rec.memory_gib));
        }
        if need_swap && !wrote_swap {
            out_lines.push(format!("swap={}GB", rec.swap_gib));
        }
        if need_proc && !wrote_proc {
            out_lines.push(format!("processors={}", rec.processors));
        }
        if need_reclaim && !wrote_reclaim {
            out_lines.push("autoMemoryReclaim=gradual".to_string());
        }
    }

    let mut result = out_lines.join("\n");
    if !result.ends_with('\n') {
        result.push('\n');
    }
    result
}

/// Audits Windows `.wslconfig` and Docker Desktop VM guardrails (Gate 3).
pub fn run_windows_container_audit(
    roots: &WindowsAuditRoots,
    hardware: &HostHardware,
    apply_fixes: bool,
    dry_run: bool,
) -> Result<AuditReport, CoreError> {
    let rec = WslCapRecommendation::from_hardware(*hardware);
    let mut findings = Vec::new();
    let mut applied_fixes = Vec::new();

    let wsl_path = roots.wslconfig_path();
    let existing_wsl = if wsl_path.exists() {
        fs::read_to_string(&wsl_path).map_err(|source| CoreError::Io {
            path: wsl_path.display().to_string(),
            source,
        })?
    } else {
        String::new()
    };

    let parsed = parse_wslconfig_ini(&existing_wsl);
    let rec_mem_bytes = rec.memory_gib * 1024 * 1024 * 1024;
    let rec_swap_bytes = rec.swap_gib * 1024 * 1024 * 1024;
    let wsl_drift = !wsl_path.exists()
        || parsed
            .memory_bytes
            .is_none_or(|m| m == 0 || m > rec_mem_bytes)
        || parsed.swap_bytes.is_none_or(|s| s > rec_swap_bytes)
        || parsed
            .processors
            .is_none_or(|p| p == 0 || p > rec.processors)
        || parsed.auto_memory_reclaim.is_none();

    let current_value = if wsl_path.exists() {
        format!(
            "memory={:?}, swap={:?}, processors={:?}, autoMemoryReclaim={:?}",
            parsed.memory_bytes, parsed.swap_bytes, parsed.processors, parsed.auto_memory_reclaim
        )
    } else {
        "missing .wslconfig".to_string()
    };
    let recommended_value = format!(
        "memory={}GB, swap={}GB, processors={}, autoMemoryReclaim=gradual",
        rec.memory_gib, rec.swap_gib, rec.processors
    );

    if wsl_drift {
        let updated = build_wslconfig_remediation(&existing_wsl, rec);
        let remediation = build_and_maybe_apply(
            &wsl_path,
            &existing_wsl,
            &updated,
            apply_fixes,
            dry_run,
            &mut applied_fixes,
        )?;
        findings.push(AuditFinding {
            id: "windows.wslconfig.vm_caps".to_string(),
            category: "container".to_string(),
            severity: if !wsl_path.exists() || parsed.memory_bytes.is_none() {
                AuditSeverity::Critical
            } else {
                AuditSeverity::Warn
            },
            current_value,
            recommended_value,
            message: ".wslconfig is missing or has unbounded WSL2 memory/swap/CPU limits"
                .to_string(),
            remediation: Some(remediation),
        });
    } else {
        findings.push(AuditFinding {
            id: "windows.wslconfig.vm_caps".to_string(),
            category: "container".to_string(),
            severity: AuditSeverity::Ok,
            current_value,
            recommended_value,
            message: ".wslconfig WSL2 limits are bounded within recommended host thresholds"
                .to_string(),
            remediation: None,
        });
    }

    for path in roots.docker_desktop_paths() {
        if path.exists() {
            audit_docker_desktop_windows_json(
                &path,
                rec,
                apply_fixes,
                dry_run,
                &mut findings,
                &mut applied_fixes,
            )?;
            break;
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
        dry_run,
        critical_count,
        warn_count,
        ok_count,
        findings,
        applied_fixes,
    })
}

fn audit_docker_desktop_windows_json(
    path: &Path,
    rec: WslCapRecommendation,
    apply_fixes: bool,
    dry_run: bool,
    findings: &mut Vec<AuditFinding>,
    applied_fixes: &mut Vec<AppliedFix>,
) -> Result<(), CoreError> {
    let raw = fs::read_to_string(path).map_err(|source| CoreError::Io {
        path: path.display().to_string(),
        source,
    })?;
    let mut val: Value =
        serde_json::from_str(&raw).map_err(|e| CoreError::Validation(e.to_string()))?;
    let obj = val.as_object_mut().ok_or_else(|| {
        CoreError::Validation(format!("expected JSON object in {}", path.display()))
    })?;

    let max_mem_mib = rec.memory_gib * 1024;
    let max_swap_mib = rec.swap_gib * 1024;
    let mem_mib = obj.get("memoryMiB").and_then(Value::as_u64);
    let swap_mib = obj.get("swapMiB").and_then(Value::as_u64);
    let cpus = obj.get("cpus").and_then(Value::as_u64);

    let mem_drift = mem_mib.is_none_or(|m| m > max_mem_mib);
    let swap_drift = swap_mib.is_none_or(|s| s > max_swap_mib);
    let cpu_drift = cpus.is_none_or(|c| c > rec.processors as u64);

    let current_value = format!("memoryMiB={mem_mib:?}, swapMiB={swap_mib:?}, cpus={cpus:?}");
    let recommended_value = format!(
        "memoryMiB <= {max_mem_mib}, swapMiB <= {max_swap_mib}, cpus <= {}",
        rec.processors
    );

    if mem_drift || swap_drift || cpu_drift {
        if mem_drift {
            obj.insert("memoryMiB".to_string(), Value::from(max_mem_mib));
        }
        if swap_drift {
            obj.insert("swapMiB".to_string(), Value::from(max_swap_mib));
        }
        if cpu_drift {
            obj.insert("cpus".to_string(), Value::from(rec.processors as u64));
        }
        let updated = serde_json::to_string_pretty(&val)
            .map_err(|e| CoreError::Validation(e.to_string()))?
            + "\n";
        let remediation =
            build_and_maybe_apply(path, &raw, &updated, apply_fixes, dry_run, applied_fixes)?;
        findings.push(AuditFinding {
            id: "windows.docker_desktop.vm_caps".to_string(),
            category: "container".to_string(),
            severity: AuditSeverity::Warn,
            current_value,
            recommended_value,
            message: "Docker Desktop for Windows VM limits are uncapped or oversized".to_string(),
            remediation: Some(remediation),
        });
    } else {
        findings.push(AuditFinding {
            id: "windows.docker_desktop.vm_caps".to_string(),
            category: "container".to_string(),
            severity: AuditSeverity::Ok,
            current_value,
            recommended_value,
            message: "Docker Desktop for Windows VM limits are within recommended bounds"
                .to_string(),
            remediation: None,
        });
    }
    Ok(())
}

fn build_and_maybe_apply(
    path: &Path,
    before: &str,
    after: &str,
    apply_fixes: bool,
    dry_run: bool,
    applied_fixes: &mut Vec<AppliedFix>,
) -> Result<AuditRemediation, CoreError> {
    let existing = if before.is_empty() {
        None
    } else {
        Some(before)
    };
    let diff = build_unified_diff(&path.display().to_string(), existing, after);
    if apply_fixes && !dry_run {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|source| CoreError::Io {
                path: parent.display().to_string(),
                source,
            })?;
        }
        fs::write(path, after).map_err(|source| CoreError::Io {
            path: path.display().to_string(),
            source,
        })?;
        applied_fixes.push(AppliedFix {
            target_path: path.display().to_string(),
            backup_path: None,
            applied: true,
        });
    }
    Ok(AuditRemediation {
        target_path: path.display().to_string(),
        diff,
        desired_content: after.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn gate_3_wslconfig_missing_and_unbounded_produces_idempotent_ini_remediation() {
        let dir = tempdir().unwrap();
        let roots = WindowsAuditRoots {
            user_profile: dir.path().to_path_buf(),
            app_data: dir.path().join("AppData"),
            wslconfig_override: None,
            docker_settings_store_override: None,
            docker_settings_override: None,
        };
        let hw = HostHardware {
            ram_bytes: 32 * 1024 * 1024 * 1024,
            cpu_cores: 16,
        };

        // Missing .wslconfig -> Critical finding with diff.
        let dry_report = run_windows_container_audit(&roots, &hw, false, true).unwrap();
        assert_eq!(dry_report.critical_count, 1);
        let rem = dry_report.findings[0].remediation.as_ref().unwrap();
        assert!(rem.diff.contains("+[wsl2]"));
        assert!(rem.diff.contains("+memory=16GB"));
        assert!(!roots.wslconfig_path().exists());

        // Apply fix -> writes bounded .wslconfig and re-audit is clean & idempotent.
        let applied = run_windows_container_audit(&roots, &hw, true, false).unwrap();
        assert_eq!(applied.applied_fixes.len(), 1);
        let reaudit = run_windows_container_audit(&roots, &hw, false, true).unwrap();
        assert_eq!(reaudit.critical_count, 0);
        assert_eq!(reaudit.warn_count, 0);
        assert_eq!(reaudit.ok_count, 1);
    }

    #[test]
    fn docker_desktop_windows_audit_detects_oversized_limits() {
        let dir = tempdir().unwrap();
        let wsl_path = dir.path().join(".wslconfig");
        fs::write(
            &wsl_path,
            "[wsl2]\nmemory=8GB\nswap=2GB\nprocessors=4\nautoMemoryReclaim=gradual\n",
        )
        .unwrap();
        let docker_path = dir.path().join("settings-store.json");
        fs::write(&docker_path, r#"{"memoryMiB": 65536, "cpus": 16}"#).unwrap();

        let roots = WindowsAuditRoots {
            user_profile: dir.path().to_path_buf(),
            app_data: dir.path().to_path_buf(),
            wslconfig_override: Some(wsl_path),
            docker_settings_store_override: Some(docker_path),
            docker_settings_override: None,
        };
        let hw = HostHardware {
            ram_bytes: 16 * 1024 * 1024 * 1024,
            cpu_cores: 8,
        };
        let report = run_windows_container_audit(&roots, &hw, false, true).unwrap();
        assert_eq!(report.warn_count, 1);
        assert_eq!(report.ok_count, 1);
    }
}

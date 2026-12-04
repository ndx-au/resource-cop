//! macOS container VM guardrail auditors (Docker Desktop, OrbStack, Colima).

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use rcop_core::{
    build_unified_diff, AppliedFix, AuditFinding, AuditRemediation, AuditReport, AuditSeverity,
    CoreError, HostHardware,
};

/// Filesystem roots for macOS container VM configuration audits.
#[derive(Debug, Clone)]
pub struct MacOsAuditRoots {
    pub home_dir: PathBuf,
    pub docker_desktop_settings_store: Option<PathBuf>,
    pub docker_desktop_settings: Option<PathBuf>,
    pub orbstack_config: Option<PathBuf>,
    pub colima_yaml: Option<PathBuf>,
}

impl Default for MacOsAuditRoots {
    fn default() -> Self {
        let home_dir = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/tmp"));
        Self {
            home_dir,
            docker_desktop_settings_store: None,
            docker_desktop_settings: None,
            orbstack_config: None,
            colima_yaml: None,
        }
    }
}

impl MacOsAuditRoots {
    pub fn docker_desktop_paths(&self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        if let Some(ref p) = self.docker_desktop_settings_store {
            out.push(p.clone());
        } else {
            out.push(
                self.home_dir
                    .join("Library/Group Containers/group.com.docker/settings-store.json"),
            );
        }
        if let Some(ref p) = self.docker_desktop_settings {
            out.push(p.clone());
        } else {
            out.push(
                self.home_dir
                    .join("Library/Group Containers/group.com.docker/settings.json"),
            );
        }
        out
    }

    pub fn orbstack_path(&self) -> PathBuf {
        self.orbstack_config
            .clone()
            .unwrap_or_else(|| self.home_dir.join(".orbstack/config/docker.json"))
    }

    pub fn colima_path(&self) -> PathBuf {
        self.colima_yaml
            .clone()
            .unwrap_or_else(|| self.home_dir.join(".colima/default/colima.yaml"))
    }
}

/// Proportional macOS container VM cap recommendations derived from host hardware.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct VmCapRecommendation {
    pub max_memory_mib: u64,
    pub max_swap_mib: u64,
    pub max_cpus: usize,
}

impl VmCapRecommendation {
    pub fn from_hardware(hw: HostHardware) -> Self {
        let total_mib = hw.ram_gib().saturating_mul(1024);
        // Cap VM at ~50% of host RAM (clamped between 2 GiB and 16 GiB) to leave room for macOS.
        let max_memory_mib = (total_mib / 2).clamp(2048, 16384);
        let max_swap_mib = 2048;
        let max_cpus = (hw.cpu_cores / 2).max(2);
        Self {
            max_memory_mib,
            max_swap_mib,
            max_cpus,
        }
    }
}

/// Audits macOS container VM configs (Docker Desktop, OrbStack, Colima) and optionally applies
/// bounded remediation when `apply_fixes = true` and `dry_run = false`.
pub fn run_macos_container_audit(
    roots: &MacOsAuditRoots,
    hardware: &HostHardware,
    apply_fixes: bool,
    dry_run: bool,
) -> Result<AuditReport, CoreError> {
    let rec = VmCapRecommendation::from_hardware(*hardware);
    let mut findings = Vec::new();
    let mut applied_fixes = Vec::new();

    for path in roots.docker_desktop_paths() {
        if path.exists() {
            audit_docker_desktop_json(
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

    let orb_path = roots.orbstack_path();
    if orb_path.exists() {
        audit_orbstack_json(
            &orb_path,
            rec,
            apply_fixes,
            dry_run,
            &mut findings,
            &mut applied_fixes,
        )?;
    }

    let colima_path = roots.colima_path();
    if colima_path.exists() {
        audit_colima_yaml(
            &colima_path,
            rec,
            apply_fixes,
            dry_run,
            &mut findings,
            &mut applied_fixes,
        )?;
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

fn audit_docker_desktop_json(
    path: &Path,
    rec: VmCapRecommendation,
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

    let mem_mib = obj.get("memoryMiB").and_then(Value::as_u64);
    let swap_mib = obj.get("swapMiB").and_then(Value::as_u64);
    let cpus = obj.get("cpus").and_then(Value::as_u64);

    let mem_drift = mem_mib.is_none_or(|m| m > rec.max_memory_mib);
    let swap_drift = swap_mib.is_none_or(|s| s > rec.max_swap_mib);
    let cpu_drift = cpus.is_none_or(|c| c > rec.max_cpus as u64);

    let current_value = format!("memoryMiB={mem_mib:?}, swapMiB={swap_mib:?}, cpus={cpus:?}");
    let recommended_value = format!(
        "memoryMiB <= {}, swapMiB <= {}, cpus <= {}",
        rec.max_memory_mib, rec.max_swap_mib, rec.max_cpus
    );

    if mem_drift || swap_drift || cpu_drift {
        if mem_drift {
            obj.insert("memoryMiB".to_string(), Value::from(rec.max_memory_mib));
        }
        if swap_drift {
            obj.insert("swapMiB".to_string(), Value::from(rec.max_swap_mib));
        }
        if cpu_drift {
            obj.insert("cpus".to_string(), Value::from(rec.max_cpus as u64));
        }

        let updated = serde_json::to_string_pretty(&val)
            .map_err(|e| CoreError::Validation(e.to_string()))?
            + "\n";
        let remediation =
            build_and_maybe_apply(path, &raw, &updated, apply_fixes, dry_run, applied_fixes)?;
        findings.push(AuditFinding {
            id: "macos.docker_desktop.vm_caps".to_string(),
            category: "container".to_string(),
            severity: AuditSeverity::Warn,
            current_value,
            recommended_value,
            message: "Docker Desktop VM memory/CPU caps are uncapped or oversized".to_string(),
            remediation: Some(remediation),
        });
    } else {
        findings.push(AuditFinding {
            id: "macos.docker_desktop.vm_caps".to_string(),
            category: "container".to_string(),
            severity: AuditSeverity::Ok,
            current_value,
            recommended_value,
            message: "Docker Desktop VM limits are within recommended bounds".to_string(),
            remediation: None,
        });
    }

    Ok(())
}

fn audit_orbstack_json(
    path: &Path,
    rec: VmCapRecommendation,
    apply_fixes: bool,
    dry_run: bool,
    findings: &mut Vec<AuditFinding>,
    applied_fixes: &mut Vec<AppliedFix>,
) -> Result<(), CoreError> {
    let raw = fs::read_to_string(path).map_err(|source| CoreError::Io {
        path: path.display().to_string(),
        source,
    })?;
    let mut val: Value = if raw.trim().is_empty() {
        Value::Object(Map::new())
    } else {
        serde_json::from_str(&raw).map_err(|e| CoreError::Validation(e.to_string()))?
    };
    let obj = val.as_object_mut().ok_or_else(|| {
        CoreError::Validation(format!("expected JSON object in {}", path.display()))
    })?;

    let mem_mib = obj.get("memory_mib").and_then(Value::as_u64);
    let cpus = obj.get("cpu_count").and_then(Value::as_u64);

    let mem_drift = mem_mib.is_none_or(|m| m > rec.max_memory_mib);
    let cpu_drift = cpus.is_none_or(|c| c > rec.max_cpus as u64);

    let current_value = format!("memory_mib={mem_mib:?}, cpu_count={cpus:?}");
    let recommended_value = format!(
        "memory_mib <= {}, cpu_count <= {}",
        rec.max_memory_mib, rec.max_cpus
    );

    if mem_drift || cpu_drift {
        if mem_drift {
            obj.insert("memory_mib".to_string(), Value::from(rec.max_memory_mib));
        }
        if cpu_drift {
            obj.insert("cpu_count".to_string(), Value::from(rec.max_cpus as u64));
        }

        let updated = serde_json::to_string_pretty(&val)
            .map_err(|e| CoreError::Validation(e.to_string()))?
            + "\n";
        let remediation =
            build_and_maybe_apply(path, &raw, &updated, apply_fixes, dry_run, applied_fixes)?;
        findings.push(AuditFinding {
            id: "macos.orbstack.vm_caps".to_string(),
            category: "container".to_string(),
            severity: AuditSeverity::Warn,
            current_value,
            recommended_value,
            message: "OrbStack VM memory/CPU limits are uncapped or oversized".to_string(),
            remediation: Some(remediation),
        });
    } else {
        findings.push(AuditFinding {
            id: "macos.orbstack.vm_caps".to_string(),
            category: "container".to_string(),
            severity: AuditSeverity::Ok,
            current_value,
            recommended_value,
            message: "OrbStack VM limits are within recommended bounds".to_string(),
            remediation: None,
        });
    }

    Ok(())
}

fn audit_colima_yaml(
    path: &Path,
    rec: VmCapRecommendation,
    apply_fixes: bool,
    dry_run: bool,
    findings: &mut Vec<AuditFinding>,
    applied_fixes: &mut Vec<AppliedFix>,
) -> Result<(), CoreError> {
    let raw = fs::read_to_string(path).map_err(|source| CoreError::Io {
        path: path.display().to_string(),
        source,
    })?;
    let max_mem_gib = (rec.max_memory_mib / 1024).max(2);

    let mut observed_cpu: Option<u64> = None;
    let mut observed_mem_gib: Option<u64> = None;
    let mut out_lines = Vec::new();
    let mut replaced_cpu = false;
    let mut replaced_mem = false;

    for line in raw.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("cpu:") {
            if let Ok(v) = rest.trim().parse::<u64>() {
                observed_cpu = Some(v);
                if v > rec.max_cpus as u64 {
                    out_lines.push(format!("cpu: {}", rec.max_cpus));
                    replaced_cpu = true;
                    continue;
                }
            }
        } else if let Some(rest) = trimmed.strip_prefix("memory:") {
            if let Ok(v) = rest.trim().parse::<u64>() {
                observed_mem_gib = Some(v);
                if v > max_mem_gib {
                    out_lines.push(format!("memory: {max_mem_gib}"));
                    replaced_mem = true;
                    continue;
                }
            }
        }
        out_lines.push(line.to_string());
    }

    let cpu_drift = observed_cpu.is_none_or(|c| c > rec.max_cpus as u64);
    let mem_drift = observed_mem_gib.is_none_or(|m| m > max_mem_gib);

    let current_value = format!("cpu={observed_cpu:?}, memory={observed_mem_gib:?} GiB");
    let recommended_value = format!("cpu <= {}, memory <= {max_mem_gib} GiB", rec.max_cpus);

    if cpu_drift || mem_drift {
        if cpu_drift && !replaced_cpu && observed_cpu.is_none() {
            out_lines.push(format!("cpu: {}", rec.max_cpus));
        }
        if mem_drift && !replaced_mem && observed_mem_gib.is_none() {
            out_lines.push(format!("memory: {max_mem_gib}"));
        }

        let updated = out_lines.join("\n") + "\n";
        let remediation =
            build_and_maybe_apply(path, &raw, &updated, apply_fixes, dry_run, applied_fixes)?;
        findings.push(AuditFinding {
            id: "macos.colima.vm_caps".to_string(),
            category: "container".to_string(),
            severity: AuditSeverity::Warn,
            current_value,
            recommended_value,
            message: "Colima VM CPU/memory settings are uncapped or oversized".to_string(),
            remediation: Some(remediation),
        });
    } else {
        findings.push(AuditFinding {
            id: "macos.colima.vm_caps".to_string(),
            category: "container".to_string(),
            severity: AuditSeverity::Ok,
            current_value,
            recommended_value,
            message: "Colima VM limits are within recommended bounds".to_string(),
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
    let target_str = path.display().to_string();
    let diff = build_unified_diff(&target_str, Some(before), after);
    let remediation = AuditRemediation {
        target_path: target_str.clone(),
        diff: diff.clone(),
        desired_content: after.to_string(),
    };

    if apply_fixes && !dry_run && !diff.is_empty() {
        let backup_path = path.with_extension("bak");
        let _ = fs::write(&backup_path, before);
        fs::write(path, after).map_err(|source| CoreError::Io {
            path: target_str.clone(),
            source,
        })?;
        applied_fixes.push(AppliedFix {
            target_path: target_str,
            backup_path: Some(backup_path.display().to_string()),
            applied: true,
        });
    }
    Ok(remediation)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audits_docker_desktop_orbstack_and_colima_fixtures_with_dry_run_diffs() {
        let dir = tempfile::tempdir().expect("tempdir");
        let docker_json = dir.path().join("settings-store.json");
        let orb_json = dir.path().join("docker.json");
        let colima_yaml = dir.path().join("colima.yaml");

        fs::write(
            &docker_json,
            r#"{"memoryMiB": 24576, "swapMiB": 8192, "cpus": 12}"#,
        )
        .unwrap();
        fs::write(&orb_json, r#"{"memory_mib": 32768, "cpu_count": 10}"#).unwrap();
        fs::write(&colima_yaml, "cpu: 10\nmemory: 24\ndisk: 100\n").unwrap();

        let roots = MacOsAuditRoots {
            home_dir: dir.path().to_path_buf(),
            docker_desktop_settings_store: Some(docker_json.clone()),
            docker_desktop_settings: None,
            orbstack_config: Some(orb_json.clone()),
            colima_yaml: Some(colima_yaml.clone()),
        };
        let hw = HostHardware {
            ram_bytes: 16 * 1024 * 1024 * 1024,
            cpu_cores: 8,
        };

        let report = run_macos_container_audit(&roots, &hw, true, true).expect("dry-run audit");
        assert_eq!(report.warn_count, 3);
        assert!(report.applied_fixes.is_empty(), "dry-run must not mutate");
        assert!(report.findings[0]
            .remediation
            .as_ref()
            .unwrap()
            .diff
            .contains("8192"));
        assert!(report.findings[2]
            .remediation
            .as_ref()
            .unwrap()
            .diff
            .contains("memory: 8"));

        let applied = run_macos_container_audit(&roots, &hw, true, false).expect("apply audit");
        assert_eq!(applied.applied_fixes.len(), 3);

        let second = run_macos_container_audit(&roots, &hw, false, true).expect("re-audit");
        assert_eq!(second.warn_count, 0);
        assert_eq!(second.ok_count, 3);
    }
}

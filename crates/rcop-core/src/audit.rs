//! OS and toolchain drift audit types and unified diff generator (PRD Section 7, Pillar 6A).

use serde::{Deserialize, Serialize};

/// Severity of a drift audit finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum AuditSeverity {
    Ok,
    Warn,
    Critical,
}

/// Unified diff and target file payload for an idempotent `--dry-run` / `--fix` remediation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditRemediation {
    pub target_path: String,
    pub diff: String,
    #[serde(skip_serializing)]
    pub desired_content: String,
}

/// Single check result in `rcop audit --json` (schema v1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditFinding {
    pub id: String,
    pub category: String,
    pub severity: AuditSeverity,
    pub current_value: String,
    pub recommended_value: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remediation: Option<AuditRemediation>,
}

/// Summary of `--fix` actions applied (or previewed in `--dry-run`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppliedFix {
    pub target_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backup_path: Option<String>,
    pub applied: bool,
}

/// Schema v1 JSON report for `rcop audit [--fix] [--dry-run] [--json]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditReport {
    pub schema_version: u32,
    pub dry_run: bool,
    pub critical_count: usize,
    pub warn_count: usize,
    pub ok_count: usize,
    pub findings: Vec<AuditFinding>,
    pub applied_fixes: Vec<AppliedFix>,
}

/// Computes a simple, deterministic unified diff between `existing` (if any) and `desired`.
pub fn build_unified_diff(target_path: &str, existing: Option<&str>, desired: &str) -> String {
    let old_text = existing.unwrap_or("");
    if old_text == desired {
        return String::new();
    }
    let mut out = String::new();
    out.push_str(&format!("--- a{target_path}\n"));
    out.push_str(&format!("+++ b{target_path}\n"));
    let old_lines: Vec<&str> = if old_text.is_empty() {
        Vec::new()
    } else {
        old_text.lines().collect()
    };
    let new_lines: Vec<&str> = desired.lines().collect();
    out.push_str(&format!(
        "@@ -1,{} +1,{} @@\n",
        old_lines.len(),
        new_lines.len()
    ));
    for l in old_lines {
        out.push_str(&format!("-{l}\n"));
    }
    for l in new_lines {
        out.push_str(&format!("+{l}\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unified_diff_is_empty_when_content_matches() {
        assert_eq!(
            build_unified_diff("/etc/foo.conf", Some("a=1\n"), "a=1\n"),
            ""
        );
        let diff = build_unified_diff("/etc/foo.conf", None, "a=1\n");
        assert!(diff.contains("+a=1"));
        assert!(diff.contains("--- a/etc/foo.conf"));
    }
}

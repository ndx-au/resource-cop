//! `systemd-oomd` journal post-mortem reader.

use std::process::Command;

use serde::{Deserialize, Serialize};

/// Parsed `systemd-oomd` kill/action event from `journalctl -u systemd-oomd -o json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OomdKillEvent {
    pub timestamp_usec: u64,
    pub unit: String,
    pub cgroup: Option<String>,
    pub message: String,
}

/// Parses newline-delimited JSON records emitted by `journalctl -u systemd-oomd -o json`.
pub fn parse_oomd_journal_json_lines(jsonl: &str) -> Vec<OomdKillEvent> {
    let mut events = Vec::new();
    for line in jsonl.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) else {
            continue;
        };
        let message = val
            .get("MESSAGE")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if message.is_empty() {
            continue;
        }
        let lower = message.to_ascii_lowercase();
        if !lower.contains("killed") && !lower.contains("oomd") && !lower.contains("reclaim") {
            continue;
        }

        let timestamp_usec = val
            .get("__REALTIME_TIMESTAMP")
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);

        let unit = val
            .get("UNIT")
            .or_else(|| val.get("_SYSTEMD_UNIT"))
            .and_then(|v| v.as_str())
            .unwrap_or("systemd-oomd.service")
            .to_string();

        let cgroup = val
            .get("CGROUP")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        events.push(OomdKillEvent {
            timestamp_usec,
            unit,
            cgroup,
            message,
        });
    }
    events
}

/// Queries `journalctl -u systemd-oomd -o json` with a bounded line and time window.
///
/// Returns an empty list cleanly if `journalctl` is absent or no matching records exist.
pub fn read_recent_oomd_events(since_minutes: u32, max_lines: usize) -> Vec<OomdKillEvent> {
    let max_lines = max_lines.clamp(1, 500);
    let since_arg = format!("{since_minutes} min ago");
    let output = Command::new("journalctl")
        .args([
            "-u",
            "systemd-oomd",
            "-o",
            "json",
            "--no-pager",
            "-n",
            &max_lines.to_string(),
            "--since",
            &since_arg,
        ])
        .output();

    let Ok(out) = output else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    parse_oomd_journal_json_lines(&stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_representative_systemd_oomd_journal_json_records() {
        let fixture = r#"{"__REALTIME_TIMESTAMP":"1700000000123456","_SYSTEMD_UNIT":"systemd-oomd.service","CGROUP":"/user.slice/user-1000.slice/app.scope","MESSAGE":"Killed /user.slice/user-1000.slice/app.scope due to memory pressure for /user.slice/user-1000.slice being 95.12% > 50.00% for > 20s"}
{"__REALTIME_TIMESTAMP":"1700000001000000","_SYSTEMD_UNIT":"systemd-oomd.service","MESSAGE":"Unrelated debug line"}
"#;
        let events = parse_oomd_journal_json_lines(fixture);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].timestamp_usec, 1_700_000_000_123_456);
        assert_eq!(events[0].unit, "systemd-oomd.service");
        assert_eq!(
            events[0].cgroup.as_deref(),
            Some("/user.slice/user-1000.slice/app.scope")
        );
        assert!(events[0].message.contains("Killed"));
    }

    #[test]
    fn empty_or_missing_journal_returns_empty_cleanly() {
        assert!(parse_oomd_journal_json_lines("").is_empty());
        let _ = read_recent_oomd_events(5, 20);
    }
}

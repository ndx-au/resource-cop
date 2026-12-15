//! Versioned read-only snapshot for local consumers.
//!
//! This document is not the NDU mesh summary. Mesh export stays out of this
//! contract. Missing observations are JSON null. The label `normal` is never
//! used as a stand-in for a missing sample.

use crate::BudgetDecision;
use rcop_core::{GovernorLevel, PlatformCapabilities};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Document schema published in `docs/contracts/snapshot-v1.json`.
pub const SNAPSHOT_SCHEMA_VERSION: u32 = 1;

/// Age at or below this mark is fresh. Matches the shipped observation mark.
pub const FRESH_MAX_MS: u64 = 30_000;

/// Age at or below this mark, and above [`FRESH_MAX_MS`], is stale.
/// Matches the pinned mesh expiry bound. Above it, the sample is expired.
pub const STALE_MAX_MS: u64 = 60_000;

/// Live journal export cap. The 1,000-event series is a separate fixture.
pub const LIVE_JOURNAL_CAPACITY: u64 = 256;

/// Whether a daemon answered the snapshot read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Availability {
    Online,
    Offline,
}

/// Sample age class. `unknown` is only used with a null age.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Freshness {
    Fresh,
    Stale,
    Expired,
    Unknown,
}

/// Governor level as a stable label. This is not a pressure stand-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GovernorLabel {
    L0Healthy,
    L1Advisory,
    L2Containment,
    L3SurgicalEmergency,
}

/// PSI `some avg10` band. The word `normal` is intentionally absent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PressureLabel {
    BelowAdvisory,
    Advisory,
    Containment,
    Emergency,
}

/// Boolean capability flags. Mechanism strings are omitted because they carry paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotCapabilities {
    pub platform: String,
    pub psi_epoll: bool,
    pub cgroup_memory_pressure: bool,
    pub memory_hard_cap: bool,
    pub memory_soft_throttle: bool,
    pub cpu_quota: bool,
    pub cpu_weight: bool,
    pub io_weight: bool,
    pub nice: bool,
    pub ionice: bool,
    pub cgroup_freeze: bool,
    pub process_group_signal: bool,
    pub dedicated_slice: bool,
    pub vm_config_audit: bool,
    pub statvfs_available: bool,
    pub open_fd_check: bool,
    pub status_notifier_item: bool,
    pub menu_bar: bool,
    pub notification_area: bool,
}

impl From<&PlatformCapabilities> for SnapshotCapabilities {
    fn from(caps: &PlatformCapabilities) -> Self {
        Self {
            platform: caps.platform.clone(),
            psi_epoll: caps.pressure_signals.psi_epoll,
            cgroup_memory_pressure: caps.pressure_signals.cgroup_memory_pressure,
            memory_hard_cap: caps.memory_caps.hard_cap,
            memory_soft_throttle: caps.memory_caps.soft_throttle,
            cpu_quota: caps.cpu_io_restraint.cpu_quota,
            cpu_weight: caps.cpu_io_restraint.cpu_weight,
            io_weight: caps.cpu_io_restraint.io_weight,
            nice: caps.cpu_io_restraint.nice,
            ionice: caps.cpu_io_restraint.ionice,
            cgroup_freeze: caps.freeze_thaw.cgroup_freeze,
            process_group_signal: caps.freeze_thaw.process_group_signal,
            dedicated_slice: caps.container_caps.dedicated_slice,
            vm_config_audit: caps.container_caps.vm_config_audit,
            statvfs_available: caps.tmpfs_monitoring.statvfs_available,
            open_fd_check: caps.tmpfs_monitoring.open_fd_check,
            status_notifier_item: caps.tray_support.status_notifier_item,
            menu_bar: caps.tray_support.menu_bar,
            notification_area: caps.tray_support.notification_area,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotPressure {
    pub governor: GovernorLabel,
    pub memory: Option<PressureLabel>,
    pub io: Option<PressureLabel>,
}

/// Counts and byte totals. Lease identifiers are not included.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotCapacity {
    pub build_slots: u64,
    pub build_slots_used: u64,
    pub startup_slots: u64,
    pub startup_slots_used: u64,
    pub lease_count: u64,
    pub reserved_bytes: u64,
    pub available_ram_bytes: Option<u64>,
    pub available_disk_bytes: Option<u64>,
}

/// Admission explanation. Reason codes and a retry delay only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotAdmission {
    pub decision: BudgetDecision,
    pub reasons: Vec<String>,
    pub retry_ms: u64,
}

/// Bounded live-journal coverage. Raw records are not included.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotJournal {
    pub capacity: u64,
    pub retained: u64,
    pub dropped: u64,
    pub saved: u64,
    pub samples: u64,
    pub truncated: bool,
    pub omitted: u64,
}

/// Schema v1 snapshot printed by `rcop snapshot --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotDocument {
    pub schema_version: u32,
    pub availability: Availability,
    pub freshness: Freshness,
    pub sample_age_ms: Option<u64>,
    pub capabilities: Option<SnapshotCapabilities>,
    pub pressure: Option<SnapshotPressure>,
    pub capacity: Option<SnapshotCapacity>,
    pub admission: Option<SnapshotAdmission>,
    pub journal: Option<SnapshotJournal>,
}

/// Optional clock override for a snapshot read. Production callers omit it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub as_of_unix_ms: Option<u64>,
}

/// Intact export size and the sequence high-water of observed history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JournalParts {
    pub retained: u64,
    pub observed: u64,
    pub dropped: u64,
    pub saved: u64,
    pub samples: u64,
}

/// Observations the daemon already holds. The snapshot read does not collect new ones.
#[derive(Debug, Clone)]
pub struct SnapshotParts {
    pub capabilities: PlatformCapabilities,
    pub governor: GovernorLevel,
    pub sampled_unix_ms: Option<u64>,
    pub as_of_unix_ms: u64,
    pub memory_some_avg10: Option<f64>,
    pub io_some_avg10: Option<f64>,
    pub build_slots: u64,
    pub build_slots_used: u64,
    pub startup_slots: u64,
    pub startup_slots_used: u64,
    pub lease_count: u64,
    pub reserved_bytes: u64,
    pub available_ram_bytes: Option<u64>,
    pub available_disk_bytes: Option<u64>,
    pub decision: BudgetDecision,
    pub reasons: Vec<String>,
    pub retry_ms: u64,
    pub journal: Option<JournalParts>,
}

/// Classifies a sample age. `None` is unknown, never age zero.
pub fn freshness_for(age: Option<u64>) -> Freshness {
    match age {
        None => Freshness::Unknown,
        Some(age) if age <= FRESH_MAX_MS => Freshness::Fresh,
        Some(age) if age <= STALE_MAX_MS => Freshness::Stale,
        Some(_) => Freshness::Expired,
    }
}

/// Same comparison used for the passing boundaries and the known-bad controls.
pub fn check_freshness(age: Option<u64>, reported: Freshness) -> Result<(), String> {
    let expected = freshness_for(age);
    if reported == expected {
        Ok(())
    } else {
        Err(format!(
            "age {age:?} classifies as {expected:?}, reported {reported:?}"
        ))
    }
}

pub fn governor_label(level: GovernorLevel) -> GovernorLabel {
    match level {
        GovernorLevel::L0Healthy => GovernorLabel::L0Healthy,
        GovernorLevel::L1Advisory => GovernorLabel::L1Advisory,
        GovernorLevel::L2Containment => GovernorLabel::L2Containment,
        GovernorLevel::L3SurgicalEmergency => GovernorLabel::L3SurgicalEmergency,
    }
}

/// Maps PSI `some avg10` onto a band. Non-finite and missing samples stay null.
pub fn pressure_label(avg10: Option<f64>) -> Option<PressureLabel> {
    let avg = avg10.filter(|value| value.is_finite())?;
    Some(if avg < 5.0 {
        PressureLabel::BelowAdvisory
    } else if avg < 20.0 {
        PressureLabel::Advisory
    } else if avg < 45.0 {
        PressureLabel::Containment
    } else {
        PressureLabel::Emergency
    })
}

/// Live export. `observed` is the sequence high-water. Records above the cap are omitted.
pub fn journal_coverage(parts: JournalParts) -> SnapshotJournal {
    let retained = parts.retained.min(LIVE_JOURNAL_CAPACITY);
    let omitted = parts.observed.saturating_sub(retained);
    SnapshotJournal {
        capacity: LIVE_JOURNAL_CAPACITY,
        retained,
        dropped: parts.dropped,
        saved: parts.saved,
        samples: parts.samples,
        truncated: omitted > 0,
        omitted,
    }
}

/// Unreachable daemon. Platform fields stay null rather than looking healthy.
pub fn offline_snapshot() -> SnapshotDocument {
    SnapshotDocument {
        schema_version: SNAPSHOT_SCHEMA_VERSION,
        availability: Availability::Offline,
        freshness: Freshness::Unknown,
        sample_age_ms: None,
        capabilities: None,
        pressure: None,
        capacity: None,
        admission: None,
        journal: None,
    }
}

/// Builds an online document from observations the caller already has.
pub fn assemble(parts: &SnapshotParts) -> Result<SnapshotDocument, String> {
    let sample_age_ms = parts
        .sampled_unix_ms
        .map(|sampled| parts.as_of_unix_ms.saturating_sub(sampled));
    let freshness = freshness_for(sample_age_ms);
    let mut capabilities = SnapshotCapabilities::from(&parts.capabilities);
    if !is_label(&capabilities.platform) {
        capabilities.platform = "unspecified".to_string();
    }
    let reasons = parts
        .reasons
        .iter()
        .filter(|reason| is_label(reason))
        .cloned()
        .collect();
    let journal = parts.journal.map(journal_coverage);
    let doc = SnapshotDocument {
        schema_version: SNAPSHOT_SCHEMA_VERSION,
        availability: Availability::Online,
        freshness,
        sample_age_ms,
        capabilities: Some(capabilities),
        pressure: Some(SnapshotPressure {
            governor: governor_label(parts.governor),
            memory: pressure_label(parts.memory_some_avg10),
            io: pressure_label(parts.io_some_avg10),
        }),
        capacity: Some(SnapshotCapacity {
            build_slots: parts.build_slots,
            build_slots_used: parts.build_slots_used,
            startup_slots: parts.startup_slots,
            startup_slots_used: parts.startup_slots_used,
            lease_count: parts.lease_count,
            reserved_bytes: parts.reserved_bytes,
            available_ram_bytes: parts.available_ram_bytes,
            available_disk_bytes: parts.available_disk_bytes,
        }),
        admission: Some(SnapshotAdmission {
            decision: parts.decision,
            reasons,
            retry_ms: parts.retry_ms,
        }),
        journal,
    };
    validate_snapshot(&doc)?;
    Ok(doc)
}

/// Exit status for a schema-valid snapshot. Budget codes 2 and 3 are not reused.
pub fn snapshot_exit_code(doc: &SnapshotDocument) -> u8 {
    if validate_snapshot(doc).is_ok() {
        0
    } else {
        1
    }
}

pub fn validate_snapshot_value(value: &Value) -> Result<(), String> {
    let doc: SnapshotDocument =
        serde_json::from_value(value.clone()).map_err(|err| err.to_string())?;
    validate_snapshot(&doc)
}

pub fn validate_snapshot(doc: &SnapshotDocument) -> Result<(), String> {
    if doc.schema_version != SNAPSHOT_SCHEMA_VERSION {
        return Err(format!(
            "unsupported schema_version {} (expected {SNAPSHOT_SCHEMA_VERSION})",
            doc.schema_version
        ));
    }
    let value = serde_json::to_value(doc).map_err(|err| err.to_string())?;
    reject_sensitive(&value)?;
    match (doc.freshness, doc.sample_age_ms) {
        (Freshness::Unknown, None) => {}
        (Freshness::Fresh, Some(age)) if age <= FRESH_MAX_MS => {}
        (Freshness::Stale, Some(age)) if (FRESH_MAX_MS + 1..=STALE_MAX_MS).contains(&age) => {}
        (Freshness::Expired, Some(age)) if age > STALE_MAX_MS => {}
        (Freshness::Unknown, Some(0)) => {
            return Err("missing sample encoded as age 0".into());
        }
        (freshness, age) => {
            return Err(format!(
                "freshness {freshness:?} does not match sample_age_ms {age:?}"
            ));
        }
    }
    if doc.availability == Availability::Offline {
        if doc.freshness != Freshness::Unknown || doc.sample_age_ms.is_some() {
            return Err("offline snapshot requires unknown freshness and a null age".into());
        }
        if doc.capabilities.is_some()
            || doc.pressure.is_some()
            || doc.capacity.is_some()
            || doc.admission.is_some()
            || doc.journal.is_some()
        {
            return Err(
                "offline snapshot requires null capabilities, pressure, capacity, admission, and journal"
                    .into(),
            );
        }
        return Ok(());
    }
    let capabilities = doc
        .capabilities
        .as_ref()
        .ok_or("online snapshot requires capabilities")?;
    if !is_label(&capabilities.platform) {
        return Err("capability platform is not a label".into());
    }
    doc.pressure
        .as_ref()
        .ok_or("online snapshot requires pressure")?;
    doc.capacity
        .as_ref()
        .ok_or("online snapshot requires capacity")?;
    let admission = doc
        .admission
        .as_ref()
        .ok_or("online snapshot requires admission")?;
    if admission.reasons.iter().any(|reason| !is_label(reason)) {
        return Err("admission reasons must be reason codes".into());
    }
    if let Some(journal) = &doc.journal {
        if journal.capacity != LIVE_JOURNAL_CAPACITY {
            return Err(format!(
                "live journal capacity is {LIVE_JOURNAL_CAPACITY}, got {}",
                journal.capacity
            ));
        }
        if journal.retained > LIVE_JOURNAL_CAPACITY || journal.retained == 1_000 {
            return Err(format!(
                "live journal retained {} exceeds the export cap",
                journal.retained
            ));
        }
        if journal.truncated != (journal.omitted > 0) {
            return Err("journal truncated flag does not match omitted".into());
        }
    }
    Ok(())
}

fn is_label(value: &str) -> bool {
    !value.is_empty()
        && value != "normal"
        && value.len() <= 64
        && !value.contains("ls_")
        && !value.starts_with("startup")
        && !value.bytes().all(|byte| byte.is_ascii_digit())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

fn reject_sensitive(value: &Value) -> Result<(), String> {
    match value {
        Value::String(text) => {
            if text == "normal" {
                return Err("label normal is not a snapshot observation".into());
            }
            if text.contains('/') || text.contains('\\') || text.contains(':') || text.contains('@')
            {
                return Err("snapshot contains a path, address, or lease marker".into());
            }
            if text.contains("ls_") || text.starts_with("startup:") {
                return Err("snapshot contains a lease id".into());
            }
            Ok(())
        }
        Value::Array(items) => {
            for item in items {
                reject_sensitive(item)?;
            }
            Ok(())
        }
        Value::Object(map) => {
            for (key, child) in map {
                if matches!(
                    key.as_str(),
                    "pid"
                        | "pids"
                        | "hostname"
                        | "host"
                        | "address"
                        | "argv"
                        | "env"
                        | "path"
                        | "paths"
                        | "lease_id"
                        | "lease_ids"
                        | "frame"
                        | "workloads"
                        | "body"
                ) {
                    return Err(format!("snapshot contains forbidden key {key}"));
                }
                reject_sensitive(child)?;
            }
            Ok(())
        }
        Value::Number(number) => {
            if number.as_u64().is_none() && number.as_i64().is_none() {
                return Err(format!("non-integer number {number}"));
            }
            Ok(())
        }
        Value::Null | Value::Bool(_) => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BudgetDecision;
    use rcop_core::{
        ContainerCapability, CpuIoCapability, FreezeCapability, MemoryCapCapability,
        PressureSignalCapability, TmpfsCapability, TrayCapability,
    };
    use serde_json::json;

    fn capabilities() -> PlatformCapabilities {
        PlatformCapabilities {
            platform: "linux".into(),
            pressure_signals: PressureSignalCapability {
                psi_epoll: true,
                cgroup_memory_pressure: true,
                mechanism: "omitted from the snapshot".into(),
            },
            memory_caps: MemoryCapCapability {
                hard_cap: true,
                soft_throttle: true,
                mechanism: "omitted".into(),
            },
            cpu_io_restraint: CpuIoCapability {
                cpu_quota: true,
                cpu_weight: true,
                io_weight: true,
                nice: true,
                ionice: true,
                mechanism: "omitted".into(),
            },
            freeze_thaw: FreezeCapability {
                cgroup_freeze: true,
                process_group_signal: true,
                mechanism: "omitted".into(),
            },
            container_caps: ContainerCapability {
                dedicated_slice: true,
                vm_config_audit: false,
                mechanism: "omitted".into(),
            },
            tmpfs_monitoring: TmpfsCapability {
                statvfs_available: true,
                open_fd_check: true,
                mechanism: "omitted".into(),
            },
            tray_support: TrayCapability {
                status_notifier_item: true,
                menu_bar: false,
                notification_area: false,
                mechanism: "omitted".into(),
            },
        }
    }

    fn parts(age: u64, journal: Option<JournalParts>) -> SnapshotParts {
        SnapshotParts {
            capabilities: capabilities(),
            governor: GovernorLevel::L0Healthy,
            sampled_unix_ms: Some(1_000_000),
            as_of_unix_ms: 1_000_000 + age,
            memory_some_avg10: Some(1.0),
            io_some_avg10: Some(1.0),
            build_slots: 2,
            build_slots_used: 0,
            startup_slots: 1,
            startup_slots_used: 0,
            lease_count: 0,
            reserved_bytes: 0,
            available_ram_bytes: Some(8 << 30),
            available_disk_bytes: Some(100 << 30),
            decision: BudgetDecision::Allow,
            reasons: vec!["io_clear".into()],
            retry_ms: 0,
            journal,
        }
    }

    #[test]
    fn freshness_boundaries_and_known_bad_classification() {
        assert_eq!(freshness_for(Some(0)), Freshness::Fresh);
        assert_eq!(freshness_for(Some(FRESH_MAX_MS)), Freshness::Fresh);
        assert_eq!(freshness_for(Some(FRESH_MAX_MS + 1)), Freshness::Stale);
        assert_eq!(freshness_for(Some(STALE_MAX_MS)), Freshness::Stale);
        assert_eq!(freshness_for(Some(STALE_MAX_MS + 1)), Freshness::Expired);
        assert_eq!(freshness_for(None), Freshness::Unknown);

        assert!(check_freshness(Some(FRESH_MAX_MS + 1), Freshness::Stale).is_ok());
        let known_bad = check_freshness(Some(FRESH_MAX_MS + 1), Freshness::Fresh)
            .expect_err("age 30001 marked fresh");
        assert!(known_bad.contains("Stale"));
        let missing =
            check_freshness(None, Freshness::Fresh).expect_err("missing age marked fresh");
        assert!(missing.contains("Unknown"));
    }

    #[test]
    fn journal_cap_does_not_report_the_fixture_length() {
        let exact = journal_coverage(JournalParts {
            retained: 256,
            observed: 256,
            dropped: 0,
            saved: 256,
            samples: 256,
        });
        assert_eq!(exact.capacity, 256);
        assert_eq!(exact.retained, 256);
        assert!(!exact.truncated);
        assert_eq!(exact.omitted, 0);

        let longer = journal_coverage(JournalParts {
            retained: 1_000,
            observed: 1_000,
            dropped: 0,
            saved: 1_000,
            samples: 1_000,
        });
        assert_eq!(longer.retained, 256);
        assert!(longer.truncated);
        assert_eq!(longer.omitted, 744);
        assert_ne!(longer.retained, 1_000);
    }

    #[test]
    fn published_fresh_example_matches_schema_and_known_bad_cases_fail() {
        let schema: Value =
            serde_json::from_str(include_str!("../../../docs/contracts/snapshot-v1.json")).unwrap();
        let required: Vec<_> = schema["required"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item.as_str().unwrap())
            .collect();
        assert_eq!(
            required,
            [
                "schema_version",
                "availability",
                "freshness",
                "sample_age_ms",
                "capabilities",
                "pressure",
                "capacity",
                "admission",
                "journal"
            ]
        );

        let example: Value = serde_json::from_str(include_str!(
            "../../../docs/contracts/examples/snapshot-fresh.json"
        ))
        .unwrap();
        validate_snapshot_value(&example).expect("fresh example");
        assert_eq!(
            snapshot_exit_code(&serde_json::from_value(example.clone()).unwrap()),
            0
        );
        assert_ne!(BudgetDecision::AllowConstrained.exit_code(), 0);
        assert_eq!(BudgetDecision::Deny.exit_code(), 3);
        assert_ne!(snapshot_exit_code(&offline_snapshot()), 3);

        let mut unknown_version = example.clone();
        unknown_version["schema_version"] = json!(99);
        assert!(validate_snapshot_value(&unknown_version)
            .unwrap_err()
            .contains("schema_version"));

        let mut fractional = example.clone();
        fractional["sample_age_ms"] = json!(1.5);
        let fractional_err = validate_snapshot_value(&fractional).unwrap_err();
        assert!(
            fractional_err.contains("floating") || fractional_err.contains("u64"),
            "{fractional_err}"
        );

        let mut missing_as_zero = example.clone();
        missing_as_zero["freshness"] = json!("unknown");
        missing_as_zero["sample_age_ms"] = json!(0);
        assert!(validate_snapshot_value(&missing_as_zero)
            .unwrap_err()
            .contains("age 0"));

        let mut retained_fixture = example.clone();
        retained_fixture["journal"]["retained"] = json!(1000);
        retained_fixture["journal"]["truncated"] = json!(true);
        retained_fixture["journal"]["omitted"] = json!(744);
        assert!(validate_snapshot_value(&retained_fixture)
            .unwrap_err()
            .contains("retained"));

        let mut with_path = example.clone();
        with_path["capabilities"]["platform"] = json!("/var/lib/resource-cop");
        assert!(validate_snapshot_value(&with_path)
            .unwrap_err()
            .contains("path"));

        let mut with_pid = example.clone();
        with_pid["pid"] = json!(4242);
        assert!(validate_snapshot_value(&with_pid)
            .unwrap_err()
            .to_lowercase()
            .contains("pid"));

        let mut with_lease = example.clone();
        with_lease["admission"]["reasons"] = json!(["ls_00ab_4242"]);
        assert!(validate_snapshot_value(&with_lease)
            .unwrap_err()
            .contains("lease"));

        let mut normal = offline_value();
        normal["pressure"] = json!("normal");
        normal["sample_age_ms"] = json!(0);
        let normal_err = validate_snapshot_value(&normal).unwrap_err();
        assert!(
            normal_err.contains("normal")
                || normal_err.contains("offline")
                || normal_err.contains("age"),
            "{normal_err}"
        );

        let mesh: Value = serde_json::from_str(include_str!(
            "../../../docs/contracts/negative/ndu-mesh-summary-09d0941.json"
        ))
        .unwrap();
        assert!(validate_snapshot_value(&mesh).is_err());
    }

    fn offline_value() -> Value {
        serde_json::to_value(offline_snapshot()).unwrap()
    }

    #[test]
    fn offline_document_is_null_rather_than_healthy() {
        let doc = offline_snapshot();
        assert_eq!(snapshot_exit_code(&doc), 0);
        let value = serde_json::to_value(&doc).unwrap();
        assert_eq!(value["availability"], "offline");
        assert_eq!(value["freshness"], "unknown");
        assert!(value["sample_age_ms"].is_null());
        assert!(value["capabilities"].is_null());
        assert!(value["pressure"].is_null());
        assert!(value["capacity"].is_null());
        assert!(value["admission"].is_null());
        assert!(value["journal"].is_null());
        validate_snapshot_value(&value).unwrap();
    }

    #[test]
    fn assemble_covers_boundary_ages_without_using_normal() {
        for age in [
            FRESH_MAX_MS,
            FRESH_MAX_MS + 1,
            STALE_MAX_MS,
            STALE_MAX_MS + 1,
        ] {
            let doc = assemble(&parts(
                age,
                Some(JournalParts {
                    retained: 4,
                    observed: 4,
                    dropped: 0,
                    saved: 4,
                    samples: 4,
                }),
            ))
            .unwrap();
            assert_eq!(doc.sample_age_ms, Some(age));
            assert_eq!(doc.freshness, freshness_for(Some(age)));
            assert_eq!(snapshot_exit_code(&doc), 0);
            let encoded = serde_json::to_string(&doc).unwrap();
            assert!(!encoded.contains("normal"));
            assert!(!encoded.contains('/'));
        }

        let mut unsampled = parts(0, None);
        unsampled.sampled_unix_ms = None;
        unsampled.memory_some_avg10 = None;
        unsampled.io_some_avg10 = None;
        unsampled.available_ram_bytes = None;
        unsampled.available_disk_bytes = None;
        let doc = assemble(&unsampled).unwrap();
        assert_eq!(doc.freshness, Freshness::Unknown);
        assert_eq!(doc.sample_age_ms, None);
        assert!(doc.pressure.unwrap().memory.is_none());
        assert!(doc.journal.is_none());
    }

    #[test]
    fn nonfinite_age_is_rejected() {
        let raw = r#"{"schema_version":1,"availability":"online","freshness":"fresh","sample_age_ms":NaN}"#;
        assert!(serde_json::from_str::<Value>(raw).is_err());
    }

    #[test]
    fn ops_man_conformance_examples_and_1000_event_fixture_validate() {
        let cases = [
            (
                "fresh",
                include_str!("../../../docs/contracts/examples/snapshot-fresh.json"),
                Availability::Online,
                Freshness::Fresh,
                Some(1_000),
            ),
            (
                "stale",
                include_str!("../../../docs/contracts/examples/snapshot-stale.json"),
                Availability::Online,
                Freshness::Stale,
                Some(30_001),
            ),
            (
                "expired",
                include_str!("../../../docs/contracts/examples/snapshot-expired.json"),
                Availability::Online,
                Freshness::Expired,
                Some(60_001),
            ),
            (
                "offline",
                include_str!("../../../docs/contracts/examples/snapshot-offline.json"),
                Availability::Offline,
                Freshness::Unknown,
                None,
            ),
            (
                "truncated_journal",
                include_str!("../../../docs/contracts/examples/snapshot-truncated-journal.json"),
                Availability::Online,
                Freshness::Fresh,
                Some(1_000),
            ),
        ];
        for (name, raw, avail, fresh, age) in cases {
            let val: Value = serde_json::from_str(raw).expect(name);
            validate_snapshot_value(&val).expect(name);
            let doc: SnapshotDocument = serde_json::from_value(val).expect(name);
            assert_eq!(doc.availability, avail, "{name}");
            assert_eq!(doc.freshness, fresh, "{name}");
            assert_eq!(doc.sample_age_ms, age, "{name}");
            assert_eq!(snapshot_exit_code(&doc), 0, "{name}");
        }

        let full_history: Value = serde_json::from_str(include_str!(
            "../../../docs/contracts/examples/full-history-1000-events.json"
        ))
        .unwrap();
        assert_eq!(full_history["fixture"], "full_history_1000_events");
        assert_eq!(full_history["not_live_journal"], true);
        assert_eq!(full_history["event_count"], 1000);
        assert_eq!(full_history["events"].as_array().unwrap().len(), 1000);
        assert!(validate_snapshot_value(&full_history).is_err());
    }
}

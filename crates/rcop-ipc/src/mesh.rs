//! Passive local mesh summary v1 contract, mapping, and strict redaction validation.
//!
//! Pinned against `ndx-au/ndu` revision `09d0941` (`protocol/README.md`,
//! `protocol/examples/summary.json`) and local synthetic fixtures in
//! `docs/contracts/mesh-summary-v1.json`.
//!
//! Permits only `age_ms`, aggregate `pressure`, `governor_level`, and coarse
//! `capacity` bands. Missing or offline observations map to `null` / `unknown`,
//! never `0` or `normal`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::snapshot::{
    pressure_label, Availability, GovernorLabel, PressureLabel, SnapshotDocument,
};

/// Mesh summary schema version published in `docs/contracts/mesh-summary-v1.json`.
pub const MESH_SUMMARY_SCHEMA_VERSION: u32 = 1;

/// Maximum wire frame size for a single mesh summary payload (16 KiB).
pub const MESH_MAX_FRAME_BYTES: usize = 16 * 1024;

const GIB: u64 = 1024 * 1024 * 1024;
const MIB: u64 = 1024 * 1024;

/// Aggregate pressure band. `normal` is intentionally absent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeshPressureBand {
    BelowAdvisory,
    Advisory,
    Containment,
    Emergency,
    Unknown,
}

impl From<PressureLabel> for MeshPressureBand {
    fn from(label: PressureLabel) -> Self {
        match label {
            PressureLabel::BelowAdvisory => Self::BelowAdvisory,
            PressureLabel::Advisory => Self::Advisory,
            PressureLabel::Containment => Self::Containment,
            PressureLabel::Emergency => Self::Emergency,
        }
    }
}

/// Aggregate governor level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeshGovernorLevel {
    L0Healthy,
    L1Advisory,
    L2Containment,
    L3SurgicalEmergency,
    Unknown,
}

impl From<GovernorLabel> for MeshGovernorLevel {
    fn from(label: GovernorLabel) -> Self {
        match label {
            GovernorLabel::L0Healthy => Self::L0Healthy,
            GovernorLabel::L1Advisory => Self::L1Advisory,
            GovernorLabel::L2Containment => Self::L2Containment,
            GovernorLabel::L3SurgicalEmergency => Self::L3SurgicalEmergency,
        }
    }
}

/// Coarse RAM or disk headroom band (no raw byte counts).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResourceBand {
    Ample,
    Moderate,
    Low,
    Critical,
    Unknown,
}

/// Coarse build concurrency slot band (no lease IDs or raw counts).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuildSlotBand {
    Available,
    Constrained,
    Exhausted,
    Unknown,
}

/// Coarse startup slot availability band.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartupSlotBand {
    Available,
    Busy,
    Unknown,
}

/// Coarse capacity bands exported under `providers.resource-cop.capacity`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeshCapacityBands {
    pub ram: ResourceBand,
    pub disk: ResourceBand,
    pub build_slots: BuildSlotBand,
    pub startup_slot: StartupSlotBand,
}

impl MeshCapacityBands {
    /// Returns all-unknown capacity bands for offline or unsampled states.
    pub fn unknown() -> Self {
        Self {
            ram: ResourceBand::Unknown,
            disk: ResourceBand::Unknown,
            build_slots: BuildSlotBand::Unknown,
            startup_slot: StartupSlotBand::Unknown,
        }
    }
}

/// Strict allowlisted `providers.resource-cop` payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceCopMeshSummary {
    pub age_ms: Option<u64>,
    pub pressure: MeshPressureBand,
    pub governor_level: MeshGovernorLevel,
    pub capacity: MeshCapacityBands,
}

/// Providers map permitting only `resource-cop`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeshProviders {
    #[serde(rename = "resource-cop")]
    pub resource_cop: ResourceCopMeshSummary,
}

/// Versioned local mesh summary v1 envelope aligned with `ndx-au/ndu` `09d0941`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeshSummaryEnvelope {
    pub version: u32,
    pub peer: String,
    pub session: String,
    pub seq: u64,
    pub providers: MeshProviders,
}

/// Validation errors for `mesh-summary-v1`.
#[derive(Debug, Error)]
pub enum MeshValidationError {
    #[error("mesh summary frame exceeded {MESH_MAX_FRAME_BYTES} byte ceiling ({0} bytes)")]
    FrameTooLarge(usize),

    #[error("invalid mesh summary JSON: {0}")]
    InvalidJson(#[from] serde_json::Error),

    #[error("unsupported mesh summary version {0} (expected {MESH_SUMMARY_SCHEMA_VERSION})")]
    UnsupportedVersion(u32),

    #[error("invalid opaque UUID identifier for `{0}`")]
    InvalidIdentifier(&'static str),
}

/// Returns true if `s` is a lowercase canonical UUID (`8-4-4-4-12` hex).
pub fn is_canonical_uuid(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (idx, b) in bytes.iter().enumerate() {
        match idx {
            8 | 13 | 18 | 23 => {
                if *b != b'-' {
                    return false;
                }
            }
            _ => {
                if !matches!(b, b'0'..=b'9' | b'a'..=b'f') {
                    return false;
                }
            }
        }
    }
    true
}

/// Validates a `MeshSummaryEnvelope` struct against contract invariants.
pub fn validate_mesh_summary(doc: &MeshSummaryEnvelope) -> Result<(), MeshValidationError> {
    if doc.version != MESH_SUMMARY_SCHEMA_VERSION {
        return Err(MeshValidationError::UnsupportedVersion(doc.version));
    }
    if !is_canonical_uuid(&doc.peer) {
        return Err(MeshValidationError::InvalidIdentifier("peer"));
    }
    if !is_canonical_uuid(&doc.session) {
        return Err(MeshValidationError::InvalidIdentifier("session"));
    }
    Ok(())
}

/// Validates raw UTF-8/JSON bytes against the 16 KiB frame ceiling and strict v1 contract.
pub fn validate_mesh_summary_bytes(
    bytes: &[u8],
) -> Result<MeshSummaryEnvelope, MeshValidationError> {
    if bytes.len() > MESH_MAX_FRAME_BYTES {
        return Err(MeshValidationError::FrameTooLarge(bytes.len()));
    }
    let doc: MeshSummaryEnvelope = serde_json::from_slice(bytes)?;
    validate_mesh_summary(&doc)?;
    Ok(doc)
}

/// Serializes a validated `MeshSummaryEnvelope` to a compact JSON line (`<= 16 KiB`).
pub fn encode_mesh_summary(doc: &MeshSummaryEnvelope) -> Result<Vec<u8>, MeshValidationError> {
    validate_mesh_summary(doc)?;
    let bytes = serde_json::to_vec(doc)?;
    if bytes.len() > MESH_MAX_FRAME_BYTES {
        return Err(MeshValidationError::FrameTooLarge(bytes.len()));
    }
    Ok(bytes)
}

/// Builds an offline/unknown `MeshSummaryEnvelope` without fabricating healthy values.
pub fn offline_mesh_summary(peer: &str, session: &str, seq: u64) -> MeshSummaryEnvelope {
    MeshSummaryEnvelope {
        version: MESH_SUMMARY_SCHEMA_VERSION,
        peer: peer.to_string(),
        session: session.to_string(),
        seq,
        providers: MeshProviders {
            resource_cop: ResourceCopMeshSummary {
                age_ms: None,
                pressure: MeshPressureBand::Unknown,
                governor_level: MeshGovernorLevel::Unknown,
                capacity: MeshCapacityBands::unknown(),
            },
        },
    }
}

fn classify_ram_band(available_bytes: Option<u64>) -> ResourceBand {
    match available_bytes {
        None => ResourceBand::Unknown,
        Some(b) if b < 512 * MIB => ResourceBand::Critical,
        Some(b) if b < 2 * GIB => ResourceBand::Low,
        Some(b) if b < 8 * GIB => ResourceBand::Moderate,
        Some(_) => ResourceBand::Ample,
    }
}

fn classify_disk_band(available_bytes: Option<u64>) -> ResourceBand {
    match available_bytes {
        None => ResourceBand::Unknown,
        Some(b) if b < GIB => ResourceBand::Critical,
        Some(b) if b < 5 * GIB => ResourceBand::Low,
        Some(b) if b < 20 * GIB => ResourceBand::Moderate,
        Some(_) => ResourceBand::Ample,
    }
}

fn classify_build_slots(total: u64, used: u64) -> BuildSlotBand {
    if total == 0 {
        BuildSlotBand::Unknown
    } else if used >= total {
        BuildSlotBand::Exhausted
    } else if used > 0 {
        BuildSlotBand::Constrained
    } else {
        BuildSlotBand::Available
    }
}

fn classify_startup_slot(total: u64, used: u64) -> StartupSlotBand {
    if total == 0 {
        StartupSlotBand::Unknown
    } else if used >= total {
        StartupSlotBand::Busy
    } else {
        StartupSlotBand::Available
    }
}

/// Monotonic millisecond clock abstraction for deterministic sample-age tracking.
pub trait MonotonicClock: Send + Sync {
    /// Returns the current monotonic timestamp in milliseconds.
    fn now_ms(&self) -> u64;
}

/// Wall/system millisecond clock backed by `SystemTime::now()`.
#[derive(Debug, Default)]
pub struct SystemClock;

impl MonotonicClock for SystemClock {
    fn now_ms(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64
    }
}

/// Deterministic controllable millisecond clock for testing staleness, expiry, and republishing.
#[derive(Debug)]
pub struct ControlledClock {
    now_ms: AtomicU64,
}

impl ControlledClock {
    /// Creates a new controlled clock initialized to `initial_ms`.
    pub fn new(initial_ms: u64) -> Self {
        Self {
            now_ms: AtomicU64::new(initial_ms),
        }
    }

    /// Advances the clock by `delta_ms` milliseconds.
    pub fn advance_ms(&self, delta_ms: u64) -> u64 {
        self.now_ms.fetch_add(delta_ms, Ordering::SeqCst) + delta_ms
    }

    /// Sets the clock to an explicit millisecond timestamp.
    pub fn set_ms(&self, value_ms: u64) {
        self.now_ms.store(value_ms, Ordering::SeqCst);
    }
}

impl MonotonicClock for ControlledClock {
    fn now_ms(&self) -> u64 {
        self.now_ms.load(Ordering::SeqCst)
    }
}

/// Independent per-subsystem PSI pressure classifications (`cpu`, `memory`, `io`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SubsystemPressures {
    pub cpu: Option<PressureLabel>,
    pub memory: Option<PressureLabel>,
    pub io: Option<PressureLabel>,
}

impl SubsystemPressures {
    /// Classifies independent PSI `some avg10` readings. Missing or non-finite values stay `None`.
    pub fn from_psi_avg10(cpu: Option<f64>, memory: Option<f64>, io: Option<f64>) -> Self {
        Self {
            cpu: pressure_label(cpu),
            memory: pressure_label(memory),
            io: pressure_label(io),
        }
    }

    /// Combines available subsystem bands into a single aggregate `MeshPressureBand`.
    /// Returns `Unknown` if no subsystem has a valid sample.
    pub fn aggregate_band(&self) -> MeshPressureBand {
        [self.cpu, self.memory, self.io]
            .into_iter()
            .flatten()
            .map(MeshPressureBand::from)
            .max()
            .unwrap_or(MeshPressureBand::Unknown)
    }
}

/// Cached telemetry sample preserving the original source timestamp across republishing.
#[derive(Debug, Clone, PartialEq)]
pub struct CachedMeshSample {
    pub sampled_at_ms: Option<u64>,
    pub snapshot: SnapshotDocument,
    pub subsystems: Option<SubsystemPressures>,
}

impl CachedMeshSample {
    /// Captures a `SnapshotDocument` at `observed_at_ms`, recovering its original source timestamp.
    pub fn from_snapshot(
        snapshot: SnapshotDocument,
        observed_at_ms: u64,
        subsystems: Option<SubsystemPressures>,
    ) -> Self {
        let sampled_at_ms = if snapshot.availability == Availability::Offline {
            None
        } else {
            snapshot
                .sample_age_ms
                .map(|age| observed_at_ms.saturating_sub(age))
        };
        Self {
            sampled_at_ms,
            snapshot,
            subsystems,
        }
    }

    /// Maps this cached sample at `now_ms` without resetting or fabricating `sampled_at_ms`.
    pub fn to_mesh_summary_at(
        &self,
        now_ms: u64,
        peer: &str,
        session: &str,
        seq: u64,
    ) -> MeshSummaryEnvelope {
        if self.snapshot.availability == Availability::Offline {
            return offline_mesh_summary(peer, session, seq);
        }
        let age_ms = self.sampled_at_ms.map(|s| now_ms.saturating_sub(s));
        map_snapshot_with_overrides(&self.snapshot, age_ms, self.subsystems, peer, session, seq)
    }
}

fn map_snapshot_with_overrides(
    snapshot: &SnapshotDocument,
    age_ms_override: Option<u64>,
    subsystems_override: Option<SubsystemPressures>,
    peer: &str,
    session: &str,
    seq: u64,
) -> MeshSummaryEnvelope {
    if snapshot.availability == Availability::Offline {
        return offline_mesh_summary(peer, session, seq);
    }

    let (pressure, governor_level) = match &snapshot.pressure {
        None => (
            subsystems_override
                .map(|s| s.aggregate_band())
                .unwrap_or(MeshPressureBand::Unknown),
            MeshGovernorLevel::Unknown,
        ),
        Some(p) => {
            let combined = match subsystems_override {
                Some(s) => s.aggregate_band(),
                None => SubsystemPressures {
                    cpu: None,
                    memory: p.memory,
                    io: p.io,
                }
                .aggregate_band(),
            };
            (combined, MeshGovernorLevel::from(p.governor))
        }
    };

    let capacity = match &snapshot.capacity {
        None => MeshCapacityBands::unknown(),
        Some(c) => MeshCapacityBands {
            ram: classify_ram_band(c.available_ram_bytes),
            disk: classify_disk_band(c.available_disk_bytes),
            build_slots: classify_build_slots(c.build_slots, c.build_slots_used),
            startup_slot: classify_startup_slot(c.startup_slots, c.startup_slots_used),
        },
    };

    MeshSummaryEnvelope {
        version: MESH_SUMMARY_SCHEMA_VERSION,
        peer: peer.to_string(),
        session: session.to_string(),
        seq,
        providers: MeshProviders {
            resource_cop: ResourceCopMeshSummary {
                age_ms: age_ms_override,
                pressure,
                governor_level,
                capacity,
            },
        },
    }
}

/// Maps a passive `SnapshotDocument` to a redacted `MeshSummaryEnvelope`.
///
/// Missing or offline observations map to `null` / `unknown`, never `0` or `normal`.
pub fn map_snapshot_to_mesh_summary(
    snapshot: &SnapshotDocument,
    peer: &str,
    session: &str,
    seq: u64,
) -> MeshSummaryEnvelope {
    map_snapshot_with_overrides(snapshot, snapshot.sample_age_ms, None, peer, session, seq)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshot::{offline_snapshot, Freshness, SnapshotCapacity, SnapshotPressure};
    use std::path::Path;

    fn contracts_dir() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/contracts")
    }

    #[test]
    fn valid_mesh_summary_fixtures_pass() {
        let dir = contracts_dir().join("examples");
        for name in [
            "mesh-summary-healthy.json",
            "mesh-summary-pressured.json",
            "mesh-summary-offline.json",
        ] {
            let path = dir.join(name);
            let bytes = std::fs::read(&path).expect("read valid fixture");
            let doc = validate_mesh_summary_bytes(&bytes)
                .unwrap_or_else(|e| panic!("valid fixture {name} failed: {e}"));
            let reencoded = encode_mesh_summary(&doc).expect("re-encode valid fixture");
            assert!(reencoded.len() <= MESH_MAX_FRAME_BYTES);
        }
    }

    #[test]
    fn negative_mesh_summary_fixtures_are_rejected() {
        let dir = contracts_dir().join("negative");
        for name in [
            "mesh-summary-unknown-field.json",
            "mesh-summary-raw-pid-path-lease.json",
            "mesh-summary-hostname-address.json",
            "mesh-summary-remote-control.json",
            "mesh-summary-fabricated-normal.json",
            "mesh-summary-non-finite.txt",
            "mesh-summary-oversized.json",
        ] {
            let path = dir.join(name);
            let bytes = std::fs::read(&path).expect("read negative fixture");
            let res = validate_mesh_summary_bytes(&bytes);
            assert!(
                res.is_err(),
                "negative fixture {name} unexpectedly passed validation"
            );
        }
    }

    #[test]
    fn offline_snapshot_maps_to_unknown_without_fabricating_healthy_values() {
        let snap = offline_snapshot();
        let peer = "7c2a9cb6-8b39-4e58-a69e-b2cb3648d799";
        let session = "e40a491c-ade4-4410-b2c6-244dd561e208";
        let doc = map_snapshot_to_mesh_summary(&snap, peer, session, 1);

        assert_eq!(doc.providers.resource_cop.age_ms, None);
        assert_eq!(
            doc.providers.resource_cop.pressure,
            MeshPressureBand::Unknown
        );
        assert_eq!(
            doc.providers.resource_cop.governor_level,
            MeshGovernorLevel::Unknown
        );
        assert_eq!(
            doc.providers.resource_cop.capacity,
            MeshCapacityBands::unknown()
        );
        let bytes = encode_mesh_summary(&doc).expect("encode offline summary");
        let text = String::from_utf8(bytes).expect("utf8");
        assert!(!text.contains("normal"));
        assert!(!text.contains("below_advisory"));
    }

    #[test]
    fn online_snapshot_maps_bands_and_omits_raw_details() {
        let mut snap = offline_snapshot();
        snap.availability = Availability::Online;
        snap.freshness = Freshness::Fresh;
        snap.sample_age_ms = Some(150);
        snap.pressure = Some(SnapshotPressure {
            governor: GovernorLabel::L2Containment,
            memory: Some(PressureLabel::Advisory),
            io: Some(PressureLabel::Containment),
        });
        snap.capacity = Some(SnapshotCapacity {
            build_slots: 4,
            build_slots_used: 4,
            startup_slots: 1,
            startup_slots_used: 0,
            lease_count: 4,
            reserved_bytes: 123_456_789,
            available_ram_bytes: Some(1024 * MIB),
            available_disk_bytes: Some(30 * GIB),
        });

        let peer = "7c2a9cb6-8b39-4e58-a69e-b2cb3648d799";
        let session = "e40a491c-ade4-4410-b2c6-244dd561e208";
        let doc = map_snapshot_to_mesh_summary(&snap, peer, session, 7);

        assert_eq!(doc.providers.resource_cop.age_ms, Some(150));
        assert_eq!(
            doc.providers.resource_cop.pressure,
            MeshPressureBand::Containment
        );
        assert_eq!(
            doc.providers.resource_cop.governor_level,
            MeshGovernorLevel::L2Containment
        );
        assert_eq!(doc.providers.resource_cop.capacity.ram, ResourceBand::Low);
        assert_eq!(
            doc.providers.resource_cop.capacity.disk,
            ResourceBand::Ample
        );
        assert_eq!(
            doc.providers.resource_cop.capacity.build_slots,
            BuildSlotBand::Exhausted
        );
        assert_eq!(
            doc.providers.resource_cop.capacity.startup_slot,
            StartupSlotBand::Available
        );

        let bytes = encode_mesh_summary(&doc).expect("encode online summary");
        let text = String::from_utf8(bytes).expect("utf8");
        assert!(!text.contains("123456789"));
        assert!(!text.contains("lease_count"));
    }

    #[test]
    fn frame_over_16kib_is_rejected() {
        let oversized = vec![b' '; MESH_MAX_FRAME_BYTES + 1];
        let err = validate_mesh_summary_bytes(&oversized).unwrap_err();
        assert!(matches!(err, MeshValidationError::FrameTooLarge(_)));
    }
}

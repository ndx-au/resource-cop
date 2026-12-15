use std::path::{Path, PathBuf};

use rcop_ipc::mesh::{
    encode_mesh_summary, is_canonical_uuid, validate_mesh_summary_bytes, MeshGovernorLevel,
    MeshPressureBand, MeshValidationError, MESH_MAX_FRAME_BYTES,
};
use rcop_ipc::snapshot::{
    validate_snapshot, Availability, Freshness, SnapshotDocument, FRESH_MAX_MS, STALE_MAX_MS,
};

fn contracts_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/contracts")
}

#[test]
fn pinned_ndu_1a5dc004c_summary_vector_matches_envelope_and_is_self_contained() {
    let path = contracts_dir().join("examples/ndu-1a5dc004c-summary.json");
    let bytes = std::fs::read(&path).expect("read pinned ndu summary vector");
    assert!(bytes.len() <= MESH_MAX_FRAME_BYTES);

    let raw: serde_json::Value = serde_json::from_slice(&bytes).expect("parse ndu summary json");
    assert_eq!(raw["version"].as_u64(), Some(1));
    assert!(is_canonical_uuid(
        raw["peer"].as_str().expect("peer string")
    ));
    assert!(is_canonical_uuid(
        raw["session"].as_str().expect("session string")
    ));
    assert!(raw["seq"].as_u64().is_some());
    assert!(raw["providers"]["resource-cop"].is_object());

    // Strict single-provider resource-cop mesh-summary-v1 validator must reject
    // multi-provider NDU envelopes and the forbidden `"normal"` pressure label.
    assert!(validate_mesh_summary_bytes(&bytes).is_err());
}

#[test]
fn ops_man_p11_passive_mesh_and_snapshot_conformance_vectors_pass_offline() {
    let examples = contracts_dir().join("examples");

    let healthy = validate_mesh_summary_bytes(
        &std::fs::read(examples.join("mesh-summary-healthy.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(healthy.providers.resource_cop.age_ms, Some(200));
    assert_eq!(
        healthy.providers.resource_cop.pressure,
        MeshPressureBand::BelowAdvisory
    );

    // 3+ missed 5s intervals (>= 15_000 ms)
    let stale = validate_mesh_summary_bytes(
        &std::fs::read(examples.join("mesh-summary-stale.json")).unwrap(),
    )
    .unwrap();
    assert!(stale.providers.resource_cop.age_ms.unwrap() >= 15_000);
    assert!(stale.providers.resource_cop.age_ms.unwrap() < STALE_MAX_MS);

    // 12+ missed 5s intervals (> 60_000 ms)
    let expired = validate_mesh_summary_bytes(
        &std::fs::read(examples.join("mesh-summary-expired.json")).unwrap(),
    )
    .unwrap();
    assert!(expired.providers.resource_cop.age_ms.unwrap() > STALE_MAX_MS);

    // Unavailable must be null / unknown, never 0 or below_advisory
    let offline = validate_mesh_summary_bytes(
        &std::fs::read(examples.join("mesh-summary-offline.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(offline.providers.resource_cop.age_ms, None);
    assert_eq!(
        offline.providers.resource_cop.pressure,
        MeshPressureBand::Unknown
    );
    assert_eq!(
        offline.providers.resource_cop.governor_level,
        MeshGovernorLevel::Unknown
    );
    let encoded = encode_mesh_summary(&offline).unwrap();
    assert!(encoded.len() <= MESH_MAX_FRAME_BYTES);

    // Snapshot v1 passive conformance fixtures
    for (file, expected_avail, expected_freshness) in [
        (
            "snapshot-fresh.json",
            Availability::Online,
            Freshness::Fresh,
        ),
        (
            "snapshot-stale.json",
            Availability::Online,
            Freshness::Stale,
        ),
        (
            "snapshot-expired.json",
            Availability::Online,
            Freshness::Expired,
        ),
        (
            "snapshot-offline.json",
            Availability::Offline,
            Freshness::Unknown,
        ),
    ] {
        let doc: SnapshotDocument =
            serde_json::from_slice(&std::fs::read(examples.join(file)).unwrap()).unwrap();
        validate_snapshot(&doc).unwrap();
        assert_eq!(doc.availability, expected_avail);
        assert_eq!(doc.freshness, expected_freshness);
        match expected_freshness {
            Freshness::Fresh => assert!(doc.sample_age_ms.unwrap() <= FRESH_MAX_MS),
            Freshness::Stale => {
                let age = doc.sample_age_ms.unwrap();
                assert!(age > FRESH_MAX_MS && age <= STALE_MAX_MS);
            }
            Freshness::Expired => assert!(doc.sample_age_ms.unwrap() > STALE_MAX_MS),
            Freshness::Unknown => assert_eq!(doc.sample_age_ms, None),
        }
    }
}

#[test]
fn ops_man_p11_negative_vectors_are_rejected() {
    let negative = contracts_dir().join("negative");

    let oversized = std::fs::read(negative.join("mesh-summary-oversized.json")).unwrap();
    assert!(matches!(
        validate_mesh_summary_bytes(&oversized),
        Err(MeshValidationError::FrameTooLarge(_))
    ));

    let unsupported =
        std::fs::read(negative.join("mesh-summary-unsupported-version.json")).unwrap();
    assert!(matches!(
        validate_mesh_summary_bytes(&unsupported),
        Err(MeshValidationError::UnsupportedVersion(2))
    ));

    for name in [
        "mesh-summary-non-finite.txt",
        "mesh-summary-fabricated-normal.json",
        "mesh-summary-raw-pid-path-lease.json",
        "mesh-summary-hostname-address.json",
        "mesh-summary-remote-control.json",
        "mesh-summary-unknown-field.json",
        "ndu-mesh-summary-09d0941.json",
    ] {
        let bytes = std::fs::read(negative.join(name)).unwrap();
        assert!(
            validate_mesh_summary_bytes(&bytes).is_err(),
            "negative vector {name} unexpectedly validated"
        );
    }
}

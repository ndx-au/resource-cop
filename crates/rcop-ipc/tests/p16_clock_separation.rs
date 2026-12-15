use rcop_ipc::mesh::{
    encode_mesh_summary, validate_mesh_summary_bytes, CachedMeshSample, ControlledClock,
    MeshCapacityBands, MeshGovernorLevel, MeshPressureBand, MonotonicClock, SubsystemPressures,
};
use rcop_ipc::snapshot::{
    freshness_for, offline_snapshot, Availability, Freshness, GovernorLabel, PressureLabel,
    SnapshotCapacity, SnapshotPressure,
};

const PEER: &str = "7c2a9cb6-8b39-4e58-a69e-b2cb3648d799";
const SESSION: &str = "e40a491c-ade4-4410-b2c6-244dd561e208";

fn online_snapshot_with_age(age_ms: u64) -> rcop_ipc::snapshot::SnapshotDocument {
    let mut snap = offline_snapshot();
    snap.availability = Availability::Online;
    snap.freshness = freshness_for(Some(age_ms));
    snap.sample_age_ms = Some(age_ms);
    snap.pressure = Some(SnapshotPressure {
        governor: GovernorLabel::L0Healthy,
        memory: Some(PressureLabel::BelowAdvisory),
        io: Some(PressureLabel::BelowAdvisory),
    });
    snap.capacity = Some(SnapshotCapacity {
        build_slots: 4,
        build_slots_used: 0,
        startup_slots: 1,
        startup_slots_used: 0,
        lease_count: 0,
        reserved_bytes: 0,
        available_ram_bytes: Some(16 * 1024 * 1024 * 1024),
        available_disk_bytes: Some(40 * 1024 * 1024 * 1024),
    });
    snap
}

#[test]
fn cpu_memory_and_io_pressures_transition_independently_without_cross_corruption() {
    // Only CPU pressured; memory and I/O unavailable (None) -> must stay None, aggregate = Containment
    let cpu_only = SubsystemPressures::from_psi_avg10(Some(25.0), None, None);
    assert_eq!(cpu_only.cpu, Some(PressureLabel::Containment));
    assert_eq!(cpu_only.memory, None);
    assert_eq!(cpu_only.io, None);
    assert_eq!(cpu_only.aggregate_band(), MeshPressureBand::Containment);

    // Only Memory pressured; CPU calm, I/O NaN (unavailable) -> I/O stays None
    let mem_only = SubsystemPressures::from_psi_avg10(Some(1.0), Some(50.0), Some(f64::NAN));
    assert_eq!(mem_only.cpu, Some(PressureLabel::BelowAdvisory));
    assert_eq!(mem_only.memory, Some(PressureLabel::Emergency));
    assert_eq!(mem_only.io, None);
    assert_eq!(mem_only.aggregate_band(), MeshPressureBand::Emergency);

    // Only I/O pressured; CPU and Memory calm
    let io_only = SubsystemPressures::from_psi_avg10(Some(0.5), Some(1.2), Some(12.0));
    assert_eq!(io_only.cpu, Some(PressureLabel::BelowAdvisory));
    assert_eq!(io_only.memory, Some(PressureLabel::BelowAdvisory));
    assert_eq!(io_only.io, Some(PressureLabel::Advisory));
    assert_eq!(io_only.aggregate_band(), MeshPressureBand::Advisory);

    // All unavailable -> aggregate must be Unknown, never BelowAdvisory
    let all_missing = SubsystemPressures::from_psi_avg10(None, Some(f64::INFINITY), None);
    assert_eq!(all_missing.aggregate_band(), MeshPressureBand::Unknown);
}

#[test]
fn republishing_unchanged_sample_advances_age_monotonically_without_reset() {
    let clock = ControlledClock::new(1_000_000);
    let snap = online_snapshot_with_age(250);
    let subsystems = SubsystemPressures::from_psi_avg10(Some(10.0), Some(1.0), Some(2.0));
    let cached = CachedMeshSample::from_snapshot(snap, clock.now_ms(), Some(subsystems));
    assert_eq!(cached.sampled_at_ms, Some(999_750));

    let f1 = cached.to_mesh_summary_at(clock.now_ms(), PEER, SESSION, 1);
    assert_eq!(f1.providers.resource_cop.age_ms, Some(250));
    assert_eq!(
        f1.providers.resource_cop.pressure,
        MeshPressureBand::Advisory
    );

    // Advance 15,750 ms -> 16,000 ms (3+ missed 5s intervals: stale)
    clock.advance_ms(15_750);
    let f2 = cached.to_mesh_summary_at(clock.now_ms(), PEER, SESSION, 2);
    assert_eq!(f2.providers.resource_cop.age_ms, Some(16_000));
    assert_eq!(
        freshness_for(f2.providers.resource_cop.age_ms),
        Freshness::Fresh
    ); // < 30s snapshot bound

    // Advance another 49,000 ms -> 65,000 ms (12+ missed 5s intervals: expired)
    clock.advance_ms(49_000);
    let f3 = cached.to_mesh_summary_at(clock.now_ms(), PEER, SESSION, 3);
    assert_eq!(f3.providers.resource_cop.age_ms, Some(65_000));
    assert_eq!(
        freshness_for(f3.providers.resource_cop.age_ms),
        Freshness::Expired
    );
    assert_ne!(f3.providers.resource_cop.age_ms, Some(0));

    let encoded = encode_mesh_summary(&f3).unwrap();
    validate_mesh_summary_bytes(&encoded).unwrap();
}

#[test]
fn unavailable_metrics_stay_unknown_and_null_across_republishing() {
    let clock = ControlledClock::new(500_000);
    let offline = offline_snapshot();
    let cached_offline = CachedMeshSample::from_snapshot(offline, clock.now_ms(), None);

    for delta in [0, 5_000, 20_000, 70_000] {
        clock.advance_ms(delta);
        let summary = cached_offline.to_mesh_summary_at(clock.now_ms(), PEER, SESSION, 1);
        assert_eq!(summary.providers.resource_cop.age_ms, None);
        assert_eq!(
            summary.providers.resource_cop.pressure,
            MeshPressureBand::Unknown
        );
        assert_eq!(
            summary.providers.resource_cop.governor_level,
            MeshGovernorLevel::Unknown
        );
        assert_eq!(
            summary.providers.resource_cop.capacity,
            MeshCapacityBands::unknown()
        );
        let json = String::from_utf8(encode_mesh_summary(&summary).unwrap()).unwrap();
        assert!(!json.contains("below_advisory"));
        assert!(!json.contains("normal"));
    }

    // Online snapshot with unavailable PSI metrics (None) must stay Unknown, never BelowAdvisory
    let mut online_missing_psi = online_snapshot_with_age(100);
    online_missing_psi.pressure = Some(SnapshotPressure {
        governor: GovernorLabel::L0Healthy,
        memory: None,
        io: None,
    });
    let cached_missing = CachedMeshSample::from_snapshot(
        online_missing_psi,
        clock.now_ms(),
        Some(SubsystemPressures::from_psi_avg10(None, None, None)),
    );
    clock.advance_ms(5_000);
    let summary = cached_missing.to_mesh_summary_at(clock.now_ms(), PEER, SESSION, 2);
    assert_eq!(summary.providers.resource_cop.age_ms, Some(5_100));
    assert_eq!(
        summary.providers.resource_cop.pressure,
        MeshPressureBand::Unknown
    );
}

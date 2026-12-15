//! Passive, default-off local `meshd` Unix socket adapter.
//!
//! Reads only from `SnapshotDocument` (zero lease housekeeping, zero mutations)
//! and pushes coalesced `mesh-summary-v1` frames (`<= 16 KiB`) to a local
//! owner-only `meshd` Unix domain socket when explicitly opted in.
//!
//! Never opens INET/INET6 sockets, never accepts inbound RPC/remote control,
//! and never blocks `resource-copd` governor ticks on `meshd` absence or stalls.

use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rcop_ipc::mesh::{
    encode_mesh_summary, CachedMeshSample, MeshSummaryEnvelope, MonotonicClock, SubsystemPressures,
    SystemClock,
};
use rcop_ipc::snapshot::SnapshotDocument;

const WRITE_TIMEOUT: Duration = Duration::from_millis(200);
const READ_DRAIN_TIMEOUT: Duration = Duration::from_millis(10);
const INITIAL_BACKOFF_MS: u64 = 100;
const MAX_BACKOFF_MS: u64 = 30_000;
const MAX_DRAIN_BYTES: usize = 4096;

/// Observable counters for testing and diagnostics (in-memory only).
#[derive(Debug, Default)]
pub struct MeshAdapterMetrics {
    pub exported_frames: AtomicU64,
    pub dropped_coalesced: AtomicU64,
    pub connect_failures: AtomicU64,
    pub write_failures: AtomicU64,
    pub malformed_responses_ignored: AtomicU64,
}

struct MeshSlot {
    enabled: bool,
    shutdown: bool,
    latest: Option<MeshSummaryEnvelope>,
    cached_sample: Option<CachedMeshSample>,
}

/// Decoupled, bounded 1-slot `meshd` IPC adapter.
pub struct MeshAdapter {
    enabled: Arc<AtomicBool>,
    peer_id: String,
    session_id: String,
    seq: AtomicU64,
    clock: Arc<dyn MonotonicClock>,
    slot: Arc<(Mutex<MeshSlot>, Condvar)>,
    worker: Option<JoinHandle<()>>,
    metrics: Arc<MeshAdapterMetrics>,
}

impl MeshAdapter {
    /// Creates a new adapter backed by `SystemClock`. When `enabled` is `false`,
    /// zero threads are spawned and zero socket operations are ever attempted.
    pub fn new(enabled: bool, meshd_socket: Option<PathBuf>, export_interval_ms: u64) -> Self {
        Self::with_clock(
            enabled,
            meshd_socket,
            export_interval_ms,
            Arc::new(SystemClock),
        )
    }

    /// Creates a new adapter with an injected `MonotonicClock` for deterministic testing.
    pub fn with_clock(
        enabled: bool,
        meshd_socket: Option<PathBuf>,
        export_interval_ms: u64,
        clock: Arc<dyn MonotonicClock>,
    ) -> Self {
        let peer_id = generate_opaque_uuid(1);
        let session_id = generate_opaque_uuid(2);
        let enabled_flag = Arc::new(AtomicBool::new(enabled));
        let slot = Arc::new((
            Mutex::new(MeshSlot {
                enabled,
                shutdown: !enabled,
                latest: None,
                cached_sample: None,
            }),
            Condvar::new(),
        ));
        let metrics = Arc::new(MeshAdapterMetrics::default());

        let worker = if enabled {
            let socket_path = resolve_meshd_socket_path(meshd_socket);
            let slot_clone = Arc::clone(&slot);
            let metrics_clone = Arc::clone(&metrics);
            let interval = Duration::from_millis(export_interval_ms.max(100));
            thread::Builder::new()
                .name("rcop-mesh-adapter".to_string())
                .spawn(move || worker_loop(socket_path, interval, slot_clone, metrics_clone))
                .ok()
        } else {
            None
        };

        Self {
            enabled: enabled_flag,
            peer_id,
            session_id,
            seq: AtomicU64::new(1),
            clock,
            slot,
            worker,
            metrics,
        }
    }

    /// Returns whether mesh export is currently enabled.
    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    /// Returns shared adapter metrics.
    #[cfg(test)]
    pub fn metrics(&self) -> &Arc<MeshAdapterMetrics> {
        &self.metrics
    }

    /// Non-blocking publish from a passive `SnapshotDocument`.
    ///
    /// Coalesces into a single-slot buffer so governor ticks never block and
    /// stale updates are dropped without unbounded memory growth.
    pub fn publish_snapshot(&self, snapshot: &SnapshotDocument) {
        self.publish_snapshot_with_subsystems(snapshot, None);
    }

    /// Non-blocking publish from a passive `SnapshotDocument` with optional per-subsystem PSI.
    pub fn publish_snapshot_with_subsystems(
        &self,
        snapshot: &SnapshotDocument,
        subsystems: Option<SubsystemPressures>,
    ) {
        if !self.enabled.load(Ordering::Relaxed) {
            return;
        }
        let now_ms = self.clock.now_ms();
        let cached = CachedMeshSample::from_snapshot(snapshot.clone(), now_ms, subsystems);
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        let envelope = cached.to_mesh_summary_at(now_ms, &self.peer_id, &self.session_id, seq);
        if let Ok(mut guard) = self.slot.0.try_lock() {
            if !guard.enabled || guard.shutdown {
                return;
            }
            if guard.latest.is_some() {
                self.metrics
                    .dropped_coalesced
                    .fetch_add(1, Ordering::Relaxed);
            }
            guard.cached_sample = Some(cached);
            guard.latest = Some(envelope);
            self.slot.1.notify_one();
        } else {
            self.metrics
                .dropped_coalesced
                .fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Republishes the cached sample at the current clock time without resetting its original
    /// source sample timestamp, so `age_ms` advances monotonically.
    #[cfg(test)]
    pub fn republish_cached(&self) -> bool {
        if !self.enabled.load(Ordering::Relaxed) {
            return false;
        }
        let now_ms = self.clock.now_ms();
        if let Ok(mut guard) = self.slot.0.try_lock() {
            if !guard.enabled || guard.shutdown {
                return false;
            }
            let Some(ref cached) = guard.cached_sample else {
                return false;
            };
            let seq = self.seq.fetch_add(1, Ordering::Relaxed);
            let envelope = cached.to_mesh_summary_at(now_ms, &self.peer_id, &self.session_id, seq);
            if guard.latest.is_some() {
                self.metrics
                    .dropped_coalesced
                    .fetch_add(1, Ordering::Relaxed);
            }
            guard.latest = Some(envelope);
            self.slot.1.notify_one();
            true
        } else {
            self.metrics
                .dropped_coalesced
                .fetch_add(1, Ordering::Relaxed);
            false
        }
    }

    /// Immediately disables mesh export, closes any `meshd` socket, and joins the worker.
    pub fn withdraw(&mut self) {
        self.enabled.store(false, Ordering::SeqCst);
        {
            let (lock, cvar) = &*self.slot;
            if let Ok(mut guard) = lock.lock() {
                guard.enabled = false;
                guard.shutdown = true;
                guard.latest = None;
                cvar.notify_all();
            }
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for MeshAdapter {
    fn drop(&mut self) {
        self.withdraw();
    }
}

/// Resolves the local owner-only `meshd` Unix socket path.
pub fn resolve_meshd_socket_path(override_path: Option<PathBuf>) -> PathBuf {
    if let Some(p) = override_path {
        return p;
    }
    if let Ok(xdg) = std::env::var("XDG_RUNTIME_DIR") {
        if !xdg.is_empty() {
            return PathBuf::from(xdg).join("ndu").join("meshd.sock");
        }
    }
    PathBuf::from("/run/ndu/meshd.sock")
}

fn worker_loop(
    socket_path: PathBuf,
    interval: Duration,
    slot: Arc<(Mutex<MeshSlot>, Condvar)>,
    metrics: Arc<MeshAdapterMetrics>,
) {
    let mut stream: Option<UnixStream> = None;
    let mut backoff_ms: u64 = INITIAL_BACKOFF_MS;
    let mut next_connect_at = Instant::now();

    loop {
        let maybe_doc = {
            let (lock, cvar) = &*slot;
            let mut guard = match lock.lock() {
                Ok(g) => g,
                Err(_) => break,
            };
            while guard.latest.is_none() && !guard.shutdown && guard.enabled {
                let (next_guard, _) = match cvar.wait_timeout(guard, interval) {
                    Ok(res) => res,
                    Err(_) => return,
                };
                guard = next_guard;
            }
            if guard.shutdown || !guard.enabled {
                break;
            }
            guard.latest.take()
        };

        let Some(doc) = maybe_doc else {
            continue;
        };

        let frame = match encode_mesh_summary(&doc) {
            Ok(mut bytes) => {
                bytes.push(b'\n');
                bytes
            }
            Err(_) => continue,
        };

        if stream.is_none() {
            let now = Instant::now();
            if now < next_connect_at {
                let wait_dur = next_connect_at.duration_since(now);
                let (lock, cvar) = &*slot;
                if let Ok(guard) = lock.lock() {
                    if !guard.shutdown && guard.enabled {
                        let _ = cvar.wait_timeout(guard, wait_dur);
                    }
                }
                continue;
            }

            match connect_local_meshd(&socket_path) {
                Ok(s) => {
                    stream = Some(s);
                    backoff_ms = INITIAL_BACKOFF_MS;
                }
                Err(_) => {
                    metrics.connect_failures.fetch_add(1, Ordering::Relaxed);
                    next_connect_at = Instant::now() + jittered_backoff(backoff_ms);
                    backoff_ms = (backoff_ms * 2).min(MAX_BACKOFF_MS);
                    continue;
                }
            }
        }

        if let Some(ref mut s) = stream {
            match s.write_all(&frame) {
                Ok(()) => {
                    metrics.exported_frames.fetch_add(1, Ordering::Relaxed);
                    drain_unexpected_response(s, &metrics);
                }
                Err(_) => {
                    metrics.write_failures.fetch_add(1, Ordering::Relaxed);
                    stream = None;
                    next_connect_at = Instant::now() + jittered_backoff(backoff_ms);
                    backoff_ms = (backoff_ms * 2).min(MAX_BACKOFF_MS);
                }
            }
        }
    }
}

fn connect_local_meshd(path: &Path) -> std::io::Result<UnixStream> {
    let stream = UnixStream::connect(path)?;
    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
    stream.set_read_timeout(Some(READ_DRAIN_TIMEOUT))?;
    Ok(stream)
}

/// Drains and discards any unexpected/malformed bytes from `meshd` up to a strict cap.
/// `resource-copd` never accepts remote control commands from `meshd`.
fn drain_unexpected_response(stream: &mut UnixStream, metrics: &MeshAdapterMetrics) {
    let mut buf = [0u8; MAX_DRAIN_BYTES];
    match stream.read(&mut buf) {
        Ok(0) => {}
        Ok(_) => {
            metrics
                .malformed_responses_ignored
                .fetch_add(1, Ordering::Relaxed);
        }
        Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
        Err(_) => {}
    }
}

fn jittered_backoff(base_ms: u64) -> Duration {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64)
        .unwrap_or(0);
    let jitter_pct = nanos % 25;
    let ms = base_ms + (base_ms * jitter_pct / 100);
    Duration::from_millis(ms.min(MAX_BACKOFF_MS))
}

fn generate_opaque_uuid(salt: u64) -> String {
    let mut bytes = [0u8; 16];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        let _ = f.read_exact(&mut bytes);
    } else {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(1);
        let pid = std::process::id() as u128;
        let seed = nanos ^ (pid << 32) ^ (salt as u128);
        bytes = seed.to_le_bytes();
    }
    // Set UUID v4 version & RFC 4122 variant bits.
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3],
        bytes[4], bytes[5],
        bytes[6], bytes[7],
        bytes[8], bytes[9],
        bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rcop_ipc::mesh::{validate_mesh_summary_bytes, MESH_MAX_FRAME_BYTES};
    use rcop_ipc::snapshot::{
        offline_snapshot, Availability, Freshness, GovernorLabel, PressureLabel, SnapshotCapacity,
        SnapshotPressure,
    };
    use std::io::{BufRead, BufReader};
    use std::os::unix::net::UnixListener;
    use tempfile::tempdir;

    fn sample_online_snapshot() -> SnapshotDocument {
        let mut snap = offline_snapshot();
        snap.availability = Availability::Online;
        snap.freshness = Freshness::Fresh;
        snap.sample_age_ms = Some(42);
        snap.pressure = Some(SnapshotPressure {
            governor: GovernorLabel::L0Healthy,
            memory: Some(PressureLabel::BelowAdvisory),
            io: Some(PressureLabel::BelowAdvisory),
        });
        snap.capacity = Some(SnapshotCapacity {
            build_slots: 2,
            build_slots_used: 0,
            startup_slots: 1,
            startup_slots_used: 0,
            lease_count: 0,
            reserved_bytes: 0,
            available_ram_bytes: Some(16 * 1024 * 1024 * 1024),
            available_disk_bytes: Some(50 * 1024 * 1024 * 1024),
        });
        snap
    }

    #[test]
    fn disabled_adapter_spawns_no_worker_and_emits_zero_traffic() {
        let dir = tempdir().unwrap();
        let sock = dir.path().join("meshd.sock");
        let mut adapter = MeshAdapter::new(false, Some(sock), 100);
        assert!(!adapter.is_enabled());
        assert!(adapter.worker.is_none());

        adapter.publish_snapshot(&sample_online_snapshot());
        assert_eq!(adapter.metrics().exported_frames.load(Ordering::Relaxed), 0);
        assert_eq!(
            adapter.metrics().connect_failures.load(Ordering::Relaxed),
            0
        );
        adapter.withdraw();
    }

    #[test]
    fn opted_in_adapter_exports_valid_mesh_summary_and_withdraw_stops_cleanly() {
        let dir = tempdir().unwrap();
        let sock = dir.path().join("meshd.sock");
        let listener = UnixListener::bind(&sock).unwrap();

        let (tx, rx) = std::sync::mpsc::channel();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            // Send an unexpected/malformed response to verify adapter ignores it safely.
            let _ = stream.write_all(b"{\"command\":\"kill_all\"}\n");
            tx.send(line).unwrap();
        });

        let mut adapter = MeshAdapter::new(true, Some(sock), 100);
        assert!(adapter.is_enabled());
        adapter.publish_snapshot(&sample_online_snapshot());

        let received = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(received.trim_end().len() <= MESH_MAX_FRAME_BYTES);
        let parsed = validate_mesh_summary_bytes(received.trim_end().as_bytes()).unwrap();
        assert_eq!(parsed.providers.resource_cop.age_ms, Some(42));

        // Give worker a moment to drain the unexpected response
        thread::sleep(Duration::from_millis(50));
        assert!(
            adapter
                .metrics()
                .malformed_responses_ignored
                .load(Ordering::Relaxed)
                >= 1
        );

        adapter.withdraw();
        assert!(!adapter.is_enabled());
        assert!(adapter.worker.is_none());
        server.join().unwrap();
    }

    #[test]
    fn meshd_absent_does_not_block_and_coalesces_updates() {
        let dir = tempdir().unwrap();
        let missing_sock = dir.path().join("nonexistent-meshd.sock");
        let mut adapter = MeshAdapter::new(true, Some(missing_sock), 100);

        let start = Instant::now();
        for _ in 0..100 {
            adapter.publish_snapshot(&sample_online_snapshot());
        }
        assert!(
            start.elapsed() < Duration::from_millis(100),
            "publish_snapshot must never block when meshd is absent"
        );

        thread::sleep(Duration::from_millis(50));
        assert!(
            adapter.metrics().connect_failures.load(Ordering::Relaxed) >= 1,
            "expected connect failure counter to increment"
        );
        adapter.withdraw();
    }

    #[test]
    fn stalled_meshd_reader_under_backpressure_never_blocks_and_exits_cleanly() {
        let dir = tempdir().unwrap();
        let sock = dir.path().join("stalled-meshd.sock");
        let listener = UnixListener::bind(&sock).unwrap();

        // Accept and hold open without ever reading, causing socket buffer backpressure.
        let _held = thread::spawn(move || {
            let (_stream, _) = listener.accept().unwrap();
            thread::sleep(Duration::from_secs(2));
        });

        let mut adapter = MeshAdapter::new(true, Some(sock), 100);
        let start = Instant::now();
        for _ in 0..500 {
            adapter.publish_snapshot(&sample_online_snapshot());
        }
        assert!(
            start.elapsed() < Duration::from_millis(200),
            "publish_snapshot must remain non-blocking under stalled meshd"
        );
        assert!(
            adapter.metrics().dropped_coalesced.load(Ordering::Relaxed) > 0,
            "expected stale updates to coalesce in 1-slot buffer"
        );

        let withdraw_start = Instant::now();
        adapter.withdraw();
        assert!(
            withdraw_start.elapsed() < Duration::from_secs(2),
            "withdraw must join cleanly even if meshd is stalled"
        );
    }

    #[test]
    fn controlled_clock_republish_preserves_source_age_under_transport_loss() {
        use rcop_ipc::mesh::{ControlledClock, MeshPressureBand};

        let dir = tempdir().unwrap();
        let sock = dir.path().join("republish-meshd.sock");
        let listener = UnixListener::bind(&sock).unwrap();

        let (tx, rx) = std::sync::mpsc::channel();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let reader = BufReader::new(stream);
            for line in reader.lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });

        let clock = Arc::new(ControlledClock::new(2_000_000));
        let mut adapter =
            MeshAdapter::with_clock(true, Some(sock), 100, Arc::clone(&clock) as Arc<_>);

        let mut snap = sample_online_snapshot();
        snap.sample_age_ms = Some(100);
        snap.pressure = Some(SnapshotPressure {
            governor: GovernorLabel::L1Advisory,
            memory: Some(PressureLabel::Advisory),
            io: Some(PressureLabel::BelowAdvisory),
        });

        adapter.publish_snapshot(&snap);
        let first = validate_mesh_summary_bytes(
            rx.recv_timeout(Duration::from_secs(3)).unwrap().as_bytes(),
        )
        .unwrap();
        assert_eq!(first.providers.resource_cop.age_ms, Some(100));
        assert_eq!(
            first.providers.resource_cop.pressure,
            MeshPressureBand::Advisory
        );

        // Advance controlled clock by 16_000 ms (3+ missed intervals) and republish cached sample
        clock.advance_ms(16_000);
        assert!(adapter.republish_cached());
        let second = validate_mesh_summary_bytes(
            rx.recv_timeout(Duration::from_secs(3)).unwrap().as_bytes(),
        )
        .unwrap();
        assert_eq!(second.providers.resource_cop.age_ms, Some(16_100));
        assert_eq!(
            second.providers.resource_cop.pressure,
            MeshPressureBand::Advisory
        );

        adapter.withdraw();
        drop(server);
    }
}

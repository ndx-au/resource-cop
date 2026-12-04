//! Bounded 512 KiB Black-Box telemetry ring buffer and incident snapshot writer.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{CoreError, TelemetrySnapshot};

/// Strict upper bound on in-memory ring-buffer footprint (512 KiB).
pub const BLACKBOX_MAX_BYTES: usize = 512 * 1024;

/// Fixed-size summary of a high-memory process/cgroup group stored inside a Black-Box frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TopMemoryGroup {
    name: [u8; 48],
    name_len: u8,
    pub total_bytes: u64,
    pub process_count: u32,
}

impl Default for TopMemoryGroup {
    fn default() -> Self {
        Self {
            name: [0u8; 48],
            name_len: 0,
            total_bytes: 0,
            process_count: 0,
        }
    }
}

impl TopMemoryGroup {
    /// Creates a fixed-size group entry (truncating names longer than 48 bytes).
    pub fn new(name: &str, total_bytes: u64, process_count: u32) -> Self {
        let mut entry = Self {
            total_bytes,
            process_count,
            ..Self::default()
        };
        let bytes = name.as_bytes();
        let len = bytes.len().min(entry.name.len());
        entry.name[..len].copy_from_slice(&bytes[..len]);
        entry.name_len = len as u8;
        entry
    }

    pub fn name(&self) -> &str {
        let len = (self.name_len as usize).min(self.name.len());
        std::str::from_utf8(&self.name[..len]).unwrap_or("")
    }
}

/// Compact, fixed-size telemetry frame stored in [`BlackBoxRingBuffer`].
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct BlackBoxFrame {
    pub timestamp_unix_ms: u64,
    pub mem_total_bytes: u64,
    pub mem_available_bytes: u64,
    pub mem_used_percent: f64,
    pub zram_orig_bytes: u64,
    pub zram_mem_used_bytes: u64,
    pub swap_used_bytes: u64,
    pub swap_delta_mib_per_min: f64,
    pub psi_mem_some_avg10: f64,
    pub psi_mem_full_avg10: f64,
    pub psi_io_some_avg10: f64,
    pub tmpfs_used_percent: f64,
    pub top_groups: [TopMemoryGroup; 4],
}

impl BlackBoxFrame {
    /// Builds a frame from a live [`TelemetrySnapshot`] and up to 4 top memory groups.
    pub fn from_telemetry(snap: &TelemetrySnapshot, top_groups: [TopMemoryGroup; 4]) -> Self {
        Self {
            timestamp_unix_ms: snap.timestamp_unix_ms,
            mem_total_bytes: snap.memory.total_bytes,
            mem_available_bytes: snap.memory.available_bytes,
            mem_used_percent: snap.memory.used_percent,
            zram_orig_bytes: snap.zram.map(|z| z.orig_data_bytes).unwrap_or(0),
            zram_mem_used_bytes: snap.zram.map(|z| z.mem_used_total_bytes).unwrap_or(0),
            swap_used_bytes: snap.swap.used_bytes,
            swap_delta_mib_per_min: snap.swap.delta_mib_per_min,
            psi_mem_some_avg10: snap.psi.memory.map(|p| p.some.avg10).unwrap_or(0.0),
            psi_mem_full_avg10: snap
                .psi
                .memory
                .and_then(|p| p.full)
                .map(|f| f.avg10)
                .unwrap_or(0.0),
            psi_io_some_avg10: snap.psi.io.map(|p| p.some.avg10).unwrap_or(0.0),
            tmpfs_used_percent: snap.tmpfs.as_ref().map(|t| t.used_percent).unwrap_or(0.0),
            top_groups,
        }
    }
}

/// Fixed-capacity circular ring buffer strictly bounded to `<= 512 KiB`.
pub struct BlackBoxRingBuffer {
    frames: Vec<BlackBoxFrame>,
    capacity: usize,
    next_write: usize,
    len: usize,
}

impl Default for BlackBoxRingBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl BlackBoxRingBuffer {
    /// Allocates a ring buffer whose backing storage is strictly `<= 512 KiB`.
    pub fn new() -> Self {
        let frame_size = std::mem::size_of::<BlackBoxFrame>().max(1);
        let capacity = (BLACKBOX_MAX_BYTES / frame_size).max(1);
        Self::with_capacity(capacity)
    }

    /// Allocates a ring buffer with an explicit frame capacity (clamped to `<= 512 KiB`).
    pub fn with_capacity(requested: usize) -> Self {
        let frame_size = std::mem::size_of::<BlackBoxFrame>().max(1);
        let max_by_bytes = (BLACKBOX_MAX_BYTES / frame_size).max(1);
        let capacity = requested.clamp(1, max_by_bytes);
        Self {
            frames: vec![BlackBoxFrame::default(); capacity],
            capacity,
            next_write: 0,
            len: 0,
        }
    }

    /// Returns the maximum number of frames retained before FIFO overwrite.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Returns the number of valid frames currently stored.
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Returns the exact heap byte footprint of the backing frame buffer.
    pub fn buffer_bytes(&self) -> usize {
        self.frames.capacity() * std::mem::size_of::<BlackBoxFrame>()
    }

    /// Pushes a frame in O(1) time without heap allocation, overwriting the oldest frame when full.
    pub fn push(&mut self, frame: BlackBoxFrame) {
        self.frames[self.next_write] = frame;
        self.next_write = (self.next_write + 1) % self.capacity;
        if self.len < self.capacity {
            self.len += 1;
        }
    }

    /// Returns stored frames in chronological FIFO order (oldest first).
    pub fn frames_chronological(&self) -> Vec<BlackBoxFrame> {
        let mut out = Vec::with_capacity(self.len);
        if self.len == 0 {
            return out;
        }
        let start = if self.len < self.capacity {
            0
        } else {
            self.next_write
        };
        for offset in 0..self.len {
            let idx = (start + offset) % self.capacity;
            out.push(self.frames[idx]);
        }
        out
    }
}

/// Serializable group entry inside an incident snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TopMemoryGroupRecord {
    pub name: String,
    pub total_bytes: u64,
    pub process_count: u32,
}

/// Serializable telemetry frame inside an incident snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlackBoxFrameRecord {
    pub timestamp_unix_ms: u64,
    pub mem_total_bytes: u64,
    pub mem_available_bytes: u64,
    pub mem_used_percent: f64,
    pub zram_orig_bytes: u64,
    pub zram_mem_used_bytes: u64,
    pub swap_used_bytes: u64,
    pub swap_delta_mib_per_min: f64,
    pub psi_mem_some_avg10: f64,
    pub psi_mem_full_avg10: f64,
    pub psi_io_some_avg10: f64,
    pub tmpfs_used_percent: f64,
    pub top_groups: Vec<TopMemoryGroupRecord>,
}

impl From<&BlackBoxFrame> for BlackBoxFrameRecord {
    fn from(frame: &BlackBoxFrame) -> Self {
        let top_groups = frame
            .top_groups
            .iter()
            .filter(|g| g.name_len > 0)
            .map(|g| TopMemoryGroupRecord {
                name: g.name().to_string(),
                total_bytes: g.total_bytes,
                process_count: g.process_count,
            })
            .collect();
        Self {
            timestamp_unix_ms: frame.timestamp_unix_ms,
            mem_total_bytes: frame.mem_total_bytes,
            mem_available_bytes: frame.mem_available_bytes,
            mem_used_percent: frame.mem_used_percent,
            zram_orig_bytes: frame.zram_orig_bytes,
            zram_mem_used_bytes: frame.zram_mem_used_bytes,
            swap_used_bytes: frame.swap_used_bytes,
            swap_delta_mib_per_min: frame.swap_delta_mib_per_min,
            psi_mem_some_avg10: frame.psi_mem_some_avg10,
            psi_mem_full_avg10: frame.psi_mem_full_avg10,
            psi_io_some_avg10: frame.psi_io_some_avg10,
            tmpfs_used_percent: frame.tmpfs_used_percent,
            top_groups,
        }
    }
}

/// Complete post-mortem incident report written to disk on L2/L3 containment or `systemd-oomd` kill.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IncidentSnapshot {
    pub schema_version: u32,
    pub timestamp_unix_ms: u64,
    pub level: String,
    pub trigger_signal: String,
    pub action_taken: String,
    pub target: String,
    pub frames: Vec<BlackBoxFrameRecord>,
}

impl IncidentSnapshot {
    /// Captures the current ring buffer contents into an [`IncidentSnapshot`].
    pub fn capture(
        ring: &BlackBoxRingBuffer,
        timestamp_unix_ms: u64,
        level: impl Into<String>,
        trigger_signal: impl Into<String>,
        action_taken: impl Into<String>,
        target: impl Into<String>,
    ) -> Self {
        let frames = ring
            .frames_chronological()
            .iter()
            .map(BlackBoxFrameRecord::from)
            .collect();
        Self {
            schema_version: 1,
            timestamp_unix_ms,
            level: level.into(),
            trigger_signal: trigger_signal.into(),
            action_taken: action_taken.into(),
            target: target.into(),
            frames,
        }
    }

    /// Renders a human-readable Markdown post-mortem report.
    pub fn to_markdown(&self) -> String {
        let mut md = String::new();
        let _ = writeln!(md, "# Resource Cop Incident Snapshot ({})", self.level);
        let _ = writeln!(md);
        let _ = writeln!(md, "- **Timestamp (Unix ms):** {}", self.timestamp_unix_ms);
        let _ = writeln!(md, "- **Trigger Signal:** {}", self.trigger_signal);
        let _ = writeln!(md, "- **Action Taken:** {}", self.action_taken);
        let _ = writeln!(md, "- **Target:** {}", self.target);
        let _ = writeln!(md, "- **Captured Frames:** {}", self.frames.len());
        let _ = writeln!(md);
        let _ = writeln!(
            md,
            "| Timestamp (ms) | Mem Used % | PSI Mem some10 | Swap Used (MiB) | tmpfs % |"
        );
        let _ = writeln!(md, "| ---: | ---: | ---: | ---: | ---: |");
        for f in self.frames.iter().rev().take(20).rev() {
            let swap_mib = f.swap_used_bytes as f64 / (1024.0 * 1024.0);
            let _ = writeln!(
                md,
                "| {} | {:.1}% | {:.2} | {:.1} | {:.1}% |",
                f.timestamp_unix_ms,
                f.mem_used_percent,
                f.psi_mem_some_avg10,
                swap_mib,
                f.tmpfs_used_percent
            );
        }
        md
    }
}

/// Writes both JSON and Markdown post-mortem files into `incidents_dir` and returns `(json_path, md_path)`.
pub fn write_incident_snapshot(
    incidents_dir: &Path,
    snapshot: &IncidentSnapshot,
) -> Result<(PathBuf, PathBuf), CoreError> {
    fs::create_dir_all(incidents_dir).map_err(|source| CoreError::Io {
        path: incidents_dir.display().to_string(),
        source,
    })?;

    let safe_level: String = snapshot
        .level
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let base = format!("{}-{}", snapshot.timestamp_unix_ms, safe_level);
    let json_path = incidents_dir.join(format!("{base}.json"));
    let md_path = incidents_dir.join(format!("{base}.md"));

    let json_body = serde_json::to_string_pretty(snapshot).map_err(|e| CoreError::Io {
        path: json_path.display().to_string(),
        source: std::io::Error::new(std::io::ErrorKind::InvalidData, e),
    })?;
    fs::write(&json_path, json_body).map_err(|source| CoreError::Io {
        path: json_path.display().to_string(),
        source,
    })?;

    fs::write(&md_path, snapshot.to_markdown()).map_err(|source| CoreError::Io {
        path: md_path.display().to_string(),
        source,
    })?;

    Ok((json_path, md_path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_buffer_strictly_bounded_at_512_kib_and_fifo_overwrites() {
        let mut ring = BlackBoxRingBuffer::new();
        assert!(
            ring.buffer_bytes() <= BLACKBOX_MAX_BYTES,
            "ring buffer {} exceeded 512 KiB",
            ring.buffer_bytes()
        );

        let cap = ring.capacity();
        let total_inserts = cap * 10 + 7;
        for i in 0..total_inserts {
            ring.push(BlackBoxFrame {
                timestamp_unix_ms: i as u64,
                mem_used_percent: 42.0,
                top_groups: [
                    TopMemoryGroup::new("cargo", 1024 * 1024, 2),
                    TopMemoryGroup::default(),
                    TopMemoryGroup::default(),
                    TopMemoryGroup::default(),
                ],
                ..BlackBoxFrame::default()
            });
        }

        assert_eq!(ring.len(), cap);
        assert!(ring.buffer_bytes() <= BLACKBOX_MAX_BYTES);

        let frames = ring.frames_chronological();
        assert_eq!(frames.len(), cap);
        let expected_first = (total_inserts - cap) as u64;
        assert_eq!(frames[0].timestamp_unix_ms, expected_first);
        assert_eq!(
            frames[cap - 1].timestamp_unix_ms,
            (total_inserts - 1) as u64
        );
    }

    #[test]
    fn incident_snapshot_writes_valid_json_and_markdown() {
        let mut ring = BlackBoxRingBuffer::with_capacity(8);
        ring.push(BlackBoxFrame {
            timestamp_unix_ms: 1_700_000_000_000,
            mem_used_percent: 88.5,
            psi_mem_some_avg10: 25.4,
            swap_used_bytes: 512 * 1024 * 1024,
            top_groups: [
                TopMemoryGroup::new("rustc", 2_000_000_000, 4),
                TopMemoryGroup::default(),
                TopMemoryGroup::default(),
                TopMemoryGroup::default(),
            ],
            ..BlackBoxFrame::default()
        });

        let snap = IncidentSnapshot::capture(
            &ring,
            1_700_000_005_000,
            "L2",
            "PSI memory some > 20%",
            "memory.high + cgroup.freeze",
            "user-build.scope",
        );

        let tmp = tempfile::tempdir().expect("tempdir");
        let (json_path, md_path) =
            write_incident_snapshot(tmp.path(), &snap).expect("write snapshot");

        let json_raw = fs::read_to_string(&json_path).expect("read json");
        let parsed: IncidentSnapshot =
            serde_json::from_str(&json_raw).expect("snapshot json must parse");
        assert_eq!(parsed.level, "L2");
        assert_eq!(parsed.frames.len(), 1);
        assert_eq!(parsed.frames[0].top_groups[0].name, "rustc");

        let md_raw = fs::read_to_string(&md_path).expect("read md");
        assert!(md_raw.contains("Resource Cop Incident Snapshot (L2)"));
        assert!(md_raw.contains("PSI memory some > 20%"));
        assert!(md_raw.contains("88.5%"));
    }
}

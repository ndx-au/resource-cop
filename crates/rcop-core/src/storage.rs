//! Cooperative build storage admission. Never probe a client's path in the watchdog.
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const ROOT_RESERVE_BYTES: u64 = 1 << 30;

/// Snapshot taken in the caller's mount namespace just before admission.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageRequest {
    pub destination: PathBuf,
    pub required_mount: Option<PathBuf>,
    pub filesystem: u64,
    pub mount_id: u64,
    pub expected_bytes: u64,
    pub available_bytes: u64,
    pub root_filesystem: u64,
    pub root_available_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoragePreview {
    #[serde(flatten)]
    pub request: StorageRequest,
    pub reserved_bytes: u64,
    pub root_reserved_bytes: u64,
    pub root_reserve_bytes: u64,
    pub remaining_bytes: u64,
    pub reason: Option<String>,
}

impl StorageRequest {
    /// Remaining bytes are spendable *before* admitting this estimate.
    pub fn preview(&self, reserved_bytes: u64, root_reserved_bytes: u64) -> StoragePreview {
        let root_free = self
            .root_available_bytes
            .saturating_sub(root_reserved_bytes);
        let mut remaining = self.available_bytes.saturating_sub(reserved_bytes);
        if self.filesystem == self.root_filesystem {
            remaining = remaining.min(root_free).saturating_sub(ROOT_RESERVE_BYTES);
        }
        let reason = if root_free < ROOT_RESERVE_BYTES {
            Some("root_reserve")
        } else if self.expected_bytes == 0 {
            Some("missing_estimate")
        } else if self.expected_bytes > remaining {
            Some("insufficient_destination_space")
        } else {
            None
        };
        StoragePreview {
            request: self.clone(),
            reserved_bytes,
            root_reserved_bytes,
            root_reserve_bytes: ROOT_RESERVE_BYTES,
            remaining_bytes: remaining,
            reason: reason.map(str::to_owned),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn destination_matrix_rejects_root_only_accounting() {
        let mut request = StorageRequest {
            destination: "/scratch".into(),
            required_mount: None,
            filesystem: 2,
            mount_id: 1,
            expected_bytes: 100,
            available_bytes: 100,
            root_filesystem: 1,
            root_available_bytes: ROOT_RESERVE_BYTES + 1,
        };
        let mut control_misses = 0;
        for (root, free, held, root_held, allow) in [
            (ROOT_RESERVE_BYTES + 1, 100, 0, 0, true),
            (ROOT_RESERVE_BYTES - 1, 100, 0, 0, false),
            (ROOT_RESERVE_BYTES + 1, 100, 0, 2, false),
            (ROOT_RESERVE_BYTES + 1, 0, 0, 0, false),
            (ROOT_RESERVE_BYTES + 1, 100, 1, 0, false),
        ] {
            request.root_available_bytes = root;
            request.available_bytes = free;
            assert_eq!(request.preview(held, root_held).reason.is_none(), allow);
            control_misses += usize::from((root >= request.expected_bytes) != allow);
        }
        assert_eq!(control_misses, 4);
        request.filesystem = 1;
        request.available_bytes = ROOT_RESERVE_BYTES + 100;
        request.root_available_bytes = request.available_bytes;
        assert_eq!(request.preview(0, 0).remaining_bytes, 100);
        assert!(request.preview(1, 1).reason.is_some());
    }
}

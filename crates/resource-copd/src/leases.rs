#![cfg(unix)]

use std::os::unix::io::{AsRawFd, OwnedFd, RawFd};
use std::time::{Duration, Instant};

use rcop_core::storage::{StoragePreview, StorageRequest};
use rcop_core::Config;
use rcop_ipc::LeaseAcquireRequest;
use rcop_ipc::{
    LeaseAcquireResult, LeaseAcquireStatus, LeaseActionResult, LeaseSummary, IPC_SCHEMA_VERSION,
};
use rcop_linux::pidfd::{is_pid_alive, open_pidfd};

struct ActiveLease {
    id: String,
    slot: String,
    owner: String,
    pid: u32,
    pidfd: Option<OwnedFd>,
    expires_at: Instant,
    reservation: Option<(u64, u64)>,
}

/// Daemon-managed concurrency lease table with kernel `pidfd` + TTL auto-reaping.
pub struct LeaseManager {
    leases: Vec<ActiveLease>,
    next_seq: u64,
}

impl LeaseManager {
    pub fn new() -> Self {
        Self {
            leases: Vec::new(),
            next_seq: 1,
        }
    }

    pub fn slot_capacity(&self, slot: &str, config: &Config) -> usize {
        match slot {
            "build" => config.builds.max_concurrent_builds.max(1),
            _ => 1,
        }
    }

    /// Reaps any leases whose TTL expired or whose holder PID has exited/become zombie.
    pub fn reap_dead_and_expired(&mut self, now: Instant) -> usize {
        let before = self.leases.len();
        self.leases
            .retain(|lease| now < lease.expires_at && is_pid_alive(lease.pid));
        before.saturating_sub(self.leases.len())
    }

    /// Returns true if there are no active leases.
    pub fn is_empty(&self) -> bool {
        self.leases.is_empty()
    }

    /// Returns raw `pidfd` descriptors for all active leases so `poll()` wakes immediately on exit.
    pub fn active_pidfds(&self) -> Vec<RawFd> {
        self.leases
            .iter()
            .filter_map(|l| l.pidfd.as_ref().map(|fd| fd.as_raw_fd()))
            .collect()
    }

    /// Total bytes reserved across all active leases without reaping.
    pub fn reserved_bytes(&self) -> u64 {
        self.leases
            .iter()
            .filter_map(|l| l.reservation)
            .fold(0u64, |acc, (_, bytes)| acc.saturating_add(bytes))
    }

    pub fn preview(&self, request: &StorageRequest) -> StoragePreview {
        let reserved = |fs| {
            self.leases
                .iter()
                .filter_map(|l| l.reservation)
                .filter(|(device, _)| *device == fs)
                .fold(0u64, |n, (_, bytes)| n.saturating_add(bytes))
        };
        request.preview(
            reserved(request.filesystem),
            reserved(request.root_filesystem),
        )
    }

    /// Reap, check and grant under one exclusive borrow. Removing the lease
    /// releases its bytes on every exit path, including pidfd events and TTL.
    pub fn acquire(
        &mut self,
        req: &LeaseAcquireRequest,
        pid: u32,
        config: &Config,
        now: Instant,
    ) -> LeaseAcquireResult {
        self.reap_dead_and_expired(now);
        let slot = req.slot.as_str();
        let owner = req.owner.as_str();
        let ttl_s = req.ttl_s;
        let storage = req.storage.as_ref().map(|r| self.preview(r));
        let denied = storage.as_ref().is_some_and(|p| p.reason.is_some());
        let capacity = self.slot_capacity(slot, config);
        let active_in_slot = self.leases.iter().filter(|l| l.slot == slot).count();

        if denied || !is_pid_alive(pid) || active_in_slot >= capacity {
            return LeaseAcquireResult {
                io: None,
                schema_version: IPC_SCHEMA_VERSION,
                storage,
                status: if denied {
                    LeaseAcquireStatus::DeniedStorage
                } else {
                    LeaseAcquireStatus::DeniedSlotFull
                },
                lease: None,
                active_in_slot,
                capacity,
            };
        }

        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        let id = if slot == "startup" && cfg!(target_os = "linux") {
            format!("startup:{owner}")
        } else {
            format!("ls_{seq:04x}_{pid}")
        };
        let clamped_ttl = ttl_s.clamp(1, 86_400);
        let expires_at = now + Duration::from_secs(clamped_ttl);
        let pidfd = open_pidfd(pid);

        let summary = LeaseSummary {
            id: id.clone(),
            slot: slot.to_string(),
            owner: owner.to_string(),
            pid,
            ttl_s: clamped_ttl,
        };

        self.leases.push(ActiveLease {
            id,
            slot: slot.to_string(),
            owner: owner.to_string(),
            pid,
            pidfd,
            expires_at,
            reservation: req
                .storage
                .as_ref()
                .map(|s| (s.filesystem, s.expected_bytes)),
        });

        LeaseAcquireResult {
            io: None,
            schema_version: IPC_SCHEMA_VERSION,
            storage,
            status: LeaseAcquireStatus::Granted,
            lease: Some(summary),
            active_in_slot: active_in_slot + 1,
            capacity,
        }
    }

    pub fn renew(&mut self, id: &str, ttl_s: u64, now: Instant) -> LeaseActionResult {
        self.reap_dead_and_expired(now);
        let clamped_ttl = ttl_s.clamp(1, 86_400);
        if let Some(lease) = self
            .leases
            .iter_mut()
            .find(|l| l.id == id && !l.id.starts_with("startup:"))
        {
            lease.expires_at = now + Duration::from_secs(clamped_ttl);
            let summary = LeaseSummary {
                id: lease.id.clone(),
                slot: lease.slot.clone(),
                owner: lease.owner.clone(),
                pid: lease.pid,
                ttl_s: clamped_ttl,
            };
            LeaseActionResult {
                schema_version: IPC_SCHEMA_VERSION,
                ok: true,
                lease: Some(summary),
                message: None,
            }
        } else {
            LeaseActionResult {
                schema_version: IPC_SCHEMA_VERSION,
                ok: false,
                lease: None,
                message: Some(format!("lease '{id}' not found or expired")),
            }
        }
    }

    pub fn release(&mut self, id: &str, now: Instant) -> LeaseActionResult {
        self.release_inner(id, now, false)
    }

    #[cfg(target_os = "linux")]
    pub fn release_startup(&mut self, id: &str, now: Instant) -> LeaseActionResult {
        self.release_inner(id, now, true)
    }

    fn release_inner(&mut self, id: &str, now: Instant, startup: bool) -> LeaseActionResult {
        self.reap_dead_and_expired(now);
        if let Some(pos) = self
            .leases
            .iter()
            .position(|l| l.id == id && l.id.starts_with("startup:") == startup)
        {
            let removed = self.leases.remove(pos);
            let remaining_s = removed.expires_at.saturating_duration_since(now).as_secs();
            LeaseActionResult {
                schema_version: IPC_SCHEMA_VERSION,
                ok: true,
                lease: Some(LeaseSummary {
                    id: removed.id,
                    slot: removed.slot,
                    owner: removed.owner,
                    pid: removed.pid,
                    ttl_s: remaining_s,
                }),
                message: None,
            }
        } else {
            LeaseActionResult {
                schema_version: IPC_SCHEMA_VERSION,
                ok: false,
                lease: None,
                message: Some(format!("lease '{id}' not found or already released")),
            }
        }
    }

    pub fn summaries(&mut self, now: Instant) -> Vec<LeaseSummary> {
        self.reap_dead_and_expired(now);
        self.summaries_passive(now)
    }

    /// Passive read-only lease summaries without reaping or mutating state.
    pub fn summaries_passive(&self, now: Instant) -> Vec<LeaseSummary> {
        self.leases
            .iter()
            .map(|l| LeaseSummary {
                id: l.id.clone(),
                slot: l.slot.clone(),
                owner: l.owner.clone(),
                pid: l.pid,
                ttl_s: l.expires_at.saturating_duration_since(now).as_secs(),
            })
            .collect()
    }
}

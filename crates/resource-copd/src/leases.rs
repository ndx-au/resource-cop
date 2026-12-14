#![cfg(unix)]

use std::os::unix::io::{AsRawFd, OwnedFd, RawFd};
use std::time::{Duration, Instant};

use rcop_core::Config;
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

    pub fn acquire(
        &mut self,
        slot: &str,
        owner: &str,
        pid: u32,
        ttl_s: u64,
        config: &Config,
        now: Instant,
    ) -> LeaseAcquireResult {
        self.reap_dead_and_expired(now);
        let capacity = self.slot_capacity(slot, config);
        let active_in_slot = self.leases.iter().filter(|l| l.slot == slot).count();

        if !is_pid_alive(pid) || active_in_slot >= capacity {
            return LeaseAcquireResult {
                io: None,
                schema_version: IPC_SCHEMA_VERSION,
                status: LeaseAcquireStatus::DeniedSlotFull,
                lease: None,
                active_in_slot,
                capacity,
            };
        }

        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        let id = format!("ls_{seq:04x}_{pid}");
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
        });

        LeaseAcquireResult {
            io: None,
            schema_version: IPC_SCHEMA_VERSION,
            status: LeaseAcquireStatus::Granted,
            lease: Some(summary),
            active_in_slot: active_in_slot + 1,
            capacity,
        }
    }

    pub fn renew(&mut self, id: &str, ttl_s: u64, now: Instant) -> LeaseActionResult {
        self.reap_dead_and_expired(now);
        let clamped_ttl = ttl_s.clamp(1, 86_400);
        if let Some(lease) = self.leases.iter_mut().find(|l| l.id == id) {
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
        self.reap_dead_and_expired(now);
        if let Some(pos) = self.leases.iter().position(|l| l.id == id) {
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

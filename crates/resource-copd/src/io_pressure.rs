//! Admission only. Never feed storage pressure into memory containment.
use rcop_ipc::IoAdmission;
use std::collections::VecDeque;
use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

const ENTER_PCT: u8 = 15;
const EXIT_PCT: u8 = 5;
const QUEUE_DEPTH: u64 = 2;
const SUSTAIN: Duration = Duration::from_secs(1);
const RETRY: Duration = Duration::from_millis(250);
const GRACE: Duration = Duration::from_secs(2);
const MAX_WAITERS: usize = 64;

// Field 9 after major, minor, name is in-flight I/O. Use max rather than
// sum: partition, dm and underlying device counters can overlap.
pub fn queue_depth(proc_root: &Path) -> Option<u64> {
    let mut buf = [0u8; 16384];
    let mut input = std::fs::File::open(proc_root.join("diskstats"))
        .ok()?
        .take(buf.len() as u64);
    let mut len = 0;
    while len < buf.len() {
        let n = input.read(&mut buf[len..]).ok()?;
        if n == 0 {
            break;
        }
        len += n;
    }
    let end = if len == buf.len() {
        buf.iter().rposition(|b| *b == b'\n')?
    } else {
        len
    };
    std::str::from_utf8(&buf[..end])
        .ok()?
        .lines()
        .filter_map(|line| line.split_ascii_whitespace().nth(11)?.parse().ok())
        .max()
}

struct Waiter {
    slot: String,
    owner: String,
    pid: u32,
    seen: Instant,
}

#[derive(Default)]
pub struct IoPressure {
    psi: Option<u16>,
    depth: Option<u64>,
    transition: Option<Instant>,
    stalled: bool,
    recovery: Option<Instant>,
    next_grant: Option<Instant>,
    waiters: VecDeque<Waiter>,
}

impl IoPressure {
    pub fn sample(&mut self, now: Instant, psi: Option<f64>, depth: Option<u64>) {
        self.psi = psi
            .filter(|p| (0.0..=100.0).contains(p))
            .map(|p| (100.0 * p).round() as u16);
        self.depth = depth;
        let missing = self.psi.is_none() || depth.is_none();
        let transitioning = if self.stalled {
            missing
                || self.psi.is_some_and(|v| v <= EXIT_PCT as u16 * 100)
                || depth < Some(QUEUE_DEPTH)
        } else {
            self.psi.is_some_and(|v| v >= ENTER_PCT as u16 * 100) && depth >= Some(QUEUE_DEPTH)
        };
        if transitioning {
            let since = *self.transition.get_or_insert(now);
            if now.duration_since(since) >= SUSTAIN {
                self.stalled = !self.stalled;
                self.transition = None;
                self.recovery = (!self.stalled).then_some(now);
            }
        } else {
            self.transition = None;
        }
    }

    pub fn active(&self) -> bool {
        self.stalled || self.transition.is_some()
    }

    fn expire(&mut self, now: Instant) {
        self.waiters.retain(|w| now.duration_since(w.seen) < GRACE);
        if self.waiters.is_empty()
            && self
                .recovery
                .is_some_and(|at| now.duration_since(at) >= GRACE)
            && self.next_grant.is_none_or(|at| now >= at)
        {
            self.recovery = None;
        }
    }

    pub fn admission(&mut self, now: Instant) -> IoAdmission {
        self.expire(now);
        let missing = self.psi.is_none() || self.depth.is_none();
        let deferred =
            self.stalled || !self.waiters.is_empty() || self.next_grant.is_some_and(|at| now < at);
        let reason = if self.stalled {
            "sustained_io_stall"
        } else if deferred {
            "io_recovery_queue"
        } else if missing {
            "io_telemetry_missing"
        } else if self.transition.is_some() {
            "io_burst"
        } else {
            "io_clear"
        };
        IoAdmission {
            deferred,
            reason: reason.into(),
            scope: "host_heavy_work".into(),
            psi_some_avg10_basis_points: self.psi,
            max_in_flight: self.depth,
            enter_pct: ENTER_PCT,
            exit_pct: EXIT_PCT,
            min_in_flight: QUEUE_DEPTH,
            sustain_ms: SUSTAIN.as_millis() as u64,
            retry_ms: if deferred {
                RETRY.as_millis() as u64
            } else {
                0
            },
            queued: self.waiters.len(),
            readers: vec![],
            writers: vec![],
            waiters: vec![],
        }
    }

    // Tickets exist only during stalls and the paced recovery window.
    // Expire abandoned clients and avoid head-of-line blocking on a full slot.
    pub fn permit(&mut self, slot: &str, owner: &str, pid: u32, now: Instant) -> bool {
        self.expire(now);
        if !self.stalled && self.recovery.is_none() {
            return true;
        }
        let position = if let Some(i) = self
            .waiters
            .iter()
            .position(|w| w.pid == pid && w.slot == slot && w.owner == owner)
        {
            self.waiters[i].seen = now;
            i
        } else {
            if self.waiters.len() >= MAX_WAITERS || owner.len() > 256 || slot.len() > 64 {
                return false;
            }
            let i = self.waiters.len();
            self.waiters.push_back(Waiter {
                slot: slot.into(),
                owner: owner.into(),
                pid,
                seen: now,
            });
            i
        };
        if position == 0 && !self.stalled && self.next_grant.is_none_or(|at| now >= at) {
            self.waiters.pop_front();
            return true;
        }
        false
    }

    pub fn granted(&mut self, now: Instant) {
        if self.recovery.is_some() {
            self.next_grant = Some(now + RETRY);
        }
    }
}

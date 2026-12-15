//! The watchdog only performs nonblocking sends. Neither journal recovery nor
//! history I/O can make the sampling thread wait.
use rcop_core::{write_incident_snapshot, IncidentSnapshot, TelemetrySnapshot};
use rcop_linux::evidence::{monotonic_ms, Collector, Observation, Workload, STALE_MS};
use rcop_linux::history::{Journal, Outcome, Record};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{mpsc, Arc, Mutex};

const QUEUE: usize = 8;

enum Event {
    Sample {
        snap: Observation,
        time: u64,
        onset: bool,
        action: &'static str,
        outcome: Outcome,
    },
    Report(IncidentSnapshot),
    Sync(mpsc::SyncSender<()>),
}

#[derive(Default)]
struct Stats {
    dropped: AtomicU64,
    saved: AtomicU64,
    retained: AtomicU64,
    observed: AtomicU64,
    reports: AtomicU64,
    latest: Mutex<Option<(u64, Vec<Workload>)>>,
}

pub struct Recorder {
    tx: mpsc::SyncSender<Event>,
    stats: Arc<Stats>,
    pressure: bool,
    samples: u64,
}

impl Recorder {
    pub fn start(proc_root: PathBuf, dir: PathBuf) -> Self {
        let mut journal = None;
        let base = dir.clone();
        let initial = rcop_linux::history::coverage(&base).unwrap_or((0, 0));
        let recorder = Self::worker(proc_root, dir, move |record| {
            if journal.is_none() {
                journal = Some(Journal::start(&base)?);
            }
            let active = journal.as_mut().unwrap();
            let result = active.append(record);
            if result.is_err() {
                journal = None;
            }
            result
        });
        recorder.stats.retained.store(initial.0, Relaxed);
        recorder.stats.observed.store(initial.1, Relaxed);
        recorder
    }

    fn worker(
        proc_root: PathBuf,
        dir: PathBuf,
        mut persist: impl FnMut(&mut Record) -> std::io::Result<()> + Send + 'static,
    ) -> Self {
        let (tx, rx) = mpsc::sync_channel(QUEUE);
        let stats = Arc::new(Stats::default());
        let shared = stats.clone();
        let result = std::thread::Builder::new()
            .name("evidence".into())
            .stack_size(192 * 1024)
            .spawn(move || {
                let mut collector = Collector::new(&proc_root);
                for event in rx {
                    let success = match event {
                        Event::Report(snapshot) => write_incident_snapshot(&dir, &snapshot)
                            .map(|_| shared.reports.fetch_add(1, Relaxed))
                            .is_ok(),
                        Event::Sample {
                            snap,
                            time,
                            onset,
                            action,
                            outcome,
                        } => {
                            let frame = collector.sample(snap, time, monotonic_ms());
                            if let Ok(mut latest) = shared.latest.lock() {
                                *latest = frame
                                    .workloads
                                    .as_ref()
                                    .filter(|_| !frame.stale)
                                    .map(|w| (time, w.clone()));
                            }
                            let mut record = Record {
                                sequence: 0,
                                onset,
                                action: action.into(),
                                outcome,
                                dropped: shared.dropped.load(Relaxed),
                                frame,
                            };
                            let ok = persist(&mut record).is_ok();
                            if ok {
                                shared.saved.fetch_add(1, Relaxed);
                                let observed = shared
                                    .observed
                                    .fetch_max(record.sequence, Relaxed)
                                    .max(record.sequence);
                                if observed == 0 {
                                    // Test workers that don't set record.sequence still count saved records.
                                    let next = shared
                                        .retained
                                        .load(Relaxed)
                                        .saturating_add(1)
                                        .min(rcop_ipc::snapshot::LIVE_JOURNAL_CAPACITY);
                                    shared.retained.store(next, Relaxed);
                                } else {
                                    let mut current = shared.retained.load(Relaxed);
                                    loop {
                                        let next = current
                                            .saturating_add(1)
                                            .min(rcop_ipc::snapshot::LIVE_JOURNAL_CAPACITY);
                                        match shared
                                            .retained
                                            .compare_exchange_weak(current, next, Relaxed, Relaxed)
                                        {
                                            Ok(_) => break,
                                            Err(actual) => current = actual,
                                        }
                                    }
                                }
                            }
                            ok
                        }
                        Event::Sync(ack) => {
                            let _ = ack.try_send(());
                            true
                        }
                    };
                    if !success {
                        shared.dropped.fetch_add(1, Relaxed);
                    }
                }
            });
        if let Err(e) = result {
            eprintln!("incident worker unavailable: {e}");
        }
        Self {
            tx,
            stats,
            pressure: false,
            samples: 0,
        }
    }

    fn send(&self, event: Event) {
        if self.tx.try_send(event).is_err() {
            self.stats.dropped.fetch_add(1, Relaxed);
        }
    }

    pub fn sample(&mut self, snap: &TelemetrySnapshot, action: &'static str, outcome: Outcome) {
        self.samples += 1;
        let pressure = snap.memory.used_percent >= 80.0
            || [snap.psi.io, snap.psi.memory, snap.psi.cgroup_memory]
                .into_iter()
                .flatten()
                .any(|p| p.some.avg10 >= 5.0 || p.full.is_some_and(|f| f.avg10 >= 5.0));
        let onset = pressure && !self.pressure;
        self.pressure = pressure;
        self.send(Event::Sample {
            snap: snap.into(),
            time: monotonic_ms(),
            onset,
            action,
            outcome,
        });
    }

    pub fn report(&self, snapshot: IncidentSnapshot) {
        self.send(Event::Report(snapshot));
    }

    /// Synchronization barrier waiting up to `timeout` for all queued recorder events to persist.
    pub fn flush(&self, timeout: std::time::Duration) -> bool {
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        let deadline = std::time::Instant::now() + timeout;
        let mut msg = Event::Sync(ack_tx);
        loop {
            match self.tx.try_send(msg) {
                Ok(()) => break,
                Err(mpsc::TrySendError::Disconnected(_)) => return false,
                Err(mpsc::TrySendError::Full(returned)) => {
                    if std::time::Instant::now() >= deadline {
                        return false;
                    }
                    msg = returned;
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            }
        }
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        ack_rx.recv_timeout(remaining).is_ok()
    }

    pub fn reports(&self) -> u64 {
        self.stats.reports.load(Relaxed)
    }

    pub fn status(&self) -> rcop_ipc::EvidenceStatus {
        rcop_ipc::EvidenceStatus {
            samples: self.samples,
            dropped: self.stats.dropped.load(Relaxed),
            saved: self.stats.saved.load(Relaxed),
            queue_capacity: QUEUE,
            workloads: self.workloads().and_then(|v| serde_json::to_value(v).ok()),
        }
    }

    pub fn journal_parts(&self) -> rcop_ipc::snapshot::JournalParts {
        let retained = self
            .stats
            .retained
            .load(Relaxed)
            .min(rcop_ipc::snapshot::LIVE_JOURNAL_CAPACITY);
        let observed = self.stats.observed.load(Relaxed).max(retained);
        rcop_ipc::snapshot::JournalParts {
            retained,
            observed,
            dropped: self.stats.dropped.load(Relaxed),
            saved: self.stats.saved.load(Relaxed),
            samples: self.samples,
        }
    }

    pub fn workloads(&self) -> Option<Vec<Workload>> {
        let guard = self.stats.latest.try_lock().ok()?;
        let (time, workloads) = guard.as_ref()?;
        (monotonic_ms().saturating_sub(*time) <= STALE_MS).then(|| workloads.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn stalled_writer_then_enospc() {
        let tmp = tempfile::tempdir().unwrap();
        let (ready, started) = mpsc::channel();
        let (release, gate) = mpsc::channel();
        let (done, saved) = mpsc::channel();
        let mut blocked = true;
        let mut r = Recorder::worker(tmp.path().join("proc"), tmp.path().to_owned(), move |row| {
            if blocked {
                assert!(row.onset);
                ready.send(()).unwrap();
                gate.recv_timeout(Duration::from_secs(3)).unwrap();
                blocked = false;
                return Err(std::io::Error::from_raw_os_error(libc::ENOSPC));
            }
            done.send((row.outcome, row.dropped)).unwrap();
            Ok(())
        });
        let mut t = TelemetrySnapshot::default();
        t.memory.used_percent = 97.;
        r.sample(&t, "containment", Outcome::Skipped);
        started.recv_timeout(Duration::from_secs(2)).unwrap();
        let progressing = |count| count > QUEUE as u64;
        assert!(!progressing(r.status().samples)); // synchronous control
        for _ in 0..QUEUE + 2 {
            r.sample(&t, "containment", Outcome::Skipped);
        }
        let status = r.status();
        assert!(progressing(status.samples));
        assert_eq!(
            (status.saved, status.dropped, status.queue_capacity),
            (0, 2, 8)
        );
        release.send(()).unwrap();
        for _ in 0..QUEUE {
            assert_eq!(
                saved.recv_timeout(Duration::from_secs(2)).unwrap(),
                (Outcome::Skipped, 3)
            );
        }
        r.sample(&t, "none", Outcome::Observed);
        assert_eq!(
            saved.recv_timeout(Duration::from_secs(2)).unwrap(),
            (Outcome::Observed, 3)
        );
        assert_eq!(r.status().dropped, 3);
    }
}

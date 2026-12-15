use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::process::{Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const INTERVAL: Duration = Duration::from_secs(15);
const MAX_GAP_MS: u64 = 30_000;
const SOURCE_TIMEOUT: Duration = Duration::from_secs(1);
const MAX_UNITS: usize = 16;
const MAX_OUTPUT: usize = 32 * 1024;
const STORM_MIN: u64 = 2;

pub(super) fn validate(units: &[String]) -> Result<(), &'static str> {
    if units.len() > MAX_UNITS {
        return Err("service observation accepts at most 16 units");
    }
    let mut unique = BTreeSet::new();
    for unit in units {
        if !unit.ends_with(".service")
            || unit.starts_with('-')
            || unit.len() > 255
            || !unit
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_.@:-".contains(&c))
            || !unique.insert(unit)
        {
            return Err("expected unique, explicit systemd .service names");
        }
    }
    Ok(())
}

#[derive(Default)]
struct Counters {
    restarts: u64,
    invocation: Option<String>,
    cpu_ns: Option<u64>,
}

fn parse(input: &str, units: &[String]) -> BTreeMap<String, Counters> {
    input
        .split("\n\n")
        .filter_map(|block| {
            let props: BTreeMap<_, _> = block
                .lines()
                .filter_map(|line| line.split_once('='))
                .collect();
            let id = *props.get("Id")?;
            if !units.iter().any(|unit| unit == id) || props.get("LoadState") != Some(&"loaded") {
                return None;
            }
            Some((
                id.to_owned(),
                Counters {
                    restarts: props.get("NRestarts")?.parse().ok()?,
                    invocation: props
                        .get("InvocationID")
                        .filter(|id| {
                            id.len() == 32
                                && id.bytes().all(|c| c.is_ascii_hexdigit())
                                && id.bytes().any(|c| c != b'0')
                        })
                        .map(|id| (*id).into()),
                    cpu_ns: props
                        .get("CPUUsageNSec")
                        .and_then(|s| s.parse::<u64>().ok())
                        .filter(|v| *v != u64::MAX),
                },
            ))
        })
        .collect()
}

fn query(units: &[String], user: bool) -> Option<String> {
    let mut child = Command::new("/usr/bin/systemctl")
        .args([
            if user { "--user" } else { "--system" },
            "--no-pager",
            "show",
            "--property=Id,LoadState,NRestarts,InvocationID,CPUUsageNSec",
            "--",
        ])
        .args(units)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let result = (|| -> io::Result<Option<String>> {
        let mut out = child.stdout.take().expect("piped output");
        // SAFETY: out owns this valid file descriptor for the entire read.
        if unsafe { libc::fcntl(out.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
            return Err(io::Error::last_os_error());
        }
        let deadline = Instant::now() + SOURCE_TIMEOUT;
        let mut buf = [0_u8; 4096];
        let mut bytes = Vec::new();
        loop {
            if Instant::now() >= deadline {
                return Ok(None);
            }
            match out.read(&mut buf) {
                Ok(0) => {
                    if let Some(status) = child.try_wait()? {
                        return Ok(status
                            .success()
                            .then(|| String::from_utf8(bytes).ok())
                            .flatten());
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                Ok(n) if bytes.len() + n <= MAX_OUTPUT => bytes.extend_from_slice(&buf[..n]),
                Ok(_) => return Ok(None),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10))
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => (),
                Err(e) => return Err(e),
            }
        }
    })();
    let _ = child.kill();
    let _ = child.wait();
    result.ok().flatten()
}

#[derive(Default)]
struct Observation {
    previous: BTreeMap<String, Counters>,
    previous_sample: Option<Instant>,
    storms: BTreeSet<String>,
    latest: Option<(Instant, Value)>,
}

impl Observation {
    fn record(&mut self, units: &[String], user: bool, now: Instant, time_ms: u64, data: &str) {
        let current = parse(data, units);
        let window = self
            .previous_sample
            .and_then(|last| now.checked_duration_since(last))
            .map(|d| d.as_millis() as u64)
            .filter(|gap| *gap != 0 && *gap <= MAX_GAP_MS);
        let mut rows = Vec::with_capacity(units.len());
        let mut storms = BTreeSet::new();
        for unit in units {
            let new = current.get(unit);
            let previous = self.previous.get(unit).zip(window).map(|(prior, _)| prior);
            let delta = previous
                .zip(new)
                .and_then(|(prior, next)| next.restarts.checked_sub(prior.restarts));
            let cpu_counters = previous.zip(new).and_then(|(prior, next)| {
                // CPUUsageNSec can describe the current invocation. Never compare different invocations.
                (delta == Some(0)
                    && prior.invocation.is_some()
                    && prior.invocation == next.invocation)
                    .then(|| Some((prior.cpu_ns?, next.cpu_ns?)))
                    .flatten()
            });
            let cpu_ns = cpu_counters.and_then(|(before, after)| after.checked_sub(before));
            let cpu_counter_reset = cpu_counters.is_some_and(|(before, after)| after < before);
            let state = match (new, previous, delta) {
                (None, _, _) => "unavailable",
                (_, None, _) => "startup",
                (_, Some(_), None) => "counter_reset",
                (_, _, Some(n)) if n >= STORM_MIN => {
                    storms.insert(unit.clone());
                    "restart_storm"
                }
                (_, _, Some(_)) if self.storms.contains(unit) => "recovery",
                (_, _, Some(1)) => "one_off_restart",
                _ => "calm",
            };
            let cpu_coverage = if cpu_ns.is_some() {
                "complete"
            } else if new.and_then(|p| p.cpu_ns).is_some() && previous.is_some() {
                "partial"
            } else {
                "unavailable"
            };
            rows.push(json!({"unit": unit, "state": state, "restart_delta": delta,
                "cpu_delta_ns": cpu_ns, "cpu_coverage": cpu_coverage, "cpu_counter_reset": cpu_counter_reset}));
        }
        self.latest = Some((
            now,
            json!({
                "schema_version": 1, "status": if current.is_empty() { "unavailable" } else { "observed" },
                "scope": if user { "user" } else { "system" }, "sampled_at_unix_ms": time_ms,
                "window_ms": window, "services": rows,
            }),
        ));
        self.previous = current;
        self.previous_sample = Some(now);
        self.storms = storms;
    }
}

#[derive(Default)]
pub(super) struct Observer {
    data: Option<Arc<Mutex<Observation>>>,
    worker: Option<(mpsc::Sender<()>, JoinHandle<()>)>,
}

impl Observer {
    pub(super) fn start(units: Vec<String>, user: bool) -> Self {
        if units.is_empty() {
            return Self::default();
        }
        let data = Arc::new(Mutex::new(Observation::default()));
        let target = Arc::clone(&data);
        let (sender, stop) = mpsc::channel();
        let Ok(worker) = thread::Builder::new()
            .name("service-observer".into())
            .spawn(move || loop {
                let started = Instant::now();
                let input = query(&units, user).unwrap_or_default();
                if let Ok(mut state) = target.lock() {
                    state.record(&units, user, Instant::now(), super::unix_now_ms(), &input);
                }
                if !matches!(
                    stop.recv_timeout(INTERVAL.saturating_sub(started.elapsed())),
                    Err(mpsc::RecvTimeoutError::Timeout)
                ) {
                    break;
                }
            })
        else {
            return Self {
                data: Some(data),
                worker: None,
            };
        };
        Self {
            data: Some(data),
            worker: Some((sender, worker)),
        }
    }

    pub(super) fn snapshot(&self) -> Value {
        let Some(data) = &self.data else {
            return json!({"schema_version": 1, "status": "disabled", "services": []});
        };
        if let Ok(state) = data.lock() {
            if let Some((sampled, value)) = &state.latest {
                let mut doc = value.clone();
                let age_ms = sampled.elapsed().as_millis() as u64;
                doc["age_ms"] = json!(age_ms);
                if age_ms > MAX_GAP_MS {
                    doc["status"] = json!("stale");
                }
                return doc;
            }
        }
        let status = if self.worker.is_some() {
            "startup"
        } else {
            "unavailable"
        };
        json!({"schema_version": 1, "status": status, "services": []})
    }
}

impl Drop for Observer {
    fn drop(&mut self) {
        if let Some((sender, worker)) = self.worker.take() {
            let _ = sender.send(());
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UNIT: &str = "simulated.service";

    fn sample(restarts: u64, invocation: u64, cpu_ns: u64) -> String {
        format!("Id={UNIT}\nLoadState=loaded\nNRestarts={restarts}\nInvocationID={invocation:032x}\nCPUUsageNSec={cpu_ns}\n")
    }

    #[test]
    fn sees_short_lived_invocations_between_observations() {
        let mut state = Observation::default();
        let epoch = Instant::now();
        let units = [UNIT.to_owned()];
        // Each fixture invocation is alive only for its first second.
        // Samples at 2s, 17s, and 32s never coincide with a running invocation.
        let start_times: Vec<u64> = (0..=60).step_by(6).collect();
        let mut total = 0;
        for (index, tick) in [2, 17, 32].into_iter().enumerate() {
            assert!(!start_times
                .iter()
                .any(|&start| (start..start + 1).contains(&tick)));
            let observed_starts = start_times.iter().filter(|&&start| start <= tick).count() as u64;
            let expected = start_times
                .iter()
                .filter(|&&start| start > tick.saturating_sub(15) && start <= tick)
                .count();
            state.record(
                &units,
                true,
                epoch + Duration::from_secs(tick),
                tick * 1000,
                &sample(observed_starts - 1, observed_starts, 30_000_000),
            );
            let row = &state.latest.as_ref().unwrap().1["services"][0];
            if index == 0 {
                assert_eq!(row["state"], "startup");
            } else {
                assert_eq!(row["state"], "restart_storm");
                assert_eq!(row["restart_delta"], expected as u64);
                assert_eq!(row["cpu_coverage"], "partial");
                assert_eq!(row["cpu_delta_ns"], Value::Null);
                total += row["restart_delta"].as_u64().unwrap();
            }
        }
        assert_eq!(total, 5);

        // An implementation sampling only live PIDs would count no invocations.
        let pid_only = [17, 32]
            .into_iter()
            .filter(|&tick| {
                start_times
                    .iter()
                    .any(|&start| (start..start + 1).contains(&tick))
            })
            .count();
        assert_ne!(pid_only as u64, total);
    }

    #[test]
    fn handles_thresholds_calm_recovery_resets_and_missing_source() {
        let mut state = Observation::default();
        let epoch = Instant::now();
        let units = [UNIT.to_owned()];
        for (i, (input, expected, cpu)) in [
            (sample(9, 9, 100), "startup", None),
            (sample(9, 9, 150), "calm", Some(50)),
            (sample(10, 10, 150), "one_off_restart", None),
            (sample(12, 12, 150), "restart_storm", None),
            (sample(14, 14, 150), "restart_storm", None),
            (sample(14, 14, 160), "recovery", Some(10)),
            (sample(0, 15, 190), "counter_reset", None),
            (sample(0, 15, 150), "calm", None),
            (String::new(), "unavailable", None),
            (sample(20, 20, 100), "startup", None),
        ]
        .into_iter()
        .enumerate()
        {
            state.record(
                &units,
                false,
                epoch + INTERVAL * i as u32,
                15000 * i as u64,
                &input,
            );
            let row = &state.latest.as_ref().unwrap().1["services"][0];
            assert_eq!(row["state"], expected);
            assert_eq!(row["cpu_delta_ns"].as_u64(), cpu);
            assert_eq!(row["cpu_counter_reset"], i == 7);
        }
    }

    #[test]
    fn rejects_patterns_options_and_duplicates() {
        for name in ["*.service", "--user.service", "foo.timer", "a/b.service"] {
            assert!(validate(&[name.into()]).is_err());
        }
        assert!(validate(&[UNIT.into(), UNIT.into()]).is_err());
        assert!(validate(&["unit-a@instance.service".into()]).is_ok());
    }
}

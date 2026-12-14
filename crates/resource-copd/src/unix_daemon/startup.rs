//! Local cold-start coordination. Only LeaseManager owns capacity and reaps it.
use super::{Config, DaemonState};
use rcop_core::{GovernorLevel, TelemetrySnapshot};
use rcop_ipc::{
    IpcErrorCode, IpcRequest, IpcResponse, LeaseAcquireRequest, LeaseSummary, StartupRequest,
};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

const WINDOW: Duration = Duration::from_secs(120);
const LIMIT: usize = 64;

struct Ticket {
    id: String,
    pid: u32,
    deadline: Instant,
    released: bool,
    grant: Option<(StartupRequest, Instant)>,
}

#[derive(Default)]
pub(super) struct Provider {
    tickets: Vec<Ticket>,
}

impl Provider {
    pub(super) fn available(
        &self,
        telemetry: Option<&TelemetrySnapshot>,
        active: &[LeaseSummary],
    ) -> Option<TelemetrySnapshot> {
        let mut snap = telemetry?.clone();
        if let Some(lease) = active.iter().find(|l| l.slot == "startup") {
            let ticket = self.tickets.iter().find(|t| t.id == lease.owner)?;
            if let Some((StartupRequest::Acquire { ram_bytes, .. }, _)) = &ticket.grant {
                snap.memory.available_bytes =
                    snap.memory.available_bytes.saturating_sub(*ram_bytes);
            }
        }
        Some(snap)
    }

    fn begin(&mut self, pid: u32, now: Instant) -> Value {
        self.tickets.retain(|t| t.deadline > now);
        if self.tickets.len() >= LIMIT {
            return retry("", "request_limit");
        }
        // Kernel UUIDs never depend on a daemon-local counter that resets on restart.
        let Ok(uuid) = std::fs::read_to_string("/proc/sys/kernel/random/uuid") else {
            return retry("", "provider_unavailable");
        };
        let id = uuid.trim().to_owned();
        if id.len() != 36 || self.tickets.iter().any(|t| t.id == id) {
            return retry("", "provider_unavailable");
        }
        let result = json!({"version":1, "status":"ready", "request_id":id,
            "reason":"request_created", "remaining_ms":WINDOW.as_millis()});
        self.tickets.push(Ticket {
            id,
            pid,
            deadline: now + WINDOW,
            released: false,
            grant: None,
        });
        result
    }
}

fn retry(id: &str, reason: &str) -> Value {
    json!({"version":1, "status":"retry", "request_id":id, "reason":reason, "retry_ms":250})
}

fn expired(id: &str) -> Value {
    json!({"version":1, "status":"expired", "request_id":id, "reason":"expired_or_unknown"})
}

fn grant(id: &str, end: Instant, now: Instant) -> Value {
    json!({"version":1, "status":"granted", "request_id":id, "reason":"capacity_reserved",
        "remaining_ms":end.saturating_duration_since(now).as_millis()})
}

pub(super) fn handle(
    state: &mut DaemonState,
    config: &Config,
    pid: u32,
    req: IpcRequest,
) -> IpcResponse<Value> {
    let parsed = serde_json::from_value::<StartupRequest>(req.params.unwrap_or_default());
    match parsed
        .ok()
        .and_then(|params| dispatch(state, config, pid, params, Instant::now()))
    {
        Some(result) => IpcResponse::ok(req.id, result),
        None => IpcResponse::err(
            req.id,
            IpcErrorCode::InvalidRequest,
            "invalid startup_lease v1 request",
        ),
    }
}

fn dispatch(
    state: &mut DaemonState,
    config: &Config,
    pid: u32,
    params: StartupRequest,
    now: Instant,
) -> Option<Value> {
    let id = match &params {
        StartupRequest::Begin { version: 1 } => return Some(state.startup.begin(pid, now)),
        StartupRequest::Acquire {
            version: 1,
            request_id,
            ttl_s,
            ram_bytes,
            storage,
        } if (1..=60).contains(ttl_s)
            && *ram_bytes > 0
            && storage.expected_bytes > 0
            && storage.destination.is_absolute()
            && storage.destination.as_os_str().len() <= 4096
            && storage
                .required_mount
                .as_ref()
                .is_none_or(|p| p.is_absolute() && p.as_os_str().len() <= 4096) =>
        {
            request_id
        }
        StartupRequest::Release {
            version: 1,
            request_id,
        } => request_id,
        _ => return None,
    };
    if id.is_empty() || id.len() > 64 {
        return None;
    }
    let Some(ticket) = state
        .startup
        .tickets
        .iter_mut()
        .find(|t| t.pid == pid && &t.id == id && t.deadline > now)
    else {
        return Some(expired(id));
    };
    let active = state.leases.summaries(now);
    let lease_id = format!("startup:{id}");
    let live = active.iter().any(|lease| lease.id == lease_id);
    if ticket.grant.is_some() && !ticket.released && !live {
        return Some(expired(id));
    }
    let StartupRequest::Acquire {
        ttl_s,
        ram_bytes,
        storage,
        ..
    } = &params
    else {
        if live {
            state.leases.release_startup(&lease_id, now);
        }
        ticket.released = true;
        ticket.grant = None;
        return Some(
            json!({"version":1,"status":"released","reason":"reservation_released","request_id":id}),
        );
    };
    if ticket.released {
        return Some(expired(id));
    }
    if let Some((original, end)) = &ticket.grant {
        return (original == &params).then(|| grant(id, *end, now));
    }
    if active.iter().any(|lease| lease.slot == "startup") {
        return Some(retry(id, "slot_full"));
    }
    if state.governor.level() >= GovernorLevel::L2Containment
        || state
            .latest_telemetry
            .as_ref()
            .is_none_or(|s| s.memory.available_bytes < *ram_bytes)
    {
        return Some(retry(id, "memory_pressure"));
    }
    if let Some(reason) = state.leases.preview(storage).reason {
        return Some(retry(id, &reason));
    }
    if !state.io.permit("startup", id, pid, now) {
        return Some(retry(id, &state.io.admission(now).reason));
    }
    // Do not let a delayed retry outlive the original ticket.
    let ttl_s = (*ttl_s).min(ticket.deadline.saturating_duration_since(now).as_secs());
    if ttl_s == 0 {
        return Some(expired(id));
    }
    let lease = LeaseAcquireRequest {
        slot: "startup".into(),
        owner: id.clone(),
        pid,
        ttl_s,
        storage: Some(storage.clone()),
    };
    if state
        .leases
        .acquire(&lease, pid, config, now)
        .lease
        .is_none()
    {
        return Some(retry(id, "slot_full"));
    }
    state.io.granted(now);
    let end = now + Duration::from_secs(ttl_s);
    let result = grant(id, end, now);
    ticket.grant = Some((params, end));
    Some(result)
}

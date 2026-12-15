//! Versioned JSON-RPC IPC protocol types, framing, and socket path helpers for `resource-cop`.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;

use rcop_core::{
    GovernorLevel, HardeningStatus, HostHardware, PlatformCapabilities, ProfileName,
    TelemetrySnapshot,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub mod mesh;
pub mod snapshot;

/// Current IPC protocol schema version.
pub const IPC_SCHEMA_VERSION: u32 = 1;

/// System Guard Mode socket path.
pub const SYSTEM_SOCKET_PATH: &str = "/run/resource-cop/daemon.sock";

/// Maximum size of a single JSON-RPC frame (1 MiB) to bound memory usage.
pub const MAX_FRAME_BYTES: usize = 1024 * 1024;

/// JSON-RPC error codes used by `resource-copd`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(i32)]
pub enum IpcErrorCode {
    InvalidRequest = -32600,
    MethodNotFound = -32601,
    InternalError = -32603,
    UnsupportedSchemaVersion = -32001,
    UnauthorizedPeer = -32002,
}

impl IpcErrorCode {
    pub fn as_i32(self) -> i32 {
        self as i32
    }
}

/// Daemon privilege mode reported in `status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DaemonMode {
    User,
    SystemGuard,
}

/// Errors produced by IPC framing or protocol decoding.
#[derive(Debug, Error)]
pub enum IpcError {
    #[error("IPC I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("IPC JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("IPC frame exceeded maximum size of {MAX_FRAME_BYTES} bytes")]
    FrameTooLarge,

    #[error("IPC connection closed before frame completed")]
    UnexpectedEof,

    #[error("IPC error ({code}): {message}")]
    Remote { code: i32, message: String },
}

/// Parameters for the optional Linux startup capacity contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum StartupRequest {
    Begin {
        version: u32,
    },
    Acquire {
        version: u32,
        request_id: String,
        ttl_s: u64,
        ram_bytes: u64,
        storage: rcop_core::storage::StorageRequest,
    },
    Release {
        version: u32,
        request_id: String,
    },
}

/// Typed RPC methods supported in schema v1.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RpcMethod {
    Ping,
    Status,
    Budget,
    StartupLease,
    LeaseAcquire,
    LeaseRenew,
    LeaseRelease,
    LeaseList,
    Freeze,
    Thaw,
    Incidents,
    SetProfile,
    Snapshot,
    ServiceObservation,
}

/// Versioned JSON-RPC request envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IpcRequest {
    pub jsonrpc: String,
    pub schema_version: u32,
    pub id: u64,
    pub method: RpcMethod,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<serde_json::Value>,
}

impl IpcRequest {
    /// Creates a new v1 request for the given method.
    pub fn new(id: u64, method: RpcMethod) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            schema_version: IPC_SCHEMA_VERSION,
            id,
            method,
            params: None,
        }
    }

    /// Creates a new v1 request with serialized JSON parameters.
    pub fn with_params<P: Serialize>(
        id: u64,
        method: RpcMethod,
        params: &P,
    ) -> Result<Self, IpcError> {
        Ok(Self {
            jsonrpc: "2.0".to_string(),
            schema_version: IPC_SCHEMA_VERSION,
            id,
            method,
            params: Some(serde_json::to_value(params)?),
        })
    }
}

/// Raw request envelope used by the server to validate `schema_version` deterministically.
#[derive(Debug, Deserialize)]
struct RawIpcRequest {
    jsonrpc: Option<String>,
    schema_version: Option<u32>,
    id: Option<u64>,
    method: Option<String>,
    #[serde(default)]
    params: Option<serde_json::Value>,
}

/// Structured JSON-RPC error object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpcRpcError {
    pub code: i32,
    pub message: String,
}

/// Versioned JSON-RPC response envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IpcResponse<T> {
    pub jsonrpc: String,
    pub schema_version: u32,
    pub id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<T>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<IpcRpcError>,
}

impl<T> IpcResponse<T> {
    /// Builds a successful v1 response.
    pub fn ok(id: u64, result: T) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            schema_version: IPC_SCHEMA_VERSION,
            id,
            result: Some(result),
            error: None,
        }
    }

    /// Builds a structured v1 error response.
    pub fn err(id: u64, code: IpcErrorCode, message: impl Into<String>) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            schema_version: IPC_SCHEMA_VERSION,
            id,
            result: None,
            error: Some(IpcRpcError {
                code: code.as_i32(),
                message: message.into(),
            }),
        }
    }
}

/// Payload returned by `ping`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PingResult {
    pub pong: bool,
    pub daemon_version: String,
    pub schema_version: u32,
}

/// Summary of an active concurrency lease returned in `status` and `budget`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseSummary {
    pub id: String,
    pub slot: String,
    pub owner: String,
    pub pid: u32,
    pub ttl_s: u64,
}

/// Summary of a top memory-consuming process/cgroup group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryGroupSummary {
    pub name: String,
    pub total_bytes: u64,
    pub process_count: u32,
}

/// Workload kind for `rcop budget`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetKind {
    Build,
    Test,
    Container,
    Agent,
}

/// Request parameters for `budget`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BudgetRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage: Option<rcop_core::storage::StorageRequest>,
    #[serde(default)]
    pub need_ram_bytes: Option<u64>,
    #[serde(default)]
    pub need_disk_bytes: Option<u64>,
    #[serde(default)]
    pub kind: Option<BudgetKind>,
}

/// Admission-control decision for `rcop budget`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetDecision {
    Allow,
    AllowConstrained,
    Deny,
}

impl BudgetDecision {
    /// Deterministic POSIX exit code for `rcop budget`.
    pub fn exit_code(self) -> u8 {
        match self {
            Self::Allow => 0,
            Self::AllowConstrained => 2,
            Self::Deny => 3,
        }
    }
}

/// Host-wide advisory signal. Percentages on the wire avoid floating-point ambiguity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IoAdmission {
    pub deferred: bool,
    pub reason: String,
    pub scope: String,
    pub psi_some_avg10_basis_points: Option<u16>,
    pub max_in_flight: Option<u64>,
    pub enter_pct: u8,
    pub exit_pct: u8,
    pub min_in_flight: u64,
    pub sustain_ms: u64,
    pub retry_ms: u64,
    pub queued: usize,
    pub attribution_available: bool,
    pub readers: Vec<String>,
    pub writers: Vec<String>,
    pub waiters: Vec<String>,
}

/// Payload returned by `budget` (schema v1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BudgetResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage: Option<rcop_core::storage::StoragePreview>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub io: Option<IoAdmission>,
    pub schema_version: u32,
    pub decision: BudgetDecision,
    pub level: GovernorLevel,
    pub headroom_ram_mib: u64,
    pub headroom_disk_mib: u64,
    pub recommended_jobs: usize,
    pub recommended_memory_max_mib: u64,
    pub active_leases: Vec<LeaseSummary>,
    pub reasons: Vec<String>,
}

/// Request parameters for `lease_acquire`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseAcquireRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage: Option<rcop_core::storage::StorageRequest>,
    pub slot: String,
    pub owner: String,
    pub pid: u32,
    pub ttl_s: u64,
}

/// Outcome status for `lease_acquire`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LeaseAcquireStatus {
    Granted,
    DeniedSlotFull,
    DeniedStorage,
    DeferredIo,
}

/// Payload returned by `lease_acquire` (schema v1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseAcquireResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage: Option<rcop_core::storage::StoragePreview>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub io: Option<IoAdmission>,
    pub schema_version: u32,
    pub status: LeaseAcquireStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lease: Option<LeaseSummary>,
    pub active_in_slot: usize,
    pub capacity: usize,
}

/// Request parameters for `lease_renew`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseRenewRequest {
    pub id: String,
    pub ttl_s: u64,
}

/// Request parameters for `lease_release`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseReleaseRequest {
    pub id: String,
}

/// Payload returned by `lease_renew` and `lease_release` (schema v1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseActionResult {
    pub schema_version: u32,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lease: Option<LeaseSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// Payload returned by `lease_list` (schema v1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseListResult {
    pub schema_version: u32,
    pub leases: Vec<LeaseSummary>,
}

/// Request parameters for `freeze` and `thaw`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FreezeThawRequest {
    pub target: String,
}

/// Payload returned by `freeze` and `thaw` (schema v1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FreezeThawResult {
    pub schema_version: u32,
    pub ok: bool,
    pub action: String,
    pub target: String,
    pub resolved_cgroup: String,
    pub frozen: bool,
    pub protected_rejected: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// Request parameters for `incidents`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IncidentsRequest {
    pub last: usize,
}

/// Summary of a recorded Black-Box incident snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IncidentSummary {
    pub timestamp_unix_ms: u64,
    pub level: String,
    pub trigger: String,
    pub action: String,
    pub target: String,
    pub file: String,
}

/// Payload returned by `incidents` (schema v1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IncidentsResult {
    pub schema_version: u32,
    pub incidents: Vec<IncidentSummary>,
}

/// Request parameters for `set_profile`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetProfileRequest {
    pub profile: ProfileName,
}

/// Payload returned by `set_profile` (schema v1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetProfileResult {
    pub schema_version: u32,
    pub previous_profile: ProfileName,
    pub active_profile: ProfileName,
}

/// Observation journal progress, including losses since daemon startup.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvidenceStatus {
    pub samples: u64,
    pub dropped: u64,
    pub saved: u64,
    pub queue_capacity: usize,
    pub workloads: Option<serde_json::Value>,
}

/// Separate daemon resource cost telemetry (schema v1).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DaemonCostTelemetry {
    pub cpu_time_us: u64,
    pub rss_bytes: u64,
    pub open_handles: u64,
    pub sample_latency_us: u64,
    pub max_sample_latency_us: u64,
    pub upstream_sampler_count: u64,
}

/// Separate mesh exporter resource cost telemetry (schema v1).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ExporterCostTelemetry {
    pub enabled: bool,
    pub cpu_time_us: u64,
    pub rss_bytes: u64,
    pub open_handles: u64,
    pub queue_depth: u64,
    pub export_latency_us: u64,
    pub max_export_latency_us: u64,
    pub worker_count: u64,
    pub sampler_count: u64,
    pub exported_frames: u64,
    pub dropped_coalesced: u64,
    pub connect_failures: u64,
    pub write_failures: u64,
}

/// Separate daemon and exporter cost telemetry returned in `status` (schema v1).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CostTelemetry {
    pub daemon: DaemonCostTelemetry,
    pub exporter: ExporterCostTelemetry,
}

/// Payload returned by `status` (schema v1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatusResult {
    pub schema_version: u32,
    pub daemon_version: String,
    pub mode: DaemonMode,
    pub active_profile: ProfileName,
    pub socket_path: String,
    pub hardware: HostHardware,
    pub capabilities: PlatformCapabilities,
    #[serde(default)]
    pub governor_level: GovernorLevel,
    #[serde(default)]
    pub telemetry: Option<TelemetrySnapshot>,
    #[serde(default)]
    pub root_fs: Option<rcop_core::TmpfsTelemetry>,
    #[serde(default)]
    pub hardening: Option<HardeningStatus>,
    #[serde(default)]
    pub active_throttled_scopes: usize,
    #[serde(default)]
    pub active_frozen_scopes: usize,
    #[serde(default)]
    pub active_leases: Vec<LeaseSummary>,
    #[serde(default)]
    pub frozen_scopes: Vec<String>,
    #[serde(default)]
    pub top_memory_groups: Vec<MemoryGroupSummary>,
    #[serde(default)]
    pub incidents_recorded: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<EvidenceStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_telemetry: Option<CostTelemetry>,
}

/// Validates and decodes an incoming JSON-RPC request line.
///
/// Missing or mismatched `schema_version` returns an `Err(IpcResponse<serde_json::Value>)`
/// with [`IpcErrorCode::UnsupportedSchemaVersion`] so callers receive a deterministic error.
pub fn decode_and_validate_request(
    line: &str,
) -> Result<IpcRequest, IpcResponse<serde_json::Value>> {
    let raw: RawIpcRequest = serde_json::from_str(line).map_err(|e| {
        IpcResponse::err(
            0,
            IpcErrorCode::InvalidRequest,
            format!("malformed JSON-RPC request: {e}"),
        )
    })?;

    let id = raw.id.unwrap_or(0);

    if raw.jsonrpc.as_deref() != Some("2.0") {
        return Err(IpcResponse::err(
            id,
            IpcErrorCode::InvalidRequest,
            "missing or invalid jsonrpc version (expected \"2.0\")",
        ));
    }

    match raw.schema_version {
        Some(v) if v == IPC_SCHEMA_VERSION => {}
        Some(other) => {
            return Err(IpcResponse::err(
                id,
                IpcErrorCode::UnsupportedSchemaVersion,
                format!("unsupported IPC schema_version {other} (expected {IPC_SCHEMA_VERSION})"),
            ));
        }
        None => {
            return Err(IpcResponse::err(
                id,
                IpcErrorCode::UnsupportedSchemaVersion,
                format!("missing IPC schema_version (expected {IPC_SCHEMA_VERSION})"),
            ));
        }
    }

    let method = match raw.method.as_deref() {
        Some("ping") => RpcMethod::Ping,
        Some("status") => RpcMethod::Status,
        Some("budget") => RpcMethod::Budget,
        Some("startup_lease") => RpcMethod::StartupLease,
        Some("lease_acquire") => RpcMethod::LeaseAcquire,
        Some("lease_renew") => RpcMethod::LeaseRenew,
        Some("lease_release") => RpcMethod::LeaseRelease,
        Some("lease_list") => RpcMethod::LeaseList,
        Some("freeze") => RpcMethod::Freeze,
        Some("thaw") => RpcMethod::Thaw,
        Some("incidents") => RpcMethod::Incidents,
        Some("set_profile") => RpcMethod::SetProfile,
        Some("snapshot") => RpcMethod::Snapshot,
        Some("service_observation") => RpcMethod::ServiceObservation,
        Some(other) => {
            return Err(IpcResponse::err(
                id,
                IpcErrorCode::MethodNotFound,
                format!("unknown RPC method '{other}'"),
            ));
        }
        None => {
            return Err(IpcResponse::err(
                id,
                IpcErrorCode::InvalidRequest,
                "missing RPC method",
            ));
        }
    };

    Ok(IpcRequest {
        jsonrpc: "2.0".to_string(),
        schema_version: IPC_SCHEMA_VERSION,
        id,
        method,
        params: raw.params,
    })
}

/// Writes a single newline-delimited JSON frame.
pub fn write_frame<W: Write, T: Serialize>(writer: &mut W, payload: &T) -> Result<(), IpcError> {
    let mut encoded = serde_json::to_vec(payload)?;
    if encoded.len() + 1 > MAX_FRAME_BYTES {
        return Err(IpcError::FrameTooLarge);
    }
    encoded.push(b'\n');
    writer.write_all(&encoded)?;
    writer.flush()?;
    Ok(())
}

/// Reads a single newline-delimited JSON frame with a bounded size limit.
pub fn read_frame_line<R: Read>(reader: &mut BufReader<R>) -> Result<String, IpcError> {
    let mut buf = Vec::new();
    let bytes = reader.read_until(b'\n', &mut buf)?;
    if bytes == 0 {
        return Err(IpcError::UnexpectedEof);
    }
    if buf.len() > MAX_FRAME_BYTES {
        return Err(IpcError::FrameTooLarge);
    }
    String::from_utf8(buf).map_err(|e| {
        IpcError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("invalid UTF-8 in IPC frame: {e}"),
        ))
    })
}

/// Resolves the User Mode socket path (`$XDG_RUNTIME_DIR/resource-cop/daemon.sock`).
pub fn resolve_user_socket_path() -> Result<PathBuf, IpcError> {
    #[cfg(target_os = "macos")]
    if std::env::var_os("XDG_RUNTIME_DIR").is_none_or(|v| v.is_empty()) {
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return Ok(
                PathBuf::from(home).join(".local/share/resource-cop/run/resource-cop/daemon.sock")
            );
        }
    }
    let runtime_dir = std::env::var("XDG_RUNTIME_DIR")
        .ok()
        .filter(|v| !v.is_empty())
        .ok_or_else(|| {
            IpcError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "XDG_RUNTIME_DIR is not set; cannot resolve User Mode socket path",
            ))
        })?;
    Ok(PathBuf::from(runtime_dir)
        .join("resource-cop")
        .join("daemon.sock"))
}

/// Resolves the active socket path, preferring User Mode `$XDG_RUNTIME_DIR` if present,
/// or falling back to System Guard Mode `/run/resource-cop/daemon.sock` if it exists.
pub fn resolve_client_socket_path() -> Result<PathBuf, IpcError> {
    if let Ok(user_sock) = resolve_user_socket_path() {
        if user_sock.exists() {
            return Ok(user_sock);
        }
    }
    let sys_sock = PathBuf::from(SYSTEM_SOCKET_PATH);
    if sys_sock.exists() {
        return Ok(sys_sock);
    }
    resolve_user_socket_path()
}

/// Check the Linux watchdog before entering a heavy disk walk. Keep standalone
/// scans available when there is no daemon. A live, unresponsive provider does
/// not count as approval.
#[cfg(unix)]
pub fn check_scan(socket: Option<&PathBuf>) -> Result<(), String> {
    use std::os::unix::net::UnixStream;
    use std::time::Duration;
    let Some(path) = socket
        .cloned()
        .or_else(|| resolve_client_socket_path().ok())
    else {
        return Ok(());
    };
    if !cfg!(target_os = "linux") || !path.exists() {
        return Ok(());
    }
    let mut stream = UnixStream::connect(&path).map_err(|e| e.to_string())?;
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .map_err(|e| e.to_string())?;
    let request = IpcRequest::new(1, RpcMethod::Budget);
    write_frame(&mut stream, &request).map_err(|e| e.to_string())?;
    let raw = read_frame_line(&mut BufReader::new(stream)).map_err(|e| e.to_string())?;
    let response: IpcResponse<BudgetResult> =
        serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    let budget = response.result.ok_or("scan admission unavailable")?;
    if let Some(io) = budget.io.filter(|io| io.deferred) {
        return Err(format!("{}: defer scan for {} ms", io.reason, io.retry_ms));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rcop_core::{
        ContainerCapability, CpuIoCapability, FreezeCapability, MemoryCapCapability,
        PressureSignalCapability, TmpfsCapability, TrayCapability,
    };

    #[test]
    fn roundtrips_ping_and_status_requests_and_responses() {
        let req = IpcRequest::new(42, RpcMethod::Ping);
        let json = serde_json::to_string(&req).unwrap();
        let decoded = decode_and_validate_request(&json).unwrap();
        assert_eq!(decoded, req);

        let caps = PlatformCapabilities {
            platform: "linux".into(),
            pressure_signals: PressureSignalCapability {
                psi_epoll: true,
                cgroup_memory_pressure: true,
                mechanism: "psi".into(),
            },
            memory_caps: MemoryCapCapability {
                hard_cap: true,
                soft_throttle: true,
                mechanism: "cgroups".into(),
            },
            cpu_io_restraint: CpuIoCapability {
                cpu_quota: true,
                cpu_weight: true,
                io_weight: true,
                nice: true,
                ionice: true,
                mechanism: "cgroups".into(),
            },
            freeze_thaw: FreezeCapability {
                cgroup_freeze: true,
                process_group_signal: true,
                mechanism: "cgroup.freeze".into(),
            },
            container_caps: ContainerCapability {
                dedicated_slice: true,
                vm_config_audit: false,
                mechanism: "slice".into(),
            },
            tmpfs_monitoring: TmpfsCapability {
                statvfs_available: true,
                open_fd_check: true,
                mechanism: "statvfs".into(),
            },
            tray_support: TrayCapability {
                status_notifier_item: true,
                menu_bar: false,
                notification_area: false,
                mechanism: "ksni".into(),
            },
        };

        let status = StatusResult {
            schema_version: IPC_SCHEMA_VERSION,
            daemon_version: "0.1.0".into(),
            mode: DaemonMode::User,
            active_profile: ProfileName::Balanced,
            socket_path: "/run/user/1000/resource-cop/daemon.sock".into(),
            hardware: HostHardware {
                ram_bytes: 16 * 1024 * 1024 * 1024,
                cpu_cores: 8,
            },
            capabilities: caps,
            governor_level: GovernorLevel::L0Healthy,
            telemetry: None,
            root_fs: None,
            hardening: None,
            active_throttled_scopes: 0,
            active_frozen_scopes: 0,
            active_leases: Vec::new(),
            frozen_scopes: Vec::new(),
            top_memory_groups: Vec::new(),
            incidents_recorded: 0,
            evidence: None,
            cost_telemetry: None,
        };
        let resp = IpcResponse::ok(7, status.clone());
        let resp_json = serde_json::to_string(&resp).unwrap();
        let parsed: IpcResponse<StatusResult> = serde_json::from_str(&resp_json).unwrap();
        assert_eq!(parsed.result, Some(status));
        assert!(parsed.error.is_none());
    }

    #[test]
    fn known_bad_mismatched_and_missing_schema_version_rejected_deterministically() {
        let wrong_version = r#"{"jsonrpc":"2.0","schema_version":99,"id":1,"method":"ping"}"#;
        let err = decode_and_validate_request(wrong_version).unwrap_err();
        let rpc_err = err.error.expect("must contain error");
        assert_eq!(
            rpc_err.code,
            IpcErrorCode::UnsupportedSchemaVersion.as_i32()
        );
        assert!(rpc_err.message.contains("99"));

        let missing_version = r#"{"jsonrpc":"2.0","id":2,"method":"status"}"#;
        let err2 = decode_and_validate_request(missing_version).unwrap_err();
        let rpc_err2 = err2.error.expect("must contain error");
        assert_eq!(
            rpc_err2.code,
            IpcErrorCode::UnsupportedSchemaVersion.as_i32()
        );
        assert!(rpc_err2.message.contains("missing"));
    }
}

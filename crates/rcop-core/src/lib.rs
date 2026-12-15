pub mod allowlist;
pub mod audit;
pub mod blackbox;
pub mod config;
pub mod error;
pub mod governor;
pub mod hygiene;
pub mod platform;
pub mod polkit;
pub mod processes;
pub mod storage;
pub mod telemetry;
pub mod tmog;

pub use allowlist::{
    ProcessCandidate, ProtectedAllowlist, ProtectionError, DEFAULT_PROTECTED_COMMS,
};
pub use audit::{
    build_unified_diff, AppliedFix, AuditFinding, AuditRemediation, AuditReport, AuditSeverity,
};

pub use blackbox::{
    write_incident_snapshot, BlackBoxFrame, BlackBoxFrameRecord, BlackBoxRingBuffer,
    IncidentSnapshot, TopMemoryGroup, TopMemoryGroupRecord, BLACKBOX_MAX_BYTES,
};

pub use config::{
    AgentsConfig, BuildsConfig, CargoConfig, Config, ContainersConfig, MeshConfig, ProfileName,
    TmpfsConfig, SYSTEM_POLICY_PATH, USER_CONFIG_REL_PATH,
};
pub use error::CoreError;
pub use governor::{GovernorAction, GovernorLevel, GovernorStateMachine, GovernorThresholds};
pub use hygiene::{
    contains_forbidden_component, lexical_normalize, validate_allowlisted_candidate, AllowlistRoot,
    CacheCategory, DeletionOutcome, OpenFdHolder, SafetyGateError, DEV_ARTIFACT_DIR_NAMES,
    FORBIDDEN_PATH_COMPONENTS,
};
pub use platform::{
    ContainerCapability, CpuIoCapability, FreezeCapability, HostHardware, MemoryCapCapability,
    PlatformBackend, PlatformCapabilities, PressureSignalCapability, TmpfsCapability,
    TrayCapability,
};
pub use polkit::{build_pkexec_args, PolkitAction};
pub use processes::{
    aggregate_processes, daemon_has_active_workload, detect_mcp_lsp_name, is_idle_high_mem_process,
    is_known_heavy_daemon, is_orphan_process, normalize_process_signature, AggregatedProcessGroup,
    ProcessGroupBy, ProcessReport, ProcessSample, BUILTIN_MCP_LSP_SIGNATURES,
    DEFAULT_IDLE_AGENT_MEM_BYTES, DEFAULT_IDLE_DAEMON_MEM_BYTES, DEFAULT_MAX_MCP_DUPES,
    DEFAULT_MCP_MEM_THRESHOLD_BYTES,
};
pub use telemetry::{
    HardeningStatus, MemoryTelemetry, MlockStatus, OomScoreStatus, PsiMetric, PsiStall,
    PsiTelemetry, SwapTelemetry, TelemetrySnapshot, TmpfsTelemetry, ZramTelemetry,
};
pub use tmog::{
    detect_tmog, detect_tmog_with_path_env, launch_tmog, launch_tmog_with_path_env,
    TmogAvailability, TmogLaunchOutcome, TMOG_INSTALL_URL,
};

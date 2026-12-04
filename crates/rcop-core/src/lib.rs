pub mod allowlist;
pub mod blackbox;
pub mod config;
pub mod error;
pub mod governor;
pub mod platform;
pub mod telemetry;

pub use allowlist::{
    ProcessCandidate, ProtectedAllowlist, ProtectionError, DEFAULT_PROTECTED_COMMS,
};

pub use blackbox::{
    write_incident_snapshot, BlackBoxFrame, BlackBoxFrameRecord, BlackBoxRingBuffer,
    IncidentSnapshot, TopMemoryGroup, TopMemoryGroupRecord, BLACKBOX_MAX_BYTES,
};

pub use config::{
    AgentsConfig, BuildsConfig, CargoConfig, Config, ContainersConfig, ProfileName, TmpfsConfig,
    SYSTEM_POLICY_PATH, USER_CONFIG_REL_PATH,
};
pub use error::CoreError;
pub use governor::{GovernorAction, GovernorLevel, GovernorStateMachine, GovernorThresholds};
pub use platform::{
    ContainerCapability, CpuIoCapability, FreezeCapability, HostHardware, MemoryCapCapability,
    PlatformBackend, PlatformCapabilities, PressureSignalCapability, TmpfsCapability,
    TrayCapability,
};
pub use telemetry::{
    HardeningStatus, MemoryTelemetry, MlockStatus, OomScoreStatus, PsiMetric, PsiStall,
    PsiTelemetry, SwapTelemetry, TelemetrySnapshot, TmpfsTelemetry, ZramTelemetry,
};

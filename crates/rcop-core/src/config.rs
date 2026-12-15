use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{CoreError, HostHardware};

/// Default user config relative path under `$XDG_CONFIG_HOME` / `~/.config`.
pub const USER_CONFIG_REL_PATH: &str = "resource-cop/config.toml";
/// Default system-wide policy override path.
pub const SYSTEM_POLICY_PATH: &str = "/etc/resource-cop/policy.toml";

const ONE_GIB: u64 = 1024 * 1024 * 1024;
const ONE_AND_HALF_GIB: u64 = 1536 * 1024 * 1024;

/// Built-in workstation resource profiles (PRD Section 8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProfileName {
    #[default]
    Balanced,
    AgentSwarm,
    BuildSprint,
    QuietBattery,
}

impl ProfileName {
    /// Returns the canonical kebab-case profile name.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Balanced => "balanced",
            Self::AgentSwarm => "agent-swarm",
            Self::BuildSprint => "build-sprint",
            Self::QuietBattery => "quiet-battery",
        }
    }
}

/// Resolved, validated runtime configuration for `resource-cop`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Config {
    pub profile: ProfileName,
    pub cargo: CargoConfig,
    pub containers: ContainersConfig,
    pub builds: BuildsConfig,
    pub agents: AgentsConfig,
    pub tmpfs: TmpfsConfig,
    #[serde(default)]
    pub mesh: MeshConfig,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CargoConfig {
    pub jobs: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContainersConfig {
    pub memory_max_percent: u8,
    pub memory_max_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildsConfig {
    pub memory_high_percent: u8,
    pub memory_high_bytes: u64,
    pub max_concurrent_builds: usize,
    pub cpu_quota_percent: u8,
    pub io_weight: u16,
    pub freeze_background_apps: bool,
    pub pause_background_indexers: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentsConfig {
    pub max_mcp_dupes: usize,
    pub auto_freeze_idle_minutes: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TmpfsConfig {
    pub warn_bytes: u64,
}

/// Default-off opt-in configuration for passive local `meshd` IPC export.
///
/// Network listeners and remote control endpoints are intentionally absent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeshConfig {
    pub enabled: bool,
    pub meshd_socket: Option<PathBuf>,
    pub export_interval_ms: u64,
}

impl Default for MeshConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            meshd_socket: None,
            export_interval_ms: 5_000,
        }
    }
}

/// Partial TOML representation for deserializing user or system config files.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct PartialConfig {
    general: Option<PartialGeneral>,
    cargo: Option<PartialCargo>,
    containers: Option<PartialContainers>,
    builds: Option<PartialBuilds>,
    agents: Option<PartialAgents>,
    tmpfs: Option<PartialTmpfs>,
    mesh: Option<PartialMesh>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct PartialGeneral {
    profile: Option<ProfileName>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct PartialCargo {
    jobs: Option<usize>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct PartialContainers {
    memory_max_percent: Option<u8>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct PartialBuilds {
    memory_high_percent: Option<u8>,
    max_concurrent_builds: Option<usize>,
    cpu_quota_percent: Option<u8>,
    io_weight: Option<u16>,
    freeze_background_apps: Option<bool>,
    pause_background_indexers: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct PartialAgents {
    max_mcp_dupes: Option<usize>,
    auto_freeze_idle_minutes: Option<u32>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct PartialTmpfs {
    warn_gib: Option<f64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct PartialMesh {
    enabled: Option<bool>,
    meshd_socket: Option<PathBuf>,
    export_interval_ms: Option<u64>,
}

impl Config {
    /// Computes hardware-proportional defaults for the given profile and host hardware.
    pub fn from_profile(profile: ProfileName, hardware: HostHardware) -> Result<Self, CoreError> {
        if hardware.ram_bytes == 0 || hardware.cpu_cores == 0 {
            return Err(CoreError::Validation(
                "host hardware must have non-zero RAM and CPU cores".to_string(),
            ));
        }

        let ram_gib = hardware.ram_gib();
        let max_jobs = hardware.cpu_cores.saturating_sub(2).max(1);
        let min_jobs = 2.min(max_jobs);
        let default_cargo_jobs = (ram_gib / 3).clamp(min_jobs as u64, max_jobs as u64) as usize;

        let default_tmpfs_warn_bytes = ONE_AND_HALF_GIB.min(hardware.ram_bytes * 10 / 100).max(1);

        let (
            containers_pct,
            builds_pct,
            max_concurrent_builds,
            cpu_quota_percent,
            io_weight,
            freeze_bg,
            pause_indexers,
            max_mcp_dupes,
            auto_freeze_idle_minutes,
        ) = match profile {
            ProfileName::Balanced => (45, 50, 2, 100, 100, false, false, 4, None),
            ProfileName::AgentSwarm => (40, 35, 1, 100, 100, false, false, 2, Some(15)),
            ProfileName::BuildSprint => (35, 70, 2, 100, 200, true, true, 4, Some(10)),
            ProfileName::QuietBattery => (30, 40, 1, 50, 25, false, true, 3, Some(10)),
        };

        let cfg = Self {
            profile,
            cargo: CargoConfig {
                jobs: default_cargo_jobs,
            },
            containers: ContainersConfig {
                memory_max_percent: containers_pct,
                memory_max_bytes: pct_of(hardware.ram_bytes, containers_pct),
            },
            builds: BuildsConfig {
                memory_high_percent: builds_pct,
                memory_high_bytes: pct_of(hardware.ram_bytes, builds_pct),
                max_concurrent_builds,
                cpu_quota_percent,
                io_weight,
                freeze_background_apps: freeze_bg,
                pause_background_indexers: pause_indexers,
            },
            agents: AgentsConfig {
                max_mcp_dupes,
                auto_freeze_idle_minutes,
            },
            tmpfs: TmpfsConfig {
                warn_bytes: default_tmpfs_warn_bytes,
            },
            mesh: MeshConfig::default(),
        };
        cfg.validate(hardware)?;
        Ok(cfg)
    }

    /// Loads configuration from optional user config and optional system override paths.
    ///
    /// Precedence (lowest to highest):
    /// 1. Hardware-proportional defaults for the selected profile
    /// 2. User config (`~/.config/resource-cop/config.toml`)
    /// 3. System policy override (`/etc/resource-cop/policy.toml`)
    pub fn load_from_paths(
        user_path: Option<&Path>,
        system_path: Option<&Path>,
        hardware: HostHardware,
    ) -> Result<Self, CoreError> {
        let user_partial = match user_path {
            Some(p) if p.exists() => Some(parse_partial_toml(p)?),
            _ => None,
        };
        let system_partial = match system_path {
            Some(p) if p.exists() => Some(parse_partial_toml(p)?),
            _ => None,
        };

        let profile = system_partial
            .as_ref()
            .and_then(|c| c.general.as_ref()?.profile)
            .or_else(|| {
                user_partial
                    .as_ref()
                    .and_then(|c| c.general.as_ref()?.profile)
            })
            .unwrap_or_default();

        let mut cfg = Self::from_profile(profile, hardware)?;

        if let Some(ref u) = user_partial {
            cfg.apply_partial(u, hardware)?;
        }
        if let Some(ref s) = system_partial {
            cfg.apply_partial(s, hardware)?;
        }

        cfg.validate(hardware)?;
        Ok(cfg)
    }

    /// Loads configuration from a single explicit TOML file path (failing if it does not exist).
    pub fn load_explicit_file(path: &Path, hardware: HostHardware) -> Result<Self, CoreError> {
        if !path.exists() {
            return Err(CoreError::Io {
                path: path.display().to_string(),
                source: std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "explicit config file does not exist",
                ),
            });
        }
        let partial = parse_partial_toml(path)?;
        let profile = partial
            .general
            .as_ref()
            .and_then(|g| g.profile)
            .unwrap_or_default();
        let mut cfg = Self::from_profile(profile, hardware)?;
        cfg.apply_partial(&partial, hardware)?;
        cfg.validate(hardware)?;
        Ok(cfg)
    }

    /// Resolves the default user config path from `XDG_CONFIG_HOME` or `HOME`.
    pub fn default_user_config_path() -> Option<PathBuf> {
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
            if !xdg.is_empty() {
                return Some(PathBuf::from(xdg).join(USER_CONFIG_REL_PATH));
            }
        }
        std::env::var("HOME")
            .ok()
            .filter(|h| !h.is_empty())
            .map(|h| PathBuf::from(h).join(".config").join(USER_CONFIG_REL_PATH))
    }

    fn apply_partial(
        &mut self,
        partial: &PartialConfig,
        hardware: HostHardware,
    ) -> Result<(), CoreError> {
        if let Some(ref cargo) = partial.cargo {
            if let Some(jobs) = cargo.jobs {
                self.cargo.jobs = jobs;
            }
        }
        if let Some(ref containers) = partial.containers {
            if let Some(pct) = containers.memory_max_percent {
                self.containers.memory_max_percent = pct;
                self.containers.memory_max_bytes = pct_of(hardware.ram_bytes, pct);
            }
        }
        if let Some(ref builds) = partial.builds {
            if let Some(pct) = builds.memory_high_percent {
                self.builds.memory_high_percent = pct;
                self.builds.memory_high_bytes = pct_of(hardware.ram_bytes, pct);
            }
            if let Some(max_builds) = builds.max_concurrent_builds {
                self.builds.max_concurrent_builds = max_builds;
            }
            if let Some(quota) = builds.cpu_quota_percent {
                self.builds.cpu_quota_percent = quota;
            }
            if let Some(io_weight) = builds.io_weight {
                self.builds.io_weight = io_weight;
            }
            if let Some(freeze_bg) = builds.freeze_background_apps {
                self.builds.freeze_background_apps = freeze_bg;
            }
            if let Some(pause_idx) = builds.pause_background_indexers {
                self.builds.pause_background_indexers = pause_idx;
            }
        }
        if let Some(ref agents) = partial.agents {
            if let Some(dupes) = agents.max_mcp_dupes {
                self.agents.max_mcp_dupes = dupes;
            }
            if let Some(mins) = agents.auto_freeze_idle_minutes {
                self.agents.auto_freeze_idle_minutes = Some(mins);
            }
        }
        if let Some(ref tmpfs) = partial.tmpfs {
            if let Some(warn_gib) = tmpfs.warn_gib {
                if !warn_gib.is_finite() || warn_gib <= 0.0 {
                    return Err(CoreError::Validation(format!(
                        "tmpfs.warn_gib must be a positive finite number, got {warn_gib}"
                    )));
                }
                self.tmpfs.warn_bytes = (warn_gib * ONE_GIB as f64).round() as u64;
            }
        }
        if let Some(ref mesh) = partial.mesh {
            if let Some(enabled) = mesh.enabled {
                self.mesh.enabled = enabled;
            }
            if let Some(ref sock) = mesh.meshd_socket {
                self.mesh.meshd_socket = Some(sock.clone());
            }
            if let Some(interval_ms) = mesh.export_interval_ms {
                self.mesh.export_interval_ms = interval_ms;
            }
        }
        Ok(())
    }

    /// Validates semantic bounds of all resolved config fields.
    pub fn validate(&self, hardware: HostHardware) -> Result<(), CoreError> {
        if self.cargo.jobs == 0 {
            return Err(CoreError::Validation("cargo.jobs must be >= 1".to_string()));
        }
        if !(1..=95).contains(&self.containers.memory_max_percent) {
            return Err(CoreError::Validation(format!(
                "containers.memory_max_percent must be in 1..=95, got {}",
                self.containers.memory_max_percent
            )));
        }
        if !(1..=95).contains(&self.builds.memory_high_percent) {
            return Err(CoreError::Validation(format!(
                "builds.memory_high_percent must be in 1..=95, got {}",
                self.builds.memory_high_percent
            )));
        }
        if self.builds.max_concurrent_builds == 0 || self.builds.max_concurrent_builds > 64 {
            return Err(CoreError::Validation(format!(
                "builds.max_concurrent_builds must be in 1..=64, got {}",
                self.builds.max_concurrent_builds
            )));
        }
        if !(1..=100).contains(&self.builds.cpu_quota_percent) {
            return Err(CoreError::Validation(format!(
                "builds.cpu_quota_percent must be in 1..=100, got {}",
                self.builds.cpu_quota_percent
            )));
        }
        if !(1..=10_000).contains(&self.builds.io_weight) {
            return Err(CoreError::Validation(format!(
                "builds.io_weight must be in 1..=10000, got {}",
                self.builds.io_weight
            )));
        }
        if self.agents.max_mcp_dupes == 0 {
            return Err(CoreError::Validation(
                "agents.max_mcp_dupes must be >= 1".to_string(),
            ));
        }
        if self.tmpfs.warn_bytes == 0 || self.tmpfs.warn_bytes > hardware.ram_bytes {
            return Err(CoreError::Validation(format!(
                "tmpfs.warn_bytes ({}) must be > 0 and <= host RAM ({})",
                self.tmpfs.warn_bytes, hardware.ram_bytes
            )));
        }
        if self.mesh.export_interval_ms == 0 {
            return Err(CoreError::Validation(
                "mesh.export_interval_ms must be >= 1".to_string(),
            ));
        }
        if let Some(ref sock) = self.mesh.meshd_socket {
            let s = sock.to_string_lossy();
            if s.contains("://") {
                return Err(CoreError::Validation(format!(
                    "mesh.meshd_socket must be a local Unix socket path, not a URI: {s}"
                )));
            }
        }
        Ok(())
    }
}

fn pct_of(total: u64, percent: u8) -> u64 {
    ((total as u128 * percent as u128) / 100) as u64
}

fn parse_partial_toml(path: &Path) -> Result<PartialConfig, CoreError> {
    let raw = fs::read_to_string(path).map_err(|source| CoreError::Io {
        path: path.display().to_string(),
        source,
    })?;
    toml::from_str::<PartialConfig>(&raw).map_err(|err| CoreError::TomlParse {
        path: path.display().to_string(),
        message: err.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::NamedTempFile;

    const GIB: u64 = 1024 * 1024 * 1024;

    #[test]
    fn hardware_proportional_defaults_scale_across_host_sizes() {
        // 8 GiB / 4 cores
        let hw8 = HostHardware {
            ram_bytes: 8 * GIB,
            cpu_cores: 4,
        };
        let cfg8 = Config::from_profile(ProfileName::Balanced, hw8).unwrap();
        assert_eq!(cfg8.cargo.jobs, 2);
        assert_eq!(cfg8.containers.memory_max_bytes, 8 * GIB * 45 / 100);
        assert_eq!(cfg8.builds.memory_high_bytes, 8 * GIB * 50 / 100);
        assert_eq!(cfg8.tmpfs.warn_bytes, 8 * GIB * 10 / 100); // 0.8 GiB < 1.5 GiB

        // 16 GiB / 8 cores
        let hw16 = HostHardware {
            ram_bytes: 16 * GIB,
            cpu_cores: 8,
        };
        let cfg16 = Config::from_profile(ProfileName::Balanced, hw16).unwrap();
        assert_eq!(cfg16.cargo.jobs, 5);
        assert_eq!(cfg16.tmpfs.warn_bytes, ONE_AND_HALF_GIB); // min(1.5 GiB, 1.6 GiB)

        // 128 GiB / 32 cores
        let hw128 = HostHardware {
            ram_bytes: 128 * GIB,
            cpu_cores: 32,
        };
        let cfg128 = Config::from_profile(ProfileName::Balanced, hw128).unwrap();
        assert_eq!(cfg128.cargo.jobs, 30); // clamped to cores - 2
        assert_eq!(cfg128.tmpfs.warn_bytes, ONE_AND_HALF_GIB);

        // Small-core edge case: 4 GiB / 2 cores
        let hw_small = HostHardware {
            ram_bytes: 4 * GIB,
            cpu_cores: 2,
        };
        let cfg_small = Config::from_profile(ProfileName::Balanced, hw_small).unwrap();
        assert_eq!(cfg_small.cargo.jobs, 1);
    }

    #[test]
    fn all_four_builtin_profiles_load_and_validate() {
        let hw = HostHardware {
            ram_bytes: 32 * GIB,
            cpu_cores: 16,
        };
        for profile in [
            ProfileName::Balanced,
            ProfileName::AgentSwarm,
            ProfileName::BuildSprint,
            ProfileName::QuietBattery,
        ] {
            let cfg = Config::from_profile(profile, hw).expect("profile should validate");
            assert_eq!(cfg.profile, profile);
        }

        let swarm = Config::from_profile(ProfileName::AgentSwarm, hw).unwrap();
        assert_eq!(swarm.builds.max_concurrent_builds, 1);
        assert_eq!(swarm.agents.max_mcp_dupes, 2);

        let quiet = Config::from_profile(ProfileName::QuietBattery, hw).unwrap();
        assert!(quiet.builds.cpu_quota_percent <= 50);
    }

    #[test]
    fn system_override_precedence_and_missing_fallback() {
        let hw = HostHardware {
            ram_bytes: 32 * GIB,
            cpu_cores: 12,
        };

        // Missing files fall back cleanly to defaults
        let fallback = Config::load_from_paths(
            Some(Path::new("/nonexistent/user.toml")),
            Some(Path::new("/nonexistent/policy.toml")),
            hw,
        )
        .expect("missing configs should fall back to defaults");
        assert_eq!(fallback.profile, ProfileName::Balanced);

        let mut user_file = NamedTempFile::new().unwrap();
        writeln!(
            user_file,
            "[general]\nprofile = \"agent-swarm\"\n[cargo]\njobs = 6\n"
        )
        .unwrap();

        let mut sys_file = NamedTempFile::new().unwrap();
        writeln!(
            sys_file,
            "[cargo]\njobs = 4\n[containers]\nmemory_max_percent = 30\n"
        )
        .unwrap();

        let merged =
            Config::load_from_paths(Some(user_file.path()), Some(sys_file.path()), hw).unwrap();
        assert_eq!(merged.profile, ProfileName::AgentSwarm);
        assert_eq!(merged.cargo.jobs, 4); // system overrides user
        assert_eq!(merged.containers.memory_max_percent, 30);
    }

    #[test]
    fn known_bad_invalid_toml_unknown_profile_and_out_of_range_fail_fast() {
        let hw = HostHardware {
            ram_bytes: 16 * GIB,
            cpu_cores: 8,
        };

        // 1. Malformed TOML
        let mut bad_toml = NamedTempFile::new().unwrap();
        writeln!(bad_toml, "[general\nprofile = ").unwrap();
        let err = Config::load_from_paths(Some(bad_toml.path()), None, hw).unwrap_err();
        assert!(matches!(err, CoreError::TomlParse { .. }));

        // 2. Unknown profile name
        let mut bad_profile = NamedTempFile::new().unwrap();
        writeln!(bad_profile, "[general]\nprofile = \"turbo-chaos\"\n").unwrap();
        let err = Config::load_from_paths(Some(bad_profile.path()), None, hw).unwrap_err();
        assert!(matches!(err, CoreError::TomlParse { .. }));

        // 3. Out-of-range percentage
        let mut bad_range = NamedTempFile::new().unwrap();
        writeln!(bad_range, "[containers]\nmemory_max_percent = 120\n").unwrap();
        let err = Config::load_from_paths(Some(bad_range.path()), None, hw).unwrap_err();
        assert!(matches!(err, CoreError::Validation(_)));
    }

    #[test]
    fn mesh_participation_is_default_off_and_rejects_network_uris_or_unknown_fields() {
        let hw = HostHardware {
            ram_bytes: 16 * GIB,
            cpu_cores: 8,
        };
        let default_cfg = Config::from_profile(ProfileName::Balanced, hw).unwrap();
        assert!(!default_cfg.mesh.enabled);
        assert!(default_cfg.mesh.meshd_socket.is_none());

        // Opt-in via TOML
        let mut opt_in = NamedTempFile::new().unwrap();
        writeln!(
            opt_in,
            "[mesh]\nenabled = true\nmeshd_socket = \"/tmp/meshd.sock\"\nexport_interval_ms = 2000\n"
        )
        .unwrap();
        let cfg = Config::load_from_paths(Some(opt_in.path()), None, hw).unwrap();
        assert!(cfg.mesh.enabled);
        assert_eq!(
            cfg.mesh.meshd_socket.as_deref(),
            Some(Path::new("/tmp/meshd.sock"))
        );
        assert_eq!(cfg.mesh.export_interval_ms, 2000);

        // Reject network listener / remote control fields
        let mut bad_listen = NamedTempFile::new().unwrap();
        writeln!(
            bad_listen,
            "[mesh]\nenabled = true\nlisten_addr = \"0.0.0.0:9999\"\n"
        )
        .unwrap();
        let err = Config::load_from_paths(Some(bad_listen.path()), None, hw).unwrap_err();
        assert!(matches!(err, CoreError::TomlParse { .. }));

        // Reject network URI in meshd_socket
        let mut bad_uri = NamedTempFile::new().unwrap();
        writeln!(
            bad_uri,
            "[mesh]\nenabled = true\nmeshd_socket = \"tcp://127.0.0.1:9999\"\n"
        )
        .unwrap();
        let err = Config::load_from_paths(Some(bad_uri.path()), None, hw).unwrap_err();
        assert!(matches!(err, CoreError::Validation(_)));
    }
}

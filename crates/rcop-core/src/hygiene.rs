//! Strict regenerable-cache allowlist taxonomy, symlink-escape protection,
//! and open-FD safety gate types (PRD Section 7, Pillar 5 & AGENTS.md Invariant 3).

use std::fmt;
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Regenerable directory names allowed inside developer project roots (`~/code`, etc.).
pub const DEV_ARTIFACT_DIR_NAMES: &[&str] = &[
    "target",
    "node_modules",
    ".venv",
    "dist",
    ".next",
    "build",
    ".gradle",
    ".turbo",
];

/// Sensitive/forbidden path components that must ALWAYS fail closed.
pub const FORBIDDEN_PATH_COMPONENTS: &[&str] = &[".git", ".ssh", ".gnupg"];

/// Strictly allowlisted regenerable storage categories (PRD Section 7, Pillar 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CacheCategory {
    Tmp,
    VarTmp,
    DevShm,
    RunTmp,
    DevTarget,
    NodeModules,
    PythonVenv,
    Dist,
    NextCache,
    BuildDir,
    GradleCache,
    TurboCache,
    NpmCache,
    PnpmStore,
    PipCache,
    UvCache,
    Ccache,
    BazelCache,
    UserCache,
    CargoRegistryCache,
    GoModCache,
    DockerCache,
    JournaldCache,
}

impl CacheCategory {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tmp => "tmp",
            Self::VarTmp => "var_tmp",
            Self::DevShm => "dev_shm",
            Self::RunTmp => "run_tmp",
            Self::DevTarget => "dev_target",
            Self::NodeModules => "node_modules",
            Self::PythonVenv => "python_venv",
            Self::Dist => "dist",
            Self::NextCache => "next_cache",
            Self::BuildDir => "build_dir",
            Self::GradleCache => "gradle_cache",
            Self::TurboCache => "turbo_cache",
            Self::NpmCache => "npm_cache",
            Self::PnpmStore => "pnpm_store",
            Self::PipCache => "pip_cache",
            Self::UvCache => "uv_cache",
            Self::Ccache => "ccache",
            Self::BazelCache => "bazel_cache",
            Self::UserCache => "user_cache",
            Self::CargoRegistryCache => "cargo_registry_cache",
            Self::GoModCache => "go_mod_cache",
            Self::DockerCache => "docker_cache",
            Self::JournaldCache => "journald_cache",
        }
    }

    pub fn from_dev_dir_name(name: &str) -> Option<Self> {
        match name {
            "target" => Some(Self::DevTarget),
            "node_modules" => Some(Self::NodeModules),
            ".venv" => Some(Self::PythonVenv),
            "dist" => Some(Self::Dist),
            ".next" => Some(Self::NextCache),
            "build" => Some(Self::BuildDir),
            ".gradle" => Some(Self::GradleCache),
            ".turbo" => Some(Self::TurboCache),
            _ => None,
        }
    }
}

impl fmt::Display for CacheCategory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Configured allowlist root for safe sweeping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllowlistRoot {
    pub path: PathBuf,
    /// `None` means this root is a dev-project parent (only `DEV_ARTIFACT_DIR_NAMES`
    /// descendants are eligible). `Some(cat)` means direct cache/temp root.
    pub category: Option<CacheCategory>,
}

impl AllowlistRoot {
    /// Creates a direct cache/temp allowlist root (e.g., `/tmp`, `~/.cache`).
    pub fn cache_root(path: impl Into<PathBuf>, category: CacheCategory) -> Self {
        let p = path.into();
        let canonical = fs::canonicalize(&p).unwrap_or(p);
        Self {
            path: canonical,
            category: Some(category),
        }
    }

    /// Creates a developer workspace root (e.g., `~/code`) where only allowlisted
    /// regenerable artifact subdirectories (`target/`, `node_modules/`, etc.) are eligible.
    pub fn dev_root(path: impl Into<PathBuf>) -> Self {
        let p = path.into();
        let canonical = fs::canonicalize(&p).unwrap_or(p);
        Self {
            path: canonical,
            category: None,
        }
    }
}

/// Running process holding an open file descriptor on a candidate deletion target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenFdHolder {
    pub pid: u32,
    pub comm: String,
    pub fd: String,
    pub target: String,
}

/// Fail-closed error returned by the deletion safety gate.
#[derive(Debug, Error, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SafetyGateError {
    #[error("refused to delete '{path}': held open by {} process(es) (first: pid={} comm='{}')", holders.len(), holders[0].pid, holders[0].comm)]
    OpenFileDescriptor {
        path: String,
        holders: Vec<OpenFdHolder>,
    },

    #[error("refused to delete '{path}': symlink escapes allowlist to '{target}'")]
    SymlinkEscape { path: String, target: String },

    #[error("refused to delete '{path}': path is inside a forbidden .git or sensitive directory")]
    ForbiddenPath { path: String },

    #[error("refused to delete '{path}': path is outside the strict regenerable-cache allowlist")]
    NotAllowlisted { path: String },

    #[error("safety gate I/O error at '{path}': {message}")]
    Io { path: String, message: String },
}

/// Outcome of passing a candidate through the deletion safety gate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeletionOutcome {
    pub path: String,
    pub category: CacheCategory,
    pub bytes: u64,
    pub dry_run: bool,
    pub deleted: bool,
}

/// Returns `true` if any component of `path` is `.git`, `.ssh`, or `.gnupg`.
pub fn contains_forbidden_component(path: &Path) -> bool {
    path.components().any(|c| match c {
        Component::Normal(s) => s
            .to_str()
            .is_some_and(|name| FORBIDDEN_PATH_COMPONENTS.contains(&name)),
        _ => false,
    })
}

/// Lexically normalizes `.` and `..` without following symlinks.
pub fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            c => out.push(c.as_os_str()),
        }
    }
    out
}

fn is_strict_descendant_of_cache_root(
    norm_path: &Path,
    roots: &[AllowlistRoot],
) -> Option<CacheCategory> {
    for root in roots {
        if let Some(cat) = root.category {
            if norm_path != root.path && norm_path.starts_with(&root.path) {
                return Some(cat);
            }
        } else if norm_path != root.path && norm_path.starts_with(&root.path) {
            if let Ok(rel) = norm_path.strip_prefix(&root.path) {
                for comp in rel.components() {
                    if let Component::Normal(os) = comp {
                        if let Some(cat) = os.to_str().and_then(CacheCategory::from_dev_dir_name) {
                            return Some(cat);
                        }
                    }
                }
            }
        }
    }
    None
}

/// Validates that `candidate` is strictly inside `roots`, contains no forbidden components
/// (`.git`, `.ssh`, `.gnupg`), and neither `candidate` nor any intermediate component is a
/// symlink escaping the allowlist.
pub fn validate_allowlisted_candidate(
    candidate: &Path,
    roots: &[AllowlistRoot],
) -> Result<(PathBuf, CacheCategory), SafetyGateError> {
    if contains_forbidden_component(candidate) {
        return Err(SafetyGateError::ForbiddenPath {
            path: candidate.display().to_string(),
        });
    }

    // Check parent directory canonicalization so `/tmp` vs `/private/tmp` or relative
    // paths resolve cleanly, while inspecting `candidate` itself with `symlink_metadata`.
    let abs_candidate = if candidate.is_absolute() {
        lexical_normalize(candidate)
    } else {
        let cwd = std::env::current_dir().map_err(|e| SafetyGateError::Io {
            path: candidate.display().to_string(),
            message: e.to_string(),
        })?;
        lexical_normalize(&cwd.join(candidate))
    };

    let meta = fs::symlink_metadata(&abs_candidate).map_err(|e| SafetyGateError::Io {
        path: abs_candidate.display().to_string(),
        message: e.to_string(),
    })?;

    // If the candidate itself is a symlink, verify its target does not escape or hit .git.
    // Even more strictly: fail closed with SymlinkEscape if it points outside allowlisted
    // roots or into a forbidden path (Gate 4b).
    if meta.file_type().is_symlink() {
        let raw_target = fs::read_link(&abs_candidate).map_err(|e| SafetyGateError::Io {
            path: abs_candidate.display().to_string(),
            message: e.to_string(),
        })?;
        let joined = if raw_target.is_absolute() {
            raw_target.clone()
        } else {
            abs_candidate
                .parent()
                .unwrap_or_else(|| Path::new("/"))
                .join(&raw_target)
        };
        let resolved_target =
            fs::canonicalize(&joined).unwrap_or_else(|_| lexical_normalize(&joined));

        if contains_forbidden_component(&resolved_target) {
            return Err(SafetyGateError::SymlinkEscape {
                path: abs_candidate.display().to_string(),
                target: resolved_target.display().to_string(),
            });
        }
        if is_strict_descendant_of_cache_root(&resolved_target, roots).is_none() {
            return Err(SafetyGateError::SymlinkEscape {
                path: abs_candidate.display().to_string(),
                target: resolved_target.display().to_string(),
            });
        }
    }

    // Canonicalize the parent directory to catch any intermediate symlink escape.
    let parent = abs_candidate
        .parent()
        .ok_or_else(|| SafetyGateError::NotAllowlisted {
            path: abs_candidate.display().to_string(),
        })?;
    let canon_parent = fs::canonicalize(parent).map_err(|e| SafetyGateError::Io {
        path: parent.display().to_string(),
        message: e.to_string(),
    })?;
    if contains_forbidden_component(&canon_parent) {
        return Err(SafetyGateError::SymlinkEscape {
            path: abs_candidate.display().to_string(),
            target: canon_parent.display().to_string(),
        });
    }

    let file_name = abs_candidate
        .file_name()
        .ok_or_else(|| SafetyGateError::NotAllowlisted {
            path: abs_candidate.display().to_string(),
        })?;
    let checked_path = canon_parent.join(file_name);

    let category = is_strict_descendant_of_cache_root(&checked_path, roots).ok_or_else(|| {
        if !meta.file_type().is_symlink() && checked_path != abs_candidate {
            // Parent resolved outside allowlist via an intermediate symlink.
            SafetyGateError::SymlinkEscape {
                path: abs_candidate.display().to_string(),
                target: checked_path.display().to_string(),
            }
        } else {
            SafetyGateError::NotAllowlisted {
                path: abs_candidate.display().to_string(),
            }
        }
    })?;

    Ok((checked_path, category))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn known_bad_4b_rejects_git_tree_non_allowlisted_and_symlink_escape() {
        let sandbox = tempfile::tempdir().unwrap();
        let sandbox_root = fs::canonicalize(sandbox.path()).unwrap();
        let cache_root = sandbox_root.join("cache");
        let outside_dir = sandbox_root.join("user_docs");
        let git_dir = sandbox_root.join("repo").join(".git");
        fs::create_dir_all(&cache_root).unwrap();
        fs::create_dir_all(&outside_dir).unwrap();
        fs::create_dir_all(&git_dir).unwrap();

        let secret = outside_dir.join("secret.txt");
        fs::write(&secret, b"keep-me").unwrap();
        let git_obj = git_dir.join("HEAD");
        fs::write(&git_obj, b"ref: refs/heads/main\n").unwrap();

        let escape_link = cache_root.join("escape_link");
        std::os::unix::fs::symlink(&secret, &escape_link).unwrap();

        let roots = vec![
            AllowlistRoot::cache_root(&cache_root, CacheCategory::UserCache),
            AllowlistRoot::dev_root(sandbox_root.join("repo")),
        ];

        // 1. Symlink escaping allowlisted root must fail closed.
        let err1 = validate_allowlisted_candidate(&escape_link, &roots)
            .expect_err("escaping symlink must fail closed");
        assert!(matches!(err1, SafetyGateError::SymlinkEscape { .. }));

        // 2. .git working tree path must fail closed.
        let err2 = validate_allowlisted_candidate(&git_obj, &roots)
            .expect_err(".git path must fail closed");
        assert!(matches!(err2, SafetyGateError::ForbiddenPath { .. }));

        // 3. Non-allowlisted user directory must fail closed.
        let err3 = validate_allowlisted_candidate(&secret, &roots)
            .expect_err("non-allowlisted path must fail closed");
        assert!(matches!(err3, SafetyGateError::NotAllowlisted { .. }));

        // 4. Valid unopened cache file passes.
        let valid_cache = cache_root.join("stale.bin");
        fs::write(&valid_cache, b"1234").unwrap();
        let (_, cat) = validate_allowlisted_candidate(&valid_cache, &roots)
            .expect("valid cache file should pass");
        assert_eq!(cat, CacheCategory::UserCache);
    }
}

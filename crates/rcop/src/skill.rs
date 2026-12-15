use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use rcop_ipc::IPC_SCHEMA_VERSION;
use serde::Serialize;

use crate::{print_cli_error, print_cli_usage_error};

pub const BUNDLED_SKILL_MD: &str = include_str!("../../../skills/resource-cop/SKILL.md");

#[derive(Debug, Serialize)]
struct SkillInstallResult {
    schema_version: u32,
    ok: bool,
    bytes_written: usize,
    installed_paths: Vec<String>,
}

pub fn execute_skill_install(target: Option<String>, dir: Option<PathBuf>, json: bool) -> ExitCode {
    let destinations = match resolve_destinations(target.as_deref(), dir) {
        Ok(paths) => paths,
        Err(msg) => {
            return print_cli_usage_error(
                &msg,
                "skill install [--target TARGET] [--dir PATH] [--json]",
                "skill install --target agents --json",
                json,
            )
        }
    };

    let mut installed_paths = Vec::with_capacity(destinations.len());
    for base_dir in destinations {
        match install_skill_to_dir(&base_dir) {
            Ok(skill_file) => installed_paths.push(skill_file.display().to_string()),
            Err(msg) => return print_cli_error(&msg, json),
        }
    }

    if json {
        let payload = SkillInstallResult {
            schema_version: IPC_SCHEMA_VERSION,
            ok: true,
            bytes_written: BUNDLED_SKILL_MD.len(),
            installed_paths,
        };
        println!("{}", serde_json::to_string(&payload).unwrap());
    } else {
        for path in &installed_paths {
            println!("installed resource-cop skill to {path}");
        }
    }
    ExitCode::SUCCESS
}

fn resolve_destinations(
    target: Option<&str>,
    dir: Option<PathBuf>,
) -> Result<Vec<PathBuf>, String> {
    if let Some(custom_dir) = dir {
        return Ok(vec![custom_dir]);
    }

    let selected = target.unwrap_or("agents");
    if selected.contains('/') || selected.starts_with('.') {
        return Ok(vec![PathBuf::from(selected)]);
    }

    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .ok_or_else(|| "HOME/USERPROFILE is not set; pass --dir <path> explicitly".to_string())?;

    let dirs = match selected {
        "agents" => vec![home.join(".agents/skills")],
        "claude" => vec![home.join(".claude/skills")],
        "codex" => vec![home.join(".codex/skills")],
        "cursor" => vec![home.join(".cursor/skills")],
        "gemini" => vec![home.join(".gemini/skills")],
        "all" => vec![
            home.join(".agents/skills"),
            home.join(".claude/skills"),
            home.join(".codex/skills"),
            home.join(".cursor/skills"),
            home.join(".gemini/skills"),
        ],
        other => {
            return Err(format!(
                "unknown skill target '{other}' (expected agents, claude, codex, cursor, gemini, all, or pass --dir <path>)"
            ));
        }
    };
    Ok(dirs)
}

pub fn install_skill_to_dir(base_dir: &Path) -> Result<PathBuf, String> {
    let skill_dir = base_dir.join("resource-cop");
    fs::create_dir_all(&skill_dir).map_err(|e| {
        format!(
            "failed to create skill directory {}: {e}",
            skill_dir.display()
        )
    })?;
    let dest_file = skill_dir.join("SKILL.md");
    fs::write(&dest_file, BUNDLED_SKILL_MD.as_bytes())
        .map_err(|e| format!("failed to write skill file {}: {e}", dest_file.display()))?;
    Ok(dest_file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_skill_has_required_frontmatter_and_clean_hygiene() {
        let normalized = BUNDLED_SKILL_MD.replace("\r\n", "\n");
        assert!(normalized.starts_with("---\nname: resource-cop\ndescription:"));
        assert!(normalized.contains("rcop budget"));
        assert!(normalized.contains("rcop lease"));
        assert!(normalized.contains("rcop run"));
        assert!(!normalized.contains("/home/"));
        assert!(!normalized.contains("bilbo"));
    }

    #[test]
    fn install_skill_to_dir_writes_exact_bytes_and_preserves_siblings() {
        let tmp = tempfile::tempdir().unwrap();
        let unrelated = tmp.path().join("unrelated.txt");
        fs::write(&unrelated, b"keep me").unwrap();

        let installed = install_skill_to_dir(tmp.path()).unwrap();
        assert_eq!(installed, tmp.path().join("resource-cop/SKILL.md"));
        let content = fs::read_to_string(&installed).unwrap();
        assert_eq!(content, BUNDLED_SKILL_MD);
        assert_eq!(fs::read_to_string(&unrelated).unwrap(), "keep me");
    }

    #[test]
    fn resolve_destinations_handles_custom_dir_path_target_and_rejects_unknown() {
        let custom = tempfile::tempdir().unwrap();
        let resolved = resolve_destinations(None, Some(custom.path().to_path_buf())).unwrap();
        assert_eq!(resolved, vec![custom.path().to_path_buf()]);

        let path_target = resolve_destinations(Some("./tmp-skills"), None).unwrap();
        assert_eq!(path_target, vec![PathBuf::from("./tmp-skills")]);

        let err = resolve_destinations(Some("invalid-harness"), None).unwrap_err();
        assert!(err.contains("unknown skill target"));
    }
}

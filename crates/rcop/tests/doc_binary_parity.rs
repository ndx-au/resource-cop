#![cfg(unix)]

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const WIKI_URL: &str = "https://github.com/ndx-au/resource-cop/wiki";

fn rcop_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_rcop"))
}

fn daemon_bin() -> PathBuf {
    rcop_bin()
        .parent()
        .expect("target dir")
        .join("resource-copd")
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn help_output(bin: &Path, args: &[&str]) -> String {
    let out = Command::new(bin)
        .args(args)
        .arg("--help")
        .output()
        .unwrap_or_else(|e| panic!("failed to run {} --help: {e}", bin.display()));
    assert!(
        out.status.success(),
        "{} {:?} --help failed: {}",
        bin.display(),
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn extract_flags(help: &str) -> HashSet<String> {
    let mut flags = HashSet::new();
    for token in help.split(|c: char| c.is_whitespace() || c == ',' || c == ']' || c == '[') {
        let t = token.trim();
        if t.starts_with("--") && t.len() > 2 {
            let name = t.split('=').next().unwrap_or(t);
            flags.insert(name.to_string());
        }
    }
    flags
}

fn check_doc_commands(markdown: &str, rcop: &Path, daemon: &Path) -> Result<(), String> {
    let mut in_fence = false;
    let mut fence_lang = String::new();
    for line in markdown.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("```") {
            if in_fence {
                in_fence = false;
                fence_lang.clear();
            } else {
                in_fence = true;
                fence_lang = rest.trim().to_string();
            }
            continue;
        }
        if !in_fence || !matches!(fence_lang.as_str(), "sh" | "bash" | "") {
            continue;
        }
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let command = if let Some(command) = trimmed.strip_suffix(" # Linux only") {
            if !cfg!(target_os = "linux") {
                continue;
            }
            command
        } else {
            trimmed
        };
        let tokens: Vec<&str> = command.split_whitespace().collect();
        if tokens.is_empty() {
            continue;
        }
        if tokens[0] == "resource-copd" {
            let daemon_flags = extract_flags(&help_output(daemon, &[]));
            for tok in &tokens[1..] {
                if tok.starts_with("--") {
                    let flag = tok.split('=').next().unwrap_or(tok);
                    if !daemon_flags.contains(flag) {
                        return Err(format!(
                            "documented resource-copd flag '{flag}' missing from --help"
                        ));
                    }
                }
            }
        } else if tokens[0] == "rcop" && tokens.len() >= 2 {
            let mut sub_args: Vec<&str> = Vec::new();
            let mut idx = 1;
            while idx < tokens.len() && !tokens[idx].starts_with('-') && tokens[idx] != "--" {
                // Stop if it's a positional placeholder like `<target>`
                if tokens[idx].starts_with('<') {
                    idx += 1;
                    break;
                }
                sub_args.push(tokens[idx]);
                idx += 1;
                // Only `disk`, `lease`, `mesh`, `skill` have nested subcommands.
                if sub_args.len() == 1
                    && !matches!(sub_args[0], "disk" | "lease" | "mesh" | "skill")
                {
                    break;
                }
                if sub_args.len() == 2 {
                    break;
                }
            }
            let help = help_output(rcop, &sub_args);
            let sub_flags = extract_flags(&help);
            for tok in &tokens[idx..] {
                if *tok == "--" {
                    break;
                }
                if tok.starts_with("--") {
                    let flag = tok.split('=').next().unwrap_or(tok);
                    if !sub_flags.contains(flag) {
                        return Err(format!(
                            "documented rcop {:?} flag '{flag}' missing from --help",
                            sub_args
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

#[test]
fn documented_cli_commands_match_compiled_binaries_and_hygiene_passes() {
    let root = repo_root();
    let rcop = rcop_bin();
    let daemon = daemon_bin();
    assert!(
        daemon.exists(),
        "resource-copd missing at {}",
        daemon.display()
    );

    let doc_paths = [
        root.join("README.md"),
        root.join("docs/operator-guide.md"),
        root.join("skills/resource-cop/SKILL.md"),
    ];

    for path in &doc_paths {
        let content = fs::read_to_string(path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
        assert!(
            content.contains(WIKI_URL),
            "{} must reference {WIKI_URL}",
            path.display()
        );
        check_doc_commands(&content, &rcop, &daemon)
            .unwrap_or_else(|e| panic!("doc-to-binary parity failed in {}: {e}", path.display()));
    }

    // Verify ASCII and <= 80-col narrow-terminal fallback in docs/operator-guide.md.
    let guide = fs::read_to_string(root.join("docs/operator-guide.md")).unwrap();
    let mut in_text_fence = false;
    let mut saw_ascii_diagram = false;
    for line in guide.lines() {
        let trimmed = line.trim();
        if trimmed == "```text" {
            in_text_fence = true;
            saw_ascii_diagram = true;
            continue;
        }
        if in_text_fence && trimmed == "```" {
            in_text_fence = false;
            continue;
        }
        if in_text_fence {
            assert!(line.is_ascii(), "ASCII fallback line is non-ASCII: {line}");
            assert!(
                line.len() <= 80,
                "ASCII fallback line exceeds 80 columns ({}): {line}",
                line.len()
            );
        }
    }
    assert!(
        saw_ascii_diagram,
        "docs/operator-guide.md missing ```text ASCII fallback"
    );

    // Public-repo hygiene check across operator docs.
    let hygiene_paths = [
        root.join("README.md"),
        root.join("docs/operator-guide.md"),
        root.join("docs/headless.md"),
        root.join("skills/resource-cop/SKILL.md"),
    ];
    for path in &hygiene_paths {
        let lower = fs::read_to_string(path).unwrap().to_ascii_lowercase();
        for forbidden in [".lan", "tailnet", "/home/", "bilbo", "gandalf", "frodo"] {
            assert!(
                !lower.contains(forbidden),
                "public-repo hygiene violation in {}: found '{forbidden}'",
                path.display()
            );
        }
    }

    // Known-bad control: a documented non-existent CLI flag must fail parity.
    let bad_doc = "```sh\nrcop status --nonexistent-p15-flag\n```\n";
    let err = check_doc_commands(bad_doc, &rcop, &daemon)
        .expect_err("known-bad control must fail doc-to-binary parity");
    assert!(
        err.contains("--nonexistent-p15-flag"),
        "unexpected error: {err}"
    );
}

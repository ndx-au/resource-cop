#!/usr/bin/env python3
"""Inventory a pinned tracked tree for provenance review."""

import argparse
import json
import subprocess
import sys
import tomllib
from collections import Counter


def git(*args):
    return subprocess.check_output(
        ["git", "--no-replace-objects", "--literal-pathspecs", *args], text=True, encoding="utf-8"
    )


def review_group(path):
    if path in {
        "docs/contracts/examples/ndu-1a5dc004c-summary.json",
        "docs/contracts/negative/ndu-mesh-summary-09d0941.json",
        "docs/contracts/ops-man-p11-conformance.md",
    }:
        return "ndu-vector-or-attribution"
    if path in {
        ".progress/LICENSE",
        ".progress/README.md",
        ".claude/rules/dotprogress.md",
        ".claude/skills/dotprogress/SKILL.md",
    }:
        return "dotprogress-material"
    if path.startswith((".agents/", ".claude/", ".github/")) or path == "AGENTS.md":
        return "workflow-template-review"
    if path == "Cargo.lock":
        return "dependency-resolution"
    return "project-origin-review"


def inventory(revision):
    if git("rev-parse", "--is-shallow-repository").strip() != "false":
        raise ValueError("complete Git history is required")
    commit = git("rev-parse", "--verify", "--end-of-options", revision + "^{commit}").strip()
    workspace = tomllib.loads(git("show", f"{commit}:Cargo.toml"))["workspace"]
    lock = tomllib.loads(git("show", f"{commit}:Cargo.lock"))
    members = {
        member: tomllib.loads(git("show", f"{commit}:{member}/Cargo.toml"))["package"].get("license")
        for member in workspace["members"]
    }
    files = []
    for entry in git("ls-tree", "-rz", commit).split("\0"):
        if not entry:
            continue
        header, path = entry.split("\t", 1)
        mode, kind, oid = header.split()
        touches = git("log", "--follow", "--format=%H", commit, "--", path).splitlines()
        if not touches:
            raise ValueError(f"missing history for {path}")
        files.append({
            "path": path,
            "mode": mode,
            "object_type": kind,
            "object_id": oid,
            "oldest_followed_commit": touches[-1],
            "latest_followed_commit": touches[0],
            "review_group": review_group(path),
        })
    notices = [
        row["path"] for row in files
        if row["path"].rsplit("/", 1)[-1].upper().split(".", 1)[0]
        in {"LICENSE", "LICENCE", "NOTICE", "COPYING", "COPYRIGHT"}
    ]
    return {
        "commit": commit,
        "workspace_license": workspace["package"].get("license"),
        "member_license_fields": members,
        "notice_paths": notices,
        "cargo_lock_sources": dict(sorted(Counter(
            package.get("source", "workspace") for package in lock["package"]
        ).items())),
        "files": files,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("revision", help="Resource Cop Git revision to review")
    args = parser.parse_args()
    try:
        print(json.dumps(inventory(args.revision), indent=2))
    except (KeyError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"provenance inventory failed: {error}\n")


if __name__ == "__main__":
    sys.exit(main())

# resource-cop

An ultra-lightweight, thrash-resilient Rust resource governor for developer workstations and autonomous AI coding agents — built to prevent swap death spirals, `systemd-oomd` terminal wipes, duplicate MCP process storms, runaway compiler/container builds, and silent `tmpfs`/disk exhaustion.

Designed to work alongside **[TMOG (Task Manager OG)](https://tmog.org)**: TMOG provides the 60Hz diagnostic microscope and flight recorder; `resource-cop` provides the active policy, cgroup containment, hygiene, and agent-governance plane.

> **Status:** Planning & architecture finalized (v1.0). Initial target is **Ubuntu 26.04 LTS** (Linux cgroups v2, PSI, systemd, GNOME Wayland), with cross-platform expansion to **macOS** and **Windows 11 + WSL2** on the roadmap.

---

## Why `resource-cop`?

Modern developer workstations running Rust/Node/Docker stacks alongside multi-agent AI coding sessions fail from five compounding issues documented in [insight.md](insight.md):

1. **Invisible `tmpfs` RAM drain** from stale zero-FD files in `/tmp` and `/dev/shm`.
2. **VM / zram / swap misconfiguration & drift** driving PSI memory stalls into kernel thrashing.
3. **Coarse terminal cgroup blast radius** causing `systemd-oomd` to wipe dozens of shells/agents at once.
4. **$N \times M$ AI agent & MCP server multiplication** plus orphaned Node/Python helpers hidden across RAM + zram.
5. **Uncapped compilers, containers, and persistent caches** (`/var/tmp`, `target/`, `~/.npm/_cacache`, Docker images).

`resource-cop` addresses all five in one hardened system:

- **Thrash-immune watchdog (`resource-copd`, < 8 MiB RSS):** Pinned in physical RAM (`mlockall`), `OOMScoreAdjust=-1000`, `MemoryMin`, kernel PSI `epoll` triggers, and a 4-tier graduated ladder (Healthy → Advisory → Non-lethal `memory.high` throttle & `cgroup.freeze` → Surgical emergency kill).
- **Agent-first CLI & leases (`rcop`):** Deterministic `--json` admission control (`rcop budget`), cgroup-scoped command execution (`rcop run --profile rust-build -- cargo test`), PID-safe build concurrency leases (`rcop lease`), emergency TTY TUI (`rcop tui`, < 5 MiB), and an upcoming thin MCP server (`rcop mcp`).
- **Defense-in-depth toolchain & container capping:** Static config guardrails + runtime cgroup v2 slices for Cargo/Rust, Docker/BuildKit, Podman, Node/TS, Go, Python, JVM/Gradle, Bazel, and local LLMs.
- **Safe storage & `tmpfs` hygiene:** Allowlisted regenerable artifact scanning with a mandatory **open-FD verification gate** (never deletes files held open by any process; report-first by default).
- **Minimal tray + on-demand native UI:** Pure-Rust D-Bus StatusNotifierItem tray (`resource-cop-tray`, < 6 MiB) with 1-click **Open in TMOG** handoff, spawning the native `egui` control panel (`resource-cop-ui`) strictly on demand (**0 MiB when closed**; zero Electron/WebView bloat).

---

## Architecture Overview

| Binary / Component | Role | Memory Target |
| --- | --- | --- |
| `resource-copd` | Always-on headless watchdog, PSI/zram/tmpfs monitor, policy & lease engine | `< 8 MiB` RSS (`mlockall`) |
| `rcop` | Agent & developer CLI (`--json`), `rcop tui` (Ratatui emergency TUI), `rcop mcp` (M2) | Short-lived / `< 5 MiB` TUI |
| `resource-cop-tray` | Featherweight systray status indicator (`ksni` D-Bus on Linux, `tray-icon` cross-platform) | `< 6 MiB` RSS |
| `resource-cop-ui` | On-demand native Rust (`egui`) dashboard, toolchain caps, hygiene & audit UI | `0 MiB` closed / `~15–25 MiB` open |

Full specifications, competitive analysis, and safety invariants live in [PRD.md](PRD.md).

---

## Bundled Agent Skills

This public repository is **agent-optimized** and maintains two distinct skill layers:

1. **Product-User Skill (`skills/resource-cop/SKILL.md` — delivered in Milestone M1):** A portable skill bundled with `resource-cop` (installable via `rcop skill install`) so AI coding agents automatically check `rcop budget`, acquire build leases, and wrap heavy builds/containers inside `rcop run`.
2. **Contributor Workflow Skills ([`.agents/skills/`](.agents/skills/)):** Canonical NDX delivery workflow skills (`ndx-compose-workslices`, `ndx-phase-exec`, `ndx-verify-phase`, `ndx-dev-full-auto`, `ndx-dev-normalize`, `ndx-dev-overhaul`) aligned with [AGENTS.md](AGENTS.md) so any human or agent contributor can plan, execute, and independently verify roadmap phases out of the box.

---

## Project Docs & Delivery Workflow

| Path | Purpose |
| --- | --- |
| [PRD.md](PRD.md) | Authoritative Product Requirements Document (v1.0) |
| [insight.md](insight.md) | Empirical Ubuntu 26.04 workstation incident forensics that motivated this project |
| [ROADMAP.md](ROADMAP.md) | Phased delivery roadmap (`M0`–`M3`, `P00`–`P07`) with measurable exit gates and issue mappings |
| [AGENTS.md](AGENTS.md) | Authoritative engineering workflow, verification rules, known-bad controls, and Rust standards |
| [.progress/README.md](.progress/README.md) | Append-only session history (`dotProgress`) specification |
| [.github/ISSUE_TEMPLATE/workslice.md](.github/ISSUE_TEMPLATE/workslice.md) | Workslice issue template (`[Pnn-Snn]`) |
| [.github/workflows/ci.yml](.github/workflows/ci.yml) | GitHub-hosted (`ubuntu-latest`) CI workflow |

---

## Attribution

The bundled dotProgress specification and optional agent integration come from upstream revision `64c6d08`. Its MIT notice covers those materials. [Progress specification](.progress/README.md) · [Upstream](https://github.com/ndx-au/dotProgress) · [License](.progress/LICENSE)

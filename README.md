# resource-cop

> Standalone development has ended. This repository remains available for reference and existing releases. Development continues privately in NDU pending public beta.

An ultra-lightweight, thrash-resilient Rust resource governor for developer workstations and autonomous AI coding agents — built to prevent swap death spirals, `systemd-oomd` terminal wipes, duplicate MCP process storms, runaway compiler/container builds, and silent `tmpfs`/disk exhaustion.

Designed to work alongside **[TMOG (Task Manager OG)](https://tmog.org)**: TMOG provides the 60Hz diagnostic microscope and flight recorder; `resource-cop` provides the active policy, cgroup containment, hygiene, and agent-governance plane.

> **Documentation & Wiki** — Full operator guides and troubleshooting live at [https://github.com/ndx-au/resource-cop/wiki](https://github.com/ndx-au/resource-cop/wiki) and [docs/operator-guide.md](docs/operator-guide.md).

> **Status** — Linux watchdog, CLI, tray, MCP and native UI are implemented. See [roadmap state](ROADMAP.state.json) for phase evidence. Linux reset recovery has passed a disposable Debian 13 guest rehearsal. Headless Debian field qualification and optional service-manager pairing remain separate gates.

See the [optional startup capacity contract](docs/decisions/0002-startup-capacity.md) for simulated Linux service managers.

---

## NDX developer utilities · alpha

Signed in to GitHub CLI as an active **ndx-au** member? Install all four tools from any directory on Linux, WSL 2 or macOS.

```sh
curl -fsSL https://ndx.au/ndx-dev-utils | sh
```

For development use the [NDU GitHub source](https://github.com/ndx-au/ndu#development). The website tracks published releases.

If the website endpoint is unavailable, use the identical release copy.

```sh
curl -fsSL https://github.com/ndx-au/sleepi/releases/download/v0.1.0-alpha.3/ndx-dev-utils.sh | sh
```

[ndx-dev-utils](https://github.com/ndx-au/ndu/blob/main/docs/ndx-dev-utils.md) checks membership and repository access before installing into `~/.local/bin`. Requires Python 3.11+ with venv and pip or uv. Resource Cop starts in observation mode. Review Sleepi's boot policies first because it can start or stop configured workloads. For binaries only, end the command with `| sh -s -- --no-services` instead of `| sh`.

Existing commands? Answer `y` to back them up and replace them. Press Enter to cancel. To approve replacement in advance, use `curl -fsSL https://ndx.au/ndx-dev-utils | sh -s -- --replace`.

Run `~/.local/bin/ndx-dev-utils --quiet` to refresh silently. Run `~/.local/bin/ndx-dev-utils -rm` to uninstall with confirmation. The standalone instructions below remain available.

## Why `resource-cop`?

Modern developer workstations running Rust/Node/Docker stacks alongside multi-agent AI coding sessions fail from five compounding issues documented in [insight.md](insight.md):

1. **Invisible `tmpfs` RAM drain** from stale zero-FD files in `/tmp` and `/dev/shm`.
2. **VM / zram / swap misconfiguration & drift** driving PSI memory stalls into kernel thrashing.
3. **Coarse terminal cgroup blast radius** causing `systemd-oomd` to wipe dozens of shells/agents at once.
4. **$N \times M$ AI agent & MCP server multiplication** plus orphaned Node/Python helpers hidden across RAM + zram.
5. **Uncapped compilers, containers, and persistent caches** (`/var/tmp`, `target/`, `~/.npm/_cacache`, Docker images).

`resource-cop` addresses all five in one hardened system:

- **Thrash-immune watchdog (`resource-copd`, < 8 MiB RSS):** Pinned in physical RAM (`mlockall`), `OOMScoreAdjust=-1000`, `MemoryMin`, kernel PSI `epoll` triggers, and a 4-tier graduated ladder (Healthy → Advisory → Non-lethal `memory.high` throttle & `cgroup.freeze` → Surgical emergency kill).
- **Agent-first CLI & leases (`rcop`):** Deterministic `--json` admission control (`rcop budget`), cgroup-scoped command execution (`rcop run --profile rust-build -- cargo test`), PID-safe build concurrency leases (`rcop lease`), emergency TTY TUI (`rcop tui`, < 5 MiB), and a thin MCP server (`rcop mcp`).
- **Defense-in-depth toolchain & container capping:** Static config guardrails + runtime cgroup v2 slices for Cargo/Rust, Docker/BuildKit, Podman, Node/TS, Go, Python, JVM/Gradle, Bazel, and local LLMs.
- **Safe storage & `tmpfs` hygiene:** Allowlisted regenerable artifact scanning with a mandatory **open-FD verification gate** (never deletes files held open by any process; report-first by default).
- **Minimal tray + on-demand native UI:** Pure-Rust D-Bus StatusNotifierItem tray (`resource-cop-tray`, < 6 MiB) with 1-click **Open in TMOG** handoff, spawning the native `egui` control panel (`resource-cop-ui`) strictly on demand (**0 MiB when closed**; zero Electron/WebView bloat).

---

## Recover Linux observations after a reset

Run the daemon with `--disable-governor` to observe without automatic containment.
Select a durable, private directory with `--incidents-dir` on both commands.
By default the daemon writes under `$XDG_STATE_HOME/resource-cop/incidents`,
then `$HOME/.local/state/resource-cop/incidents` if the state home is unset,
or the system state directory when neither is available. Read the same
directory as the daemon owner. No running daemon is needed for history.

```sh
rcop incidents --history --last 10 # Linux only
rcop incidents --previous-boot --last 20 --json # Linux only
rcop status --json
```

History is newest first. Previous boot selects the latest retained boot ID
different from the current one. An empty result means there is no matching
intact record. Missing or inaccessible history returns an error. Compare
`frame.workloads` read and write deltas over `interval_ms` with memory growth
and PSI. Each scope or service includes nested helpers once. The worker
descends through systemd slices and user managers, examines up to 256 groups
and retains eight ranked by I/O bytes, then resident cgroup memory.
Separate jobs sharing a scope can remain indistinguishable. Long identifiers
use a cgroup inode. Treat identifiers as private. The recorder omits process
arguments and environment variables. JSON null means unavailable, including
the first delta and counter resets. Zero is measured. Delays or intervals
above 30 seconds mark a stale frame. A truncated frame may omit workloads.

The worker flags onset at 80% memory usage or 5% PSI avg10 memory or I/O
stall. Each observation or action record occupies one checksummed 4 KiB slot
in `history-v1.ring`. The oldest slot rotates out after 256 records (1 MiB,
about 64 minutes at the idle 15-second cadence). PSI events and actions can
shorten retention. The 512 KiB emergency ring and separate legacy containment
reports served by plain `rcop incidents` are independent of this cap.

Each journal write requests a data sync. A reset may lose the interval since
the last successful sync, including one in-flight event and eight queued
events. A full or stalled destination can extend this gap indefinitely.
Check `evidence.samples`, `saved` and `dropped` in live status for progress
and loss since startup. Proposed, skipped, completed and failed actions have
distinct outcomes. Observation mode records skipped containment. For the
installed synthetic replay use `python3 scripts/p08-recovery.py` with both
binaries on PATH and temporary storage on an isolated build volume.

## Admit a build on a dedicated volume

Set `VOLUME` to the required Linux mount point and `BUILD` to a scratch
directory on it. With the daemon running, preview the expected peak bytes
for this job, then repeat the request at launch.

```sh
rcop budget --kind build --destination "${BUILD:?}" --required-mount "${VOLUME:?}" --expected-bytes 2G --json
rcop run --profile rust-build --wait-lease --destination "${BUILD:?}" --required-mount "${VOLUME:?}" --expected-bytes 2G -- cargo build
```

A preview reserves nothing. Launch checks the mount again and reserves
bytes across cooperating clients on the same filesystem. The estimate
does not cap actual usage. The wrapper gives each job private temporary,
Cargo, Go and test paths. Outputs remain after exit. Inspect eligible
Cargo artifacts separately with `rcop disk inventory --destination "${BUILD:?}" --json`.
See [storage admission](docs/decisions/001-build-storage.md) for the root
reserve, mount checks and inventory limits.

A host with ample RAM can still defer builds or scans during sustained
storage stalls. Check `io.reason`, `io.retry_ms` and the observed queue
depth in budget JSON. Retry after the indicated delay. I/O pressure alone
never triggers memory containment. See [I/O admission](docs/decisions/p09-storage-admission.md)
for hysteresis, missing counters and paced recovery.

For a headless deployment, follow the [Debian rehearsal and field protocol](docs/headless.md).
Keep startup coordination on simulated consumers until M4 qualification.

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
| [docs/operator-guide.md](docs/operator-guide.md) | Observation mode, platform boundaries, storage admission, and incident retention |
| [insight.md](insight.md) | Empirical Ubuntu 26.04 workstation incident forensics that motivated this project |
| [ROADMAP.md](ROADMAP.md) | Phased delivery roadmap (`M0`–`M5`, `P00`–`P12`) with measurable exit gates and issue mappings |
| [AGENTS.md](AGENTS.md) | Authoritative engineering workflow, verification rules, known-bad controls, and Rust standards |
| [.progress/README.md](.progress/README.md) | Append-only session history (`dotProgress`) specification |
| [.github/ISSUE_TEMPLATE/workslice.md](.github/ISSUE_TEMPLATE/workslice.md) | Workslice issue template (`[Pnn-Snn]`) |
| [.github/workflows/ci.yml](.github/workflows/ci.yml) | GitHub-hosted (`ubuntu-latest`) CI workflow |

---

## License and attribution

Resource Cop project source and documentation are available under the [MIT License](LICENSE).
Bundled upstream materials retain their original notices. See the [provenance notes](docs/mit-provenance.md)
for the NDU fixture, workflow material, and dependency scope.

The bundled dotProgress specification and optional agent integration come from upstream revision `64c6d08`. Its MIT notice covers those materials. [Progress specification](.progress/README.md) · [Upstream](https://github.com/ndx-au/dotProgress) · [License](.progress/LICENSE)

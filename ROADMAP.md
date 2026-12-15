# Roadmap

**Next suite work.** Enter P16 for constrained links. Reconcile earlier gates independently. See M7 below.

- **Authoritative PRD:** [PRD.md](PRD.md) (Finalized v1.0, grounded in [insight.md](insight.md))
- **Plan Revision:** `1.6` (2026-12-15)
- **Execution Workflow:** [AGENTS.md](AGENTS.md) — Compose phase slices at phase entry via `$ndx-compose-workslices Pnn`, track live execution on GitHub issues, and record derived state in `ROADMAP.state.json` once the first real issue mappings exist.

---

## Milestones

### M0 — Foundation & Hardened Core Watchdog (Ubuntu 26.04)
- **User Outcome:** A developer can run `resource-copd` on Ubuntu 26.04 (User Mode or hardened System Guard Mode) with near-zero idle overhead, real-time PSI/zram/swap/`tmpfs` telemetry, Black-Box incident capture, and automatic graduated containment (throttle/freeze/surgical kill) that keeps the desktop shell responsive under memory stress.
- **Contributing Phases:** `P00`, `P01`
- **Dependencies:** Ubuntu 26.04 Linux host with cgroups v2 and kernel PSI (`/proc/pressure/*`).
- **Release / Qualification Criteria:**
  - `resource-copd` steady-state memory `< 8 MiB` RSS (hard cap `< 12 MiB`), idle CPU `< 0.2%`, and verified `mlockall` + `OOMScoreAdjust=-1000` in System Guard Mode.
  - Synthetic memory-pressure chaos test demonstrates `< 500 ms` containment latency from PSI trigger to `memory.high` / `cgroup.freeze` with `0` protected desktop processes affected.
  - All Rust workspace checks pass on ephemeral GitHub-hosted `ubuntu-latest` CI.

### M1 — Agent-Ready CLI, Toolchain Guardrails & Safe Hygiene (Linux MVP Release)
- **User Outcome:** Developers and AI coding agents use `rcop` (`--json` v1) and the bundled `skills/resource-cop/SKILL.md` to check resource headroom, acquire build concurrency leases, run Cargo/Docker workloads inside guarded cgroup scopes, detect duplicate MCP/orphan processes, audit OS/toolchain drift, safely sweep allowlisted caches with open-FD verification, and manage emergencies from `rcop tui`.
- **Contributing Phases:** `P02`, `P03`
- **Dependencies:** `M0` complete.
- **Release / Qualification Criteria:**
  - `rcop budget --json` p99 latency `< 15 ms` against a live daemon.
  - Reproducible multi-agent + parallel `cargo build` stress test (modeled on [insight.md](insight.md)) completes with `0` `systemd-oomd` terminal-scope wipes.
  - Open-FD safety test suite passes with `0` deletions of open-handle files, symlink-escape targets, or non-allowlisted paths.
  - `rcop skill install` deploys a validated `skills/resource-cop/SKILL.md` with working examples verified against the compiled `rcop` binary.

### M2 — Desktop Experience, TMOG Companion & Deep Toolchains (Linux 1.0)
- **User Outcome:** Developers get a calm, zero-bloat GNOME Wayland/Linux desktop experience via `resource-cop-tray` (`< 8 MiB` RSS), an on-demand native `egui` control panel (`0 MiB` closed), 1-click **Open in TMOG** handoff, deep multi-language toolchain capping (Node, Python, Go, JVM, Bazel, Podman, Ollama), Polkit-backed privileged fixes, a thin `rcop mcp` server, and installable Linux packages.
- **Contributing Phases:** `P04`, `P05`
- **Dependencies:** `M1` complete. External qualification: Ubuntu 26.04 GNOME Wayland desktop session with `ubuntu-appindicators` (and optional `tmog` binary for handoff test) — evidence recorded on P04/P05 exit gate issues.
- **Release / Qualification Criteria:**
  - `resource-cop-tray` steady-state RSS `< 8 MiB` (`< 6 MiB` in isolated D-Bus); `resource-cop-ui` process exits cleanly to `0 MiB` when closed and `< 30 MiB` `Private_Dirty` when open on hardware-GL Wayland.
  - All 5 UI views, Polkit remediation flow, `rcop mcp` tool schemas, and `.deb`/systemd packaging pass independent phase-exit verification.

### M3 — Cross-Platform Expansion (macOS & Windows 11 + WSL2)
- **User Outcome:** Developers on macOS and Windows 11 (+ WSL2) run the same `rcop` CLI, bundled agent skill, tray, and `egui` UI backed by native OS enforcement (`taskpolicy`/App-Tamer freeze on macOS; Job Objects/`EcoQoS`/`.wslconfig` on Windows) with honest platform capability badges.
- **Contributing Phases:** `P06`, `P07`
- **Dependencies:** `M2` complete. External qualification: physical or CI macOS 14+ host (for `P06`) and Windows 11 + WSL2 host (for `P07`) — evidence recorded on P06/P07 exit gate issues.
- **Release / Qualification Criteria:**
  - Native CI builds and integration suites pass on `macos-latest` (`P06`) and `windows-latest` (`P07`), with platform capability matrices accurately reflected in `rcop status --json` and `resource-cop-ui`.

### M4 — Keep a headless developer host responsive

P08–P11 extend the Linux baseline. Operators can recover evidence across restarts, defer competing work and reserve space on the intended filesystem. Qualify against the P11 field measurements. Compose P08 first and P10 independently. Map each phase to live issues at entry, including independent verification and separate external gates.

### M5 — Coordinate service startup capacity

P12 extends the P02 lease model. A local service manager can stagger cold starts without giving the governor control of service lifecycle. Qualify the provider with independent clients and record paired results separately.

---

## Phases

### P00 — Workspace Bootstrap, IPC Protocol & Hardware-Scaled Config

- **Milestone and entry conditions** — Parent: `M0`. Entry conditions: Finalized [PRD.md](PRD.md), normalized `ndx-dev` repo scaffolding (`AGENTS.md`, `.progress/`, `.github/`), Rust toolchain available locally and on GitHub Actions `ubuntu-latest`.
- **Outcome and scope** — Establishes the clean multi-crate Rust workspace (`crates/rcop-core`, `crates/rcop-ipc`, `crates/rcop-linux`, `crates/resource-copd`, `crates/rcop`), `PlatformBackend` capability trait, hardware-proportional TOML configuration loader with built-in profiles (`balanced`, `agent-swarm`, `build-sprint`, `quiet-battery`), versioned Unix Domain Socket JSON-RPC IPC with `SO_PEERCRED` peer authentication, and GitHub Actions Rust CI (`fmt`, `clippy -D warnings`, `test`). Covers PRD Sections 5, 8, and 11. Excludes live PSI containment, CLI subcommands beyond `ping`/`version`, and UI/tray crates.
- **Exit gates** —
  1. `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace` pass cleanly locally and on `ubuntu-latest` CI.
  2. `resource-copd` boots in User Mode, binds `$XDG_RUNTIME_DIR/resource-cop/daemon.sock` (`0600`), verifies `SO_PEERCRED`, and answers `rcop status --json` ping/capability handshake.
  3. **Known-bad controls:** (a) Invalid/malformed TOML config fails startup with a clear actionable error; (b) mismatched IPC schema version or unauthorized socket peer is rejected deterministically; (c) dependency check confirms `resource-copd` links zero GUI/X11/Wayland/WebView crates.
- **Workslice mappings** — Composed at P00 entry (`P00-S01` through `P00-S05`). Earliest eligible slice: `P00-S01` ([#2](https://github.com/ndx-au/resource-cop/issues/2)).

| Slice ID | Issue | Summary | Dependencies |
| --- | --- | --- | --- |
| `P00-S01` | [#2](https://github.com/ndx-au/resource-cop/issues/2) | Rust workspace bootstrap, `PlatformBackend` trait, zero-GUI dep boundary (Gate 3c), and GitHub Actions CI | — |
| `P00-S02` | [#3](https://github.com/ndx-au/resource-cop/issues/3) | Hardware-proportional TOML config loader, 4 built-in profiles, and invalid-config control (Gate 3a) | `P00-S01` |
| `P00-S03` | [#4](https://github.com/ndx-au/resource-cop/issues/4) | Versioned Unix Domain Socket JSON-RPC IPC, `SO_PEERCRED` auth, and schema/peer rejection controls (Gate 3b) | `P00-S01` |
| `P00-S04` | [#5](https://github.com/ndx-au/resource-cop/issues/5) | `resource-copd` User Mode daemon and `rcop` CLI (`ping`, `version`, `status --json`) handshake (Gate 2) | `P00-S01`, `P00-S02`, `P00-S03` |
| `P00-S05` | [#6](https://github.com/ndx-au/resource-cop/issues/6) | P00 integrated gate verification (Gates 1, 2, 3a/3b/3c) and phase exit review | `P00-S01`, `P00-S02`, `P00-S03`, `P00-S04` |

---

### P01 — Hardened Linux Watchdog Daemon, Telemetry & 4-Tier Governor

- **Milestone and entry conditions** — Parent: `M0`. Predecessor: `P00` passed independent verification. Fixtures: Linux host with cgroups v2, `/proc/pressure/*`, `/proc/meminfo`, `/proc/swaps`, and synthetic memory-allocating test harness.
- **Outcome and scope** — Implements the thrash-resilient watchdog core in `rcop-linux` and `resource-copd`: kernel PSI `epoll` triggers, `/proc/meminfo` + `zram` `mm_stat` + disk-swap delta + `/tmp` `statvfs` monitors, fixed-size 512 KiB Black-Box ring buffer + incident snapshot writer, `systemd-oomd` journal post-mortem reader, `mlockall` + `OOMScoreAdjust=-1000` + pre-allocated scan buffers, systemd User & System Guard unit files, and the L0–L3 graduated governor (`memory.high` throttle, `cgroup.freeze`/thaw, surgical emergency termination, and protected desktop allowlist). Covers PRD Sections 6 and 7 (Pillar 1). Excludes toolchain config editing, storage deletion, and GUI/tray.
- **Exit gates** —
  1. Steady-state `resource-copd` RSS `< 8 MiB` (`VmRSS + VmSwap`) and idle CPU `< 0.2%` measured via `/proc/<pid>/status` and `pidstat`.
  2. Controlled memory-pressure harness triggers L1 → L2 (`memory.high` + `cgroup.freeze`) in `< 500 ms` from PSI event and automatically thaws after pressure subsides, emitting a valid Black-Box incident JSON snapshot.
  3. Protected desktop/session allowlist unit + integration tests confirm protected processes (including `resource-copd`, `gnome-shell`, `tmog`, focused terminal) are never throttled, frozen, or killed.
  4. **Known-bad controls:** (a) Running the synthetic memory hog with governor disabled/bypassed confirms the pressure threshold is actually crossed and unmitigated; (b) feeding a protected PID into the L3 target selector fails closed and refuses termination.
- **Workslice mappings** — Composed at P01 entry (`P01-S01` through `P01-S07`). Earliest eligible slice: `P01-S01` ([#7](https://github.com/ndx-au/resource-cop/issues/7)) (with `P01-S03` ([#8](https://github.com/ndx-au/resource-cop/issues/8)) also unblocked in parallel).

| Slice ID | Issue | Summary | Dependencies |
| --- | --- | --- | --- |
| `P01-S01` | [#7](https://github.com/ndx-au/resource-cop/issues/7) | Linux PSI `epoll` monitor and `/proc/meminfo` + `zram` + swap + `/tmp` `statvfs` telemetry | — |
| `P01-S02` | [#9](https://github.com/ndx-au/resource-cop/issues/9) | Fixed 512 KiB Black-Box ring buffer, incident snapshots, and `systemd-oomd` journal reader | `P01-S01` |
| `P01-S03` | [#8](https://github.com/ndx-au/resource-cop/issues/8) | Anti-casualty daemon hardening (`mlockall`, `OOMScoreAdjust=-1000`, pre-alloc buffers) and systemd units (Gate 1) | — |
| `P01-S04` | [#10](https://github.com/ndx-au/resource-cop/issues/10) | Protected desktop allowlist and cgroup v2 enforcement primitives (`memory.high`, `cgroup.freeze`, surgical kill) (Gates 3, 4b) | `P01-S03` |
| `P01-S05` | [#11](https://github.com/ndx-au/resource-cop/issues/11) | L0–L3 graduated governor integration in `resource-copd` and live status IPC (Gate 2) | `P01-S01`, `P01-S02`, `P01-S03`, `P01-S04` |
| `P01-S06` | [#12](https://github.com/ndx-au/resource-cop/issues/12) | Synthetic memory-pressure chaos harness and known-bad controls (Gates 2, 4a, 4b) | `P01-S05` |
| `P01-S07` | [#13](https://github.com/ndx-au/resource-cop/issues/13) | P01 integrated gate verification (Gates 1–4) and phase exit review | `P01-S01`, `P01-S02`, `P01-S03`, `P01-S04`, `P01-S05`, `P01-S06` |

---

### P02 — Agent-First CLI, Concurrency Leases, `rcop run` & Bundled Agent Skill

- **Milestone and entry conditions** — Parent: `M1`. Predecessor: `P01` passed independent verification. Fixtures: running `resource-copd` instance and transient `systemd --user` scope support.
- **Outcome and scope** — Delivers the complete programmatic and interactive terminal surface in `crates/rcop`: `rcop status`, `rcop budget` (admission control with deterministic exit codes `0`/`2`/`3`/`1`), `rcop lease` (PIDFD/`SO_PEERCRED` auto-reaped concurrency semaphores), `rcop run --profile ...` (transient cgroup v2 scope wrapper + tool env var injection + execution telemetry), `rcop freeze`/`thaw`, `rcop incidents`, `rcop tui` (Ratatui `< 5 MiB` emergency TTY UI), and the bundled distributable product skill `skills/resource-cop/SKILL.md` with `rcop skill install`. Covers PRD Section 7 (Pillar 3) and Section 11 (Decision 3). Excludes disk cleanup and multi-language toolchain modules beyond build profiles.
- **Exit gates** —
  1. `rcop budget --json` p99 latency `< 15 ms` (measured via hyperfine/benchmark over 100 runs against live `resource-copd`) and validates against the published v1 JSON schema.
  2. `rcop run --profile rust-build` enforces `MemoryHigh`/`MemoryMax`/`CPUQuota` in an isolated transient cgroup scope and returns accurate peak RSS, `memory.events.high` count, and OOM flag.
  3. Killing a lease-holding process (`SIGKILL`) automatically releases its lease within `< 2 s` so waiting agents unblock without manual intervention.
  4. `rcop tui` renders live telemetry in `< 5 MiB` RSS; `rcop skill install --target <tmp>` installs `skills/resource-cop/SKILL.md` cleanly and all CLI invocations documented in the skill execute without error.
  5. **Known-bad controls:** (a) Exceeding `MemoryMax` inside `rcop run` OOM-kills *only* the child scope while leaving the caller shell and daemon intact; (b) requesting a second `build` lease when `max_concurrent_builds=1` blocks/denies with exit code `2`/`3`.
- **Workslice mappings** — Composed at P02 entry (`P02-S01` through `P02-S07`). Earliest eligible slice: `P02-S01` ([#14](https://github.com/ndx-au/resource-cop/issues/14)) (with `P02-S02` ([#15](https://github.com/ndx-au/resource-cop/issues/15)) also unblocked in parallel).

| Slice ID | Issue | Summary | Dependencies |
| --- | --- | --- | --- |
| `P02-S01` | [#14](https://github.com/ndx-au/resource-cop/issues/14) | `rcop status`, `rcop budget --json` admission control (`0`/`2`/`3`/`1`), and `< 15 ms` p99 benchmark (Gate 1) | — |
| `P02-S02` | [#15](https://github.com/ndx-au/resource-cop/issues/15) | Daemon-backed `rcop lease` concurrency semaphores with PIDFD/`SO_PEERCRED` auto-reap (Gates 3, 5b) | — |
| `P02-S03` | [#16](https://github.com/ndx-au/resource-cop/issues/16) | `rcop freeze`/`thaw` and `rcop incidents` CLI & IPC commands | `P02-S01` |
| `P02-S04` | [#17](https://github.com/ndx-au/resource-cop/issues/17) | `rcop run --profile` transient cgroup v2 scope wrapper, env injection & telemetry (Gates 2, 5a) | `P02-S01`, `P02-S02` |
| `P02-S05` | [#18](https://github.com/ndx-au/resource-cop/issues/18) | `rcop tui` Ratatui emergency TTY UI (`< 5 MiB` RSS) (Gate 4) | `P02-S01`, `P02-S03` |
| `P02-S06` | [#19](https://github.com/ndx-au/resource-cop/issues/19) | Bundled product skill `skills/resource-cop/SKILL.md` and `rcop skill install` (Gate 4) | `P02-S01`, `P02-S02`, `P02-S03`, `P02-S04`, `P02-S05` |
| `P02-S07` | [#20](https://github.com/ndx-au/resource-cop/issues/20) | P02 integrated gate verification (Gates 1–5) and phase exit review | `P02-S01`, `P02-S02`, `P02-S03`, `P02-S04`, `P02-S05`, `P02-S06` |

---

### P03 — Process Hygiene, Open-FD Safe Storage Sweeper & Core Drift Audit (Cargo + Docker)

- **Milestone and entry conditions** — Parent: `M1`. Predecessor: `P02` passed independent verification. Fixtures: temporary test directories with active open FDs and symlinks, sample `~/.cargo/config.toml` and Docker `daemon.json` fixtures.
- **Outcome and scope** — Implements the full hygiene and core guardrail suite grounded in [insight.md](insight.md): `rcop processes` signature aggregation (`count × (VmRSS + VmSwap)`), duplicate MCP & orphan detector + safe freeze/reap, `rcop disk scan` & `rcop clean` (`/tmp`, `/var/tmp`, `target/`, `node_modules/`, `.venv/`, package caches, Docker `system df`, journald) gated by mandatory `/proc/*/fd` open-FD verification + allowlist + symlink-escape protection + `--dry-run` default, `rcop audit [--fix]` for OS drift (`zram`, `vm.swappiness`, `/tmp` cap, `systemd-oomd`, terminal scope concentration), and Cargo + Docker (`/workstation-containers.slice` + `daemon.json`) guardrails. Covers PRD Section 7 (Pillars 2, 4, 5, 6A).
- **Exit gates** —
  1. Reproducible multi-agent + parallel `cargo build` stress test achieves `0` `systemd-oomd` terminal-scope wipes.
  2. `rcop processes --group-by mcp --json` accurately reports duplicate instance counts and combined `VmRSS + VmSwap` (verifying zram/swap inclusion).
  3. `rcop audit --json` accurately detects intentionally drifted `vm.swappiness`, uncapped `/tmp`, missing Cargo `build.jobs`, and unconfigured Docker slice, and generates valid, idempotent `--dry-run` remediation diffs.
  4. **Known-bad controls:** (a) `rcop clean` targeting a file held open by a live child process MUST refuse deletion and report the holding PID; (b) `rcop clean` targeting a symlink pointing outside allowlisted cache roots or inside a `.git` working tree MUST fail closed with `0` bytes removed.
- **Workslice mappings** — Composed at P03 entry (`P03-S01` through `P03-S07`). Earliest eligible slice: `P03-S01` ([#21](https://github.com/ndx-au/resource-cop/issues/21)) (with `P03-S02` ([#22](https://github.com/ndx-au/resource-cop/issues/22)) and `P03-S04` ([#23](https://github.com/ndx-au/resource-cop/issues/23)) also unblocked in parallel).

| Slice ID | Issue | Summary | Dependencies |
| --- | --- | --- | --- |
| `P03-S01` | [#21](https://github.com/ndx-au/resource-cop/issues/21) | `rcop processes` signature aggregation (`VmRSS + VmSwap`), duplicate MCP/orphan detector, and safe freeze/reap (Gate 2) | — |
| `P03-S02` | [#22](https://github.com/ndx-au/resource-cop/issues/22) | Open-FD (`/proc/*/fd`) safety gate, strict allowlist taxonomy, and symlink-escape protection (Gates 4a, 4b) | — |
| `P03-S03` | [#24](https://github.com/ndx-au/resource-cop/issues/24) | `rcop disk scan` and `rcop clean` (`/tmp`, `/var/tmp`, dev artifacts, caches, Docker, journald) (Gates 4a, 4b) | `P03-S02` |
| `P03-S04` | [#23](https://github.com/ndx-au/resource-cop/issues/23) | OS drift auditor and `--fix`/`--dry-run` remediation (`zram`, `swappiness`, `/tmp` cap, `systemd-oomd`, scope concentration) (Gate 3) | — |
| `P03-S05` | [#25](https://github.com/ndx-au/resource-cop/issues/25) | Cargo and Docker (`/workstation-containers.slice` + `daemon.json`) guardrails and drift audit integration (Gate 3) | `P03-S04` |
| `P03-S06` | [#26](https://github.com/ndx-au/resource-cop/issues/26) | Multi-agent + parallel `cargo build` stress harness (`0` `systemd-oomd` terminal-scope wipes) (Gate 1) | `P03-S01`, `P03-S03`, `P03-S05` |
| `P03-S07` | [#27](https://github.com/ndx-au/resource-cop/issues/27) | P03 integrated gate verification (Gates 1–4) and independent phase exit review | `P03-S01`, `P03-S02`, `P03-S03`, `P03-S04`, `P03-S05`, `P03-S06` |

---

### P04 — Systray (`ksni`), On-Demand Native UI (`egui`) & TMOG Companion Bridge

- **Milestone and entry conditions** — Parent: `M2`. Predecessor: `M1` (`P03`) complete. Fixtures: Ubuntu 26.04 GNOME Wayland session with `ubuntu-appindicators` enabled (plus headless/Xvfb or Wayland test harness for automated UI smoke checks).
- **Outcome and scope** — Adds `crates/resource-cop-tray` (pure-Rust `ksni` D-Bus StatusNotifierItem, dynamic L0–L3 shield icon, live summary menu, profile switcher, quick Freeze/Thaw/Clean actions, 1-click **Open in TMOG**) and `crates/resource-cop-ui` (on-demand native Rust `egui` app spawned by tray/CLI with all 5 PRD views: Overview Cockpit, Processes & Agents, Toolchains & Containers, Storage & `tmpfs` Hygiene, Audit & Black-Box Incidents), plus Polkit policy definitions for privileged remediation. Covers PRD Sections 4, 5.2, and 7 (Pillar 6B–C).
- **Exit gates** —
  1. `resource-cop-tray` registers over D-Bus StatusNotifierItem on Ubuntu GNOME Wayland with steady-state RSS `< 8 MiB` (`< 6 MiB` in isolated D-Bus) and zero GTK dependency.
  2. Clicking "Open Resource Cop UI" launches `resource-cop-ui` (`< 30 MiB` `Private_Dirty` open on hardware-GL Wayland); closing the window terminates the UI process (`0 MiB` RSS) without affecting `resource-cop-tray` or `resource-copd`.
  3. "Open in TMOG" detects `tmog` when present (or surfaces a clean install link to `https://tmog.org` when absent) and launches it without blocking the tray event loop.
  4. **Known-bad controls:** (a) Killing `resource-cop-ui` or `resource-cop-tray` with `SIGKILL` leaves `resource-copd` uninterrupted with zero lost leases or monitoring gaps; (b) running tray when daemon socket is down displays clear "Daemon Offline" state instead of crashing.
- **Workslice mappings** — Composed at P04 entry (`P04-S01` through `P04-S06`). Earliest eligible slice: `P04-S01` ([#28](https://github.com/ndx-au/resource-cop/issues/28)).

| Slice ID | Issue | Summary | Dependencies |
| --- | --- | --- | --- |
| `P04-S01` | [#28](https://github.com/ndx-au/resource-cop/issues/28) | TMOG companion bridge, Polkit policy definitions, and tray/UI IPC extensions (Gate 3) | — |
| `P04-S02` | [#29](https://github.com/ndx-au/resource-cop/issues/29) | `resource-cop-tray` (`ksni` D-Bus StatusNotifierItem, `< 6 MiB` RSS, Daemon Offline state) (Gates 1, 3, 4b) | `P04-S01` |
| `P04-S03` | [#30](https://github.com/ndx-au/resource-cop/issues/30) | `resource-cop-ui` core `egui` shell, Overview Cockpit & Processes/Agents views (`< 30 MiB` RSS, `0 MiB` closed) (Gate 2) | `P04-S01` |
| `P04-S04` | [#31](https://github.com/ndx-au/resource-cop/issues/31) | `resource-cop-ui` Toolchains, Storage/`tmpfs` Hygiene & Audit/Incidents views with Polkit remediation | `P04-S03` |
| `P04-S05` | [#32](https://github.com/ndx-au/resource-cop/issues/32) | Automated D-Bus/Xvfb integration suite & known-bad controls (`SIGKILL` isolation, Daemon Offline, TMOG missing) (Gates 1–4) | `P04-S02`, `P04-S04` |
| `P04-S06` | [#33](https://github.com/ndx-au/resource-cop/issues/33) | P04 integrated gate verification (Gates 1–4), Ubuntu 26.04 GNOME Wayland qualification & phase exit review | `P04-S01`, `P04-S02`, `P04-S03`, `P04-S04`, `P04-S05` |

---

### P05 — Deep Multi-Language Toolchains, `rcop mcp` & Linux Packaging

- **Milestone and entry conditions** — Parent: `M2`. Predecessor: `P04` passed independent verification.
- **Outcome and scope** — Expands toolchain capping & audit modules beyond Cargo/Docker to cover Node/JS/TS, Python, Go, JVM (Gradle/Maven), C/C++/Bazel/Nix, Podman, and local LLMs (Ollama/llama.cpp) + idle daemon detection; implements ultra-thin `rcop mcp` stdio MCP server (`get_budget`, `acquire_lease`, `release_lease`, `scan_disk`, `audit_system`); delivers `sudo rcop install-system` / uninstall workflow, systemd unit packaging, `.deb` + release tarball pipeline, and full M2 chaos qualification. Covers PRD Section 7 (Pillars 2 & 3) and Section 10.
- **Exit gates** —
  1. All expanded toolchain auditors/wrappers pass unit and fixture tests with valid config diffs and env injections.
  2. `rcop mcp` passes JSON-RPC MCP tool discovery and invocation tests with compact schema footprint and zero orphaned processes on stdin EOF.
  3. Fresh Ubuntu 26.04 VM/container `.deb` installation + `rcop install-system` + `rcop uninstall-system` round-trip succeeds cleanly, verifying `mlockall`, `OOMScoreAdjust=-1000`, and `/workstation-containers.slice`.
  4. **Known-bad controls:** (a) Malformed MCP JSON-RPC request returns protocol-compliant error without crashing server; (b) `rcop install-system --dry-run` mutates zero files under `/etc/`.
- **Workslice mappings** — Composed at P05 entry (`P05-S01` through `P05-S06`; `P04-S06` [#33](https://github.com/ndx-au/resource-cop/issues/33) remains open solely for external GNOME Wayland qualification). Earliest eligible slice: `P05-S01` ([#34](https://github.com/ndx-au/resource-cop/issues/34)) (with `P05-S02` [#35](https://github.com/ndx-au/resource-cop/issues/35), `P05-S03` [#36](https://github.com/ndx-au/resource-cop/issues/36), and `P05-S04` [#37](https://github.com/ndx-au/resource-cop/issues/37) also unblocked in parallel).

| Slice ID | Issue | Summary | Dependencies |
| --- | --- | --- | --- |
| `P05-S01` | [#34](https://github.com/ndx-au/resource-cop/issues/34) | Expanded toolchain auditors & wrappers: Node/JS/TS, Python, Go, and JVM (Gradle/Maven) (Gate 1) | — |
| `P05-S02` | [#35](https://github.com/ndx-au/resource-cop/issues/35) | Expanded toolchain auditors & wrappers: C/C++/Bazel/Nix, Podman, and Local LLMs (Ollama/llama.cpp) + idle daemon detection (Gate 1) | — |
| `P05-S03` | [#36](https://github.com/ndx-au/resource-cop/issues/36) | `rcop mcp` thin stdio JSON-RPC MCP server (`get_budget`, `acquire_lease`, `release_lease`, `scan_disk`, `audit_system`) (Gates 2, 4a) | — |
| `P05-S04` | [#37](https://github.com/ndx-au/resource-cop/issues/37) | `sudo rcop install-system` / `uninstall-system` workflow, systemd unit/slice packaging & `--dry-run` control (Gates 3, 4b) | — |
| `P05-S05` | [#38](https://github.com/ndx-au/resource-cop/issues/38) | `.deb` & release tarball packaging pipeline and Ubuntu 26.04 container/VM install round-trip (Gate 3) | `P05-S01`, `P05-S02`, `P05-S03`, `P05-S04` |
| `P05-S06` | [#39](https://github.com/ndx-au/resource-cop/issues/39) | P05 integrated gate verification (Gates 1–4), Ubuntu 26.04 packaging qualification & independent phase exit review | `P05-S01`, `P05-S02`, `P05-S03`, `P05-S04`, `P05-S05` |

---

### P06 — macOS Backend & Menu Bar Experience (`rcop-macos`)

- **Milestone and entry conditions** — Parent: `M3`. Predecessor: `M2` (`P05`) code/packaging complete (`P04-S06` [#33](https://github.com/ndx-au/resource-cop/issues/33) and `P05-S06` [#39](https://github.com/ndx-au/resource-cop/issues/39) remain `PARTIAL` solely due to external Ubuntu 26.04 GNOME Wayland / systemd VM qualification environments unavailable on the headless Debian host). External qualification environment: macOS 14+ (Apple Silicon / Intel) host or `macos-latest` CI runner.
- **Outcome and scope** — Implements `crates/rcop-macos` conforming to `PlatformBackend`: `dispatch_source` memory pressure + `vm_stat` compressor telemetry, `taskpolicy` QoS throttling, `SIGSTOP`/`SIGCONT` process-group freeze/thaw, `launchd` LaunchAgent/Daemon integration, `tray-icon` Menu Bar (`NSStatusItem`), Docker Desktop/OrbStack/Colima VM cap audits, and APFS/dev-cache sweeps with open-FD (`libproc`) verification. Covers PRD Section 5.4 and Section 10 (Phase 3 macOS).
- **Exit gates** —
  1. `cargo test --workspace` and macOS integration suite pass on `macos-latest` CI.
  2. `rcop status --json` accurately reports macOS capability flags (e.g., hard cgroup memory cap = unsupported; QoS + freeze = supported) and `resource-cop-ui` renders matching capability badges.
  3. **Known-bad controls:** (a) Requesting Linux-only cgroup memory hard-cap enforcement on macOS returns an explicit unsupported-capability diagnostic rather than silently claiming enforcement; (b) open-FD clean test refuses deletion of an open file handle.
- **Workslice mappings** — Composed at P06 entry (`P06-S01` through `P06-S05`). Earliest eligible slice: `P06-S01` ([#40](https://github.com/ndx-au/resource-cop/issues/40)).

| Slice ID | Issue | Summary | Dependencies |
| --- | --- | --- | --- |
| `P06-S01` | [#40](https://github.com/ndx-au/resource-cop/issues/40) | `crates/rcop-macos` `PlatformBackend`, `dispatch_source`/`vm_stat` telemetry, `taskpolicy`/`SIGSTOP`, `launchd` & Gate 3a | — |
| `P06-S02` | [#41](https://github.com/ndx-au/resource-cop/issues/41) | Docker Desktop/OrbStack/Colima VM cap audits & APFS/dev-cache sweeps with open-FD verification (Gate 3b) | `P06-S01` |
| `P06-S03` | [#42](https://github.com/ndx-au/resource-cop/issues/42) | `tray-icon` macOS Menu Bar (`NSStatusItem`) integration & `resource-cop-ui` capability badges (Gate 2) | `P06-S01` |
| `P06-S04` | [#43](https://github.com/ndx-au/resource-cop/issues/43) | `macos-latest` GitHub Actions CI job & macOS integration test suite (Gate 1) | `P06-S01`, `P06-S02`, `P06-S03` |
| `P06-S05` | [#44](https://github.com/ndx-au/resource-cop/issues/44) | P06 integrated gate verification (Gates 1–3) and independent phase exit review | `P06-S01`, `P06-S02`, `P06-S03`, `P06-S04` |

---

### P07 — Windows 11 + WSL2 Backend & Tray (`rcop-windows`)

- **Milestone and entry conditions** — Parent: `M3`. Predecessor: `M2` (`P05`) code/packaging complete (`P04-S06` [#33](https://github.com/ndx-au/resource-cop/issues/33) and `P05-S06` [#39](https://github.com/ndx-au/resource-cop/issues/39) remain `PARTIAL` solely due to external Ubuntu 26.04 GNOME Wayland / systemd VM qualification environments unavailable on the headless Debian host); independent of `P06` (`PHASE_CLEAN`). External qualification environment: Windows 11 + WSL2 host or `windows-latest` CI runner.
- **Outcome and scope** — Implements `crates/rcop-windows` conforming to `PlatformBackend`: Windows Service + Named Pipe / AF_UNIX IPC, Job Objects (`JobMemoryLimit`, `CpuRateControl`) for `rcop run`, `EcoQoS` / ProBalance-style dynamic priority restraint, `.wslconfig` & Docker Desktop memory/swap/CPU guardrail auditing, Windows handle-locked safe cache sweeping, and Notification Area tray (`tray-icon`) + `resource-cop-ui` capability badges. Covers PRD Section 5.4 and Section 10 (Phase 3 Windows).
- **Exit gates** —
  1. `cargo test --workspace` and Windows integration suite pass on `windows-latest` CI.
  2. `rcop run` enforces Job Object memory and CPU rate ceilings on a synthetic stress child process and terminates cleanly on breach without affecting the host desktop.
  3. `.wslconfig` drift audit detects missing/unbounded memory or swap limits and outputs valid remediation.
  4. **Known-bad controls:** (a) Synthetic allocator breaching Job Object memory limit fails inside the Job Object while parent shell stays healthy; (b) locked-handle cleanup test fails closed with zero partial corruption.
- **Workslice mappings** — Composed at P07 entry (`P07-S01` through `P07-S05`). Earliest eligible slice: `P07-S01` ([#45](https://github.com/ndx-au/resource-cop/issues/45)).

| Slice ID | Issue | Summary | Dependencies |
| --- | --- | --- | --- |
| `P07-S01` | [#45](https://github.com/ndx-au/resource-cop/issues/45) | `crates/rcop-windows` `PlatformBackend`, Windows Service/IPC, Job Objects, `EcoQoS` & Gates 2, 4a | — |
| `P07-S02` | [#46](https://github.com/ndx-au/resource-cop/issues/46) | `.wslconfig` & Docker Desktop guardrail audit and Windows handle-locked safe cache sweeping (Gates 3, 4b) | `P07-S01` |
| `P07-S03` | [#47](https://github.com/ndx-au/resource-cop/issues/47) | Windows Notification Area tray (`tray-icon`) & `resource-cop-ui` capability badges | `P07-S01` |
| `P07-S04` | [#48](https://github.com/ndx-au/resource-cop/issues/48) | `windows-latest` GitHub Actions CI job & Windows integration test suite (Gate 1) | `P07-S01`, `P07-S02`, `P07-S03` |
| `P07-S05` | [#49](https://github.com/ndx-au/resource-cop/issues/49) | P07 integrated gate verification (Gates 1–4) and independent phase exit review | `P07-S01`, `P07-S02`, `P07-S03`, `P07-S04` |

---

### P08 — Recover evidence after a host stall

**Entry.** M4 starts from the Linux collector, Black-Box ring and CLI in P01–P03. No desktop session required. Start here. The incident writer currently runs on L2/L3 actions, so observation alone can lose the lead-up to a reset.

**Compose in this order**

1. Extend bounded frames with boot ID, monotonic time, sample age, memory and I/O PSI (some and full), available RAM, swap rates, physical zram use and per-cgroup memory and I/O deltas. Group related agents, helpers and compilers by workload. Distinguish stale, unsupported and zero readings. Avoid double-counting parent and child groups.
2. Persist rotating summaries and pressure-onset records in observation mode. Set explicit byte, queue and retention limits. Keep disk writes and directory walks off the emergency path. Surface dropped samples and distinguish proposed, skipped, failed and completed actions.
3. Expose previous-boot history through the CLI with machine-readable output. Omit command arguments and environment values by default. Update the README to distinguish delivered features from pending qualification.
4. Independently replay a stalled writer, full destination, abrupt daemon exit and truncated final record. Recover the last intact sample with its original boot ID. Verify the watchdog continues sampling without taking containment actions.

**Exit.** Through the installed daemon and CLI, identify the dominant synthetic workload before a simulated reset. Demonstrate bounded storage and unchanged emergency ring limits. A control that retains only the in-memory ring must fail recovery.

| Slice ID | Issue | Summary | Dependencies |
| --- | --- | --- | --- |
| `P08-S01` | [#50](https://github.com/ndx-au/resource-cop/issues/50) | Attribute bounded Linux telemetry to concurrent workloads | `P01-S07`, `P02-S07`, `P03-S07` |
| `P08-S02` | [#51](https://github.com/ndx-au/resource-cop/issues/51) | Persist bounded observation history and pressure onset | `P08-S01` |
| `P08-S03` | [#52](https://github.com/ndx-au/resource-cop/issues/52) | Read redacted previous-boot evidence from the CLI | `P08-S02` |
| `P08-S04` | [#53](https://github.com/ndx-au/resource-cop/issues/53) | Independently verify installed reset recovery and watchdog continuity | `P08-S01`, `P08-S02`, `P08-S03` |

### P09 — Defer expensive work during storage stalls

**Entry.** M4, after P08 telemetry. Reuse Linux PSI triggers and the existing governor and lease paths.

1. Replay healthy, brief burst, sustained I/O-only, memory-only and combined traces. Corroborate I/O pressure with measured latency or queueing. Attribute competing readers and writers separately from tasks waiting on I/O.
2. Publish the reason, scope, thresholds and retry delay in budget and lease responses. Defer new heavy scans and builds under sustained contention. Apply hysteresis and release queued work gradually. Never freeze, kill or invoke memory containment solely from I/O pressure.
3. Verify through concurrent CLI clients that a brief burst admits work, a sustained stall with ample RAM defers it, and recovery drains the queue without starvation. Exercise missing telemetry and preserve memory-only protections.

**Exit.** Independent replay must catch both a memory-only classifier that misses the stall and a classifier that escalates every read burst. Report decision latency and false deferrals against the labeled traces.

| Slice ID | Issue | Summary | Dependencies |
| --- | --- | --- | --- |
| `P09-S01` | [#59](https://github.com/ndx-au/resource-cop/issues/59) | Classify sustained I/O stalls independently of RAM pressure | `P08-S01` |
| `P09-S02` | [#60](https://github.com/ndx-au/resource-cop/issues/60) | Defer heavy work and drain clients fairly after contention | `P09-S01`, `P02-S07` |
| `P09-S03` | [#61](https://github.com/ndx-au/resource-cop/issues/61) | Independently measure I/O decisions and concurrent recovery | `P09-S01`, `P09-S02` |

### P10 — Reserve space on the actual build volume

**Entry.** M4, after P02–P03. May run alongside P08–P09. The Unix daemon currently checks free space on the root filesystem.

1. Extend budget and run requests with a destination, expected bytes and optional required mount. Check the nearest existing parent, filesystem identity and independent root reserve. Revalidate at launch and reject a missing or replaced mount without falling back to root. Preserve legacy clients.
2. Reserve bytes atomically per filesystem across concurrent leases. Release on completion, expiry and owner death. Map aliases to one pool. Show effective paths, reserves and denial reasons in a preview.
3. Give each job private scratch and explicit temporary, Cargo, Go and test output paths. Inventory reclaimable artifacts separately from launch. Preserve active outputs, deployed executables, worktrees, evidence and all existing deletion safeguards.

**Exit.** Independently test low root space above and below its reserve, full scratch, absent mount, symlink aliases and two requests that fit separately but exceed the joint budget. Verify exactly one admission in the race and no writes to a fallback path. A root-only calculation must fail the matrix.

| Slice ID | Issue | Summary | Dependencies |
| --- | --- | --- | --- |
| `P10-S01` | [#54](https://github.com/ndx-au/resource-cop/issues/54) | Check the requested filesystem at budget and launch | `P02-S07`, `P03-S07` |
| `P10-S02` | [#55](https://github.com/ndx-au/resource-cop/issues/55) | Reserve bytes atomically across aliased destinations | `P10-S01` |
| `P10-S03` | [#56](https://github.com/ndx-au/resource-cop/issues/56) | Route build and test outputs into private job scratch | `P10-S02` |
| `P10-S04` | [#57](https://github.com/ndx-au/resource-cop/issues/57) | Inventory reclaimable build artifacts without launch cleanup | `P03-S07` |
| `P10-S05` | [#58](https://github.com/ndx-au/resource-cop/issues/58) | Independently verify build volume safety and reservation races | `P10-S01`, `P10-S02`, `P10-S03`, `P10-S04` |

### P11 — Qualify a headless Linux developer VM

**Entry.** M4, after P08–P10. Automate disposable Debian VM checks separately from the external observation trial.

- Install and restart without a GUI. Run observation-only beside an existing OOM manager and service limits. Compare workload attribution with independent process and system counters. Exercise mixed builds, background indexing and reset recovery only in disposable fixtures.
- Before the field trial, publish workload, baseline, latency probe and overhead limits consistent with the PRD. On an opted-in host, match at least two naturally recurring activity bursts, quiet references and recovery against baseline. Report p95 interactive latency, CPU, RSS, bytes written, missing samples and predicted false deferrals. Keep raw host records private.
- [Protocol v2](docs/headless.md) supersedes fixed idle and calendar durations because elapsed uptime cannot establish behaviour under load. Run #64 and #65 in parallel. Require a cold build, test and warm repeat, overlapping busy refusal, and exact scope write totals after delayed writeback. Keep the separate reset rehearsal.

**Exit.** Independent review verifies the installed revision, a deliberately misattributed workload that fails the check, and the measured limits. Keep the field gate open until real evidence exists. Never induce a lockup on an operator host.

| Slice ID | Issue | Summary | Dependencies |
| --- | --- | --- | --- |
| `P11-S01` | [#62](https://github.com/ndx-au/resource-cop/issues/62) | Publish the headless observation protocol and measurement tools | — |
| `P11-S02` | [#63](https://github.com/ndx-au/resource-cop/issues/63) | Automate headless Debian observation and attribution checks | `P11-S01` |
| `P11-S03` | [#64](https://github.com/ndx-au/resource-cop/issues/64) | Qualify cold builds, tests, warm repeats and recovery on disposable Debian | `P11-S02`, `P08-S04`, `P09-S03`, `P10-S05` |
| `P11-S04` | [#65](https://github.com/ndx-au/resource-cop/issues/65) | Qualify matched activity and recovery on an opted-in host | `P11-S01` |

### P12 — Offer optional startup capacity to service managers

**Entry.** M5, after P09 and P10. Develop against a simulated consumer independently of P11 field access. Require M4 qualification before recommending live use.

- Publish a versioned local lease contract and shared examples for acquire, retry, release, expiry and unavailable provider. Include a request ID, workload estimate, bounded lifetime and reason. Make retries idempotent. Reserve capacity across simultaneous cold starts. The consumer owns service state and shutdown.
- Verify with a fake client before an optional pairing with Sleepi P11. Test duplicate requests, owner loss, provider restart and lease expiry. Preserve ordinary build budgets without any service manager installed.

**Exit.** An independent two-client test with one slot admits only one simultaneous startup and recovers capacity after owner loss. A bypassed reservation must fail the test. Track real pairing separately from provider conformance.

| Slice ID | Issue | Summary | Dependencies |
| --- | --- | --- | --- |
| `P12-S01` | [#66](https://github.com/ndx-au/resource-cop/issues/66) | Publish a versioned local startup capacity contract | `P02-S07` |
| `P12-S02` | [#67](https://github.com/ndx-au/resource-cop/issues/67) | Reserve startup capacity through the daemon lease provider | `P12-S01`, `P09-S02`, `P10-S02` |
| `P12-S03` | [#68](https://github.com/ndx-au/resource-cop/issues/68) | Independently verify provider conformance with simulated consumers | `P12-S01`, `P12-S02` |
| `P12-S04` | [#69](https://github.com/ndx-au/resource-cop/issues/69) | Track optional Sleepi P11 pairing after M4 qualification | `P12-S03`, `P11-S04` |


## M6 · NDU integration and public beta

P13–P15 · [Product requirements](PRD.md). Start at P13. At phase entry, search live issues and compose the phase’s Pnn-Snn mappings with dependencies, observable acceptance and independent verification. Keep earlier external gates open. Continue independent work when a trial or sibling blocks integration. Use pinned fixtures first, then record live versions, negative controls, platform limits and operator evidence separately. No visibility changes, production deployment, trial restarts or live workload actions during development.

NDU owns release assembly, shared assets and meshd. Start with ndx-au/ndu revision 09d0941, protocol/README.md and protocol/examples/summary.json, or equivalent local fixtures. Follow the versioned NDU P02 contract once published. Standalone builds and tests must work without private dependencies. Mesh summaries are untrusted and read-only. Support approved LAN and tailnet interfaces only, no app login, no wildcard exposure, no raw provider data and no remote control. Gate public beta on the PRD review and all applicable acceptance evidence.

### P13 — Passive snapshot for local consumers

**Entry.** M6. Use existing daemon and IPC fixtures. P11 observation continues independently. Pin ndx-au/ndu revision `09d0941` (`protocol/README.md`, `protocol/examples/summary.json`) as the mesh fixture. Mesh export is P14. Keep [#64](https://github.com/ndx-au/resource-cop/issues/64), [#65](https://github.com/ndx-au/resource-cop/issues/65), [#69](https://github.com/ndx-au/resource-cop/issues/69), and [#70](https://github.com/ndx-au/resource-cop/issues/70) open.

**Outcome.** Define versioned `rcop snapshot --json`. Separate observation from lease housekeeping. Expose capability flags, sample age, capacity, admission explanation, pressure and journal coverage. Resolve the pinned benchmark gap with a bounded export or explicit truncation and a separate full-history fixture.

**Exit.** Prove repeated queries cause zero lease changes, reservations, writes, sampling resets or cleanup. Test expiry boundaries, offline and stale states. Distinguish a 256-entry journal from a 1,000-event fixture. Give Ops Man conformance examples.

**Workslice mappings** — Composed at P13 entry (`P13-S01` through `P13-S05`). Earliest eligible slice: `P13-S01` ([#71](https://github.com/ndx-au/resource-cop/issues/71)).

| Slice ID | Issue | Summary | Dependencies |
| --- | --- | --- | --- |
| `P13-S01` | [#71](https://github.com/ndx-au/resource-cop/issues/71) | Publish the versioned read-only snapshot contract | `P08-S02`, `P09-S02`, `P10-S02`, `P12-S02` |
| `P13-S02` | [#72](https://github.com/ndx-au/resource-cop/issues/72) | Serve `rcop snapshot --json` without lease housekeeping | `P13-S01` |
| `P13-S03` | [#73](https://github.com/ndx-au/resource-cop/issues/73) | Report offline, stale, and expiry boundaries | `P13-S02` |
| `P13-S04` | [#74](https://github.com/ndx-au/resource-cop/issues/74) | Separate the 256-entry journal from the 1000-event fixture | `P13-S01`, `P13-S02` |
| `P13-S05` | [#75](https://github.com/ndx-au/resource-cop/issues/75) | Independently verify passive snapshots and Ops Man examples | `P13-S03`, `P13-S04` |

### P14 — Resource pressure mesh summary

**M6 entry.** P13 and NDU P02 fixtures. Use local fixture contracts until available (NDU P02 is not yet published on `ndx-au/ndu`, so pin `09d0941` and local synthetic fixtures without blocking). Keep [#64](https://github.com/ndx-au/resource-cop/issues/64), [#65](https://github.com/ndx-au/resource-cop/issues/65), [#69](https://github.com/ndx-au/resource-cop/issues/69), and [#70](https://github.com/ndx-au/resource-cop/issues/70) open.

**Outcome.** Provide explicit mesh participation and a passive adapter exporting only aggregate pressure, governor level and capacity bands through local meshd IPC. No network listener in the governor.

**Exit gates.** Prove zero mesh traffic by default, no raw workload details, paths, PIDs or lease handles in output and no dependence on a mesh client for governance. Test daemon absence and overload.

**Workslice mappings** — Composed at P14 entry (`P14-S01` through `P14-S05`). Earliest eligible slice: `P14-S01` ([#76](https://github.com/ndx-au/resource-cop/issues/76)).

| Slice ID | Issue | Summary | Dependencies |
| --- | --- | --- | --- |
| `P14-S01` | [#76](https://github.com/ndx-au/resource-cop/issues/76) | Pin local mesh summary v1 contract and synthetic fixtures | `P13-S05` |
| `P14-S02` | [#77](https://github.com/ndx-au/resource-cop/issues/77) | Enforce default-off opt-in mesh participation and zero network listener | `P14-S01` |
| `P14-S03` | [#78](https://github.com/ndx-au/resource-cop/issues/78) | Serve passive local meshd IPC adapter with strict field redaction | `P14-S01`, `P14-S02`, `P13-S02` |
| `P14-S04` | [#79](https://github.com/ndx-au/resource-cop/issues/79) | Guarantee governor independence under meshd absence and overload | `P14-S02`, `P14-S03` |
| `P14-S05` | [#80](https://github.com/ndx-au/resource-cop/issues/80) | Independently verify P14 mesh summary gates and known-bad controls | `P14-S03`, `P14-S04` |

### P15 — Operator guidance and public beta

**M6 entry.** Help work can start now. Final acceptance requires P13–P14 and outstanding P11 evidence. Keep [#64](https://github.com/ndx-au/resource-cop/issues/64), [#65](https://github.com/ndx-au/resource-cop/issues/65), [#69](https://github.com/ndx-au/resource-cop/issues/69), and [#70](https://github.com/ndx-au/resource-cop/issues/70) open under their existing IDs.

**Outcome.** Update rcop and its alias, daemon usage diagnostics, CLI help and wiki references. Document observation mode, platform boundaries, storage and incident retention.

**Exit gates.** Test help parity, malformed arguments, stable JSON and standalone packages. Retain the external build and matched field trials and optional paired qualification under their existing IDs. Record public-beta readiness separately.

**Workslice mappings** — Composed at P15 entry (`P15-S01` through `P15-S05`). Earliest eligible slice: `P15-S01` ([#81](https://github.com/ndx-au/resource-cop/issues/81)). Technical deliverables (`P15-S01`–`P15-S04`) are separated from the final public-beta promotion and external-qualification sign-off (`P15-S05`, [#85](https://github.com/ndx-au/resource-cop/issues/85)).

| Slice ID | Issue | Summary | Dependencies |
| --- | --- | --- | --- |
| `P15-S01` | [#81](https://github.com/ndx-au/resource-cop/issues/81) | Standardize `rcop` and `resource-copd` usage diagnostics, CLI help parity, and bare defaults | `P14-S05` |
| `P15-S02` | [#82](https://github.com/ndx-au/resource-cop/issues/82) | Document observation mode, platform boundaries, storage, and incident retention against compiled binaries | `P15-S01` |
| `P15-S03` | [#83](https://github.com/ndx-au/resource-cop/issues/83) | Verify standalone `.deb`, tarball, and systemd packaging against compiled binaries | `P15-S01` |
| `P15-S04` | [#84](https://github.com/ndx-au/resource-cop/issues/84) | Independently verify P15 CLI help, JSON stability, docs parity, and standalone packages | `P15-S01`, `P15-S02`, `P15-S03` |
| `P15-S05` | [#85](https://github.com/ndx-au/resource-cop/issues/85) | Public-beta readiness audit and external-qualification sign-off | `P15-S04`, `P11-S03`, `P11-S04` |

## M7 · Reliable telemetry on constrained links

Use the [NDU contract](https://github.com/ndx-au/ndu/tree/main/protocol) and [P07–P08 fleet tests](https://github.com/ndx-au/ndu/blob/main/ROADMAP.md). Pin a revision for reproducible checks. Keep mesh off by default. At phase entry, reconcile existing issues before mapping new slices. Run independent fixture checks while live dependencies are pending. Record sanitized evidence and exact revisions separately for simulations and real hosts. Preserve existing trial, release and human visibility gates.

### P16 — Pressure accuracy during link failures

**M7 entry.** Build on verified P13 snapshots and P14 summaries. Pin the NDU vectors (`ndx-au/ndu` revision `1a5dc004c8489c1bc5ef3d9abee3db11901bd6a9`, `protocol/README.md`, `protocol/examples/summary.json`) in local fixtures and share passive test cases with Ops Man P11. Keep [#64](https://github.com/ndx-au/resource-cop/issues/64), [#65](https://github.com/ndx-au/resource-cop/issues/65), [#69](https://github.com/ndx-au/resource-cop/issues/69), [#70](https://github.com/ndx-au/resource-cop/issues/70), and [#85](https://github.com/ndx-au/resource-cop/issues/85) open under their existing IDs.

**Outcome.** Separate source age, transport loss and local pressure. Exercise CPU, memory and I/O independently against a controlled clock. Preserve unavailable metrics and original sample age across republishing. Reproduce the cli_mesh_summary retained-count race by forcing a background tick between reads. Isolate exporter writes from scheduled recorder activity with a clock or barrier and a deliberately mutating negative control. Require 100 consecutive parallel passes without retries.

**Exit gates.** Cross healthy and stalled networks with calm and pressured traces. Local admission and incident decisions must match the mesh-disabled baseline. Verify reads never renew leases, advance journal state or reveal paths, process names or workload identifiers.

**Workslice mappings** — Composed at P16 entry (`P16-S01` through `P16-S05`). Earliest eligible slice: `P16-S01` ([#86](https://github.com/ndx-au/resource-cop/issues/86)).

| Slice ID | Issue | Summary | Dependencies |
| --- | --- | --- | --- |
| `P16-S01` | [#86](https://github.com/ndx-au/resource-cop/issues/86) | Pin `ndx-au/ndu` `1a5dc004c` vectors and share passive Ops Man P11 conformance fixtures | `P13-S05`, `P14-S05` |
| `P16-S02` | [#87](https://github.com/ndx-au/resource-cop/issues/87) | Separate source age, transport loss, and local pressure across CPU/memory/I/O with controlled clock | `P16-S01` |
| `P16-S03` | [#88](https://github.com/ndx-au/resource-cop/issues/88) | Eliminate `cli_mesh_summary` retained-count race with barrier isolation, negative control, and 100 parallel passes | `P16-S02` |
| `P16-S04` | [#89](https://github.com/ndx-au/resource-cop/issues/89) | Verify healthy/stalled x calm/pressured decision parity and read immutability/redaction | `P16-S02`, `P16-S03` |
| `P16-S05` | [#90](https://github.com/ndx-au/resource-cop/issues/90) | Independently verify P16 constrained-link pressure accuracy gates and known-bad controls | `P16-S01`, `P16-S02`, `P16-S03`, `P16-S04` |

### P17 — Bounded provider cost and live handoff

**M7 entry.** Use P16 and the NDU fleet harness. Measure locally with fixture consumers before testing pinned meshd.

**Outcome.** Compare disabled, one-viewer and two-viewer operation with a slow reader and repeated disconnects. Report daemon and exporter CPU, RSS, handles, queue depth and sample latency separately.

**Exit gates.** Prove one upstream sampler, bounded latest-only buffering, no leaked workers and continued local reads during a 90 s outage. Recheck Ops Man live observations with versioned evidence. Leave #64, #65, optional #69 and #85 independent of synthetic results.

**Workslice mappings** — Composed at P17 entry (`P17-S01` through `P17-S05`). Earliest eligible slice: `P17-S01` ([#91](https://github.com/ndx-au/resource-cop/issues/91)). Local standalone fixture/verification slices (`P17-S01`–`P17-S04`) are separated from external live-host qualification (`P17-S05`, pinned `meshd` + `ops-man`).

| Slice ID | Issue | Summary | Dependencies |
| --- | --- | --- | --- |
| `P17-S01` | [#91](https://github.com/ndx-au/resource-cop/issues/91) | Expose separate daemon/exporter cost telemetry and enforce single-sampler bounded buffering | `P16-S05` |
| `P17-S02` | [#92](https://github.com/ndx-au/resource-cop/issues/92) | Benchmark disabled, 1-viewer, and 2-viewer slow-reader/disconnect operation in local fixture harness | `P17-S01` |
| `P17-S03` | [#93](https://github.com/ndx-au/resource-cop/issues/93) | Verify 90 s outage local-read continuity and known-bad controls | `P17-S01`, `P17-S02` |
| `P17-S04` | [#94](https://github.com/ndx-au/resource-cop/issues/94) | Independently verify P17 local bounded provider cost gates and known-bad controls | `P17-S01`, `P17-S02`, `P17-S03` |
| `P17-S05` | [#95](https://github.com/ndx-au/resource-cop/issues/95) | External qualification: Pinned `meshd` and Ops Man live observation handoff | `P17-S04` |

## M8 · Short-lived workload attribution

### P18 — Observe recurring service failures and CPU cost

**Entry.** Use the P11 observation protocol and a disposable Linux fixture. The workspace CI repair is eligible immediately. Neither live access nor mesh acceptance blocks fixture development.

**Outcome.** Restore the strict CI matrix and report recurring service failures that occur between normal sampling ticks. Attribute measured CPU cost to stable service identity across restarts, disclose missing accounting, and expose local diagnostics without changing resource enforcement or mesh fields.

**Exit.** Independently verify a short-lived service restarting repeatedly across sample gaps, threshold boundaries, calm periods, recovery, resets, disabled sources and passive read immutability. Check the restart and CPU counters against independent fixture evidence, bound local overhead, and prove that observations leave governor and admission decisions unchanged. Keep the real-host qualification separate.

| Slice ID | Issue | Summary | Dependencies |
| --- | --- | --- | --- |
| `P18-S01` | [#96](https://github.com/ndx-au/resource-cop/issues/96) | Restore workspace lint and test matrix | — |
| `P18-S02` | [#97](https://github.com/ndx-au/resource-cop/issues/97) | Observe recurring service restarts across sample gaps | `P11-S01` |
| `P18-S03` | [#98](https://github.com/ndx-au/resource-cop/issues/98) | Report restart storms and CPU cost without changing policy | `P18-S02` |
| `P18-S04` | [#99](https://github.com/ndx-au/resource-cop/issues/99) | Independently verify field-like restart observation and cost | `P18-S01`, `P18-S02`, `P18-S03` |

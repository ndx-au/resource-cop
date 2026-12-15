# Product Requirements Document: `resource-cop`

> **Status:** Finalized v1.0  
> **Target Platform (v1):** Ubuntu 26.04 LTS (Linux, cgroups v2, systemd, GNOME Wayland)  
> **Future Platforms:** macOS (v2), Windows 11 + WSL2 (v3)  
> **Empirical Basis:** [insight.md](insight.md)  
> **Execution Plan:** [ROADMAP.md](ROADMAP.md) | **Contributor Workflow:** [AGENTS.md](AGENTS.md)

---

## 1. Executive Summary & Vision

**`resource-cop`** is an ultra-lightweight, thrash-resilient workstation resource governor designed for modern developers and autonomous AI coding agents.

Modern developer machines fail in a predictable, compounding way: a wave of resumed AI coding agents multiplies duplicate Node/MCP servers; parallel Rust/TypeScript/Docker builds saturate RAM and zram; stale files in RAM-backed `/tmp` (`tmpfs`) invisibly pin gigabytes of memory; misconfigured `vm.swappiness` triggers severe memory stall pressure (PSI); `systemd-oomd` panics and wipes an entire 96-process terminal cgroup; and unbounded `/var/tmp`, `target/`, and container caches silently exhaust disk space.

Existing tools solve isolated slivers of this problem:
- **TMOG ([tmog.org](https://tmog.org))** gives best-in-class 60Hz native telemetry and flight-recorder diagnostics, but it is an *observer*, not an *enforcer*.
- **`systemd-oomd` / `earlyoom` / `nohang`** react to OOM crises by killing processes, often with huge blast radii and zero understanding of developer toolchains or disk/tmpfs hygiene.
- **`ananicy-cpp` / Process Lasso / App Tamer** manage CPU priorities or background freezing, but ignore container slices, compiler configs, MCP storms, and storage bloat.
- **`kondo` / `cargo-sweep` / `npkill`** clean build artifacts manually, but are disconnected from live memory pressure, open-FD safety, and daemon policies.

**The `resource-cop` Thesis:** Combine **preventive toolchain guardrails**, **graduated kernel-native containment (throttle & freeze before kill)**, **safe storage/tmpfs hygiene**, and a **first-class Agent Admission-Control CLI/API** into a single thrash-immune Rust system that works *alongside* TMOG.

---

## 2. Problem Statement & Target Personas

### 2.1 The Five Compounding Failure Modes (Grounded in Field Data)
Empirical workstation forensics ([insight.md](insight.md)) show that workstation lockups rarely come from one bug — they come from five unmonitored layers colliding:
1. **Invisible `tmpfs` RAM Drain:** Stale files with zero open handles in `/tmp` or `/dev/shm` silently consume gigabytes of RAM/swap without appearing under any process's RSS.
2. **VM / Swap / Zram Misconfiguration & Drift:** Suboptimal `vm.swappiness` or undersized zram causes premature disk-swap thrashing and PSI spikes; OS updates silently reset tuned configs.
3. **Coarse Cgroup Blast Radius:** Terminals and multiplexers run dozens of shells/agents inside one `app-gnome-<terminal>-*.scope`, causing `systemd-oomd` to kill the entire session at once.
4. **AI Agent & MCP Process Multiplication ($N \times M$):** Resuming $N$ agent sessions spawns $N \times M$ duplicate MCP servers, language servers, and headless browsers, plus orphans when sessions crash — easily pushing 16–18 GiB across RAM + zram.
5. **Unbounded Builds, Containers & Disk Sprawl:** Uncapped `cargo`, Docker/BuildKit, Node, and `/var/tmp` consume all CPU cores, spike linker RAM, and fill root filesystems to >90%.

### 2.2 Personas
1. **The Workstation Developer (Primary Human User):** Runs heavy local stacks (Rust, Docker/Podman, Node, IDEs, browsers, local LLMs, and multi-agent workflows) on a 16–64 GiB laptop/desktop. Wants zero-freeze responsiveness, calm visibility via a systray indicator, an on-demand control UI, and zero babysitting of sysctls or caches.
2. **The Autonomous AI Coding Agent / Swarm (Primary Programmatic User):** Invokes builds, tests, containers, and subagents concurrently. Has no native awareness of workstation RAM headroom, swap saturation, or whether another agent is already compiling. Needs a fast, deterministic CLI (`rcop --json`) and concurrency leases so it can self-regulate instead of crashing the host.
3. **The Platform / DevEx Engineer (Secondary User):** Wants shareable, declarative TOML workstation profiles checked into dotfiles or team repos so new dev machines start with sane guardrails and detect drift automatically.

---

## 3. Competitive Landscape & Cherry-Pick Matrix

| Tool / System | Platform | What It Does Best (Cherry-Pick) | Where It Falls Short | `resource-cop` Differentiation |
|---|---|---|---|---|
| **TMOG (Task Manager OG)** | Linux, macOS, Win | Lean C++20 native 60Hz telemetry, hardware sensors, Pro Flight Recorder | Read-only observability & manual kill; proprietary; no policy engine, cgroup governance, disk hygiene, or agent CLI | **Partner, don't compete.** `resource-cop` is the enforcement/policy plane; 1-click launch into TMOG for deep live diagnostics |
| **`systemd-oomd`** | Linux | Kernel-native cgroup v2 + PSI monitoring | Blunt 50%/20s defaults nuke whole terminal scopes (96 procs) instead of throttling/freezing | **Cooperate upstream:** intervene early with throttle/freeze/surgical kills so `systemd-oomd` stays a last-resort backstop |
| **`earlyoom` / `nohang`** | Linux | `mlockall`, `OOMScoreAdjust=-1000`, regex prefer/avoid, swap+RAM triggers | Reactive killers only; no cgroup shaping, build caps, MCP dedupe, or disk hygiene | Adopt anti-casualty hardening + multi-signal scoring, paired with *non-lethal* containment first |
| **`ananicy-cpp`** | Linux | Event-driven auto `nice`/`ionice` rules protecting interactive UI | CPU/IO priority only; no memory/swap/disk/container/agent awareness | Adopt declarative workload-class ruleset to guarantee compositor/IDE/terminal latency |
| **Process Lasso / App Tamer** | Win / macOS | Dynamic CPU restraint (*ProBalance*) and auto-pausing/freezing background apps | Single-OS, closed-source, GUI-centric, not dev-toolchain or agent aware | Bring **atomic `cgroup.freeze` / thaw** and dynamic restraint to Linux (and cross-platform later) |
| **`kondo` / `cargo-sweep` / `npkill`** | Cross-platform | Deep knowledge of regenerable dev artifacts (`target/`, `node_modules/`, etc.) | Manual/one-off CLI runs; no open-FD safety gate, no `tmpfs`/`/var/tmp`/Docker integration | Integrate artifact intelligence with **mandatory open-FD checks**, age+size policies, and automated reporting |
| **Shared MCP Gateways** | Cross-platform | Multiplexing $M$ MCP servers across $N$ clients | Requires manual migration per IDE/agent | Detect $N \times M$ MCP bloat & orphans automatically, freeze/reap safely, and guide/enforce singleton pooling |

### What Makes `resource-cop` Uniquely Valuable
1. **Agent-Native Resource Governance:** Admission control (`rcop budget`), guarded execution (`rcop run`), and build concurrency leases (`rcop lease`) built explicitly for multi-agent coding workflows.
2. **Graduated Non-Lethal Intervention:** Throttle (`memory.high`) → Freeze (`cgroup.freeze`) → Surgical Kill — preserving developer state instead of nuking terminal sessions.
3. **Full-Stack Dev Hygiene in One Tiny System:** Unifies live RAM/PSI/zram protection, static + runtime toolchain/container caps, MCP/orphan process hygiene, `tmpfs` + disk cache sweeping, and OS config drift auditing.

---

## 4. Working in Conjunction with TMOG (`tmog.org`)

`resource-cop` and TMOG follow a strict **separation of concerns**:

```mermaid
flowchart LR
    subgraph Observability["TMOG (Task Manager OG) — The Microscope"]
        T1["60Hz Per-Core / GPU / Sensor Telemetry"]
        T2["Live Process & Thread Inspector"]
        T3["Flight Recorder Timeline (Pro)"]
    end

    subgraph Governance["resource-cop — The Autopilot & Governor"]
        R1["PSI / Zram / Swap / Tmpfs Watchdog"]
        R2["Cgroup v2 Caps, Throttle & Freeze"]
        R3["Toolchain & Container Guardrails"]
        R4["Agent CLI / Leases / MCP Hygiene"]
        R5["Safe Disk & Cache Sweeper"]
    end

    R1 -- "1-click 'Inspect in TMOG' from Tray/UI" --> T2
    R1 -- "Lightweight Incident Black-Box Snapshots" --> R5
    T2 -. "Developer spots culprit" .-> R2
```

### Concrete TMOG Integration Touchpoints
- **Zero Duplication of 60Hz Telemetry:** `resource-cop` will **not** build a heavy 60Hz per-core/GPU/sensor visualizer. Its UI shows *policy state, pressure gauges, top grouped offenders, active cgroup caps/freezes, build leases, reclaimable disk space, and drift audits* at low refresh rates (1–5s, only while the UI window is open).
- **1-Click TMOG Handoff:** Detect `tmog` binary/AppImage on PATH or configured path. Expose **"Open in TMOG"** directly in the systray menu, desktop notifications, and the UI header.
- **Complementary Black-Box Recorder:** Because TMOG is an interactive GUI app that may not always be open (and Flight Recorder is a Pro feature), `resource-copd` keeps a tiny in-memory ring buffer (< 512 KiB) of 5-second telemetry frames (PSI, zram/swap, cgroup top-10, `tmpfs`) and flushes an **Incident Post-Mortem JSON/Markdown report** whenever containment or an OOM event occurs.
- **Non-Interference:** `tmog` is added to `resource-cop`'s default **Protected Interactive Apps** list (never throttled, frozen, or killed under pressure) so the user's diagnostic microscope always launches smoothly during an incident.

---

## 5. Architecture & Tech Stack Evaluation

> **Candid Stack Review:** The proposed Rust stack (always-on service + agent CLI + systray + on-demand UI) is **strongly validated for the core**, with **three critical architectural pushbacks** to keep it truly thrash-resilient and maintainable.

### 5.1 Where We Agree (100% Rust Core)
- **Daemon (`resource-copd`) & CLI (`rcop`):** Rust is ideal — zero garbage collector, predictable sub-10 MiB RSS, trivial `mlockall()` + pre-allocated emergency buffers, direct Linux syscall/cgroup/PSI/`zbus` D-Bus access, and clean cross-platform compilation to macOS/Windows later.

### 5.2 Where We Push Back & Refine

1. **Pushback #1 — Strict Process Separation (Never Put Tray/GUI Inside the Daemon):**
   - A GUI or Wayland compositor stall must *never* jeopardize the watchdog.
   - Ship as a single Cargo workspace producing **three isolated runtime processes** (optionally packaged as one multi-call binary or 2–3 small binaries):
     - `resource-copd`: Headless watchdog & policy engine (**< 8 MiB RSS**, zero GUI deps, `mlockall`-locked).
     - `rcop`: Instant CLI + **Emergency TUI (`rcop tui`, Ratatui)** + optional **MCP server (`rcop mcp`)**.
     - `resource-cop-tray`: Minimal pure-Rust D-Bus tray process (**< 8 MiB RSS** on GNOME Wayland / < 6 MiB in isolated D-Bus, `ksni` on Linux / `tray-icon` cross-platform) that spawns `resource-cop-ui` **strictly on demand** (0 MiB RAM when closed).

2. **Pushback #2 — UI Technology: Reject Electron & Tauri; Use Native Rust (`egui`) + Emergency TUI:**
   - **Why NOT Electron or Tauri:** Spawning a WebKitGTK/WebView2/Chromium runtime (80–300+ MiB RAM) *specifically when the user clicks the tray icon because RAM is critically low* is self-defeating and risks triggering an OOM.
   - **Finalized UI Stack:**
     - **On-Demand Desktop UI (`resource-cop-ui`):** Pure-Rust GPU/software-capable native UI (**~15–25 MiB RSS while open, 0 MiB when closed**) built with **`egui` (`eframe`)** for v1 — chosen for minimal memory footprint, dense developer controls (tables, live PSI sparklines, treemaps, sliders), fast iteration, and clean Linux/macOS/Windows portability.
     - **Emergency TUI (`rcop tui` via `ratatui`):** Works in any terminal, tmux pane, or Linux TTY (`Ctrl+Alt+F3`) in < 5 MiB RSS even if GNOME/Wayland completely freezes.
     - **Optional Local JSON/HTTP Readout (Opt-in):** Lightweight Unix-socket JSON-RPC API (and optional loopback endpoint) so power users can wire Waybar/Polybar/GNOME Shell widgets or inspect remotely over SSH.

3. **Pushback #3 — Split Privilege Model (User Mode + Optional System Guard Mode):**
   - Running everything as root is bad security; running *only* as an unprivileged user prevents `mlockall` above default limits, `OOMScoreAdjust=-1000`, Docker slice creation, and `/etc/sysctl.d` remediation.
   - **Solution:**
     - **User Mode (Zero-sudo default):** Runs under `systemctl --user`. Full visibility into `/proc/meminfo`, zram, user cgroup PSI, process trees, `tmpfs`, user dev disk hygiene, `~/.cargo/config.toml` audit, `rcop run` transient user scopes, `rcop lease`, and `cgroup.freeze` on user units.
     - **System Guard Mode (Recommended on Ubuntu, enabled via `sudo rcop install-system`):** Runs `resource-copd` as a hardened systemd system service with narrow Linux capabilities (`CAP_SYS_RESOURCE`, `CAP_SYS_NICE`, `CAP_DAC_READ_SEARCH`, `LimitMEMLOCK=infinity`, `OOMScoreAdjust=-1000`, `MemoryMin=16M`) + **Polkit** authorization for privileged config writes (`/etc/docker/daemon.json`, `/etc/sysctl.d/99-resource-cop.conf`, `/etc/systemd/system/workstation-containers.slice`, `/etc/systemd/system/tmp.mount.d/`).
     - Communication happens over a versioned **Unix Domain Socket** (`/run/resource-cop/daemon.sock` with `SO_PEERCRED` UID verification, falling back to `$XDG_RUNTIME_DIR/resource-cop/daemon.sock` in User Mode).

### 5.3 High-Level System Architecture

```mermaid
flowchart TB
    subgraph Clients["Interactive & Programmatic Clients (0 MiB when closed)"]
        CLI["rcop CLI / --json / MCP"]
        TUI["rcop tui (Ratatui, <5 MiB)"]
        UI["resource-cop-ui (On-Demand egui/iced, 0 MiB closed)"]
        TRAY["resource-cop-tray (ksni D-Bus, <8 MiB)"]
        AGENTS["AI Coding Agents / Swarms"]
        TMOG["TMOG (External Diagnostics)"]
    end

    subgraph Daemon["resource-copd (Hardened Rust Daemon, <8 MiB RSS, mlockall)"]
        IPC["Unix Domain Socket (JSON-RPC / Framing + SO_PEERCRED)"]
        MON["Event-Driven Monitors\n(PSI epoll, Zram, Swap, Tmpfs, OOMD Journal)"]
        GOV["Policy & Containment Engine\n(4-Tier Governor + Lease Manager)"]
        HYG["Process & Storage Scanners\n(MCP Dedupe, Open-FD Gate, Artifact Taxonomy)"]
        AUD["Toolchain & OS Drift Auditor\n(Cargo, Docker, Node, Sysctl, OOMD)"]
        BB["Ring-Buffer Black-Box Recorder"]
        PLAT["PlatformBackend Trait"]
    end

    subgraph OS["OS Enforcement Layer (v1: Ubuntu 26.04 Linux)"]
        CG["cgroups v2 / systemd Slices & Scopes\n(MemoryHigh/Max, CPUQuota, IOWeight, Freeze)"]
        SYS["sysctl / zram / tmpfs / systemd-oomd"]
        CFG["Toolchain Configs\n(~/.cargo, daemon.json, env wrappers)"]
    end

    AGENTS --> CLI
    CLI --> IPC
    TUI --> IPC
    UI --> IPC
    TRAY --> IPC
    TRAY -. "spawns on click" .-> UI
    TRAY -. "1-click launch" .-> TMOG

    IPC --> GOV
    IPC --> HYG
    IPC --> AUD
    MON --> GOV
    MON --> BB
    GOV --> PLAT
    AUD --> PLAT
    PLAT --> CG
    PLAT --> SYS
    PLAT --> CFG
```

### 5.4 Cross-Platform Abstraction (`PlatformBackend` Capability Matrix)
Instead of lowest-common-denominator abstractions, every OS backend explicitly advertises its capability flags to the policy engine, CLI, and UI:

| Capability | Linux (v1 — Ubuntu 26.04) | macOS (v2) | Windows 11 + WSL2 (v3) |
|---|---|---|---|
| **Pressure Signal** | Kernel PSI (`epoll` on `/proc/pressure/*` + cgroup `memory.pressure`) | `dispatch_source` memory pressure + `vm_stat` compressor ratio | `GlobalMemoryStatusEx`, pagefile commit delta, ETW |
| **Hard Memory Cap** | cgroup v2 `memory.max` + `memory.high` throttle | Advisory + `setrlimit` (no kernel cgroups; Jetsam managed) | Job Objects (`JobMemoryLimit` / `ProcessMemoryLimit`) |
| **CPU / IO Restraint** | cgroup v2 `cpu.max`, `cpu.weight`, `io.weight`, `nice`/`ionice` | `taskpolicy` QoS tiers + `renice` | Job Objects CPU Rate Control + `EcoQoS` / ProBalance |
| **Atomic Pause/Freeze** | cgroup v2 `cgroup.freeze` (entire process tree) | `SIGSTOP`/`SIGCONT` process groups (App Tamer style) | `NtSuspendProcess` / Job suspend |
| **Container Cap** | Dedicated `workstation-containers.slice` + `daemon.json` | Docker Desktop / OrbStack / Colima VM config audit | `.wslconfig` + Docker Desktop VM config audit |
| **RAM-Disk (`tmpfs`)** | `/tmp`, `/dev/shm` `statvfs` + open-FD check | APFS purgeable / `/Volumes` RAM disks | Temp dir / pagefile growth |
| **Tray Integration** | `ksni` (D-Bus StatusNotifierItem, native on Ubuntu AppIndicators) | `tray-icon` (`NSStatusItem` Menu Bar) | `tray-icon` (Notification Area) |

---

## 6. Anti-Casualty & Thrash-Resilience Engineering

A resource watchdog that gets swapped out or OOM-killed during thrashing is useless. `resource-copd` enforces **six non-negotiable survival invariants**:

1. **Pinned Physical Memory:** Call `mlockall(MCL_CURRENT | MCL_FUTURE)` at startup (when permitted by `LimitMEMLOCK=infinity`) so zero daemon code or state pages can ever be evicted to zram or disk swap.
2. **OOM Immunity & Kernel Reservation:** Systemd unit sets `OOMScoreAdjust=-1000`, `MemoryMin=16M`, `MemoryLow=32M`, `CPUWeight=10000`, and `IOWeight=10000`, guaranteeing scheduling and reclaim immunity even at 100% load.
3. **Event-Driven, Near-Zero Idle Cost:** Use Linux kernel **PSI unprivileged/privileged `epoll` triggers** (`some 150000 1000000`) for memory/IO pressure rather than tight polling loops; coarse low-priority timers (10–15s) only for lightweight `/proc/meminfo` & `zram` reads, and hourly/on-demand for disk scans. Target **< 0.2% avg CPU** at idle.
4. **Pre-Allocated Emergency Path:** Pre-allocate fixed-capacity buffers for `/proc` scanning, PID tables, and containment actions at startup so Level 2/3 mitigation never stalls on heap allocation under memory starvation.
5. **Bounded Ring-Buffer Telemetry:** Black-box history uses a fixed-size circular buffer (default 512 KiB, ~1 hour at 5s intervals). No unbounded SQLite/log growth; log rotation strictly capped.
6. **Blast-Radius & Process Protection List:** Never throttle, freeze, or kill critical desktop/session infrastructure by default: `systemd`, `resource-copd`, `gnome-shell`, `Xwayland`, `mutter`, `pipewire`, `dbus-daemon`, `sshd`, `NetworkManager`, `tmog`, and the user's active focused terminal/window (configurable allowlist).

---

## 7. Core Functional Requirements (The 6 Pillars)

### Pillar 1: Real-Time Memory, Zram, Swap & PSI Governor
Monitors `/proc/meminfo`, `/proc/swaps`, `/sys/block/zram0/mm_stat`, cgroup `memory.pressure` (`user@<uid>.service` & system), `/tmp` `statvfs`, and `systemd-oomd` journal events.

#### 4-Tier Graduated Response Ladder

| Level | Status | Trigger Signals (Configurable) | Automated Actions |
|---|---|---|---|
| **L0 — Healthy** | Green | PSI `some avg10 < 10%`, zram `< 70%`, disk swap stable, `/tmp < 1 GiB` | Static cgroup caps & background `nice`/`ionice` active; leases granted normally. |
| **L1 — Advisory** | Amber | PSI `some avg10 >= 15%` (10s) OR zram `>= 75%` OR disk swap delta `> 128 MiB/min` OR `/tmp >= 1 GiB` | Tray turns Amber; desktop notification naming top 3 offenders; `rcop budget` switches to `constrained` (agents lower `jobs` / defer new builds); optional safe auto-clean of allowlisted zero-FD stale `/tmp` entries. |
| **L2 — Containment** | Red | PSI `some avg10 >= 35%` (15s) OR zram `>= 90%` + disk swap growing | Apply/tighten `memory.high` & `cpu.max` on `builds` & `containers` slices; **atomic `cgroup.freeze`** on lowest-priority idle scopes (duplicate MCP servers, idle build trees, background indexers); deny new non-urgent `rcop lease` requests. |
| **L3 — Surgical Emergency** | Flashing Red | PSI `full avg10 >= 45%` OR approaching `systemd-oomd` threshold (`user@<uid>.service` pressure) | Surgically terminate **one** highest-scoring unprotected offender (e.g., runaway `rustc`/`node`/duplicate MCP process — *never* the whole terminal scope); snapshot full Black-Box Post-Mortem; thaw frozen scopes once PSI drops `< 10%` for 30s. |

- **Terminal Blast-Radius Guard:** Detect when a single terminal scope (`app-gnome-Alacritty-*.scope`, etc.) holds `> 40%` of RAM or `> 30` child processes; warn the user and offer shell hooks (`rcop wrap-shell` / `rcop run`) to place heavy builds and agent sessions into isolated transient sub-scopes (`systemd-run --user --scope`).

---

### Pillar 2: Deep Developer Toolchain & Container Capping
`resource-cop` governs developer tools via **Defense in Depth**: (a) **Static Toolchain Config Guardrails** (audit + one-click apply with backup/diff) and (b) **Runtime OS Cgroup Slices/Scopes** (guaranteed enforcement even if a tool ignores its own config).

| Domain / Tool | Runtime OS Enforcement (Cgroups / Priority) | Static Config / Env Guardrails Managed & Audited | Storage / Idle Hygiene |
|---|---|---|---|
| **Rust / Cargo** | `rcop-builds.slice` (`MemoryHigh`, `MemoryMax`, `CPUQuota`, `nice +10`, `ionice idle`) | `~/.cargo/config.toml`: `build.jobs <= floor(RAM_GiB / 3)`, fast linker (`mold`/`lld`), `debug = "line-tables-only"`, `rust-analyzer` server memory/thread caps | Track `target/` by size + age; `cargo-sweep`-style selective cleanup; `~/.cargo/registry/cache` budget |
| **Docker & BuildKit** | Dedicated `/workstation-containers.slice` (`MemoryHigh`, `MemoryMax`, `CPUQuota`) wired via `/etc/docker/daemon.json` `cgroup-parent` | Default container `pids-limit`, log-driver `max-size`/`max-file`, BuildKit GC (`defaultKeepStorage`), `buildx` parallelism cap | Detect idle `dockerd`/`containerd` (0 running containers holding >300 MiB); `docker system df` reclaimable images/build cache/dangling volumes |
| **Podman / Containers** | User-session `podman.slice` cgroup v2 caps | `~/.config/containers/containers.conf` default limits & cgroup manager | Idle container/image prune recommendations |
| **Node / JS / TS** | `rcop-builds.slice` + per-worker scope | `NODE_OPTIONS="--max-old-space-size=..."` auto-sized by profile; `UV_THREADPOOL_SIZE` | `~/.npm/_cacache`, pnpm store, stale `node_modules/`, `.next/`, `dist/`, `.turbo/` |
| **Go / Python / JVM** | `rcop-builds.slice` | `GOMEMLIMIT`, `GOMAXPROCS`; `GRADLE_OPTS` (`-Xmx`, `daemon.idletimeout=300000`), `MAVEN_OPTS`; Python worker caps (`OMP_NUM_THREADS`) | `~/go/pkg/mod`, `~/.cache/pip`, `~/.cache/uv`, `.venv/`, `~/.gradle/caches` |
| **C / C++ / Bazel / Nix** | `rcop-builds.slice` | `CMAKE_BUILD_PARALLEL_LEVEL`, `MAKEFLAGS=-jN`, Bazel `--local_ram_resources` / `--jobs`, `nix.conf` `max-jobs` & `cores` | `build/`, `ccache`, Bazel outputBase, Nix store GC guidance |
| **Local LLMs & VMs** | Dedicated `rcop-ai-local.slice` / `rcop-vms.slice` | Ollama `OLLAMA_MAX_LOADED_MODELS`, `OLLAMA_KEEP_ALIVE` | Detect idle `ollama`/`libvirtd`/`qemu` daemons holding significant RAM/VRAM with 0 active models/VMs |
| **Browsers & IDEs** | Protected interactive tier (UI/editor) vs. capped background tabs/LSPs (`rust-analyzer`, `tsserver`, `clangd`, Playwright) | LSP memory/concurrency recommendations | Browser cache & stale Playwright profile dirs in `/tmp` |

---

### Pillar 3: Agent-First CLI, Admission Control & Concurrency Leases
Designed specifically so AI coding agents (Claude Code, Codex, Antigravity, Cursor, CI/local swarm runners) can be **good citizens** on shared workstations.

#### Core CLI Surface (`rcop`)
All commands support `--json` (stable, versioned schema `schema_version: 1`) and meaningful POSIX exit codes (`0` = ok/allowed, `2` = constrained/throttled, `3` = denied/critical, `1` = error).

1. **`rcop status [--json]`** — Concise snapshot: pressure level (`L0`–`L3`), RAM/zram/swap headroom, PSI `some`/`full`, `/tmp` usage, `/` disk free, active leases, frozen scopes, top 5 memory groups.
2. **`rcop budget [--need-ram 4G] [--need-disk 2G] [--kind build|test|container|agent] [--json]`** — **Admission-Control Pre-Flight Check.** Returns:
   ```json
   {
     "schema_version": 1,
     "decision": "allow_constrained",
     "level": "L1_ADVISORY",
     "headroom_ram_mib": 4120,
     "headroom_disk_mib": 148200,
     "recommended_jobs": 2,
     "recommended_memory_max_mib": 4096,
     "active_leases": [{"id": "ls_9a2f", "slot": "build", "owner": "agent-3", "ttl_s": 420}],
     "reasons": ["zram_utilization_78pct", "1_active_build_lease"]
   }
   ```
3. **`rcop run --profile <rust-build|node-build|docker-build|test|agent-worker> [--ram 4G] [--cpu 400%] [--wait-lease] -- <cmd...>`** — **Guarded Execution Wrapper.**
   - Acquires an optional concurrency lease (queuing politely with backoff instead of stampeding).
   - Injects safe tool-native env vars (`CARGO_BUILD_JOBS`, `NODE_OPTIONS`, `GOMEMLIMIT`, `MAKEFLAGS`).
   - Launches `<cmd>` inside an isolated transient cgroup v2 scope (`MemoryHigh`, `MemoryMax`, `CPUQuota`, `IOWeight`, `OOMPolicy=kill`) so even a catastrophic leak kills *only* that command, never the terminal or other agents.
   - Emits execution telemetry summary on stderr or `--report-json` (peak RSS, `memory.events.high` throttle count, OOM flag, duration).
4. **`rcop lease acquire|renew|release|list --slot <build|docker|heavy-test> --ttl 15m [--wait]`** — Distributed local mutex/semaphore managed by `resource-copd` (auto-reaped if caller PID dies via PIDFD / `SO_PEERCRED`!). Stops multi-agent swarms from running 6 concurrent `cargo build` or `docker build` jobs.
5. **`rcop processes [--group-by signature|cgroup|mcp] [--json]`** — Aggregated `(comm, cmdline signature) -> count × (RSS + VmSwap)`, duplicate MCP server detector, orphan finder.
6. **`rcop freeze <target>` / `rcop thaw <target>`** — Atomic `cgroup.freeze` / thaw by scope, slice, or process group.
7. **`rcop disk scan [--json]` & `rcop clean [--dry-run] [--allowlist-only] [--yes]`** — Reclaimable storage report with age, bytes, category, and open-FD safety verification.
8. **`rcop audit [--fix] [--dry-run] [--json]`** — OS + toolchain drift audit (zram, swappiness, `/tmp` cap, `systemd-oomd` limits, `~/.cargo/config.toml`, Docker slice).
9. **`rcop incidents [--last N] [--json]`** — View black-box post-mortems of containment events and `systemd-oomd` kills.
10. **`rcop skill install [--target agents|claude|codex|cursor|gemini|all]`** — Installs the bundled workstation agent skill (`skills/resource-cop/SKILL.md`) into the user's AI agent harness so coding agents automatically consult `rcop budget`, `rcop run`, and `rcop lease` before heavy workloads.
11. **`rcop mcp`** — Optional ultra-thin stdio MCP server (Milestone M2) exposing read-only/lease tools (`get_budget`, `acquire_lease`, `release_lease`, `scan_disk`, `audit_system`) directly to MCP-capable agents with minimal schema token footprint.

#### Bundled Agent Skills & Public Agent-Optimized Repository Design
`resource-cop` is maintained as a **public, agent-optimized repository** with two cleanly separated skill layers:
- **Distributable Product Skill (`skills/resource-cop/SKILL.md`):** Shipped with `resource-cop` (delivered in Milestone M1 alongside the working CLI) so any developer or AI coding agent can install it into their agent harness and follow the `budget → lease → run → audit` contract automatically.
- **Contributor Workflow Skills (`.agents/skills/`):** Bundled canonical NDX development workflow skills (`ndx-compose-workslices`, `ndx-phase-exec`, `ndx-verify-phase`, `ndx-dev-full-auto`, `ndx-dev-normalize`, `ndx-dev-overhaul`) aligned with [AGENTS.md](AGENTS.md) so external contributors and agents cloning the public repository get full end-to-end delivery tooling with zero configuration drift.
- **Public-Repo Hygiene Invariant:** No hostnames, private LAN/tailnet URLs, personal usernames, local filesystem paths, or secrets may ever be committed to tracked files. CI defaults to ephemeral GitHub-hosted runners (`ubuntu-latest`) with minimal permissions.

---

### Pillar 4: Process Hygiene, AI Agent & MCP Multiplication Control
- **Signature Aggregation:** Group processes by normalized `(exe_path, normalized_argv_signature)` and compute **`Total Impact = sum(VmRSS + VmSwap)`** (reading `/proc/<pid>/status` so zram-compressed memory is never hidden!).
- **Duplicate Singleton / MCP Detection:** Built-in signatures for common MCP servers (`playwright`, `context7`, `filesystem`, `postgres`, `github`, `npm exec`, `npx`, `uvx`) and language servers (`rust-analyzer`, `typescript-language-server`, `pyright`, `clangd`, `gopls`). Alert when `count > N` (default `N=2`) or combined RSS+VmSwap exceeds threshold.
- **Orphan & Idle Session Detection:** Detect MCP/helper processes whose parent agent PID exited (reparented to PID 1 / `systemd --user` with 0 CPU time over `M` minutes) and idle agent sessions holding >500 MiB with 0 CPU/IO activity for >30 minutes.
- **Safe Actions:** Suggest/execute **Freeze** (keeps session resumable at 0% CPU and allows zram compression) or **Graceful Terminate (`SIGTERM` → wait 5s → `SIGKILL`)** for confirmed orphans.

---

### Pillar 5: Storage, `tmpfs` & Cache Hygiene
- **RAM-Backed Mount Watchdog:** Continuously track `/tmp`, `/dev/shm`, and `/run`. Flag top-level entries older than configurable TTL (default 6h) with **zero open file descriptors** when mount utilization exceeds threshold (default 1 GiB or 40% of mount cap).
- **Persistent Temp & Dev Artifact Scanner:** Hourly/on-demand low-IO scan (`ionice -c 3`) across:
  - `/var/tmp` (alert on entries > 1 GiB older than 24–48h)
  - Configured dev roots (`~/code`, `~/projects`, etc.) for regenerable build dirs (`target/`, `node_modules/`, `.venv/`, `dist/`, `.next/`, `build/`, `.gradle/`)
  - Package & runtime caches (`~/.npm/_cacache`, `~/.cache`, `~/.cargo/registry/cache`, `~/go/pkg/mod`, Docker `system df`, `journald` disk usage)
- **Non-Negotiable Deletion Safety Gate:**
  1. **Open-FD Verification:** Before *any* deletion (auto or manual), scan `/proc/*/fd` (and `stat` device+inode / path prefix) to verify **zero running processes hold an open handle** inside the target path. If any FD is open, block deletion and report the holding PID/process.
  2. **Strict Allowlist Taxonomy:** Only explicitly allowlisted regenerable categories can ever be eligible for cleanup. Never touch git working trees (`.git`, uncommitted tracked/untracked source files), documents, mail profiles, databases, `~/.ssh`, or arbitrary user directories.
  3. **Report-First Default:** Auto-cleanup is **disabled by default**; users opt in per-rule (e.g., "Auto-clean `/tmp` entries > 500 MiB, > 24h old, 0 open FDs"). Every destructive CLI/UI action defaults to `--dry-run` preview.

---

### Pillar 6: System Drift Audit, Systray & On-Demand UI

#### A. Config & Drift Audit (`rcop audit`)
Detects post-upgrade regressions and fresh-machine misconfigurations with severity (`CRITICAL`, `WARN`, `OK`), exact current vs. recommended values, and copy-paste / one-click `--fix` remediation:
- `zram` active + `vm.swappiness < 60` → flag thrash risk; recommend `swappiness=100`, `page-cluster=0`, `watermark_boost_factor=0`, `watermark_scale_factor=125`, zram 75–100% RAM.
- `/tmp` mounted as `tmpfs` with `size > 25% RAM` or uncapped → recommend drop-in `tmp.mount.d/20-size.conf` (`size=2G` or 15% RAM).
- `systemd-oomd` `user@.service` pressure limit too aggressive (`<= 50% / 20s`) → recommend tuned drop-in (e.g., `80% / 45s`) paired with `resource-cop` upstream containment.
- `~/.cargo/config.toml` missing `build.jobs` cap or slow GNU `ld` → recommend `jobs <= RAM_GiB / 3`, `mold`/`lld`, `line-tables-only`.
- Docker daemon missing `cgroup-parent` slice or unbounded log rotation → recommend `/workstation-containers.slice` + `daemon.json` patch.
- Terminal emulator scope concentration check (warning if > 40% RAM in one scope).

#### B. Systray (`resource-cop-tray`)
- **Icon State:** Dynamic crisp status icon:
  - **Green Shield:** L0 Healthy
  - **Amber Shield + Badge:** L1 Advisory / Disk or `/tmp` warning / Drift detected
  - **Red Shield:** L2 Containment active (scopes throttled or frozen)
  - **Pulsing Red:** L3 Emergency intervention recently fired
- **Quick Menu (Instant, No Window Spawn Required):**
  - Live one-line summary: `RAM 8.2/14.5G | Zram 4.1G (3.8x) | PSI 2% | / 64%`
  - **Open Resource Cop UI** (spawns `resource-cop-ui`)
  - **Open TMOG** (launches `tmog` if installed)
  - **Profile Switcher:** `Balanced` / `Agent Swarm` / `Build Sprint` / `Quiet / Battery`
  - **Emergency Actions:** `Freeze Idle Agents & MCPs` | `Thaw All (N)` | `Quick Safe Clean (/tmp & Caches)`
  - **Status of Active Leases** (`1 build lease active`)

#### C. On-Demand Desktop UI (`resource-cop-ui`) — 5 Focused Views
1. **Overview (Cockpit):** Pressure level banner, RAM + Zram compression ratio + Disk-swap gauge, PSI 10s/60s sparklines, `/tmp` & `/` bars, active leases, active freezes, and 1-click **"Inspect in TMOG"**.
2. **Processes & Agents:** Grouped by signature (`instances × (RSS + VmSwap)`), highlighting duplicate MCPs, orphans, and cgroup blast-radius trees; inline **Throttle**, **Freeze/Thaw**, and **Terminate** buttons.
3. **Toolchains & Containers:** Visual cards for Cargo, Docker/BuildKit, Node, JVM/Go/Python, Ollama — sliders/inputs for `MemoryHigh`, `MemoryMax`, `CPUQuota`, `jobs`, with live cgroup usage vs. cap bars.
4. **Storage & `tmpfs` Hygiene:** Ranked reclaimable space (`/tmp`, `/var/tmp`, `target/`, `node_modules/`, Docker, package caches) showing size, age, open-FD lock status (`Safe` vs `In Use by PID 4821`), and selective clean.
5. **Audit & Black-Box Incidents:** Drift check scorecard with diff previews + 1-click fix, and timeline of past containment/OOM post-mortems.

---

## 8. Configuration & Policy Model

Single human-readable TOML file at `~/.config/resource-cop/config.toml` (plus optional system override `/etc/resource-cop/policy.toml`).

- **Hardware-Proportional Defaults:** Defaults compute dynamically from detected host RAM/cores on first run (e.g., `cargo.jobs = clamp(ram_gib / 3, 2, cores - 2)`, `containers.memory_max = 45% RAM`, `builds.memory_high = 50% RAM`, `tmpfs_warn_gib = min(1.5, 10% RAM)`), so the same config scales cleanly from a 16 GiB laptop to a 128 GiB desktop.
- **Built-in Profiles:**
  - **`balanced` (Default):** Moderate build & container caps, L1/L2 auto-throttle, manual approval for disk cleanup.
  - **`agent-swarm`:** Strict build lease concurrency (`max_concurrent_builds = 1`), aggressive MCP duplication alerts (`max_dupes = 2`), auto-freeze idle agent helpers after 15m, tighter per-scope `MemoryHigh`.
  - **`build-sprint`:** Temporarily raises `rcop-builds.slice` CPU/RAM ceiling while freezing idle background apps/containers.
  - **`quiet-battery`:** Tight CPU quotas (`<= 50%`), low IO weight, pauses background indexers.

---

## 9. Non-Functional Requirements & Success Metrics

| Metric | Target | Verification Method |
|---|---|---|
| **Daemon Steady-State RSS** | `< 8 MiB` (hard ceiling `< 12 MiB`) | `/proc/<pid>/status` (`VmRSS + VmSwap`) during real work and after each recovery ([P11](docs/headless.md)) |
| **Tray Steady-State RSS** | `< 8 MiB` on GNOME Wayland (`< 6 MiB` isolated D-Bus; `0 MiB` for UI when closed; `< 30 MiB` `Private_Dirty` when open) | `/proc/<pid>/status` & `smaps_rollup` on Ubuntu 26.04 GNOME Wayland |
| **Daemon Idle CPU** | `< 0.2%` of 1 core | CPU time deltas over quiet reference windows surrounding real activity |
| **Containment Reaction Latency** | `< 500 ms` from PSI kernel trigger to `memory.high` / `cgroup.freeze` | Synthetic memory-hog stress test |
| **Zero OOM Session Wipes** | **0** accidental terminal-scope kills during 12-agent resume + parallel `cargo build` stress test | Reproducible chaos benchmark modeled on [insight.md](insight.md) |
| **CLI `rcop budget --json` Latency** | `< 15 ms` p99 | Hyperfine benchmark against running daemon |
| **Deletion Safety** | **0** deletions of open-FD files or non-allowlisted user paths | Unit + integration tests with active open FDs & symlink escape attempts |

---

## 10. Phased Delivery Roadmap

### Phase 1 (Milestones M0–M1): MVP — Core Linux Watchdog, Agent CLI, Bundled Skill & Drift Audit (Ubuntu 26.04)
- Cargo workspace: `rcop-core`, `rcop-ipc`, `rcop-linux`, `resource-copd`, `rcop`.
- Hardened daemon (`mlockall`, `OOMScoreAdjust=-1000`, Unix socket IPC, systemd user & system units).
- PSI `epoll` + `/proc/meminfo` + `zram` + disk-swap + `/tmp` `statvfs` monitor + Black-Box ring buffer.
- 4-tier graduated governor (L0–L3) with cgroup v2 `memory.high` throttling, `cgroup.freeze`/thaw, and desktop protection list.
- Agent CLI (`rcop status`, `rcop budget`, `rcop run`, `rcop lease`, `rcop processes`, `rcop freeze/thaw`, `rcop audit`, `rcop disk scan`, `rcop clean` with open-FD gate, `rcop skill install`).
- Built-in Cargo & Docker slice guardrails, `rcop tui` (Ratatui), and bundled product skill (`skills/resource-cop/SKILL.md`).

### Phase 2 (Milestone M2): Systray, On-Demand Desktop UI, TMOG Bridge & Deep Toolchains
- `resource-cop-tray` (`ksni` D-Bus StatusNotifierItem) with live badge & quick actions.
- `resource-cop-ui` (on-demand native Rust `egui` UI, 0 MiB when closed) with all 5 views.
- 1-click TMOG detection & launch + `systemd-oomd` journal post-mortem parser.
- Expanded toolchain modules (Node/TS, Python, Go, JVM/Gradle, Bazel, Podman, Ollama/llama.cpp).
- `rcop mcp` thin MCP server + Polkit integration for smooth GUI/CLI privileged remediation without manual `sudo` editing.

### Phase 3 (Milestone M3): Cross-Platform Expansion (macOS → Windows)
- **macOS (`rcop-macos`):** `dispatch_source` memory pressure + `vm_stat`, `taskpolicy` QoS, `SIGSTOP`/`SIGCONT` freezing, `launchd` service, Menu Bar tray, Docker Desktop/OrbStack/Colima VM cap audits, APFS/dev-cache sweeping.
- **Windows (`rcop-windows`):** Windows Service, Job Objects (`JobMemoryLimit`, CPU Rate Control), `EcoQoS` / ProBalance throttling, `.wslconfig` & Docker Desktop guardrail auditing, Notification Area tray.

Detailed milestones (`M0`–`M3`), phases (`P00`–`P07`), exit gates, and workslice mappings live in [ROADMAP.md](ROADMAP.md).

---

## 11. Finalized Architecture Decisions

All core v1 architectural decisions are locked in as follows (future reversals must be recorded as ADRs under `docs/decisions/`):

1. **On-Demand Desktop UI Toolkit:** **`egui` (`eframe`)** for `resource-cop-ui` (~15–25 MiB RSS while open, 0 MiB when closed) paired with **`ratatui`** for `rcop tui` (< 5 MiB emergency TTY/SSH UI). Electron and Tauri are explicitly rejected to guarantee minimal memory overhead during memory-pressure events.
2. **Privilege Strategy:** Dual **User Mode** (`systemctl --user`, zero-sudo default) + optional **System Guard Mode** (`sudo rcop install-system` granting `mlockall`, `OOMScoreAdjust=-1000`, `MemoryMin`, `/workstation-containers.slice`, and Polkit-gated `/etc/*` remediation).
3. **Agent Integration & Bundled Skills:** Milestone M1 delivers the deterministic **`rcop` CLI (`--json` v1)** plus the **bundled distributable agent skill** (`skills/resource-cop/SKILL.md` + `rcop skill install`). Milestone M2 adds **`rcop mcp`** (thin stdio MCP server). Repo contributor workflow skills are bundled under `.agents/skills/`.
4. **Default Intervention Posture:** L0–L1 advisory telemetry + L2 **non-lethal auto-throttle (`memory.high`) and auto-freeze (`cgroup.freeze`)** on unprotected background scopes enabled by default; L3 surgical emergency termination activates only near the `systemd-oomd` threshold; **all disk and `/tmp` auto-deletion is strictly opt-in** (default report-only + mandatory open-FD safety gate).
5. **Naming & Cargo Workspace Layout:** Repository and product name **`resource-cop`**; binaries `resource-copd` (daemon), `rcop` (CLI + TUI + MCP), `resource-cop-tray` (systray), `resource-cop-ui` (on-demand GUI). Workspace crates: `crates/rcop-core`, `crates/rcop-ipc`, `crates/rcop-linux` (future `crates/rcop-macos`, `crates/rcop-windows`), `crates/resource-copd`, `crates/rcop`, `crates/resource-cop-tray`, `crates/resource-cop-ui`.

## NDU suite extension · approved scope

This extension applies to P13 onward. Preserve the original standalone behavior and constraints for all earlier phases. The optional mesh is an explicit extension to the original local and configured-target scope. No listener, announcement or network discovery by default. Only a user request can enable sharing. NDU owns the single user-scoped meshd, release installer, branding and versioned contracts. This product owns its local interface. Never add network control paths, disclose raw operational data or require a sibling checkout. Use versioned synthetic fixtures until live compatibility is verified.

Support agent-first CLI operation and stable JSON. Give concise usage, one valid example and https://github.com/ndx-au/resource-cop/wiki on unusable human invocations. Preserve meaningful bare defaults and keep diagnostics out of machine output. Use NDU visual assets with ASCII and narrow-terminal fallbacks. Neon owns the wiki. Verify released documentation against the actual binary.

Target a public beta after independent qualification. Review licensing, history, private data, security, anonymous standalone installation, platform coverage, update and rollback before promotion. Preserve existing access settings until an explicit publication decision.

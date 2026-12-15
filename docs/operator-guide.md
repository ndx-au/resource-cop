# Operator Guide

Full wiki and troubleshooting guides: https://github.com/ndx-au/resource-cop/wiki

## 1. Observation Mode (`--disable-governor`)

`resource-copd` supports passive observation mode via `--disable-governor`. This is the default NDU install posture so operators can verify host telemetry, I/O pressure, and workload attribution before enabling automatic containment:

```sh
resource-copd --disable-governor
rcop snapshot --json
rcop status --json
```

- **Observation mode (`--disable-governor`):** Collects PSI, memory, swap/zram, tmpfs, and cgroup workload telemetry, records the checksummed journal, and evaluates admission recommendations without applying `memory.high`, `cgroup.freeze`, or surgical `SIGKILL`.
- **Passive snapshot (`rcop snapshot --json`):** Emits a single schema v1 JSON snapshot (`stdout`) without mutating daemon state or triggering containment.
- **Passive mesh summary (`rcop mesh summary --mesh --json`):** Opt-in only (`--mesh`); disabled by default.

## 2. Platform Boundaries

| Capability | Linux | macOS | Windows |
| --- | --- | --- | --- |
| Memory / swap telemetry | `/proc/meminfo` | Mach VM stats | `GlobalMemoryStatusEx` |
| Stall / pressure signals | PSI `epoll` (`memory`, `io`) | Memory pressure | ETW / pagefile telemetry |
| Containment isolation | cgroups v2 (`memory.high`, `freeze`) | Advisory + `SIGSTOP` | Job Objects / suspend |
| Watchdog hardening | `mlockall`, `OOMScoreAdjust=-1000` | Advisory | Service SCM lifecycle |
| Boot-reset history | `history-v1.ring` | Live / session only | Live / session only |

Linux provides full cgroups v2 and kernel PSI containment. macOS and Windows run with explicit capability flags (`capabilities` in `rcop status --json`) and never fabricate Linux-only PSI or cgroup counters.

## 3. Storage Admission, Build Scratch & Deletion Safety

`rcop budget` and `rcop run` protect root filesystems and shared build volumes from `ENOSPC` and sustained I/O stalls:

```sh
rcop budget --need-ram 2G --need-disk 1G --kind build --json
rcop run --profile rust-build --wait-lease -- cargo build
rcop disk scan --json
rcop clean --dry-run --json
```

- **Build scratch routing:** Passing `--destination`, `--required-mount`, and `--expected-bytes` isolates `TMPDIR`, `TMP`, `TEMP`, `CARGO_TARGET_DIR`, and `GOCACHE` inside the target scratch directory and verifies mount identity and root reserve before launch.
- **Zero unsafe deletions:** `rcop clean` defaults to `--dry-run`. Actual deletion requires `--yes` and passes four mandatory gates: zero open file descriptors (`/proc/*/fd`), strict regenerable-cache allowlist membership, symlink-escape rejection, and explicit user opt-in. Git working trees and user data are never touched.

## 4. Incident Retention & Boot-Reset Recovery

`resource-copd` writes checksummed 4 KiB slots to `history-v1.ring` (256 slots, 1 MiB, rotating oldest-first):

```sh
resource-copd --incidents-dir /path/to/incidents
rcop incidents --history --last 10 # Linux only
rcop incidents --previous-boot --last 20 --json # Linux only
```

- **Default paths:** `$XDG_STATE_HOME/resource-cop/incidents`, falling back to `$HOME/.local/state/resource-cop/incidents`, or the system state directory (`/var/lib/resource-cop/incidents` under systemd).
- **Previous-boot recovery:** `rcop incidents --previous-boot --json` reads `history-v1.ring` directly without requiring a running daemon.

## 5. ASCII & Narrow-Terminal (`<= 80` cols) Posture Summary

All CLI, TUI (`rcop tui`), and documentation diagrams provide plain ASCII fallbacks that fit within 80 columns:

```text
+----------------------------------------------------------------------+
| resource-copd (observation: --disable-governor | active: systemd)    |
|   |- PSI epoll + cgroups v2 (Linux) / VM & Job Objects (macOS/Win)   |
|   |- history-v1.ring (256 x 4 KiB) -> rcop incidents --previous-boot |
|   '- Unix socket IPC -> rcop (--json) | rcop tui | tray | ui         |
+----------------------------------------------------------------------+
```

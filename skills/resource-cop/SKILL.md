---
name: resource-cop
description: Check workstation RAM, swap, PSI pressure, disk headroom, and build concurrency leases with rcop before running heavy builds, test suites, or containers, and contain runaway scopes safely.
---

# `resource-cop` Workstation Resource Guard

Use `rcop` before launching heavy builds, parallel test suites, or container workloads so you do not thrash the host, trigger `systemd-oomd`, or freeze the desktop session.

Full documentation: https://github.com/ndx-au/resource-cop/wiki

## 1. Pre-flight Admission Check (`rcop budget`)

Always check resource headroom before starting heavy work:

```bash
rcop budget --need-ram 2G --need-disk 1G --kind build --json
```

Interpret deterministic exit codes:
- `0` (`allow`): Safe to proceed; honor `recommended_jobs` and `recommended_memory_max_mib`.
- `2` (`allow_constrained`): Headroom is tight; cap parallelism to `recommended_jobs` and wrap the command with `rcop run`.
- `3` (`deny`): Host is under memory/PSI pressure or below requested headroom; do not launch heavy work yet.
- `1`: `resource-copd` is offline or CLI arguments are invalid.

Check full daemon telemetry, active leases, and top memory groups at any time, or read a passive observation snapshot:

```bash
rcop status --json
rcop snapshot --json
```

> **Platform & Observation Posture:** `resource-copd --disable-governor` runs in passive observation mode (default NDU install posture). Full cgroups v2 / PSI containment applies on Linux; macOS and Windows report explicit capability flags in `rcop status --json`.

## 2. Concurrency Leases (`rcop lease`)

Coordinate parallel agents sharing one workstation using daemon-backed semaphore slots (`build`, `test`, `docker`, etc.). Leases are automatically reaped if the holder process exits or is `SIGKILL`ed.

```bash
rcop lease acquire --slot build --ttl 15m --owner agent --json
rcop lease list --json
```

If you need to renew or release a lease explicitly using its returned `id`:

```bash
rcop lease renew --id <lease-id> --ttl 15m --json
rcop lease release --id <lease-id> --json
```

## 3. Isolated Execution (`rcop run`)

Run builds or tests inside a transient cgroup v2 scope with profile-based `MemoryHigh`, `MemoryMax`, `CPUQuota`, and automatic concurrency environment injection (`CARGO_BUILD_JOBS`, `RAYON_NUM_THREADS`, `GOMAXPROCS`, `MAKEFLAGS`):

```bash
rcop run --profile rust-build --report-json -- true
```

Supported profiles: `rust-build`, `node-build`, `python-test`, `docker-build`, `custom` (override caps with `--ram <SIZE>` and `--cpu <PCT>`, or add `--wait-lease`).

## 4. Containment & Post-Mortem (`rcop freeze`, `rcop thaw`, `rcop incidents`, `rcop tui`)

Inspect recent Black-Box containment incident snapshots:

```bash
rcop incidents --last 10 --json
```

Freeze or thaw an unprotected cgroup scope, PID, or process name (protected desktop/session processes are always refused):

```bash
rcop freeze <target> --json
rcop thaw <target> --json
```

For interactive emergency inspection over SSH or TTY (`< 5 MiB` RSS):

```bash
rcop tui
```

## 5. Process Hygiene, Safe Storage Sweeper & Drift Audit

Inspect aggregated process memory (`VmRSS + VmSwap`), duplicate MCP/LSP servers, and orphans:

```bash
rcop processes --group-by mcp --json
```

Scan reclaimable caches and dev artifacts with open-FD lock status, and preview safe cleanup (defaults to `--dry-run`; requires `--yes` to delete unopened allowlisted entries):

```bash
rcop disk scan --json
rcop clean --dry-run --json
```

Audit OS and toolchain drift (`zram`, `vm.swappiness`, `/tmp` cap, `systemd-oomd`, Cargo `build.jobs`, Docker `/workstation-containers.slice`) with `--dry-run` diffs:

```bash
rcop audit --dry-run --json
```

## 6. Installing This Skill

Install `SKILL.md` into an agent harness skill directory:

```bash
rcop skill install --target agents --json
```

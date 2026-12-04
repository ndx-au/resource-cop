# Phase Fix Ledger — P01

- **Phase:** `P01` — Hardened Linux Watchdog Daemon, Telemetry & 4-Tier Governor
- **Pass:** 1
- **Reviewed UTC:** 2026-12-04T02:06:00Z
- **Reviewed revision:** `bc8d6c39da877d977284c1c70c70d2caf9184e9d` (`main`)
- **Verdict:** `NEEDS_FIXES`
- **Summary:** 2 open · 0 verified fixed · 0 regressed

## Slice audit

| Slice | Issue | GitHub state | Tested rev | Status | Notes |
| --- | --- | --- | --- | --- | --- |
| `P01-S01` | `#7` | CLOSED | `8fe1cfd5` | PASS | PSI `epoll` & telemetry unit/host tests pass (21/21 in `rcop-linux`) |
| `P01-S02` | `#9` | CLOSED | `0edee8d0` | PASS | 512 KiB ring buffer, incident snapshot, and `oomd` journal parser pass |
| `P01-S03` | `#8` | CLOSED | `d13289a1` | PASS | Hardening primitives & systemd unit directives pass (`systemd-analyze verify` only warns on uninstalled `ExecStart` path) |
| `P01-S04` | `#10` | CLOSED | `9c24850a` | PASS | Protected allowlist & cgroup v2 primitives pass (Gates 3, 4b) |
| `P01-S05` | `#11` | OPEN (reopened) | `bc8d6c39` | FAIL | `ubuntu-latest` CI fails `clippy::useless-conversion` (`F01`); idle CPU `0.40%`–`0.466%` exceeds `< 0.2%` Gate 1 (`F02`) |
| `P01-S06` | `#12` | CLOSED | `cc1d2a3d` | PASS | `chaos_harness` 3/3 pass (L1->L2 `< 500 ms`, auto-thaw, 4a, 4b) |
| `P01-S07` | `#13` | OPEN | `bc8d6c39` | FAIL | Blocked by `F01`, `F02` |

## Open findings

- [x] **F01** (`Blocker`) — **Slice:** `P01-S05` (`#11`) · **Ref:** `crates/resource-copd/src/main.rs:244`, `crates/rcop/Cargo.toml:11`
  - **First seen:** Pass 1 (`bc8d6c39da877d977284c1c70c70d2caf9184e9d`) · **Last checked:** Fix Pass 1 (`c09f0aeb4fb0eb5f62f8b6df2003095ae5aa2406`)
  - **Defect:** GitHub Actions `ubuntu-latest` CI (`Rust CI` run `47248605994`, Rust `1.100.0`) fails `cargo clippy --workspace --all-targets -- -D warnings` with `clippy::useless-conversion` at `crates/resource-copd/src/main.rs:244` (`top.iter_mut().zip(sorted.into_iter())`). `crates/rcop/Cargo.toml:11` also emits `warning: unused dependency rcop-linux`.
  - **Reproduce:** Inspect `gh run view 47248605994 --repo ndx-au/resource-cop --log-failed` or run `cargo clippy --workspace --all-targets -- -D warnings` on Rust `1.100.0` (`ubuntu-latest`).
  - **Expected vs observed:** Expected `ubuntu-latest` `Rust CI` conclusion `success`; observed `failure` (exit code 101).
  - **Resolution (`c09f0aeb4fb0eb5f62f8b6df2003095ae5aa2406`):** Changed `sorted.into_iter()` to `sorted` in `crates/resource-copd/src/main.rs`, removed unused `rcop-linux` from `crates/rcop/Cargo.toml`. Verified `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (39/39 pass), and GitHub Actions `Rust CI` run [`47249387534`](https://github.com/ndx-au/resource-cop/actions/runs/47249387534) (`ubuntu-latest`) concluded `success`.

- [x] **F02** (`Major`) — **Slice:** `P01-S05` (`#11`) · **Ref:** `crates/resource-copd/src/main.rs:410-431` (Gate 1)
  - **First seen:** Pass 1 (`bc8d6c39da877d977284c1c70c70d2caf9184e9d`) · **Last checked:** Fix Pass 1 (`c09f0aeb4fb0eb5f62f8b6df2003095ae5aa2406`)
  - **Defect:** Steady-state idle CPU of release `resource-copd` exceeds the Gate 1 `< 0.2%` requirement (`0.40%` via `pidstat` over 10s, `0.466%` via `/proc/<pid>/stat` over 15.018s). `run_accept_loop` wakes `libc::poll` every `100 ms` even when idle and `sample_and_evaluate` runs a full `/proc` scan every `5s` instead of using event-driven PSI `epoll` wakeups and coarse `10–15s` lightweight telemetry reads.
  - **Reproduce:** Start `./target/release/resource-copd` in an isolated `XDG_RUNTIME_DIR`, wait 2s, and measure `pidstat -p <pid> 1 10` or `/proc/<pid>/stat` over 15s.
  - **Expected vs observed:** Expected idle CPU `< 0.2%`; observed `0.40%` (`pidstat 1 10`) and `0.466%` (`15.018s` `/proc/<pid>/stat`, `0.070s` CPU time).
  - **Resolution (`c09f0aeb4fb0eb5f62f8b6df2003095ae5aa2406`):** Exposed `PsiMonitor::epoll_raw_fd()` in `crates/rcop-linux/src/psi.rs`, integrated the PSI `epoll` fd and an async-signal-safe shutdown wake pipe into `run_accept_loop`'s `libc::poll`, increased idle `sample_interval` to `15s` when `watch_cgroup` is unset, and deferred full `/proc` scans at `L0Healthy` to PSI trigger wakeups, governor elevation (`L1+`), or a `60s` hygiene interval. Re-measured release `resource-copd` over `15.022s`: `pidstat -p <pid> 1 12` = `0.00%` avg CPU; `/proc/<pid>/stat` = `0.1331%` (`0.0200s` CPU time, `< 0.2%`); `VmRSS: 4416 kB` (`~4.31 MiB < 8 MiB`), `VmSwap: 0 kB`.

## Exit gate & known-bad control log (Pass 1)

| Gate | Passing check | Known-bad control | Expected vs observed failure | Result |
| --- | --- | --- | --- | --- |
| Gate 1 (RSS & CPU) | `VmRSS: 4480 kB` (~4.38 MiB < 8 MiB), `VmSwap: 0 kB`; idle CPU `0.466%` (> 0.2%) | — | — | FAIL (`F02`) |
| Gate 2 & 4a (`chaos_harness`) | `chaos_harness_l1_to_l2_containment_under_500ms_and_auto_thaw` PASS | `known_bad_4a_governor_disabled_leaves_pressure_unmitigated` | Pressure crossed `20.0%` with `cgroup.freeze=0`, `memory.high=max`, `incidents_recorded=0` | PASS |
| Gate 3 & 4b (Allowlist) | `default_protected_processes_and_focused_terminal_are_never_targeted` PASS | `known_bad_4b_protected_pid_in_l3_selector_fails_closed_against_live_daemon` | `surgical_terminate_pid` returned `EnforcementError::Protected`, daemon stayed alive | PASS |
| CI (`ubuntu-latest`) | Local `fmt`/`clippy`/`test` pass (Rust 1.94.1) | `ubuntu-latest` CI run `47248605994` (Rust 1.100.0) | `clippy::useless-conversion` failed build with exit 101 | FAIL (`F01`) |

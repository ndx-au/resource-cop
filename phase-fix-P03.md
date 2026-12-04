# Phase Fix Ledger — P03

- **Phase:** `P03` — Process Hygiene, Open-FD Safe Storage Sweeper & Core Drift Audit (Cargo + Docker)
- **Pass:** 1
- **Reviewed UTC:** 2026-12-04T03:42:30Z
- **Reviewed revision:** `6c6de680d76b925ad927a4c134292c197da91908` (`main` / `origin/main`)
- **Verdict:** `NEEDS_FIXES`
- **Summary:** 1 open · 0 verified fixed · 0 regressed

## Slice audit

| Slice | Issue | GitHub state | Tested rev | Status | Notes |
| --- | --- | --- | --- | --- | --- |
| `P03-S01` | `#21` | CLOSED (`completed`) | `8bed5ce` | PASS | Gate 2 (`cli_processes` 2/2 + direct CLI) verified |
| `P03-S02` | `#22` | CLOSED (`completed`) | `8bed5ce` | PASS | Known-bad 4a/4b (`rcop-core` 14/14, `rcop-linux` 30/30) verified |
| `P03-S03` | `#24` | CLOSED (`completed`) | `8bed5ce` | PASS | Gates 4a/4b (`cli_disk_clean` 1/1 + direct CLI exit=3) verified |
| `P03-S04` | `#23` | CLOSED (`completed`) | `8bed5ce` | PASS | OS drift & idempotent `--fix` verified |
| `P03-S05` | `#25` | CLOSED (`completed`) | `8bed5ce` | PASS | Gate 3 (`cli_audit` 1/1 + direct CLI 6 diffs, `.bak`, idempotent) verified |
| `P03-S06` | `#26` | CLOSED (`completed`) | `8bed5ce` | PASS | Gate 1 (`stress_harness` 1/1 in 3.34s + 16M known-bad control) verified |
| `P03-S07` | `#27` | OPEN | `6c6de68` | FAIL | Open finding `F01` (`Cargo.lock` out-of-sync / dirty working tree) |

## Open findings

- [ ] **F01** (`Minor`) — **Slice:** `P03-S07` (`#27`) · **Ref:** `Cargo.lock`
  - **First seen:** Pass `1` (`6c6de680d76b925ad927a4c134292c197da91908`) · **Last checked:** Pass `1` (`6c6de680d76b925ad927a4c134292c197da91908`)
  - **Defect:** `Cargo.lock` on `origin/main` (`6c6de68`) is missing the `rcop-linux` edge on `rcop` and `toml` edges on `rcop` and `rcop-linux` added during `P03-S01`/`P03-S05`, leaving a dirty working tree (`M Cargo.lock`) after Cargo runs.
  - **Reproduce:** `git status -sb` and `git diff Cargo.lock` (shows 3-line diff adding `rcop-linux` and `toml` edges).
  - **Expected vs observed:** Expected clean working tree and synchronized `Cargo.lock` on `origin/main`; observed `M Cargo.lock` uncommitted in workspace.
  - **Required to close:** Commit the synchronized `Cargo.lock` (signed with `NDX Agent <agents@ndx.au>`), push to `origin/main`, and confirm `git status -sb` is clean and `cargo test --workspace --locked` / CI passes.
  - **Fix Pass 1 resolution:** Synchronized `Cargo.lock` (`rcop` -> `rcop-linux`, `toml`; `rcop-linux` -> `toml`), verified `cargo check --workspace --locked`, `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace --locked` (all suites passing), and `cargo tree -p resource-copd` (0 GUI crates). Committed `Cargo.lock` and `phase-fix-P03.md` (SSH-signed `NDX Agent <agents@ndx.au>`) and pushed to `origin/main`.

## Verified fixed (awaiting full phase clearance)

None yet.

## Exit gate & known-bad control log (Pass 1)

| Gate | Passing check | Known-bad control | Expected vs observed failure | Result |
| --- | --- | --- | --- | --- |
| Gate 1 (`stress_harness`) | 4 concurrent `rcop run --profile rust-build --wait-lease` workers; 0 leaked leases, 0 `systemd-oomd` incidents (`3.34s`) | 48 MiB allocation under `--ram 16M` | Expected non-zero exit & healthy daemon; observed non-zero exit & `rcop ping` succeeded | PASS |
| Gate 2 (`rcop processes`) | `rcop processes --group-by mcp --json` on synthetic `/proc` + live MCP children (`VmRSS + VmSwap` sum verified) | `rcop processes --action freeze\|reap --pid 1 --json` | Expected refusal exit `3`; observed exit `3` (`outcome: "refused_protected"`) | PASS |
| Gate 3 (`rcop audit`) | 6 OS+Cargo+Docker drifts detected; `--fix --dry-run` non-mutating with 6 diffs; `--fix` creates `.bak`; re-audit `0` critical/warn | Drifted `vm.swappiness=10`, uncapped `/tmp`, 50% `oomd.conf`, empty Cargo/Docker configs | Expected `critical=1 warn=5` before fix; observed `critical=1 warn=5` | PASS |
| Gate 4 (`rcop clean` 4a & 4b) | Unopened allowlisted file cleaned with `--yes` (`deleted_bytes: 17`); default `--dry-run` deletes `0` bytes | (4a) Open-FD file held by live child; (4b) escaping symlink & `.git/HEAD` | Expected exit `3` & `0` bytes removed; observed exit `3`, holding PID reported, `0` bytes removed | PASS |
| Build/Lint/Deps/CI | `fmt`, `clippy -D warnings`, `cargo tree -p resource-copd` (0 GUI crates), `ubuntu-latest` CI run `47260618470` | — | — | PASS |

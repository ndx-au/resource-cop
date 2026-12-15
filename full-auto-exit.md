# Full-Auto Exit Report

- **Repository:** `ndx-au/resource-cop` (`main`)
- **Started UTC:** `2026-12-15T04:45:05Z` · **Finished UTC:** `2026-12-15T06:30:56Z`
- **Start revision:** `7522a9e44fcb016e25a8736f06088a0ff8471430` (short `7522a9e`) · **End revision:** `4d8354e8ed0534b1db49c7bcde182fe917263358` (implementation & verification head; followed by state/exit/progress commit)
- **Overall outcome:** `PARTIAL_WITH_BLOCKERS`
- **Phases:** `14` clean · `2` partial (`P11`, `P15`) · `0` blocked · `0` unplanned

## Phase outcome matrix

Fix counts cover this run (`P13`–`P15`). Earlier phases (`P00`–`P12`) retain their recorded qualification revisions and evidence in [ROADMAP.state.json](ROADMAP.state.json).

| Phase | Milestone | Status | Fix passes used | Slices closed / total | Retained fix ledger | Notes |
| --- | --- | --- | --- | --- | --- | --- |
| `P00` | `M0` | `PHASE_CLEAN` | — (prior) | 5 / 5 | *(none)* | [Bootstrap](https://github.com/ndx-au/resource-cop/issues/6) |
| `P01` | `M0` | `PHASE_CLEAN` | — (prior) | 7 / 7 | *(none)* | [Watchdog](https://github.com/ndx-au/resource-cop/issues/13) |
| `P02` | `M1` | `PHASE_CLEAN` | — (prior) | 7 / 7 | *(none)* | [CLI](https://github.com/ndx-au/resource-cop/issues/20) |
| `P03` | `M1` | `PHASE_CLEAN` | — (prior) | 7 / 7 | *(none)* | [Hygiene](https://github.com/ndx-au/resource-cop/issues/27) |
| `P04` | `M2` | `PHASE_CLEAN` | — (prior) | 6 / 6 | Historical local copy (`phase-fix-P04.md`) | [Wayland](https://github.com/ndx-au/resource-cop/issues/33#issuecomment-7407013704) |
| `P05` | `M2` | `PHASE_CLEAN` | — (prior) | 6 / 6 | Historical local copy (`phase-fix-P05.md`) | [System installation](https://github.com/ndx-au/resource-cop/issues/39#issuecomment-7406295279) |
| `P06` | `M3` | `PHASE_CLEAN` | — (prior) | 5 / 5 | *(none)* | [macOS](https://github.com/ndx-au/resource-cop/issues/44) |
| `P07` | `M3` | `PHASE_CLEAN` | — (prior) | 5 / 5 | *(none)* | [Windows](https://github.com/ndx-au/resource-cop/issues/49) |
| `P08` | `M4` | `PHASE_CLEAN` | — (prior) | 4 / 4 | *(none)* | [Reset recovery](https://github.com/ndx-au/resource-cop/issues/53) |
| `P09` | `M4` | `PHASE_CLEAN` | — (prior) | 3 / 3 | *(none)* | [I/O deferral](https://github.com/ndx-au/resource-cop/issues/61) |
| `P10` | `M4` | `PHASE_CLEAN` | — (prior) | 5 / 5 | *(none)* | [Storage race](https://github.com/ndx-au/resource-cop/issues/58#issuecomment-7716014842) |
| `P11` | `M4` | `PARTIAL` | — (prior) | 2 / 4 | `phase-fix-P11.md` | External Debian soak ([#64](https://github.com/ndx-au/resource-cop/issues/64)) & 7-day field trial ([#65](https://github.com/ndx-au/resource-cop/issues/65)) remain open |
| `P12` | `M5` | `PHASE_CLEAN` | — (prior) | 3 / 4 (all required) | *(none)* | [Provider](https://github.com/ndx-au/resource-cop/issues/68#issuecomment-7716024296) · optional Sleepi pairing ([#69](https://github.com/ndx-au/resource-cop/issues/69)) open |
| `P13` | `M6` | `PHASE_CLEAN` | 0 | 5 / 5 | *(none)* | Passive snapshot v1 contract, zero-delta queries, 256-entry ring vs 1,000-event fixture, verified on [#75](https://github.com/ndx-au/resource-cop/issues/75#issuecomment-7724233265) |
| `P14` | `M6` | `PHASE_CLEAN` | 0 | 5 / 5 | *(none)* | Default-off opt-in mesh summary v1, zero network listener, strict redaction, `meshd` fault isolation, verified on [#80](https://github.com/ndx-au/resource-cop/issues/80#issuecomment-7724762804) |
| `P15` | `M6` | `PARTIAL` | 0 | 4 / 5 | *(none)* | Technical slices `P15-S01`–`P15-S04` verified and closed ([#84](https://github.com/ndx-au/resource-cop/issues/84)); `P15-S05` ([#85](https://github.com/ndx-au/resource-cop/issues/85)) open for `#64`, `#65`, and human public-beta sign-off |

## Integrated verification (at `4d8354e`)

Run in an isolated `/mnt/build/job.*` scratch directory on Linux x86-64:

- `cargo fmt --all -- --check`: passed (exit 0)
- `cargo clippy --workspace --all-targets -- -D warnings`: passed (exit 0, 0 warnings)
- `cargo test --workspace --no-fail-fast`: passed on rerun (36 test suites, 166 passed, 0 failed, 0 ignored). Note: an earlier full-workspace parallel run hit a single timing flake in `cli_mesh_summary::opted_in_daemon_exports_redacted_mesh_summary_with_zero_inet_sockets_and_zero_side_effects` (`crates/rcop/tests/cli_mesh_summary.rs:228`, `j1.retained` `0` vs `j2.retained` `1` when the daemon's background tick fired between snapshots) before passing cleanly on rerun.

## Unresolvable blockers & deferred items

- **B01 (`External qualification`)**
  - **Scope:** `P11` · Slices/Issues: `P11-S03` ([#64](https://github.com/ndx-au/resource-cop/issues/64))
  - **Details:** Representative 1-hour idle CPU (`< 0.2%` of one core) and 24-hour steady-state RSS+swap (`< 8 MiB`, `< 12 MiB` peak) measurements on a disposable Debian VM remain outstanding in `phase-fix-P11.md`.
  - **Work completed around it (initiative):** Completed all `P13`, `P14`, and technical `P15` (`P15-S01`–`P15-S04`) slices using isolated daemon/CLI fixtures and standalone packaging verification.
  - **Action required to unblock:** Execute the [headless protocol](docs/headless.md) soak on a disposable Debian VM and submit aggregates for independent review on `#64`.

- **B02 (`External qualification`)**
  - **Scope:** `P11` · Slices/Issues: `P11-S04` ([#65](https://github.com/ndx-au/resource-cop/issues/65)) and operator checklist ([#70](https://github.com/ndx-au/resource-cop/issues/70))
  - **Details:** No opted-in developer host with a matched baseline week and seven representative observation days was available during this autonomous run.
  - **Work completed around it (initiative):** Delivered `P13`–`P15` without fabricating field records or altering host visibility.
  - **Action required to unblock:** Complete the matched 7-day observation trial on an opted-in host, run `scripts/p11-report.py`, and review `#65` and `#70`.

- **B03 (`Upstream/Dependency` · `External qualification`)**
  - **Scope:** `P12` · Slices/Issues: `P12-S04` ([#69](https://github.com/ndx-au/resource-cop/issues/69))
  - **Details:** Optional Sleepi P11 two-client pairing awaits M4 qualification (`#64`, `#65`) and separate coordination.
  - **Work completed around it (initiative):** Verified standalone startup-capacity contract and provider conformance in `P12` and passive snapshot/mesh exposure in `P13`–`P14`.
  - **Action required to unblock:** Coordinate optional two-client pairing after M4 qualification and record results on `#69`.

- **B04 (`External qualification` · `Permissions/Credentials`)**
  - **Scope:** `P15` · Slices/Issues: `P15-S05` ([#85](https://github.com/ndx-au/resource-cop/issues/85))
  - **Details:** Final public-beta readiness audit and promotion sign-off depend on `#64`, `#65`, and an explicit human publication decision (repository visibility and public-beta release decisions are never made autonomously).
  - **Work completed around it (initiative):** Completed and independently verified `P15-S01` (`#81`, CLI/daemon usage diagnostics, help parity, bare defaults, wiki links), `P15-S02` (`#82`, operator docs + `doc_binary_parity` test), `P15-S03` (`#83`, standalone `.deb`/tarball/systemd packaging), and `P15-S04` (`#84`, independent verification).
  - **Action required to unblock:** Resolve `#64` and `#65`, review the public-beta readiness checklist on `#85`, and provide explicit human sign-off before changing repository visibility or publishing a public beta.

## Retained `phase-fix-Pxx.md` files

- `phase-fix-P11.md` (tracks outstanding external Debian soak and 7-day field qualification for `P11`).
- Historical untracked `phase-fix-P04.md` and `phase-fix-P05.md` remain untouched in the working tree.

## Recommended resume order

1. Run the disposable Debian VM soak (`docs/headless.md`) for 1-hour idle CPU and 24-hour steady RSS/swap and close `#64` (`P11-S03`).
2. Complete the matched 7-day opted-in host observation trial (`scripts/p11-report.py`) and close `#65` (`P11-S04`) and `#70`.
3. Optionally coordinate Sleepi P11 pairing on an isolated target and close `#69` (`P12-S04`).
4. Complete the public-beta readiness review and explicit human publication sign-off on `#85` (`P15-S05`).

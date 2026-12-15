# Full-Auto Exit Report

> Historical report. [P11 protocol v2](docs/headless.md) supersedes all duration-based actions below. Collect real builds and matched field activity in parallel under #64 and #65.

- **Repository:** `ndx-au/resource-cop` (`main`)
- **Started UTC:** `2026-12-15T08:54:34Z` · **Finished UTC:** `2026-12-15T09:47:16Z`
- **Start revision:** `b8e4561494c94f6eb2d83c8bc222fcdf69777c71` (short `b8e4561`, P16 Fix Pass 1 commit; `origin/main` at `6852520`) · **End revision:** `d56a76bf43883e88e03eceab5e3446e0432a562c` (short `d56a76b`, implementation & verification head; followed by exit/progress commit)
- **Overall outcome:** `PARTIAL_WITH_BLOCKERS`
- **Phases:** `15` clean · `3` partial (`P11`, `P15`, `P17`) · `0` blocked · `0` unplanned

## Phase outcome matrix

Fix counts cover this M7 run (`P16`–`P17`). Earlier phases (`P00`–`P15`) retain their recorded qualification revisions and evidence in [ROADMAP.state.json](ROADMAP.state.json).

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
| `P13` | `M6` | `PHASE_CLEAN` | — (prior) | 5 / 5 | *(none)* | Passive snapshot v1 contract, zero-delta queries, 256-entry ring vs 1,000-event fixture, verified on [#75](https://github.com/ndx-au/resource-cop/issues/75#issuecomment-7724233265) |
| `P14` | `M6` | `PHASE_CLEAN` | — (prior) | 5 / 5 | *(none)* | Default-off opt-in mesh summary v1, zero network listener, strict redaction, `meshd` fault isolation, verified on [#80](https://github.com/ndx-au/resource-cop/issues/80#issuecomment-7724762804) |
| `P15` | `M6` | `PARTIAL` | — (prior) | 4 / 5 | *(none)* | Technical slices `P15-S01`–`P15-S04` verified and closed ([#84](https://github.com/ndx-au/resource-cop/issues/84)); `P15-S05` ([#85](https://github.com/ndx-au/resource-cop/issues/85)) open for `#64`, `#65`, and human public-beta sign-off |
| `P16` | `M7` | `PHASE_CLEAN` | 1 (prior fix; Pass 2 clean) | 5 / 5 | *(deleted)* | `F01` (`ndu_p16_vectors.rs` formatting) verified fixed on clean worktree (`815b902`); 100/100 consecutive parallel `cli_mesh_summary` passes; [#90](https://github.com/ndx-au/resource-cop/issues/90#issuecomment-7729495872) closed as `completed` |
| `P17` | `M7` | `PARTIAL` | 0 | 4 / 5 | *(none)* | Local slices `P17-S01`–`P17-S04` verified and closed ([#94](https://github.com/ndx-au/resource-cop/issues/94#issuecomment-7730341323)); `P17-S05` ([#95](https://github.com/ndx-au/resource-cop/issues/95)) open for external pinned `meshd` + Ops Man live observation handoff |

## Integrated verification (at `d56a76b`)

Run in an isolated `/mnt/build/job.FQuocZJQ` scratch directory on Linux x86-64:

- `cargo fmt --all -- --check`: passed (exit 0)
- `cargo clippy --workspace --all-targets -- -D warnings`: passed (exit 0, 0 warnings)
- `cargo test --workspace --no-fail-fast`: passed (exit 0; 40 test suites, 184 passed, 0 failed, 0 ignored)

## Unresolvable blockers & deferred items

- **B01 (`External qualification`)**
  - **Scope:** `P11` · Slices/Issues: `P11-S03` ([#64](https://github.com/ndx-au/resource-cop/issues/64))
  - **Details:** Representative 1-hour idle CPU (`< 0.2%` of one core) and 24-hour steady-state RSS+swap (`< 8 MiB`, `< 12 MiB` peak) measurements on a disposable Debian VM remain outstanding in `phase-fix-P11.md`.
  - **Work completed around it (initiative):** Completed `P13`–`P14`, technical `P15`, `P16`, and local `P17` (`P17-S01`–`P17-S04`) using isolated daemon/CLI fixtures without fabricating host soak evidence.
  - **Action required to unblock:** Execute the [headless protocol](docs/headless.md) soak on a disposable Debian VM and submit aggregates for independent review on `#64`.

- **B02 (`External qualification`)**
  - **Scope:** `P11` · Slices/Issues: `P11-S04` ([#65](https://github.com/ndx-au/resource-cop/issues/65)) and operator checklist ([#70](https://github.com/ndx-au/resource-cop/issues/70))
  - **Details:** No opted-in developer host with a matched baseline week and seven representative observation days was available during this autonomous run.
  - **Work completed around it (initiative):** Delivered `P13`–`P17` local contracts, telemetry, and verification harnesses without fabricating field records or altering host visibility.
  - **Action required to unblock:** Complete the matched 7-day observation trial on an opted-in host, run `scripts/p11-report.py`, and review `#65` and `#70`.

- **B03 (`Upstream/Dependency` · `External qualification`)**
  - **Scope:** `P12` · Slices/Issues: `P12-S04` ([#69](https://github.com/ndx-au/resource-cop/issues/69))
  - **Details:** Optional Sleepi P11 two-client pairing awaits M4 qualification (`#64`, `#65`) and separate coordination.
  - **Work completed around it (initiative):** Verified standalone startup-capacity contract and provider conformance in `P12` and passive snapshot/mesh exposure in `P13`–`P17`.
  - **Action required to unblock:** Coordinate optional two-client pairing after M4 qualification and record results on `#69`.

- **B04 (`External qualification` · `Permissions/Credentials`)**
  - **Scope:** `P15` · Slices/Issues: `P15-S05` ([#85](https://github.com/ndx-au/resource-cop/issues/85))
  - **Details:** Final public-beta readiness audit and promotion sign-off depend on `#64`, `#65`, and an explicit human publication decision (repository visibility and public-beta release decisions are never made autonomously).
  - **Work completed around it (initiative):** Completed and independently verified `P15-S01`–`P15-S04`, `P16`, and local `P17` (`P17-S01`–`P17-S04`).
  - **Action required to unblock:** Resolve `#64` and `#65`, review the public-beta readiness checklist on `#85`, and provide explicit human sign-off before changing repository visibility or publishing a public beta.

- **B05 (`External qualification` · `Environment/Hardware`)**
  - **Scope:** `P17` · Slices/Issues: `P17-S05` ([#95](https://github.com/ndx-au/resource-cop/issues/95))
  - **Details:** Pinned `meshd` (`ndx-au/ndu`) binary is not installed on this build host (`ops-man 0.1.0` is present, `meshd` is absent), so live `meshd` + Ops Man observation handoff cannot run here without fabricating sibling evidence.
  - **Work completed around it (initiative):** Implemented and independently verified `P17-S01`–`P17-S04` (`#91`–`#94`): separate daemon vs exporter cost telemetry (`CPU`, `RSS`, `handles`, `queue_depth`, `sample_latency_us`, `upstream_sampler_count = 1`), disabled/1-viewer/2-viewer slow-reader and repeated-disconnect benchmarks, 90 s simulated outage local-read continuity, and 4 known-bad controls (`duplicate_sampler`, `unbounded_queue`, `leaked_worker`, `blocked_local_read_during_90s_outage`).
  - **Action required to unblock:** Run live handoff verification against the pinned `meshd` (`ndx-au/ndu`) and `ops-man` binaries on an environment where `meshd` is installed, record versioned evidence on `#95`, and close `#95`.

## Retained `phase-fix-Pxx.md` files

- `phase-fix-P11.md` (tracks outstanding external Debian soak and 7-day field qualification for `P11`).
- Historical untracked `phase-fix-P04.md` and `phase-fix-P05.md` remain untouched in the working tree.
- `phase-fix-P16.md` was deleted after `P16` Pass 2 (`PHASE_CLEAN`).

## Recommended resume order

1. Run the disposable Debian VM soak (`docs/headless.md`) for 1-hour idle CPU and 24-hour steady RSS/swap and close `#64` (`P11-S03`).
2. Complete the matched 7-day opted-in host observation trial (`scripts/p11-report.py`) and close `#65` (`P11-S04`) and `#70`.
3. Run the pinned `meshd` (`ndx-au/ndu`) + Ops Man live observation handoff and close `#95` (`P17-S05`).
4. Optionally coordinate Sleepi P11 pairing on an isolated target and close `#69` (`P12-S04`).
5. Complete the public-beta readiness review and explicit human publication sign-off on `#85` (`P15-S05`).

# Full-Auto Exit Report

- **Repository** `ndx-au/resource-cop` (`main`)
- **Started UTC** 2026-12-14T22:06:16Z · **Finished UTC** 2026-12-14T22:37:42Z
- **Start revision** `cf1c2c7ce164d7ed8f3b65494ef0bd0f22adeef8` · **End revision** `69deebed006efd740a2182f4743c549beb80ae75` (tested implementation before reporting)
- **Overall outcome** `PARTIAL_WITH_BLOCKERS`
- **Phases** 12 clean · 1 partial · 0 blocked · 0 unplanned

## Phase outcome matrix

Fix counts cover this run. The [snapshot](ROADMAP.state.json) records all 68 mappings, including optional pairing. Earlier phases retain their recorded qualification revisions. No new desktop or cross-platform qualification is implied.

| Phase | Milestone | Status | Fix passes | Closed / total | Retained ledger | Evidence |
| --- | --- | --- | --- | --- | --- | --- |
| P00 | M0 | PHASE_CLEAN | 0 | 5 / 5 | None | [Bootstrap](https://github.com/ndx-au/resource-cop/issues/6) |
| P01 | M0 | PHASE_CLEAN | 0 | 7 / 7 | None | [Watchdog](https://github.com/ndx-au/resource-cop/issues/13) |
| P02 | M1 | PHASE_CLEAN | 0 | 7 / 7 | None | [CLI](https://github.com/ndx-au/resource-cop/issues/20) |
| P03 | M1 | PHASE_CLEAN | 0 | 7 / 7 | None | [Hygiene](https://github.com/ndx-au/resource-cop/issues/27) |
| P04 | M2 | PHASE_CLEAN | 0 | 6 / 6 | Historical local copy | [Wayland](https://github.com/ndx-au/resource-cop/issues/33#issuecomment-7407013704) |
| P05 | M2 | PHASE_CLEAN | 0 | 6 / 6 | Historical local copy | [System installation](https://github.com/ndx-au/resource-cop/issues/39#issuecomment-7406295279) |
| P06 | M3 | PHASE_CLEAN | 0 | 5 / 5 | None | [macOS](https://github.com/ndx-au/resource-cop/issues/44) |
| P07 | M3 | PHASE_CLEAN | 0 | 5 / 5 | None | [Windows](https://github.com/ndx-au/resource-cop/issues/49) |
| P08 | M4 | PHASE_CLEAN | 2 | 4 / 4 | None | [Reset recovery](https://github.com/ndx-au/resource-cop/issues/53) |
| P09 | M4 | PHASE_CLEAN | 1 | 3 / 3 | None | [I/O deferral](https://github.com/ndx-au/resource-cop/issues/61) |
| P10 | M4 | PHASE_CLEAN | 0 | 5 / 5 | None | [Storage race](https://github.com/ndx-au/resource-cop/issues/58#issuecomment-7716014842) |
| P11 | M4 | PARTIAL | 1 | 2 / 4 | [P11](phase-fix-P11.md) | [Debian](https://github.com/ndx-au/resource-cop/issues/64) and [field](https://github.com/ndx-au/resource-cop/issues/65) |
| P12 | M5 | PHASE_CLEAN | 0 | 3 / 4 (all required) | None | [Provider](https://github.com/ndx-au/resource-cop/issues/68#issuecomment-7716024296) · optional pairing open |

## Integrated verification

At `69deebe`, Linux x86-64, Rust 1.97.1, formatting, workspace Clippy with warnings denied and debug CLI and daemon builds passed. An early user-scope test stalled and its fixture child was stopped. Subsequent host runs isolated the user bus. The workspace suite passed 135 tests with the two memory-cap tests reserved for a disposable Debian guest. Both passed on the disposable guest with the `5b6b34c` test binaries. The only later executable change was to the separate Python guest verifier. The release binaries matched the hashes from `4902a71`.

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo build -p rcop -p resource-copd
cargo test --workspace -- --skip gate_5a_known_bad_memory_max_oom_kills_only_child_scope --skip gate_1_multi_agent_parallel_build_stress_harness_zero_oomd_wipes
```

With both binaries from `5b6b34c` installed on PATH and isolated temporary and state directories, the following checks used synthetic fixtures. Timings are single-run wall times through the indicated clients.

- `python3 scripts/p08-recovery.py` recovered sequence 14 from boot-a. The blocked writer reported ten samples, eight queue slots and one dropped sample. The ring-only control lost the prior boot. After F01, a torn first header permitted six saves while an unknown header permitted none. F02 isolated the test files after parallel execution reproduced a lock conflict.
- `python3 scripts/p09-replay.py` measured 1,507 ms from I/O-only injection to CLI denial and no false deferrals across three eligible labels. No I/O-only containment occurred. The compiler, indexer and agent resumed in order. The old inventory bypass failed the new check. Memory-only and every-burst classifiers failed their controls.
- Independent P10 clients requesting 60% each via aliases launched one job. The root-only calculation missed three of five budget cases. Estimates require cooperating clients. Inventory is advisory and does not delete artifacts.
- `python3 scripts/p12-startup.py` observed one grant and one retry at 123 ms after dispatch and a grant after owner exit at 404 ms. Mutations bypassing the slot and retaining a dead owner failed independent verification.

## Unresolvable blockers and deferred items

- **B01 · External qualification · P11-S03 [#64](https://github.com/ndx-au/resource-cop/issues/64)**. A [disposable Debian 13 rehearsal](https://github.com/ndx-au/resource-cop/issues/64#issuecomment-7715982718) ran concurrent compilation and indexing, restarted the observation daemon beside systemd-oomd, then stopped the emulator after a flushed checkpoint. Following reboot the journal matched cgroup writes of 8,388,608 and 2,097,152 bytes. The sampled peak was 3,944,448 bytes at `d4b8de8`. The [independent repeat](https://github.com/ndx-au/resource-cop/issues/64#issuecomment-7716237507) at `69deebe` reproduced both exact totals and sampled 4,075,520 bytes at peak. F01 and F04 are resolved. The verifier rejects duplicate sequences and missing deltas and accepts skipped thaw after restart. Representative idle CPU and steady memory measurements remain outstanding.
- **B02 · External qualification · P11-S04 [#65](https://github.com/ndx-au/resource-cop/issues/65)**. No opted-in deployment with a matched baseline and seven representative days was available. The report tool rejected misattribution, missing observations and over-limit simulations. Raw records stay private.
- **B03 · Optional integration · P12-S04 [#69](https://github.com/ndx-au/resource-cop/issues/69)**. Simulated consumers verified the [v1 contract](docs/decisions/0002-startup-capacity.md). Live use awaits M4 qualification and separately coordinated pairing with Sleepi P11.

## Retained phase-fix files

`phase-fix-P11.md` tracks outstanding qualification. Existing untracked `phase-fix-P04.md` and `phase-fix-P05.md` remain untouched. Their findings predate the linked closure evidence.

## Recommended resume order

1. Follow the [headless protocol](docs/headless.md) on a representative disposable Debian VM. Record the release revision and hashes, repeat the reset controls, measure idle CPU below 0.2% of one core over one hour, and verify RSS plus swap below 8 MiB after 24 hours and below 12 MiB throughout. Submit aggregates for independent #64 review.
2. On an opted-in host, compare a matched baseline week with seven days of observation. Verify latency, writes, CPU, memory, coverage, attribution and false deferrals with `scripts/p11-report.py`. Independently review #65 and reconcile M4.
3. Coordinate optional two-client pairing on an isolated target. Keep service lifecycle with the consumer and record results on #69.

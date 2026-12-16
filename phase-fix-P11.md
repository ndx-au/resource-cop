# Phase Fix Ledger — P11

- **Phase** P11 — Qualify a headless Linux developer VM
- **Pass** 2
- **Reviewed UTC** 2026-12-14T22:37:12Z
- **Reviewed revision** `69deebed006efd740a2182f4743c549beb80ae75` (main)
- **Verdict** NEEDS_FIXES
- **Summary** 2 external gates open · 2 verified fixed · 0 new · 0 regressed

## Slice audit

| Slice | Issue | GitHub state | Tested rev | Status | Notes |
| --- | --- | --- | --- | --- | --- |
| P11-S01 | #62 | CLOSED | 69deebe | PASS | Matched week and rejection controls |
| P11-S02 | #63 | CLOSED | 69deebe | PASS | [Coverage and skipped thaw controls](https://github.com/ndx-au/resource-cop/issues/63#issuecomment-7716201585) |
| P11-S03 | #64 | OPEN | 69deebe | PENDING | F02 build capture is ready for independent review |
| P11-S04 | #65 | OPEN | 69deebe | PENDING | F03 field capture missed service attribution and recovery |

## Open findings under [protocol v2](docs/headless.md)

The pass logs below retain the original duration checks for audit only.

- [ ] **F02** (Blocker) — P11-S03 (#64), external qualification
  - First seen in pass 1 at 4902a71. Last checked in pass 2 at 69deebe.
  - Retain the reset rehearsal. Verify a real cold build, test, warm repeat, concurrent refusal and settled writeback. Require idle CPU below 0.2% of one core, RSS plus swap below 12 MiB throughout and below 8 MiB in recovery. Review the pinned revision, protections and counters independently. A recorded cold build, two passing test runs and a concurrent refusal matched 420,773,888 bytes after settled writeback. A provenance-bearing repeat recorded 422,395,904 matching bytes with direct process membership. The last write arrived 115.66 seconds after completion. [Repeat evidence](https://github.com/ndx-au/resource-cop/issues/64#issuecomment-7754028736). The earlier independent reset used the same signed source revision with different binary digests. Independent review of the repeat and that relationship remains required.
- [ ] **F03** (Blocker) — P11-S04 (#65), external qualification
  - First seen in pass 1 at 4902a71. Last checked in pass 2 at 69deebe.
  - Use the matched activity and recovery protocol on an opted-in host in parallel with #64. Run `python3 scripts/p11-report.py --revision "$SHA" "$PRIVATE_JSON"` and have a reviewer check coverage, attribution, raw provenance and all limits privately.
  - A paired operator capture matched 24 probes with p95 command latency up 3.82%. Both provider frames omitted the recurring service, and the capture lacks completed recovery. Keep the issue open and retest attribution after P18. Publish only aggregate evidence and digests.

## Verified fixed (awaiting full phase clearance)

- [x] **F01** — P11-S02, first observed in [pass 1](https://github.com/ndx-au/resource-cop/issues/63#issuecomment-7716060710), verified fixed in pass 2 at 69deebe. Duplicate sequences and unknown workload deltas now fail even when totals match.
- [x] **F04** — P11-S02, first observed in [pass 1](https://github.com/ndx-au/resource-cop/issues/63#issuecomment-7716125077), verified fixed in pass 2 at 69deebe. The prior guest journal passes with skipped thaw. Proposed, failed and completed thaw fail.

## Exit gate & known-bad control log (Pass 2)

| Gate | Passing check | Known-bad control | Expected vs observed failure | Result |
| --- | --- | --- | --- | --- |
| Coverage | Two consecutive half-volume records, or a full record plus measured zero | Duplicate sequence or unknown delta | The 4902a71 checker accepted both. The new one rejected both as expected | PASS |
| Observation | `python3 scripts/p11-guest.py fixture` and archived 4902a71 skipped thaw | Proposed, completed and failed thaw | All three failed the observation check as expected | PASS |
| Installed reboot | [Debian 13 rehearsal](https://github.com/ndx-au/resource-cop/issues/64#issuecomment-7716237507) | Misattribution, wrong revision, missing boot, changed limits | All rejected by the same verifier | PASS |
| Overhead | Short guest sample below hard ceiling | Fixture at hard ceiling | Rejected as expected. One-hour CPU and 24-hour memory evidence outstanding | PENDING |
| Field eligibility | [Synthetic trial](https://github.com/ndx-au/resource-cop/issues/65#issuecomment-7716202130) allowed 100 false deferrals in 10,080 minutes | 101 false deferrals, 0.2% idle CPU or 8 MiB steady RSS plus swap | All rejected. No opted-in trial available | PENDING |

## Exit gate & known-bad control log (Pass 1)

| Gate | Passing check | Known-bad control | Expected vs observed failure | Result |
| --- | --- | --- | --- | --- |
| Reporting | `python3 scripts/p11-report.py --fixture` produced 10,080 matched minutes and p95 of 19 and 20 ms | Short trial, wrong revision, wrong label, thresholds at equality for strict limits | All rejected, simulation ineligible | PASS |
| Disposable harness | `python3 scripts/p11-guest.py fixture` matched 8 MiB build and 2 MiB index | Swapped identities, revised settings, missing boot, active containment, wrong revision, high RSS, dropped observations | All seven rejected | PASS |
| Coverage | Two half-volume records with distinct sequences passed | Duplicate sequence or unknown delta | Expected rejection, both passed | FAIL |
| Installed reboot | [Guest evidence](https://github.com/ndx-au/resource-cop/issues/64#issuecomment-7716133551) matched binary digests, unchanged limits and 8 MiB and 2 MiB group and journal writes | Completed containment must fail, skipped thaw should pass | Completed containment rejected but skipped thaw also rejected | FAIL |
| Field eligibility | [Simulated week](https://github.com/ndx-au/resource-cop/issues/65#issuecomment-7716089008) accepted 100 false deferrals in 10,080 minutes with no field eligibility | Raise to 101, or set final RSS plus swap to 8 MiB | Both rejected, no operator evidence | PENDING |

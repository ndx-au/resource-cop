# Full-auto exit report

- Repository `ndx-au/resource-cop`, branch `main`
- Reconciled UTC `2026-12-16T00:23:44Z`
- Reviewed integration revision `e8561af`
- Outcome `PARTIAL_WITH_BLOCKERS`
- 95 of 97 mapped workslices closed. 17 phases clean and two partial.

## Phase outcomes

| Phase | Milestone | Verdict | Closed / mapped |
| --- | --- | --- | --- |
| P00 | M0 | PHASE_CLEAN | 5 / 5 |
| P01 | M0 | PHASE_CLEAN | 7 / 7 |
| P02 | M1 | PHASE_CLEAN | 7 / 7 |
| P03 | M1 | PHASE_CLEAN | 7 / 7 |
| P04 | M2 | PHASE_CLEAN | 6 / 6 |
| P05 | M2 | PHASE_CLEAN | 6 / 6 |
| P06 | M3 | PHASE_CLEAN | 5 / 5 |
| P07 | M3 | PHASE_CLEAN | 5 / 5 |
| P08 | M4 | PHASE_CLEAN | 4 / 4 |
| P09 | M4 | PHASE_CLEAN | 3 / 3 |
| P10 | M4 | PHASE_CLEAN | 5 / 5 |
| P11 | M4 | PHASE_CLEAN | 4 / 4 |
| P12 | M5 | PHASE_CLEAN | 4 / 4 |
| P13 | M6 | PHASE_CLEAN | 5 / 5 |
| P14 | M6 | PHASE_CLEAN | 5 / 5 |
| P15 | M6 | PARTIAL | 4 / 5 |
| P16 | M7 | PHASE_CLEAN | 5 / 5 |
| P17 | M7 | PARTIAL | 4 / 5 |
| P18 | M8 | PHASE_CLEAN | 4 / 4 |

## Verified in this run

- P11 passed protocol v2 in two measured Debian exercises and a separate reset rehearsal. The build scope and journal agreed on **422,395,904 bytes** after delayed writeback. The matched field trial covered 321 paired observations with p95 latency up **0.42%**, worst quiet CPU **0.089%** of one core and peak RSS plus swap **4.20 MiB**. Both trials passed independent review and rejected deliberately invalid controls. [Build review](https://github.com/ndx-au/resource-cop/issues/64#issuecomment-7754108836) · [Field review](https://github.com/ndx-au/resource-cop/issues/65#issuecomment-7754412596)
- P18 independently verified bounded restart diagnostics, matched service counters and passive reads. Linux, macOS and Windows CI passed at the candidate code revision. [P18 review](https://github.com/ndx-au/resource-cop/issues/99#issuecomment-7751277917) · [CI](https://github.com/ndx-au/resource-cop/actions/runs/49656357963)
- P17 produced an isolated real exporter, meshd and two-viewer handoff. NDU's independent trial confirmed passive reads remained available through a 95-second mesh outage. The trial used local Unix IPC on one Linux host. [Handoff evidence](https://github.com/ndx-au/resource-cop/issues/95#issuecomment-7753537089) · [Independent NDU review](https://github.com/ndx-au/ndu/issues/83#issuecomment-7753747552)

- P12 completed its optional isolated pairing. Two installed native Sleepi daemons shared one startup slot and both released it. Loss of the provider deferred the next start and left both ready services running. The pinned provider conformance checks and two fixture controls passed. [Pairing evidence](https://github.com/ndx-au/resource-cop/issues/69#issuecomment-7754479265)

## Remaining gates

- P15-S05 requires the public-beta decision. M4 evidence is in place. [Beta readiness #85](https://github.com/ndx-au/resource-cop/issues/85)
- P17-S05 requires the approved host trial with the pinned Resource Cop, meshd and Ops Man packages. Carry forward bounded provider cost, cleanup and read continuity checks from the isolated rehearsal. [Approved host trial #95](https://github.com/ndx-au/resource-cop/issues/95)

P11's ledger was removed after independent pass 3. The preceding reviews are preserved on the mapped issues. The operator checklist remains a separate tracking issue. [Operator checklist #70](https://github.com/ndx-au/resource-cop/issues/70)

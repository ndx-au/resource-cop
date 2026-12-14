# Headless observation protocol v1

P11 separates a disposable Debian test (#64) and a seven-day opted-in field
trial (#65). Only an independent review can qualify either. Keep raw counters,
host identities, paths and commands private. Share aggregate results, the
artifact digest and the tested source SHA. Never induce stalls on a field host.

## Before starting

Record a baseline week with existing protections and limits unchanged, then
observe a matched week on the same machine with the selected release binaries,
`resource-copd --disable-governor`, no watched cgroup, cleanup or service
coordination, and no clients acting on recommendations. Keep existing OOM
management active. Require continuous uptime and the same daemon PID and start
time through the trial. Restart the trial if these change. Compare seven
consecutive 24-hour days paired by weekday and minute from UTC midnight.
Retain time-stamped source observations privately for independent review.

Use normal development with concurrent agents and helpers, compilation, indexing,
mixed sessions and an uninterrupted idle hour. Match the build inputs, worker
counts, cache warmth and workload mix to baseline. Classify the independent
process tree as idle, agents, build, index or mixed. Confirm the observed
classification using the journal workload IDs matched through cgroup membership.
Count a helper under its owning scope once. Reject misattribution.

## Measurements

Take one paired observation per minute. From a persistent local shell time
`/usr/bin/true` from immediately before process creation to return with a
monotonic clock, in milliseconds. This measures interactive launch latency,
excluding network transit. Use nearest-rank p95 across matched observations.
The trial p95 may exceed baseline by at most 10%.

For each minute collect the daemon's CPU time delta as percent of one core
(e.g. `pidstat -u -p PID 60`, without normalization by core count),
peak VmRSS plus VmSwap in bytes from one-second samples of procfs status,
and the delta of procfs io write_bytes. Include workers. Every rolling
60-minute idle average must be below 0.2%. Sampled memory must stay below
12 MiB throughout and below 8 MiB after 24 hours. Allow up to 128 MiB written
per day averaged over the week. These byte and interactive limits are P11
trial thresholds. Check the PRD's memory and CPU requirements separately.

Record the I/O deferral flag from `rcop budget --kind build --json` at the
probe time, including denial responses. Independently label a sustained
storage stall when the preceding second has at least 15% I/O PSI some and
device queue depth at least two at both ends, using procfs pressure and
diskstats. A predicted false deferral is a positive I/O flag without a
confirmed stall, including recovery. Require at most 1% of matched probes.
Mark any missing input, stale observation or dropped sample as a missing
minute. Report missing minutes separately and require zero for eligibility.

## Private JSON and reporting

Use one object with `revision` (40 lowercase hex digits), `source` (field,
guest or simulation) and `minutes` (10,080 ordered entries). Each entry has
the following shape. Use only `{"minute":0,"missing":true}` for a gap.

```json
{"minute":0,"baseline_workload":"mixed","workload":"mixed","attributed":"mixed",
 "baseline_ms":2.5,"trial_ms":2.6,"cpu_pct":0.1,"rss_swap_bytes":6291456,
 "write_bytes":16384,"would_defer":false,"stall":false}
```

Run `python3 scripts/p11-report.py --fixture` for positive and negative
controls. Run `python3 scripts/p11-report.py --revision "$SHA" "$PRIVATE_JSON"`
for aggregates. A nonzero exit rejects the input or measurements. Eligibility
only opens review. Independently verify provenance, workload mix, revision,
timestamps, idle duration and the raw observations. Never relabel simulations.

## Disposable guest rehearsal

Run `python3 scripts/p11-guest.py fixture` without privileges for a deterministic
check of the verifier. It exercises the same comparisons as recovery. It never
launches services or proves guest qualification.

Use a fresh, isolated, headless Debian 13 QEMU/KVM guest with a persistent
disposable disk, Python 3.11+, tcc, cgroup v2 with block I/O accounting, systemd
as PID 1 and systemd-oomd already active across boots. Do not use an operator
machine. Provision an empty `/etc/rcop-disposable` marker **in the guest**.
Build the release CLI and daemon from one recorded commit, independently
match their SHA-256 values to the build artifacts, then copy both binaries and
the harness to the guest. Set SHA to that full commit ID and BIN to their
directory. The supplied revision label alone cannot authenticate a build.

As root inside that guest, run

```sh
python3 scripts/p11-guest.py prepare --bin-dir "$BIN" --revision "$SHA"
```

The script installs fresh copies under `/var/lib/rcop-p11`, starts and restarts
a transient observation-only daemon, then runs two short services. One compiles
four translation units and writes 8 MiB of synthetic build output. The other
indexes the guest filesystem type list and writes 2 MiB of repeated index
entries. Each service remains present for the next telemetry sample. Procfs
worker writes exclude compiler descendants. The cgroup totals include them.
Allow 512 KiB per comparison for compiler objects and block accounting.
The test needs one visible block device layer. Stacked devices or missing
counters require investigation if measured totals diverge. No pressure is
induced. The daemon uses its normal sample interval.

Wait for `Guest ready for external reset`. Reset only the disposable guest from
its hypervisor, preserving the disk. This verifies a flushed checkpoint. The
separate P08 harness tests a torn final write. Once the OOM manager is active,
run as root in the same guest

```sh
python3 scripts/p11-guest.py recover --revision "$SHA"
```

Retain the serial output, private `trial.json` and journal in the guest state
directory for review. Compare installed digests with the build and check for
unchanged OOM manager PID during the workload, unchanged service limits across
boots, no actions or dropped observations, a distinct previous boot, and
matching process, system and journal write deltas. Report only the aggregate
JSON, build digests and verdict. A short sampled memory check covers the hard
ceiling at the observation points only. Require separate hour-long CPU and
24-hour memory measurements under the protocol above for #64. The guest
rehearsal cannot replace #65. Discard the disposable guest after review.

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

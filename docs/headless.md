# Headless observation protocol v2

P11 qualifies real work. Collect the disposable Debian build (#64) and
opted-in field observations (#65) in parallel. The previous idle hour, day
and week requirements are retired. Longer observations can still uncover
leaks. Record the actual span and avoid extrapolating long-term stability.

Keep raw counters, identities, commands and paths private. Publish only
aggregate results, tested source SHA and artifact digests. Match binaries to
the build independently. Run `resource-copd --disable-governor` with private
history and socket, no watched cgroup, no cleanup or service coordination,
and no client acting on recommendations. Keep OOM management and limits
unchanged. Record boot ID, daemon PID and start time, checks before and
after, and any lost samples. Reject changed protections, restarts, active
interventions and gaps. Require independent review of both trials.

## Real builds on disposable Debian (#64)

1. Keep the [reset rehearsal](#disposable-guest-rehearsal) as a separate
   check. Record the compiler, source revision, dependency lock, worker
   version, job count and cache state for a real project with passing tests.
2. Start a fresh scope with I/O accounting. Capture a quiet reference that
   spans a daemon sample, then run `ndu-build build` with a clean target,
   `ndu-build test`, and the same test again with warm artifacts. Keep test
   counts and build logs. Submit a second job during execution and verify
   busy status and exit 75 with no concurrent worker.
3. Keep the scope alive while output drains. Flush the job's artifacts or
   independently confirm completed writeback. Continue until counters settle
   and a journal frame covers the last increase. Extend capture on new
   writes. An early stop leaves incomplete evidence even if every job passed.
4. Check the aggregate with
   `python3 scripts/p11-build.py "$PRIVATE_DIR" --scope "$WORKLOAD_ID"`.
   Require positive journal writes during work and exact total agreement
   with that scope's independent cgroup v2 `io.stat` write delta. Check the
   unit identity against process membership. A bounded top-N view can omit
   unrelated units. A missing target delta prevents sign-off.
   Run `python3 scripts/test-p11-build.py` for deterministic controls.
   Also run a wrong scope and an early-stop capture as negative controls.

The private directory contains these files, all from a single run.

- `jobs.jsonl` holds the three worker JSON results. `times` contains paired
  start and end Unix seconds, one value per line. `refusal.json`,
  `refusal-status` and `refusal-time` hold the overlapping response, exit
  code and Unix timestamp.
- `samples` contains one JSON array every half second, with gaps at most one
  second. Fields in order are phase (`idle`, `busy`, `recovery`), monotonic
  elapsed seconds, cumulative user plus system CPU ticks, RSS plus swap bytes,
  cumulative scope writes in bytes, daemon start ticks and Unix seconds.
  The last line of `trial.log` is `complete SAMPLE_COUNT CLK_TCK`.
- `history.json` comes from `rcop incidents --history --last 256 --incidents-dir "$HISTORY" --json`
  using a fresh journal. Retain all sequences. Archive incrementally before
  rollover and combine by unique sequence for long jobs.

## Matched field activity (#65)

Use real work on the same opted-in host before and during observation.
Match each interval by workload, inputs, worker count and cache warmth.
Collect an idle reference, at least two distinct bursts separated by a
return to idle, and recovery. Examples include compiling, indexing, agent
sessions and recurring background service activity on an unattended host.
Correlate CPU or I/O deltas with independent process and cgroup observations
and journal identities. Count helpers under their parent scope once.
Temperature and fan data can help explain symptoms but are optional.
An idle-only trace, synthetic replay or uncorroborated symptom cannot qualify.
Never induce a stall on an operator host.

Use a fixed interval of at least one second that resolves the bursts. Collect
at least 20 matched probes so the nearest-rank p95 can distinguish the
maximum. From a persistent local shell time `/usr/bin/true` with a monotonic
clock from process creation through return. Exclude network transit. Trial
p95 may exceed baseline by at most 10%. Record daemon procfs `io.write_bytes`
deltas including workers. Limit the observed rate to 128 MiB per 86,400
seconds, prorated to the sampled period. This is a rate, not a measured day.

For both checks require average daemon CPU below 0.2% of one core in each
quiet window, using CPU time deltas divided by elapsed time. Sample
`VmRSS + VmSwap` at least once per second. Require below 12 MiB throughout
and below 8 MiB in recovery. Keep the peak for each interval.

Record the I/O deferral flag from `rcop budget --kind build --json` at the
probe time, including denial responses. Independently label a sustained
storage stall when the preceding second has at least 15% I/O PSI some and
device queue depth at least two at both ends, using procfs pressure and
diskstats. A predicted false deferral is a positive I/O flag without a
confirmed stall, including recovery. Require at most 1% of matched probes.
Mark any missing input, stale observation or dropped sample as a missing
sample. Report missing samples separately and require zero for eligibility.

## Private JSON and reporting

Use one object with `revision` (40 lowercase hex digits), `source` (field,
guest or simulation) plus `interval_seconds` and ordered `samples`. Each entry has
the following shape. Number from zero. Use `idle`, `build`, `index`, `agents`,
`service` or `mixed` for workload labels. Use only `{"sample":0,"missing":true}`
for a gap at index zero, changing the index as appropriate.

```json
{"sample":0,"baseline_workload":"idle","workload":"idle","attributed":"idle",
 "baseline_ms":2.5,"trial_ms":2.6,"cpu_pct":0.1,"rss_swap_bytes":6291456,
 "write_bytes":16384,"would_defer":false,"stall":false}
```

Run `python3 scripts/p11-report.py --fixture` for positive and negative
controls. Run `python3 scripts/p11-report.py --revision "$SHA" "$PRIVATE_JSON"`
for aggregates. A nonzero exit rejects the input or measurements. Eligibility
only opens review. Independently verify provenance, workload mix, revision,
timestamps, independent process counters and the raw observations. Never relabel simulations.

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
ceiling at the observation points only. Run the separate real build check for #64. The guest
rehearsal cannot replace #65. Discard the disposable guest after review.

## Passive service restart observation (Linux)

Opt in at daemon startup with one or more `--observe-service UNIT.service` arguments.
Add `--observe-user-services` to query the current user's systemd manager. The
default scope for an opted-in observer is the system manager. It accepts at most
16 explicit names. No pattern matching or unit discovery is performed.

Read the latest local sample with `rcop services --json`. This schema v1
document reports source status, scope, sample time and age, interval duration,
and per-service restart delta, state, CPU delta and coverage. No service
identifiers are included in mesh telemetry. The read returns a cached snapshot.
It never renews leases, triggers sampling, writes journal entries or changes
admission or containment.

The observer reads service-level systemd counters once every 15 seconds from a
separate worker, with one source command and a one-second timeout. Two or more
automatic restarts in an adjacent sample interval (at most 30 seconds) indicate
a restart storm. A smaller valid delta following a storm indicates recovery.
Startup, calm, a one-off restart, a reset, an unavailable source and stale data
remain distinct. A missing sample breaks counter continuity. This is a sampled
state, with no notification sent on every poll.

A CPU delta is complete only for two valid monotonic readings from the same
invocation with no intervening restart. A changed invocation, reset or missed
endpoint can leave partial or unavailable coverage. In that case the delta is
null, even when restart activity is known. In particular, the observer can show
a restart storm while the CPU time of short-lived invocations is unavailable.
Do not interpret null as free work. Use independent service CPU accounting or
journal records for exact attribution in such a case.

In a disposable Linux user session with systemd, run
`python3 scripts/p18-service.py DAEMON CLI --scratch PRIVATE_DIR` with the two
built binaries and a private scratch directory. The fixture starts a service
that fails after one second and retries after five seconds. It compares counted
restarts against fixture starts and checks repeated reads against unchanged
observer and journal state.

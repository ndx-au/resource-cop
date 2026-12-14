# Linux storage pressure and launch admission

## Decision

Keep I/O admission separate from the memory governor. The Linux PSI epoll
monitor wakes the collector. Without writable triggers the existing 15 s
idle sampler still works. After a candidate observation the daemon samples
at most 500 ms apart until the transition resolves. A synthetic proc root
uses that cadence throughout, with host PSI events disconnected.

Enter deferral after one continuous second of both I/O PSI some avg10 at
least 15% and at least two in-flight requests on a single device. Use the
maximum in-flight count in the first 16 KiB of complete diskstats rows to
avoid summing partitions and device stacks. This is a host-wide proxy for
queueing. It can miss a single slow request or a device outside that window.
It cannot identify a particular blocked volume. Missing observations are
explicit, never a measured zero. Release after a continuous second at or
below 5% PSI, below two in flight, or without corroborating samples.
Losing I/O data cannot suppress memory containment.

Budget and lease JSON include an io object with scope, observed values,
thresholds, reason, retry_ms and the current queue length. Attribution comes
from the bounded asynchronous P08 sample. Readers and writers have positive
byte deltas. A waiter has positive cgroup PSI and two measured zero deltas.
A workload can both read and write. Missing counters do not prove inactivity.
These labels are observations, not evidence of causation.

Online Linux runs acquire a lease before launch, including without
`--wait-lease`. The CLI, MCP and UI check the budget before disk scans.
Standalone operation remains available without a daemon. Existing jobs
continue. I/O admission has no action path to freeze, kill or throttle.
The memory governor still handles independent memory pressure.

During deferral the daemon retains up to 64 retry tickets by slot, owner
and holder PID. Use distinct owner labels for parallel clients sharing
a PID. Retry at 250 ms. Tickets expire after two seconds without progress.
Recovery grants at most one queued start per 250 ms. A full concurrency
slot returns its own denial and the client may retry at the tail. Clients
that do not retry relinquish their place. The queue is volatile.

## Reproduce

Build `rcop` and `resource-copd`, put both binaries on PATH and run
`python3 scripts/p09-replay.py` with a private temporary directory. It uses
synthetic pressure, memory, queue and cgroup files, no delegated cgroup,
and a private socket. Latency runs from fixture injection completion to
the first matching CLI JSON response, including sampling and client
startup. It does not measure host kernel trigger latency.

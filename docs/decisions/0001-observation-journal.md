# Linux incident history

The emergency ring stays fixed at 512 KiB. It cannot survive a reboot. The
daemon sends each observation to an eight-entry nonblocking channel. A single
worker reads the cgroup hierarchy, computes deltas and flushes a separate 1 MiB
file. A stalled worker can lose evidence, so the status response exposes saved
and dropped event counts. The watchdog never waits for disk or the worker.

Each 4 KiB slot contains a version marker, JSON padded with spaces and an
eight-byte FNV-1a checksum. The sequence number orders boots even when the
wall clock moves backward. Recovery scans at most 256 slots and ignores torn
records. This format prioritizes bounded writes and recovery after sudden
exit over unbounded retention. An advisory writer lock prevents competing
daemons from interleaving records. The owner must choose durable storage and
protect access to the history directory.

The CLI reads the journal directly so recovery works without a live daemon.
It reports the most recent distinct prior boot, excluding records whose boot
ID is unknown. Existing containment snapshot RPCs retain their original format.

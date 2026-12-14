# Optional startup capacity v1

Linux service managers such as Sleepi can coordinate cold starts through one
local slot. Resource Cop makes admission decisions only. The consumer owns
the service, readiness, retry policy and shutdown. Use simulated consumers
until M4 qualification and an approved isolated pairing have passed.

## Wire format

Send one newline-terminated UTF-8 JSON-RPC 2.0 object per Unix socket connection
to `$XDG_RUNTIME_DIR/resource-cop/daemon.sock`. Keep the same process across
calls. The daemon uses the kernel peer PID. The outer schema is 1 and the
method is `startup_lease`. Increment the numeric RPC id for correlation. The
independent params.version is 1. See the [complete requests and result
objects](../contracts/startup-v1.json). The example destination and device
numbers are synthetic. Each reply wraps its result in the regular IPC envelope.

1. Send `begin` for a fresh opaque request_id. This allocates no capacity.
   The ID is valid for 120 seconds of monotonic time. Up to 64 requests
   are tracked, including terminal replies. A busy provider returns
   `retry` with reason `request_limit` and empty ID. Retry begin later.
2. Send `acquire` with that ID, an integer lifetime of 1–60 seconds,
   positive peak ram_bytes and a positive expected_bytes in a P10
   [storage observation](001-build-storage.md). Measure available bytes
   on both filesystems in the caller's mount namespace. Use an absolute
   destination and check mount identity and free space again before launch.
   Reservations are cooperative estimates. One granted startup uses the
   sole startup slot and reserves its bytes alongside ordinary builds.
3. For `retry`, wait at least retry_ms, refresh free space and retry the
   same ID. Reasons include slot_full, memory_pressure, sustained_io_stall,
   io_recovery_queue, insufficient_destination_space and root_reserve.
   A retry grants nothing. On `granted`, start at most once per ID. Deduct
   the full RPC elapsed time from remaining_ms. An identical acquire returns
   the remaining grant without extending it. Changing an active estimate
   is invalid. Keep the granted request intact when recovering a lost reply.
4. Send `release` at readiness or abandonment. Repeated release returns
   released within the request window. Released IDs cannot acquire again.
   Expiry, peer death and daemon restart invalidate grants. Treat `expired`
   as terminal, including unknown or stale IDs. Reconcile local state before
   starting a new attempt. Never infer that a service stopped from lease loss.

On socket failure, timeout, malformed reply, unsupported method or version,
synthesize the example `unavailable` result locally and defer new starts.
An invalid request returns IPC error -32600. Never launch on an ambiguous
response. No live service changes or provider-driven shutdown are part of v1.

## Replay without a service manager

With the Linux `resource-copd` and `rcop` executables on PATH, run
`python3 scripts/p12-startup.py`. It creates its own observation-only daemon,
synthetic telemetry, disposable socket and two simulated consumer processes.
It checks actual RAM and disk accounting, verifies the same estimates compete
with ordinary build leases and rejects mutations of the observed race,
recovery, restart and build budget results.

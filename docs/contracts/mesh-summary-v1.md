# Local mesh summary v1

The local mesh summary v1 contract defines the passive, read-only payload exported by `resource-cop` to a local owner-only `meshd` Unix domain socket when mesh participation is explicitly opted in. The schema is [mesh-summary-v1.json](mesh-summary-v1.json).

This contract is pinned against `ndx-au/ndu` revision `09d0941` (`protocol/README.md`, `protocol/examples/summary.json`) and local synthetic fixtures so `resource-cop` builds and tests remain completely standalone without requiring any private dependencies or sibling `ndu` checkout.

## Valid and negative fixtures

Valid examples:

- [examples/mesh-summary-healthy.json](examples/mesh-summary-healthy.json)
- [examples/mesh-summary-pressured.json](examples/mesh-summary-pressured.json)
- [examples/mesh-summary-offline.json](examples/mesh-summary-offline.json)

Negative fixtures (must be rejected):

- [negative/mesh-summary-unknown-field.json](negative/mesh-summary-unknown-field.json)
- [negative/mesh-summary-raw-pid-path-lease.json](negative/mesh-summary-raw-pid-path-lease.json)
- [negative/mesh-summary-hostname-address.json](negative/mesh-summary-hostname-address.json)
- [negative/mesh-summary-remote-control.json](negative/mesh-summary-remote-control.json)
- [negative/mesh-summary-fabricated-normal.json](negative/mesh-summary-fabricated-normal.json)
- [negative/mesh-summary-non-finite.txt](negative/mesh-summary-non-finite.txt)
- [negative/mesh-summary-oversized.json](negative/mesh-summary-oversized.json)

## Envelope and strict field allowlist

Top-level keys (no additional properties permitted):

- `version`: integer constant `1`.
- `peer`: opaque lowercase UUID string identifying the local peer instance (never a hostname, `.lan` name, or IP/tailnet address).
- `session`: opaque lowercase UUID string identifying the current export session.
- `seq`: non-negative integer sequence number.
- `providers`: object containing only `resource-cop`.

`providers.resource-cop` keys (no additional properties permitted):

- `age_ms`: non-negative integer sample age in milliseconds, or `null` when no sample is available or `resource-copd` is offline.
- `pressure`: aggregate PSI band — one of `below_advisory`, `advisory`, `containment`, `emergency`, or `unknown`. The label `normal` is forbidden.
- `governor_level`: one of `l0_healthy`, `l1_advisory`, `l2_containment`, `l3_surgical_emergency`, or `unknown`.
- `capacity`: aggregate capacity bands (`ram`, `disk`, `build_slots`, `startup_slot`), never raw byte counts, paths, PIDs, or lease handles.

## Missing and offline semantics

Missing observations and unreachable daemon states map to `age_ms: null`, `pressure: "unknown"`, `governor_level: "unknown"`, and `"unknown"` for all `capacity` bands. Healthy values (`below_advisory`, `l0_healthy`, `ample`, `available`, or `age_ms: 0`) are never fabricated when telemetry is absent.

## Frame ceiling and forbidden content

- Maximum encoded wire frame size: **16 KiB (`16384` bytes)**.
- Non-finite JSON numbers (`NaN`, `Infinity`, `-Infinity`) are rejected.
- Forbidden content: hostnames, IP or tailnet addresses, PIDs, filesystem paths, lease handles/IDs, `argv`, `env`, raw journals, and remote control fields (`command`, `action`, `rpc`, `freeze`, `kill`, `set_profile`).
- `resource-copd` binds zero INET/INET6 network sockets and emits zero discovery or mesh traffic by default. Network transport belongs solely to `meshd`.

# Local snapshot v1

`rcop snapshot --json` prints one schema v1 document on stdout and exits 0. The schema is [snapshot-v1.json](snapshot-v1.json). Conformance examples for local consumers (such as Ops Man):

- [examples/snapshot-fresh.json](examples/snapshot-fresh.json)
- [examples/snapshot-stale.json](examples/snapshot-stale.json)
- [examples/snapshot-expired.json](examples/snapshot-expired.json)
- [examples/snapshot-offline.json](examples/snapshot-offline.json)
- [examples/snapshot-truncated-journal.json](examples/snapshot-truncated-journal.json)
- [examples/full-history-1000-events.json](examples/full-history-1000-events.json) (separate 1,000-event full-history fixture, not a live journal export)

This document is the local read-only contract for Ops Man and later local consumers. It is not the NDU mesh summary. The pinned mesh frame from ndx-au/ndu revision `09d0941` (`protocol/examples/summary.json`, copied under [negative/ndu-mesh-summary-09d0941.json](negative/ndu-mesh-summary-09d0941.json)) is a different aggregate: `providers.resource-cop` carries only `age_ms` and `pressure`. That frame is rejected as a snapshot. Mesh export is P14.

## Required keys

`schema_version`, `availability`, `freshness`, `sample_age_ms`, `capabilities`, `pressure`, `capacity`, `admission`, and `journal`.

`availability` is `online` or `offline`. `freshness` is `fresh`, `stale`, `expired`, or `unknown`. `sample_age_ms` is an integer or null.

Missing observations are JSON null. They are not numeric zero, boolean false, or the label `normal`. A measured zero, such as no reserved bytes or a sample taken in the same millisecond, stays zero. Capability flags are booleans because each one is a real platform fact. False means the platform does not offer that mechanism.

Examples and live documents omit hostnames, addresses, PIDs, lease ids, paths, argv, environment, and raw journal bodies. Admission carries `decision`, reason codes, and `retry_ms` only. Capacity is counts and byte totals: build slots, the startup slot, lease count, reserved bytes, and available RAM and disk when a sample exists.

## Freshness

The bounds are the shipped 30-second observation mark and the pinned 60-second mesh expiry bound.

| `sample_age_ms` | `freshness` |
| --- | --- |
| null | `unknown` |
| 0 through 30000 | `fresh` |
| 30001 through 60000 | `stale` |
| greater than 60000 | `expired` |

An unreachable daemon is `availability: offline`, `freshness: unknown`, `sample_age_ms: null`, and null capabilities, pressure, capacity, admission, and journal. The command writes no files in that case.

## Journal coverage

The live ring capacity is 256. `journal.retained` is the intact records included in the export and is never 1000. When the sequence high-water is greater than the export, `truncated` is true and `omitted` is the number of events left out. The 1,000-event series is a separate full-history fixture, not this object. A snapshot read does not change leases, reservations, journal bytes, sample counters, or cleanup.

Platforms without the Linux ring report `journal: null` rather than an empty Linux journal.

## Exit codes

Every schema-valid document exits 0, including offline, stale, and expired. This command does not reuse `rcop budget` exit codes 2 or 3. Exit 1 means no document could be produced. Unusable arguments print:

```text
usage: rcop snapshot --json
example: rcop snapshot --json
https://github.com/ndx-au/resource-cop/wiki
```

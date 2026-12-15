# Ops Man P11 & NDU `1a5dc004c8489c1bc5ef3d9abee3db11901bd6a9` Passive Conformance Fixtures

These fixtures are self-contained in `docs/contracts/` so `resource-cop` builds, tests, and Ops Man P11 passive conformance checks run completely offline with zero sibling `ndu` checkout or private dependencies.

## Pinned upstream vector

- **Repository:** `ndx-au/ndu`
- **Revision:** `1a5dc004c8489c1bc5ef3d9abee3db11901bd6a9`
- **Pinned files:** `protocol/README.md`, `protocol/examples/summary.json` -> vendored at [examples/ndu-1a5dc004c-summary.json](examples/ndu-1a5dc004c-summary.json) (and cross-checked as a negative single-provider `resource-cop` payload in [negative/ndu-mesh-summary-09d0941.json](negative/ndu-mesh-summary-09d0941.json)).

## Pinned protocol parameters (`protocol/README.md`)

- **Frame ceiling:** `16384` bytes (`16 KiB`).
- **Sample interval:** `5000 ms` (`5 s`).
- **Stale threshold (mesh):** 3+ missed intervals (`age_ms >= 15000` at 5 s interval; `snapshot-v1` marks `30001..=60000 ms` as `stale`).
- **Expired threshold:** 12+ missed intervals (`age_ms > 60000` / `>= 60000` at 5 s interval; `snapshot-v1` marks `> 60000 ms` as `expired`).
- **Unavailable semantics:** Missing or offline metrics map to `null` (`age_ms: null`) and `"unknown"`, never `0` or `"normal"` / `"healthy"`.
- **Redaction & validation:** Reject unknown fields, unsupported major versions, non-finite numbers (`NaN`, `Infinity`), oversized (`> 16 KiB`) frames, hostnames, IP/tailnet addresses, paths, PIDs, lease handles, `argv`, `env`, journals, and remote control fields.

## Shared passive conformance fixture matrix (Ops Man P11)

| Case | `mesh-summary-v1` fixture | `snapshot-v1` fixture | Expected classification |
| --- | --- | --- | --- |
| Healthy / fresh | [examples/mesh-summary-healthy.json](examples/mesh-summary-healthy.json) | [examples/snapshot-fresh.json](examples/snapshot-fresh.json) | Valid; fresh `age_ms` |
| Pressured | [examples/mesh-summary-pressured.json](examples/mesh-summary-pressured.json) | — | Valid; `containment` / `l2_containment` |
| Stale (3+ missed intervals) | [examples/mesh-summary-stale.json](examples/mesh-summary-stale.json) | [examples/snapshot-stale.json](examples/snapshot-stale.json) | Valid; `age_ms >= 15000` / `freshness: "stale"` |
| Expired (12+ missed intervals) | [examples/mesh-summary-expired.json](examples/mesh-summary-expired.json) | [examples/snapshot-expired.json](examples/snapshot-expired.json) | Valid; `age_ms >= 60000` / `freshness: "expired"` |
| Unavailable (`unknown`/`null`) | [examples/mesh-summary-offline.json](examples/mesh-summary-offline.json) | [examples/snapshot-offline.json](examples/snapshot-offline.json) | Valid; `age_ms: null`, `"unknown"`, never `0` |
| Oversized (`> 16 KiB`) | [negative/mesh-summary-oversized.json](negative/mesh-summary-oversized.json) | — | Rejected (`FrameTooLarge`) |
| Malformed / non-finite | [negative/mesh-summary-non-finite.txt](negative/mesh-summary-non-finite.txt) | — | Rejected (`InvalidJson`) |
| Unsupported version | [negative/mesh-summary-unsupported-version.json](negative/mesh-summary-unsupported-version.json) | — | Rejected (`UnsupportedVersion`) |
| Fabricated `"normal"` | [negative/mesh-summary-fabricated-normal.json](negative/mesh-summary-fabricated-normal.json) | — | Rejected (`InvalidJson`) |
| Raw PID / path / lease | [negative/mesh-summary-raw-pid-path-lease.json](negative/mesh-summary-raw-pid-path-lease.json) | — | Rejected (`InvalidJson`) |
| Hostname / address | [negative/mesh-summary-hostname-address.json](negative/mesh-summary-hostname-address.json) | — | Rejected (`InvalidJson`) |
| Remote control field | [negative/mesh-summary-remote-control.json](negative/mesh-summary-remote-control.json) | — | Rejected (`InvalidJson`) |

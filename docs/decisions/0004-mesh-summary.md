# 0004 — Passive local mesh summary boundary

- **Status:** Accepted
- **Date:** 2026-12-15
- **Context:** Phase P14 (`M6 · NDU integration and public beta`)

## Decision

Keep the P14 mesh summary contract ([mesh-summary-v1.json](../contracts/mesh-summary-v1.json)) strictly separate from the local `snapshot-v1` contract ([snapshot-v1.json](../contracts/snapshot-v1.json)) defined in P13 ([0003-passive-snapshot.md](0003-passive-snapshot.md)).

1. **Aggregate-only allowlist:** `providers.resource-cop` exports only `age_ms`, aggregate `pressure`, `governor_level`, and coarse `capacity` bands (`ram`, `disk`, `build_slots`, `startup_slot`). Raw workload details, byte totals, paths, PIDs, lease handles, hostnames, IP/tailnet addresses, `argv`, `env`, journals, and remote control fields are excluded by schema (`additionalProperties: false`) and validated before transmission.
2. **Default-off opt-in:** Mesh participation is disabled by default in configuration and CLI flags (`--mesh` / `mesh.enabled = false`). Disabling or withdrawing stops export immediately.
3. **Zero network listeners in `resource-copd`:** `resource-copd` never opens INET/INET6 sockets, mDNS/DNS-SD discovery, or inbound network RPC. All network transport is owned by NDU `meshd`, which `resource-cop` talks to only over a local owner-only Unix domain socket when opted in.
4. **Governor independence:** The mesh adapter reads from the passive snapshot path (zero lease housekeeping, zero reservations, zero journal writes, zero sampling resets) and pushes coalesced latest-only frames (`<= 16 KiB`) on a decoupled worker with bounded 1-slot state so `meshd` absence, crashes, malformed responses, or backpressure never block or affect L0–L3 governance.
5. **Standalone pinned fixtures:** Until NDU P02 is published, P14 pins `ndx-au/ndu` revision `09d0941` envelope conventions and self-contained synthetic fixtures so builds and tests require no private dependencies or sibling `ndu` checkout.

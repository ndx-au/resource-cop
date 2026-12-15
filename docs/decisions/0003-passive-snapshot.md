# Passive local snapshot

Local consumers need a versioned read of governor state that does not participate in lease housekeeping. The NDU mesh summary pinned at ndx-au/ndu revision `09d0941` is a different aggregate and stays out of this contract until mesh export.

The snapshot therefore has its own schema. Freshness uses the existing 30-second observation mark and the pinned 60-second expiry bound: age at or below 30000 is fresh, 30001 through 60000 is stale, and older than 60000 is expired. A missing sample is unknown. An unreachable daemon is offline, with null platform fields instead of a fabricated healthy reading.

The live journal export stays capped at 256 records. Longer observed history sets an explicit truncation count. A 1,000-event series is a separate fixture and is not written into the ring. `rcop snapshot --json` exits 0 for every schema-valid document so callers do not confuse observation with budget admission.

The handler may explain admission and capacity from state it already holds. It does not reap, reserve, append, reset samples, clean up, or change the governor.

---
name: ndx-dev-full-auto
description: Enter goal mode and autonomously orchestrate subagents across an entire project roadmap by invoking ndx-compose-workslices, ndx-phase-exec, and ndx-verify-phase, aggressively advancing unblocked phases and workslices around unmet dependencies, capping generated phase-fix loops at 2 passes, and writing full-auto-exit.md with all unresolvable blockers at exit. Use when explicitly asked to run full-auto roadmap delivery end to end.
disable-model-invocation: true
---

# Autonomous full-roadmap delivery (`full-auto`)

Example invocation: `$ndx-dev-full-auto` or `$ndx-dev-full-auto from P01`. Resolve paths, git state, and the GitHub destination from the **project being delivered**, even when this skill is installed globally.

You act as the **autonomous coordinator**. Drive the entire repository roadmap as far as possible using fresh subagents running the NDX workflow skills (`ndx-compose-workslices`, `ndx-phase-exec`, `ndx-verify-phase`), taking aggressive initiative around unmet dependencies and external blockers, never stalling the run, and emitting `full-auto-exit.md` at completion.

## 1. Preflight and enter Goal Mode

1. **Verify project-root `ROADMAP.md`:** Confirm `ROADMAP.md` exists at the repository root and contains defined phases (`P00`, `P01`, ...). If `ROADMAP.md` is missing or contains no planned phases, **stop immediately** — do not invent a roadmap.
2. **Load authoritative context:** Read `AGENTS.md`, the PRD, `ROADMAP.md`, `ROADMAP.state.json` (if present), `docs/decisions/`, and recent `.progress/` entries. Confirm git remote, NDX Agent commit/signing identity (`agents@ndx.video`), and GitHub CLI identity (`ndx-agent` where configured; never use a personal account).
3. **Arm Goal Mode immediately:**
   - If the harness provides `CreateGoal` (per the `goal` skill), call `CreateGoal` **once** with a concrete objective covering full-roadmap traversal across all phases in `ROADMAP.md` using subagents (`ndx-compose-workslices` → `ndx-phase-exec` → `ndx-verify-phase`), aggressive initiative around blockers, the 2-pass cap on `phase-fix-Pxx.md`, final `ROADMAP.state.json` reconciliation, and writing `full-auto-exit.md`.
   - If `CreateGoal` is unavailable in the active harness, declare the durable full-auto objective explicitly in your run tracker and begin the first concrete unit of work in the same turn without pausing.
   - Never call `UpdateGoal(status="complete")` until every phase has been either cleared (`PHASE_CLEAN`) or exhausted with zero remaining actionable unblocked work, and `full-auto-exit.md` + `ROADMAP.state.json` + `.progress/` are written.

## 2. Per-phase subagent loop (strict 2-pass phase-fix cap)

Maintain a live coordinator ledger of every phase in `ROADMAP.md` (`PENDING`, `IN_PROGRESS`, `PHASE_CLEAN`, `PARTIAL`, `BLOCKED`) and every unresolvable blocker (`B01`, `B02`, ...). Always delegate phase work to subagents with crisp, self-contained briefs (repo path, target phase ID, full-auto mode flag, exact constraints, and required return summary).

For each pursued phase `<PHASE>`:

1. **Compose workslices (if `<PHASE>` has no mapped issues yet or needs reconciliation):**
   - Spawn a subagent instructed to execute `ndx-compose-workslices` for `<PHASE>` in `ROADMAP.md`.
   - Always compose **before** calling `ndx-phase-exec` so execution never stalls on an interactive compose prompt.
   - If a predecessor gate is unmet (due to earlier initiative skip), record the unmet gate explicitly as a documented caveat/blocker on affected slices rather than hiding it.
2. **Initial execution (`ndx-phase-exec`):**
   - Spawn an implementing subagent instructed to execute `ndx-phase-exec` for `<PHASE>` in full-auto mode: execute every slice whose real technical dependencies are satisfied, record full evidence and known-bad controls on GitHub issues, leave independent phase-exit review slices open for verification, keep blocked slices open with handover comments, and never stop waiting for human input.
   - Keep **one writer per branch/worktree**. Use separate worktrees (`share`/`branch`) only when running genuinely independent slices or phases concurrently, and integrate cleanly back into the integration branch before verification.
3. **Independent verification & bounded fix loop (max 2 fix passes on `phase-fix-<PHASE>.md`):**
   - **Verify Pass 1:** Spawn a **fresh, independent reviewer subagent** (never the implementing subagent) to run `ndx-verify-phase` for `<PHASE>`.
     - If `PHASE_CLEAN` → `phase-fix-<PHASE>.md` is absent/deleted and `<PHASE>` is complete. Move on.
     - If `NEEDS_FIXES` → `phase-fix-<PHASE>.md` has been generated.
   - **Fix Pass 1:** Spawn an implementing subagent running `ndx-phase-exec` for `<PHASE>` to resolve all open `[ ] Fnn` items in `phase-fix-<PHASE>.md`, then spawn a **fresh reviewer subagent** running `ndx-verify-phase` (Verify Pass 2).
     - If `PHASE_CLEAN` → move on.
   - **Fix Pass 2 (final fix pass under full-auto):** If `NEEDS_FIXES` remains, spawn an implementing subagent running `ndx-phase-exec` for `<PHASE>` for a second fix pass, then spawn a **fresh reviewer subagent** running `ndx-verify-phase` (Verify Pass 3 — check-only verdict).
     - If `PHASE_CLEAN` → move on.
     - If **still `NEEDS_FIXES`** after 2 fix passes: **STOP iterating on `<PHASE>` immediately** (no Fix Pass 3). Retain `phase-fix-<PHASE>.md` at the repo root, keep affected GitHub issues open, record every remaining open finding as a blocker (`Fix cap exceeded (2 passes)`) in the coordinator ledger, mark `<PHASE>` as `PARTIAL` (or `BLOCKED`), and **move on aggressively with initiative**.

## 3. Aggressive initiative around unmet dependencies

Do **not** stop the run when a slice, gate, or phase hits a blocker. Act aggressively to maximize real, verified forward progress across the **entire** roadmap:

1. **Classify each blocker instead of treating it as a global stop:**
   - **External qualification / environment / credentials / hardware blocker** (for example: macOS/Windows runner unavailable on a Linux host, GUI display missing on a headless runner, external release download/harness missing, human approval or secret needed): does **not** block pure-code, library, CLI, daemon, API, MCP, test, fixture, ADR, or documentation slices in later phases.
   - **Partial phase failure after 2 fix passes** (for example: a performance threshold or secondary edge case remains open while core contracts/APIs compile and pass tests): downstream phases that rely only on the working contracts can proceed; keep the failing upstream slice/gate open.
   - **Hard compile/contract blocker:** Skip only slices that genuinely cannot compile or run without the missing artifact; immediately scan for independent slices in the same phase AND later phases that do not depend on the broken piece.
2. **Scan forward aggressively across all remaining phases:**
   - Inspect every later phase in `ROADMAP.md`. If a later phase has meaningful, independently verifiable work (even if an earlier phase is `PARTIAL` or `BLOCKED`), compose its workslices (`ndx-compose-workslices`), execute every technically unblocked slice (`ndx-phase-exec`), and run independent verification (`ndx-verify-phase`, obeying the 2-pass fix cap).
   - Where helpful, build clean interfaces, fakes/mocks, unit/integration test harnesses, CLI/daemon/MCP layers, companion skills, packaging scripts, or ADRs so human follow-up only has to resolve the truly external/unresolvable blockers.
   - Re-evaluate earlier blocked slices whenever later landed work resolves an internal dependency (without exceeding the 2-pass fix cap per phase).
3. **Non-negotiable integrity guardrails (initiative never means cheating):**
   - Never close an unverified GitHub issue, fabricate evidence, skip/weaken lints or known-bad controls, commit unsigned, bypass access/permission checks, or switch away from `ndx-agent`.
   - Never mark an incomplete phase `complete: true` in `ROADMAP.state.json` or delete a `phase-fix-<PHASE>.md` that still has open findings or unclosed issues.
   - Stop only when **every** phase in `ROADMAP.md` is either `PHASE_CLEAN` or has zero remaining unblocked, verifiable workslice actions left to pursue.

## 4. Write `full-auto-exit.md` and finalize

When the roadmap has been fully exhausted:

1. Refresh `ROADMAP.state.json` from a complete live fetch of all mapped issues across all phases.
2. Write **`full-auto-exit.md`** at the repository root containing every unresolvable blocker, deferred item, and resume instruction:

```markdown
# Full-Auto Exit Report

- **Repository:** `<owner/repo>` (`<branch>`)
- **Started UTC:** YYYY-MM-DDTHH:MM:SSZ · **Finished UTC:** YYYY-MM-DDTHH:MM:SSZ
- **Start revision:** `<sha>` · **End revision:** `<sha>`
- **Overall outcome:** `ALL_CLEAN` | `PARTIAL_WITH_BLOCKERS`
- **Phases:** `<clean>` clean · `<partial>` partial · `<blocked>` blocked · `<unplanned>` unplanned

## Phase outcome matrix

| Phase | Milestone | Status | Fix passes used | Slices closed / total | Retained fix ledger | Notes |
| --- | --- | --- | --- | --- | --- | --- |
| `P00` | `M0` | `PHASE_CLEAN` | 0 | 5 / 5 | *(deleted)* | ... |
| `P01` | `M0` | `PARTIAL` | 2 (cap) | 4 / 6 | `phase-fix-P01.md` | ... |

## Unresolvable blockers & deferred items

- **B01** (`External qualification` | `Permissions/Credentials` | `Fix cap exceeded (2 passes)` | `Environment/Hardware` | `Upstream/Dependency`)
  - **Scope:** `<PHASE>` · Slices/Issues: `<PHASE>-Snn` (`#N`)
  - **Details:** Exact failure, missing access, or remaining `phase-fix-<PHASE>.md` finding IDs (`F01`, ...).
  - **Work completed around it (initiative):** What downstream/sibling work was completed despite this blocker.
  - **Action required to unblock:** Concrete human or follow-up steps.

## Retained `phase-fix-Pxx.md` files

- List every retained `phase-fix-<PHASE>.md` file (or `None — all phases clean.`).

## Recommended resume order

1. Ordered, actionable steps to resolve blockers and close remaining phases.
```

3. Append **one** `.progress/` entry summarizing the full-auto run (commits, phases cleared, initiative progress, and reference to `full-auto-exit.md`).
4. Publish tracked commits (`ROADMAP.state.json`, `.progress/`, and `full-auto-exit.md` if tracked per repo policy) with verified NDX Agent identity and SSH signature.
5. If goal mode was armed via `CreateGoal`, call `UpdateGoal` with status `"complete"` only after verifying `full-auto-exit.md`, `ROADMAP.state.json`, and the `.progress/` entry are on disk and accurate.
6. Present a concise final summary citing `full-auto-exit.md`, phases cleared vs partial/blocked, and the top unblocking action for the user.

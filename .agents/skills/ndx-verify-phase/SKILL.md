---
name: ndx-verify-phase
description: Independently verify another agent's completed workslice execution for a roadmap phase, iterate a phase-fix-Pxx.md defect ledger across review passes, and delete phase-fix-Pxx.md once every finding and phase issue is fixed and closed. Use after an agent finishes executing workslices in a named phase or when re-checking fixes before phase exit.
---

# Verify a completed roadmap phase

Example invocation: `$ndx-verify-phase P00` or `$ndx-verify-phase P03 in docs/ROADMAP.md`. Resolve paths, git state, and the GitHub destination from the **project being verified**, even when this skill is installed globally.

This skill audits another agent's implementation independently. Do **not** silently patch production code during verification; record defects in `phase-fix-<PHASE>.md` and on the owning GitHub issues so the implementing agent fixes them cleanly, then re-run this skill on the next pass until the phase is clean.

## 1. Establish the verification baseline

1. Read the project's `AGENTS.md`, authoritative PRD, requested roadmap (default `ROADMAP.md`), exact `<PHASE>` definition (for example `P00`, `P03`), relevant `docs/decisions/` ADRs, recent `.progress/` entries, and `ROADMAP.state.json` if present. If the roadmap or phase definition is missing or ambiguous, stop and report the missing input.
2. Inspect git state (`branch`, `HEAD` SHA, uncommitted or untracked paths, remote sync, and commit author/committer/signature compliance). Record the exact reviewed revision. Flag dirty working trees or unpushed commits as findings if the executor claimed completion.
3. Resolve the destination GitHub repository and verify `gh` identity (for NDX repos, confirm `ndx-agent` via `gh auth status` / `gh api user --jq .login` and never fall back to a personal account). Perform a complete live fetch of every mapped `<PHASE>-Snn` issue (state, state reason, updated timestamp, body, and full comments) plus open/closed issues matching `<PHASE>` to catch duplicates, unmapped work, or regressions.
4. Check for an existing `phase-fix-<PHASE>.md` at the repository root:
   - If absent, start **Pass 1**.
   - If present, increment the pass number and carry forward every existing finding ID (`F01`, `F02`, ...). Re-verify every previously open finding against the current revision; never drop or mark a finding fixed without fresh observed evidence. Re-spot-check previously fixed findings if touched by later commits.

## 2. Independently audit code, evidence, and phase gates

Never trust prior agent claims, summaries, or closed issue states without reproducing them at the reviewed revision.

1. **Diff & requirement audit:** Inspect commits and code against the PRD, `<PHASE>` scope/exclusions, `AGENTS.md` invariants (architecture boundaries, lint/safety/security guardrails, ADRs), and acceptance criteria. Look specifically for stubbed logic, weakened assertions, skipped error paths, silent fallbacks, or leftover scratch artifacts.
2. **Clean-room build, lint & test run:** Run the project's formatter, linter, build, and test suites at the reviewed revision through the normal user or system entry point using isolated test directories/config where applicable.
3. **Slice-by-slice acceptance & evidence check:** For every `<PHASE>-Snn` slice:
   - Exercise each acceptance criterion directly, including failure, recovery, and regression paths.
   - Verify the GitHub issue records tested revision, environment, inputs, exact commands/steps, expected vs observed results, and artifact links. Flag closures lacking evidence, closures as `not_planned`, stale tested revisions (code changed after tests ran), or unmet prerequisites.
4. **Phase exit gates & known-bad controls:** For every decisive gate check:
   - Re-run the passing case and challenge fixtures, edge cases, and thresholds (and workload/measurement scope for quantitative claims).
   - Run a plausible **known-bad control** (in an isolated scratch copy/tempdir, or cleanly reverted before finishing) and confirm the check actually fails on the seeded defect. Record expected vs observed failure alongside the passing case.

## 3. Iterate `phase-fix-<PHASE>.md` or finalize cleanup

### Case A — Any defect, missing evidence, open/reopened slice, or failed gate remains (`NEEDS_FIXES`)

1. **Reconcile GitHub issues:** Reopen any prematurely closed or regressed `<PHASE>-Snn` issue and post concrete reproduction steps, reviewed commit SHA, expected vs observed output, logs, and impact. Comment on still-open slices with any new findings. Keep broken slices open.
2. **Create or update `phase-fix-<PHASE>.md`** at the repository root using this structure (preserve stable `Fnn` IDs across passes):

```markdown
# Phase Fix Ledger — <PHASE>

- **Phase:** `<PHASE>` — <Phase Title>
- **Pass:** <N>
- **Reviewed UTC:** YYYY-MM-DDTHH:MM:SSZ
- **Reviewed revision:** `<full-sha>` (`<branch>`)
- **Verdict:** `NEEDS_FIXES`
- **Summary:** <open> open · <fixed> verified fixed · <regressed> regressed

## Slice audit

| Slice | Issue | GitHub state | Tested rev | Status | Notes |
| --- | --- | --- | --- | --- | --- |
| `<PHASE>-S01` | `#N` | OPEN / CLOSED | `<sha>` | PASS / FAIL | ... |

## Open findings

- [ ] **F01** (`Blocker|Major|Minor`) — **Slice:** `<PHASE>-Snn` (`#N`) · **Ref:** `path:line` or Gate name
  - **First seen:** Pass `<k>` (`<sha>`) · **Last checked:** Pass `<N>` (`<sha>`)
  - **Defect:** What fails or violates requirements/evidence.
  - **Reproduce:** Exact command or steps.
  - **Expected vs observed:** Expected behavior vs actual output/log excerpt.
  - **Required to close:** Concrete fix and verification proof needed.

## Verified fixed (awaiting full phase clearance)

- [x] **F02** — Verified fixed in Pass `<N>` at `<sha>` (brief evidence).

## Exit gate & known-bad control log (Pass `<N>`)

| Gate | Passing check | Known-bad control | Expected vs observed failure | Result |
| --- | --- | --- | --- | --- |
| Gate 1 | ... | ... | ... | PASS / FAIL |
```

3. **Refresh `ROADMAP.state.json`** (if maintained by the repo) from a complete live fetch of all mapped issues so reopened or blocked slices are captured accurately. Retain the last successful snapshot if fetch is incomplete.

### Case B — Zero open findings AND every `<PHASE>` slice and exit gate is verified and closed (`PHASE_CLEAN`)

All of the following must hold at the reviewed revision before clearing the phase:
- Every finding in `phase-fix-<PHASE>.md` (if any existed) is independently verified fixed with zero regressions.
- Every `<PHASE>-Snn` slice has complete acceptance evidence at the final revision and is closed as `completed` (post the independent gate-verification comment and close verified slice/gate issues as `completed` when complete and authorized).
- Every decisive exit gate and known-bad control passed on independent reproduction, and all required ADRs/docs match shipped code.

When all conditions hold:

1. **Refresh `ROADMAP.state.json`** from a complete live fetch confirming zero anomalies and `<PHASE>` complete.
2. **Delete `phase-fix-<PHASE>.md`** (`git rm -f phase-fix-<PHASE>.md` if tracked, otherwise `rm -f phase-fix-<PHASE>.md`). Do not retain it once the phase is clean — durable history belongs in `.progress/` and GitHub issues.
3. **Append one `.progress/` entry** following `.progress/README.md` (milestone prefix `M###.###.` for roadmap work) summarizing the verification passes, findings resolved, reviewed commit SHA, gate/known-bad control outcomes, and deletion of `phase-fix-<PHASE>.md`.
4. Commit and publish derived state, `phase-fix-<PHASE>.md` removal (if tracked), and the `.progress/` entry according to the repository's commit/signing and branch policy.

## 4. Handoff report

Always conclude with:
- Pass number, reviewed revision, and verdict (`NEEDS_FIXES` or `PHASE_CLEAN`).
- Counts of open, newly opened, verified-fixed, and regressed findings.
- Issues commented on, reopened, or closed (with URLs).
- `phase-fix-<PHASE>.md` status (created/updated path vs deleted on clean exit) and `ROADMAP.state.json` status.
- Exact next action: either direct the implementing agent to resolve every open `[ ] Fnn` item in `phase-fix-<PHASE>.md` and re-invoke `$ndx-verify-phase <PHASE>`, or hand off to the next phase-entry step.

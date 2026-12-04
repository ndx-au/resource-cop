---
name: ndx-dev-overhaul
description: Normalize a legacy repository via ndx-dev-normalize, conduct a comprehensive technical and competitive viability audit (required fixes, opinionated build-vs-adopt external product research, domain improvement opportunities, gaps, and low-hanging fruit), record docs/overhaul-audit.md and dotProgress, and ask whether to generate a new ROADMAP.md or update the existing roadmap. Use only when explicitly asked to overhaul, audit, modernize, or reassess an existing project.
---

# Audit and overhaul an existing repository

Example invocation: `$ndx-dev-overhaul`. Resolve paths, git state, and target repository details from the **project being overhauled**, even when this skill is installed globally.

Do **not** blindly polish or rewrite a legacy codebase before questioning whether it deserves investment and where the real leverage lives. Be direct, evidence-backed, and opinionated.

## 1. Run `ndx-dev-normalize` first

1. Execute the full **`ndx-dev-normalize`** skill on the target repository first (checking `ndx-au/ndx-dev-template` for updates, removing competing context-engineering frameworks while preserving project facts, installing `ndx-au/dotProgress`, ensuring all NDX skills are available globally or locally, and verifying agent adoption).
2. If normalization stops on an upstream/access blocker, surface that blocker to the user before continuing.

## 2. Comprehensive technical and codebase audit

Inspect the actual repository thoroughly — read code, configs, CI, git history, issues, PRD/README, and run read-only/isolated diagnostic checks:

1. **Build, lint & test health:** Run the project's existing build, formatter, linter, and test suite (using isolated temp/config dirs so host state is never mutated). Record exact pass/fail status, compiler/linter warnings, skipped tests, and flaky or missing coverage.
2. **Defects & technical debt:** Identify concrete bugs, broken entry points, bitrotted or vulnerable dependencies, security/secret-handling issues, unsafe error handling/panics, concurrency or data-integrity risks, dead code, and ops/deployment/CI hazards.
3. **Architecture & maintainability:** Assess modularity, coupling, undocumented assumptions, missing ADRs, and alignment between what the README/PRD claims and what the code actually does.
4. **Evidence rule:** Every fix finding must cite concrete `path:line` references, command output, or observed behavior — no generic hand-waving.

## 3. External research and opinionated viability critique

Step outside the repo and evaluate the project honestly against the wider ecosystem:

1. **Define the true functional domain:** State in 1–2 sentences what job this project actually does and for whom.
2. **Research external products and peers** (using web search and/or GitHub search when network access is available; if offline, state explicitly that external research could not be performed live rather than guessing):
   - **Build vs adopt / replace:** Check whether an existing open-source, self-hosted, or commercial product already solves the same problem significantly better (compare maturity, maintenance velocity, feature depth, licensing/cost, privacy/local-first fit, NDX integration fit, and migration effort).
   - **If a clearly superior external tool exists:** Say so bluntly. Recommend adopting, wrapping, or retiring/archiving (`NDX_REPO_STATUS: archived`) instead of sinking engineering effort into rebuilding a worse wheel — unless a concrete differentiator justifies continuing.
   - **If continuing is viable:** Document specific **opportunities for improvement** inspired by what leading products in the same functional domain do well (workflows, architecture patterns, integrations, ergonomics, performance, agent/API readiness).
3. **Identify gaps & low-hanging fruit:**
   - **Capability & quality gaps:** Missing features, reliability/observability/security holes, or UX/DX friction separating the current repo from a genuinely strong product.
   - **Low-hanging fruit:** Rank the top high-impact, low-effort improvements (quick wins that deliver disproportionate value first).

## 4. Publish the audit report and record `dotProgress`

1. Write (or update) **`docs/overhaul-audit.md`** at the audited revision using this structure:

```markdown
# Project Overhaul Audit — <Project Name>

- **Audited UTC:** YYYY-MM-DDTHH:MM:SSZ · **Revision:** `<sha>` (`<branch>`)
- **Viability verdict:** `Build & Invest` | `Pivot / Narrow Scope` | `Wrap / Integrate External Tool` | `Replace / Archive`

## Executive critique
Candid, opinionated assessment of viability, core differentiator (or lack thereof), and recommended direction.

## Required fixes (prioritized)
- **Blocker / Major / Minor** items with `path:line`, observed failure/risk, and concrete fix.

## Viability & external ecosystem research
- Comparison against leading external/open-source alternatives (table + honest build-vs-adopt recommendation).
- Opportunities for improvement drawn from peers in the same functional domain (with source URLs where researched).

## Capability & quality gaps
- Prioritized gaps across functionality, architecture, reliability, security, testing, UX/DX, and ops/CI.

## Low-hanging fruit (highest ROI first)
1. Concrete quick win — effort, expected impact, affected area.

## Proposed upgrade themes (for roadmap planning)
- Logical milestone/phase groupings if the user chooses to invest.
```

2. Append one General `dotProgress` entry (`.progress/general/G######.overhaul-audit.md`) linking `docs/overhaul-audit.md` and summarizing the verdict, key required fixes, external research outcome, and top low-hanging fruit.

## 5. Ask the user before touching the roadmap

**Stop before modifying `ROADMAP.md` or opening GitHub issues.** Present a crisp summary of the verdict, top required fixes, external-product findings, gaps, and low-hanging fruit, and ask the user explicitly:

- Would you like to **generate a new `ROADMAP.md`**, **update the existing `ROADMAP.md`** to implement these fixes and upgrades, or **hold / adopt an external alternative / archive**?

### If the user chooses to generate or update `ROADMAP.md`

1. **Generate new roadmap:** Replace the scaffold (or retired plan) with Milestones (`M0`, `M1`, ...), Phases starting at `P00`, PRD/audit traceability, exclusions, measurable integrated exit gates with **known-bad controls**, and external qualification points per `AGENTS.md`.
2. **Update existing roadmap:** Preserve existing phase IDs, history, and live issue mappings per `AGENTS.md`; document scope changes, rationale, and new/refined upgrade phases cleanly.
3. Update `README.md` / `PRD.md` only if agreed and needed to keep project intent aligned, append a `dotProgress` entry for the roadmap update, and hand off cleanly to `ndx-compose-workslices` (or `ndx-dev-full-auto` if explicitly requested).

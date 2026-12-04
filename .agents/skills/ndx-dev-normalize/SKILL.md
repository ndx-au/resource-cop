---
name: ndx-dev-normalize
description: Normalize a legacy repository onto the ndx-dev workflow from ndx-au/ndx-dev-template and ndx-au/dotProgress. Checks ndx-au/ndx-dev-template for upstream updates, strips competing context-engineering frameworks while preserving project facts, installs dotProgress and template scaffolding, downloads missing NDX skills into the repo if not globally installed, and confirms agent adoption. Use when onboarding or migrating an existing project to the NDX development framework.
---

# Normalize a legacy repository to `ndx-dev`

Example invocation: `$ndx-dev-normalize`. Resolve paths, git state, and target repository details from the **project being normalized**, even when this skill is installed globally.

Authoritative upstream sources:
- Template repository: `ndx-au/ndx-dev-template` (`https://github.com/ndx-au/ndx-dev-template`, default branch `main`)
- Progress log spec (bundled in template): `ndx-au/dotProgress` (`https://github.com/ndx-au/dotProgress`)

## 1. Check `ndx-au/ndx-dev-template` for upstream updates (mandatory)

Before changing any file in the target repository:

1. Verify `gh` / git identity (for NDX environments, confirm `ndx-agent` and never fall back to a personal account).
2. Query the latest commit on `ndx-au/ndx-dev-template` (`main`), for example via `gh api repos/ndx-au/ndx-dev-template/commits/main` or `git ls-remote https://github.com/ndx-au/ndx-dev-template.git refs/heads/main`.
3. Fetch the latest upstream template into a temporary directory (or fast-forward a local mirror only if the user owns it; prefer a clean shallow temp clone `git clone --depth 1 https://github.com/ndx-au/ndx-dev-template.git <tmp>` so no sibling checkout is disturbed). Record the exact template commit SHA and `dotProgress` upstream revision referenced by the template.
4. If GitHub is unreachable, **stop and report** that upstream update verification failed rather than silently normalizing from stale files (proceed with a local fallback only on explicit user approval).

## 2. Inventory and strip competing context-engineering frameworks

Search the target repository for existing agent rules, prompt scaffolds, and competing context-engineering / task-management frameworks:

- Agent entrypoints & IDE rules: `AGENTS.md`, `CLAUDE.md`, `GEMINI.md`, `CODEX.md`, `.cursorrules`, `.windsurfrules`, `.clinerules`, `.github/copilot-instructions.md`, `.github/instructions/**`.
- Harness directories: `.cursor/rules/`, `.cursor/commands/`, `.claude/rules/`, `.claude/commands/`, `.claude/skills/`, `.agents/`, `.codex/`, `.gemini/`, `.opencode/`.
- Competing workflow / memory scaffolds: BMAD (`.bmad*`), Spec-Kit (`.specify/`), OpenSpec (`openspec/`), Taskmaster (`.taskmaster/`), Beads (`.beads/`), Conductor, Superpowers, `.ai/`, `docs/ai/`, or custom `MEMORY.md` / `CONTEXT.md` / `PLAN.md` / `PROGRESS.md` / `WORKFLOW.md` / `AGENT_NOTES.md` process files, plus GitHub issue templates that conflict with `workslice.md`.

**Preserve real product knowledge before deleting anything:**

1. Extract genuine **project-specific technical facts** from legacy files before removing competing directives: architecture boundaries, tech stack, build/test/lint commands, environment/deploy footguns, security invariants, `NDX_REPO_STATUS` markers, ADRs (`docs/decisions/`), and product requirements (`PRD.md` or equivalent).
2. Remove competing context-engineering workflow directives, duplicate harness rule files, and obsolete agent memory/task-tracker files so agents receive **one** unambiguous process authority (`AGENTS.md`).
3. Never delete product source code, real ADRs, user documentation, or existing committed `.progress/` entries. If an obsolete planning/changelog file holds useful project history, distill key facts into the normalization `dotProgress` entry before removing the obsolete scaffold.

## 3. Install `ndx-dev` and `ndx-au/dotProgress` from latest template

Copy canonical template assets from the verified `ndx-au/ndx-dev-template` revision:

1. **`AGENTS.md`:** Replace competing workflow rules with the latest template `AGENTS.md`. Merge preserved project-specific technical standards (build/test/lint commands, architecture/security invariants, host/deploy facts) into a clearly scoped project section. Preserve any `NDX_REPO_STATUS:` marker line directly beneath the H1 if present.
2. **Harness pointer cleanup:** Remove competing `CLAUDE.md` / `.cursorrules` / `GEMINI.md` / `.github/copilot-instructions.md` process rules. Only keep a 1-line pointer (`Follow AGENTS.md at the repository root.`) if project tooling strictly requires that filename.
3. **`dotProgress` (`ndx-au/dotProgress`):**
   - Install `.progress/README.md`, `.progress/LICENSE`, `.progress/milestone/.gitkeep`, `.progress/general/.gitkeep`, `.progress/fixes/.gitkeep`.
   - Install `.claude/rules/dotprogress.md` and `.claude/skills/dotprogress/SKILL.md`.
   - Confirm `.progress/` is **not** ignored in `.gitignore`.
   - If `.progress/` already has committed entries, leave every existing entry untouched (immutable) and continue its highest counter.
4. **GitHub templates & CI:**
   - Install `.github/ISSUE_TEMPLATE/workslice.md`.
   - Preserve existing working CI workflows; install `.github/workflows/ci.yml` only if no conflicting `ci.yml` exists (defaulting to ephemeral GitHub-hosted runners such as `ubuntu-latest`; private repositories opting into private or self-hosted runners configure them separately).
5. **Roadmap & README alignment:**
   - If no `ROADMAP.md` exists, copy the template `ROADMAP.md` scaffold. If an existing `ROADMAP.md` exists, preserve its real product content and report any gaps against the Milestone → Phase (`P00`+) → Workslice (`Pnn-Snn`) structure.
   - Ensure `README.md` links to `AGENTS.md`, `ROADMAP.md`, `.progress/README.md`, and preserves the `dotProgress` upstream MIT attribution notice.

## 4. Verify global skills or install missing skills into the project

List every skill directory present under `<latest-template>/.agents/skills/` (for example `ndx-compose-workslices`, `ndx-phase-exec`, `ndx-verify-phase`, `ndx-dev-full-auto`, `ndx-dev-normalize`, `ndx-dev-overhaul`, plus any newer upstream skills):

1. Check global user-profile / active-harness skill locations (`~/.agents/skills`, `~/.codex/skills`, `~/.claude/skills`, `~/.cursor/skills`, `~/.gemini/skills`, `~/.gemini/antigravity-cli/skills`).
2. For any skill **not** installed globally (or already tracked locally under `.agents/skills/` in the target repo), copy the latest upstream version from `<latest-template>/.agents/skills/<skill>/` into `<repo>/.agents/skills/<skill>/`.
3. Record clearly in the final report which skills are satisfied globally vs installed locally in `.agents/skills/`.

## 5. Confirm agent adoption and log `dotProgress`

Run an explicit verification pass before finishing:

1. **Zero-conflict check:** Confirm no competing context-engineering rules or legacy harness directives remain in the tree.
2. **Completeness check:** Verify `AGENTS.md`, `.progress/README.md`, `.progress/LICENSE`, `.claude/rules/dotprogress.md`, `.claude/skills/dotprogress/SKILL.md`, `.github/ISSUE_TEMPLATE/workslice.md`, `ROADMAP.md`, and all relative markdown links resolve cleanly, and `git check-ignore .progress/` returns no match.
3. **Skill resolution check:** Confirm every template workflow skill has a readable `SKILL.md` either globally or under `.agents/skills/`.
4. **Adoption sanity check:** Verify that a fresh agent reading `README.md` → `AGENTS.md` → `ROADMAP.md` → `.progress/README.md` receives one coherent workflow with zero contradictory instructions.
5. **Record one `dotProgress` General entry:** Scan `.progress/general/G*.md` and append the next `G######.normalize-ndx-dev-workflow.md` recording the exact `ndx-au/ndx-dev-template` SHA, removed frameworks/files, preserved project facts, global vs repo-local skill coverage, and adoption check results.

Report the upstream template SHA, removed directives, preserved facts, `dotProgress` + skill installation status, adoption verification outcome, and next step (commit/publish per repo policy or proceed to `ndx-dev-overhaul` / roadmap planning).

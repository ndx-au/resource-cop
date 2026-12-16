# Resource Cop provenance for the NDU import

The Resource Cop maintainer directed the first-party change from Apache-2.0 to MIT
on 16 December 2026. The root [LICENSE](../LICENSE) and the inherited Cargo
workspace declaration record the change for the current tree. Preserve separately
attributed materials and their original notices when importing this tree.

The historical inventory baseline is signed Resource Cop revision [`de4fc92b0fe75b153540190d04fcb27dc721d8a6`](https://github.com/ndx-au/resource-cop/commit/de4fc92b0fe75b153540190d04fcb27dc721d8a6). The NDU migration rehearsal and independent review established the source and notice verification steps for importing Resource Cop. [NDU review](https://github.com/ndx-au/ndu/issues/79#issuecomment-7753128412)

## Findings at the baseline

| Review group | Tracked paths | Evidence to carry forward |
|---|---:|---|
| Project origin review | 230 | All nine crate manifests inherit the workspace's Apache-2.0 declaration. Workspace bootstrapping introduced that declaration in `e3ea746`. Source, service units, packaging, tests, docs, roadmap, and project history need scope-specific review. |
| Workflow template review | 11 | Six contributor skills, four GitHub files, and `AGENTS.md`. Core workflow files entered in `496c1f4`. The normalization skill points to `ndx-dev-template`. Establish the upstream revision and licensing for files retained or adopted from that template. |
| dotProgress materials | 4 | `.progress/LICENSE`, `.progress/README.md`, `.claude/rules/dotprogress.md`, and its optional Claude skill. The repository README attributes the bundle to upstream `64c6d08` and scopes the MIT notice to those materials. Sort project-authored progress entries separately. Preserve the existing notice with covered files. |
| NDU vector and attribution | 3 | The positive JSON vector is byte-identical to `protocol/examples/summary.json` at NDU `1a5dc004c8489c1bc5ef3d9abee3db11901bd6a9`, whose root MIT notice names NDX. The cross-checked negative vector and conformance guide also require attribution and scope review. [Fixture origins](contracts/ops-man-p11-conformance.md) |
| Dependency resolution | 1 | `Cargo.lock` resolves nine workspace packages and 434 registry package records. Use the lockfile to audit licenses and notices for each redistributed artifact and target. A registry source entry identifies a package origin, without conveying license terms. |

The tree contains 249 regular files and one tracked license text, at `.progress/LICENSE`. Git history through the pin identifies two apparent author identities. The initial commit adds only `.gitignore` and `README.md`. Later history attributes most commits to the shared NDX Agent identity. Commit authors, signatures, and repository metadata support attribution and integrity checks. Identifying who can authorize licensing for each imported file requires separate evidence. Review generated or agent-assisted contributions with the responsible owners as part of that confirmation.

## Reproduce the inventory

Run from a complete Resource Cop Git checkout with Python 3.11 or later. It reads Git objects at the requested revision and prints deterministic JSON. It performs no builds, dependency fetches, or working tree writes.

```sh
python3 scripts/provenance-inventory.py de4fc92b0fe75b153540190d04fcb27dc721d8a6
```

The output includes all path/object pairs, per-path oldest and latest followed commit candidates, review groups, notice paths, workspace/member license declarations and lockfile source counts. Review groups flag paths for investigation. Git rename following is heuristic and does not establish the origins of text copied from another file or repository. Follow suspicious copies, generated files and adaptations against their source revisions manually. Use a private contact ledger for author and rights-holder details. Verify the pin and inspect author history separately:

```sh
git verify-commit de4fc92b0fe75b153540190d04fcb27dc721d8a6
git shortlog -s de4fc92b0fe75b153540190d04fcb27dc721d8a6
```

## Carry forward in the NDU import

1. Pin the signed MIT revision. Preserve the root license, attribution for the NDU fixtures,
   and the scoped dotProgress license with its covered files.
2. Retain workflow and template provenance for imported files. Keep notices for vendored
   materials and redistributed dependencies according to each distribution target.
3. Compare the imported tree and notices against the signed pin. Rerun workspace
   tests, standalone package checks, and the rollback rehearsal at the integrated revision.

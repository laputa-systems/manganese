# Manganese vacation archive, 2026-12-03

The default branch has the resume instructions in docs/roadmap.md. This branch holds individually reviewed scratch probes, selected observations and sanitized historical test results. Some scripts depend on old harnesses. The original runs are historical evidence. The lifecycle callback compiled and its Hydrogen event order was captured; the new Blink callback has no runtime qualification.

Restore a specific file with `git show origin/archive/manganese-scratch:PATH > DESTINATION`. To extract all reviewed scratch from the repository root, run `git archive origin/archive/manganese-scratch .work | tar -x`. These operations are optional for the first resume gate.

| Vacation item | Size at inventory | Disposition |
|---|---:|---|
| Primary scratch | 111.8 GiB allocated | Build products, extracted tools, fixture runs, diagnostic data and unique intermediate files. Large subtrees appear in inventory/large-subtrees.tsv. Keep unidentified and sensitive records privately until classified or deliberately released. |
| Lane checkouts and their scratch | 39.5 GiB allocated | Source tips are on origin. Retire after their live users have exited and recoverable artifacts are secured. Historical exact Blink binaries/maps have no independently verified object manifest. |
| Oracle | 726 MiB allocated | The checkout and build inputs follow oracle/source-oracle. The exported 204,353,520-byte archive differs from the frozen Hydrogen input. Preserve that export with its adjacent receipt and test report. |
| Worker bridge | 31 MiB allocated | Former session journals and ownership records can include private input. Keep private or discard explicitly. |
| Closeout state and lock | Small | Operational guard data. Retire after removing registered worktrees. |
| Branches and stash | See inventory/branches.tsv | All inventoried refs were pushed. The stash on lane/r1d-auto-attach is at archive/manganese-auto-attach-stash, base 5e45290, 120 insertions and three deletions in the CDP handler, registry and protocol routing. Leave the stash in place. |
| Process users | No separate size | SQLite fuzz and the stopped acceptance driver, the raster link and suspended watchdog, nested V8 CTRS, source probe clients and profile handoff containers may still hold inputs. Check live state before retiring any checkout. Shared kache and unrelated containers need independent ownership checks. |

inventory/retired.tsv gives the tips retired during preparation. inventory/large-evidence.tsv records the exact size and digest of five Blink hosts, their five linker maps and the exported oracle archive; at inventory time these digests were absent from the default local artifact store. Raw browser profiles, certificates, keys, cookies, session transcripts and unrestricted diagnostic logs are excluded from Git. The full scratch allocation was about 152 GiB; hard links, open files and shared caches affect actual reclamation.

Rebuild commands are on the default branch and the parked engine/raster branches. A fresh rebuild and full acceptance were not run for vacation.

## Additional private data identified before deletion

The 12.8 GiB registry state in primary scratch contains manifests and references for multiple projects. The 12.7 GiB cache has the same set of 89,100 blob names. Publication of the complete state and byte equality of every cache entry have not been verified. Preserve the state privately outside the clone, and keep the cache unless byte comparison proves it redundant. Never import registry state or credentials into this Git archive.

An estimated 15.1 GiB of DevTools fixture runs, 8.8 GiB across both profile handoff trees, 2.9 GiB of raw service-bind captures and 2.9 GiB of earlier winddown evidence include exact records and potentially private browser data. Preserve unmatched files privately before cleanup. Pinned Hydrogen archives can be compared against the locked store copy. The 10 GiB network-policy tree contains a 9.1 GiB Cargo target; keep hand-written scripts and historical ABI evidence separately. No clean-room reconstruction or full origin publication check was performed.

At inspection the SQLite acceptance driver (16731) and raster watchdog (4009) were stopped. Fuzz (10383) and the linker (9942) continued. Nested engine daemon 21801 and its parent container, profile-handoff sessions 22987 and 20674 and their sidecar, several campaign-owned ctrs clients and orphaned tests need ownership checks before release. Some kache daemons serve other repositories. Ignore PIDs from this inventory after reboot and verify command, parent, start time, cwd and mounts afresh. No campaign crontab entry was identified.

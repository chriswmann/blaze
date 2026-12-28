---
status: plan
summary: "A git dependency sees its repository (D230): its build script is served the fetched commit's whole tree at /repo, its package at /repo/<dir>, each submodule filled from the record of the commit its gitlink pins; built: SeenRoot::Git, ScriptRoot::git, script_sandbox::fetched_tree (the one mount plan, both callers), the submodules read, fetched and handed to it, the native runner's package folder; planned: the crate side (list.rs, crate_list's row)."
date: 2026-11-27
---
# A git dependency's root is its repository

## What and why

Cargo checks out a git dependency's whole repository, submodules recursively
(`GitCheckout::update_submodules`), and runs the build script with `CARGO_MANIFEST_DIR` the
package's folder inside it. `flecs-c` (indexable-inc/flecs-opinionated@959ccd4,
its flecs-c build script, line 23) reads `$CARGO_MANIFEST_DIR/../../vendor/flecs/distr/flecs.c`,
where `vendor/flecs` is a submodule. Under D96 (2) every dependency saw `/package` holding
only its package, so the read climbed above `/` and the script stopped (check-8: "named
/package/../../vendor/flecs/distr/flecs.c, which climbs above the root"), leaving the site
renderer's 240 bodies unchecked. Rule 4: what cargo builds, blaze builds.

## End state

- `SeenRoot::Git { dir }` (blaze-expand `seen.rs`): a git dependency's tree is its
  repository, served at `/repo`; it sees `CARGO_MANIFEST_DIR = /repo/<dir>`, `dir` the
  package's path in the repository (a fact of the locked commit, so the root is equal in
  every workspace and holds nothing of the machine). `..` is lexical, as Cargo's paths are:
  `/repo/crates/flecs-c/../../vendor/x` is `vendor/x` of the tree; a path out of `/repo` is
  refused by the one path rule (`script_sandbox.rs` `place`): above `/` ("climbs above the
  root") or outside every mount ("outside /repo and OUT_DIR"). Not `/package` plus a link:
  `Path::parent` of `/package` is `/`, so a script walking up by `parent()` would see the wrong
  folder.
- The record of a git commit is already the whole commit (blaze-fetch `unpack::git_*_record`:
  every blob from the pinned commit down, gitlinks as `Mode::Submodule` rows of their commit;
  key `SourceId::Git { commit }`). Only the serving cut it to the package
  (`mem_tree_with_submodules(.., dir, ..)`). `script_sandbox::fetched_tree` is now the one mount
  plan of a fetched package (scripts.rs `tree_of`, wasm64_compile.rs): a git commit's record
  whole with `ScriptRoot::git(dir)`, a registry crate's at `/package`.
- Submodules: `blaze_fetch::submodule::submodules(view, parent_url)` lists each gitlink that
  `.gitmodules` at the same commit maps (Cargo's set: a gitlink with no entry, or an entry with
  no gitlink, is not fetched), its URL resolved against the parent's (`./`, `../`, never past
  the host) and held to the plan's https rule, each a `Unit::Git` of the gitlink's commit. The
  fetch stage fetches those units like the lock's, verified the same way (objects read from
  the pinned commit down; a server's other commit is refused), then their own submodules,
  bounded. `fetched_tree(view, dir, git, populated, alloc)` fills each gitlink from the record
  handed for its path, refusing one whose commit is not the gitlink's
  (`FetchedTreeError::SubmoduleCommit`) or that no gitlink names; a gitlink with none handed
  stays unpopulated and a read in it is refused by name, never an empty folder.
- Keys (rule 21): a script's record is read-addressed: its base (module, env with
  `CARGO_MANIFEST_DIR`, answers, limits) and the reads list (`file:<path from the tree>` with
  its digest, virtual paths only); its `Script` task's source holds the lock's pins. The
  repository at the locked commit, submodules included, is a function of that commit (each
  gitlink's commit is in its tree), so widening the view to the repository adds no input the
  key lacks, and a script that reads one file names that file alone. A git dependency's
  records change once (its `CARGO_MANIFEST_DIR`).

## Pieces

| Piece | State | Where |
|---|---|---|
| A1 `SeenRoot::Git`, `REPO_ROOT`, `RepoDirError`, tests | built, uncompiled | `crates/blaze-expand/src/seen.rs` |
| A2 `ScriptRoot::git`, path-rule tests (accepted and refused) | built, uncompiled | `crates/blaze-proc-macro/src/script_sandbox.rs`, `script_sandbox/repo_root_tests.rs` |
| B1 `fetched_tree`, both callers ported | built, uncompiled | same; `crates/blaze-cli/src/scripts.rs` `tree_of`, `wasm64_compile.rs` |
| C1 `.gitmodules` reader, URL resolution, units | built, uncompiled | `crates/blaze-fetch/src/submodule.rs`, `tests/submodule.rs` |
| C2 fetch rounds for submodules | built 2026-12-28 | `blaze_fetch::submodule::walk`; `crates/blaze-cli/src/fetch.rs` `fetch_submodules` |
| C3 hand the submodule records to `fetched_tree` | built 2026-12-28 | `StoreSources::submodules`; `scripts.rs` `files_of`, `wasm64_compile.rs` `script_files` |
| D1 the exhaustive matches the new variant reaches | needed | below |
| D2 the crate side sees `/repo/<dir>` too | planned | below |
| D3 the native runner's package folder | built | `crates/blaze-proc-macro/src/native_unit.rs` |

C2 and C3 are one walk (`submodule::walk`): from a commit's record through each submodule's,
giving those held and those lacking, at most `MOST_DEPTH` deep. A commit's `Fetch` task holds
its submodules too: it fetches what the walk lacks, one depth a round, and one that fails is
the commit's own finding, naming the path. A stored fetch whose submodule is gone is run again
where its record is looked at (`held_stands`). A script's job walks the store once more and
hands what it finds to `fetched_tree`; one lacking there stops the job by its path and URL.

D1. Arms for `SeenRoot::Git` where a `match` is exhaustive (none of these is reached until D2):
`blaze-scope/src/crate_env.rs:408,464` (`Git { dir } => Git { dir: alloc.alloc_str(dir) }`),
`blaze-scope/src/include_place.rs:64,86` (the tree is the repository: as `Member` for
`served_tree`, origin `SourceOrigin::Package`), `blaze-world/src/crate_list.rs:420,713,947`
(a flag `ENV_GIT` beside `ENV_MEMBER`, its dir in the same text slot, checked by
`SeenRoot::git` at `open`), `blaze-cli/src/engine_check.rs:2580` (`Package | Git { .. } =>
continue`). `spawn_route.rs:896`: a git tree is a fetched pin like `/package`
(`matches!(seen, Package | Git { .. })`).

D2. `crates/blaze-world/src/list.rs:518-561`: a `Place::Pack` of a git source gets
`SeenRoot::git(dir)` (both the fresh and the stored-list path, with D1's crate_list row), so a
crate's `env!("CARGO_MANIFEST_DIR")` equals its script's; `include!` of a path above the
package then reads the repository (include_place). Until then a git crate sees `/package` and
its script `/repo/<dir>`: a script value naming its manifest dir is not under the crate's root.

## Open

- A link in a fetched record is served as a file holding its target, never followed
  (contained, but Cargo follows a link inside the checkout): resolve links inside the tree
  once at `fetched_tree`, a link out refused as `TreeFault::Outside` is.
- `.gitmodules`' `update = none` and `submodule.<name>.shallow` are not read; Cargo's own
  handling is to be checked before they are.

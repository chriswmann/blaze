---
status: plan
summary: "How the self-compile's solved sysroot records (`native-sysroot-v1`, `wasm64-sysroot-v2` under the home) become store records under a root per (toolchain, target, tools), so the gc collects a set its tools no longer use: a module job reads them through the committed snapshot and hands the ones it made back to the driver, which puts them and renews the set's root. Measured: one folder of 135-209 MB (host) or about 95 MB (wasm64) per blaze binary, never removed; 13 GB in a session that built blaze 76 times. Not built."
date: 2026-12-20
---
# Sysroot records in the store

## The problem

A proc macro's or build script's self-compile (`wasm64_compile.rs` `compile_unit_in`) solves the
toolchain's crates (`core`, `alloc`, `std`, `proc_macro`, `bstd`) once per toolchain and tools,
and keeps each crate's seven records (`exports`, `inner`, `read`, `names`, `items`,
`expansions`, and on the host `links`) in a folder under the home:

- `~/.blaze/v2/native-sysroot-v1/<triple>/<tc>-<tools>/<crate key>/`
- `~/.blaze/v2/wasm64-sysroot-v2/<tc>-<tools>/<crate key>/`

`<tools>` digests the producers' ids (`wasm64_sysroot_dir_name_with_cfgs`), which move with
every build of blaze. Nothing removes a folder: the store's gc does not know them, and
`blaze clean` does not list them. Measured 2026-12-20 (`agents/feature-requests.md`): 76 host
folders of 135-209 MB (13 GB) after a day of rebuilding blaze, and 41 wasm64 folders (3.9 GB).
The host cache filled the session's disk during a full check's save (run `base1`).

The cause is the class, not the two caches: a record that outlives its command outside the
store breaks rule 51, and so has no root and no lifetime. The records are one set per (toolchain, target, tools),
read by every project on the toolchain, and dead once no blaze with those tools runs.

They cannot go under the toolchain's root `tool.<id>` (`store/roots.rs` `keep_toolchain`):
that root is per toolchain, not per tools, and each keep carries every earlier index forward
(folded past 64), renewed by every command. A set kept there would live as long as the
toolchain is used, whatever blaze reads it: the leak moved into the store. The same holds for
what the root names now, if any of it is keyed by tools (std's names records, toolchain code):
not checked, `agents/feature-requests.md`.

## Why the folder exists

Module jobs (`engine_scripts.rs` `ModuleJob::run`) run on the script pool's workers, which hold
no store: `LookupStore` refuses every get and put but the graph record it was handed. The
self-compile was given the home's path in its place, and wrote its own store there.

## The design

1. **Reads through the committed snapshot.** The driver hands a module job the command's
   `SharedSnapshot` (`store.rs`; already `Send + Sync`, read concurrently by body workers). A
   crate's records are found under one key each:
   `Key = hash("blaze sysroot record 1", <tc>-<tools> name, crate key, record name)`, the same
   identity the folder path holds now. A crate is found when all of its records are; some but
   not all is damage, named as the folder's missing file is now.
2. **Made records handed back.** A job that solved a sysroot crate returns its records in the
   module answer (`ModuleAnswer::Found` gains a list of `(Key, bytes)` in the job's shared
   allocation). The driver, which holds the command's store, puts each and names them by the
   set's own root, `sysroot.<tc>.<triple>.<tools>` (one index of the set's keys, as
   `tool-base.<PINNED>.<TRIPLE>.<tools>` is per tools: `engine_answer.rs`), for
   `TOOLCHAIN_LIFE_NS`. A new `roots.rs` class, `Sysroot`, and its one function hand back the
   proof.
3. **Renewal on a hit.** A job that found its set renews the set's root (O(1),
   `Lent::renew_root`), so a set in use lives and one no blaze uses goes after
   `TOOLCHAIN_LIFE_NS` (28 days).
4. **One solve per command.** `SYSROOT_INIT_LOCK` stays the single flight within a process:
   the second job waits, then finds the first job's records in a set the lock guards (the
   snapshot does not hold them until the driver commits). Two commands may solve the same set;
   their puts are of equal bytes (the solve is deterministic), which the store takes.
5. **Delete the folders' code** (rule 24): `SelfTarget::sysroot_dir`, `publish_sysroot_crate`,
   the stage, `Wasm64SysrootKept::open_entry`'s file reads. `blaze clean` removes the two
   folders once, as an old home's form (`store.rs` `OLD_HOME`).

## Not shown

- Whether the records' 135-209 MB per set fit the request's store arena when a cold command
  puts them all at once. The driver puts them as each job answers, so at most one set's
  records are copied at a time.
- Disk: the store keeps an unused set for 28 days, where the folder kept it for ever. Sets made
  by many builds of blaze within 28 days (a day's rebuilding made 76) still sum to GBs; the gc's
  budget evicts by root age only past its budget. Not measured.
- The same class may hold `build-script/modules` and `proc-macro/modules` (220 and 30 folders
  on 2026-12-20, growing by day). A native script's module is run as a file, so it cannot be
  read in place from a segment; that store needs its own design.

## Proof

- A DST is not needed for the records' durability: the store's own puts, roots and gc are
  proven by blaze-cas's DSTs, and this changes no concurrent or deleting code of its own.
- A test that a self-compile in a fresh home writes no folder under the home, and that a second
  compile in the same command finds the first's records (the planted bug: the driver drops the
  answer's records, and the second compile solves again).
- A measurement: after two builds of blaze and a gc of each, the home holds no sysroot folder,
  and the store holds one toolchain set per live tools.

## Effort

`[██████░░░░]` One port across `wasm64_compile.rs`, `engine_scripts.rs`, `macros.rs` and
`script_modules.rs`, plus the clean entry.

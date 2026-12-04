---
status: plan
summary: "A request's finished rows leave memory: at each phase's end the engine folds that phase's rows, reader edits and moved cells into blaze-answer segments (4 B or less a read) and reads them in place for the rest of the request, so a request holds the rows in flight, not the workspace's. Measured cause: a cold `blaze check` keeps every row in the request arena (7.2 GB of cell tables before any body, then about 129 KB a body, about 35 GB over blaze's 267,565 bodies). Builds on runtime.md D5 (the rows form read in place). Built first (2026-12-04): a large check runs as requests of a portion each, every one committed (engine_portion.rs); the cold blaze-emit check that the kernel killed at 13.9 GB now ends at 10.5 GB. With smaller portions (Names by wave, Heads by package, Bodies 20,000) a cold check of the blaze workspace peaked at 7.31 GB, from 11.45, and at 6.39 GB once each request's opened files, probes and copies are kept once a command. The interim layer is not built."
date: 2026-12-01
---
# A request's rows spilled to segments as its phases end

## What and why

A cold `blaze check` of blaze on a 16 GB machine is killed by the kernel (agents/feature-requests.md,
2026-11-30, traced 2026-12-01). Every byte that kills it is in the request arena (`Api`, blaze-cli
engine_phase_mem.rs `RequestMem`), and every byte there lives until the request ends:

| What the request keeps | Measured (`blaze check crates/blaze-emit --workers 1`, cold, 4 cores) |
|---|---|
| blaze-engine's per-cell tables: `Work.cells`, `Overlay.stale`, `Engine.moved`, filled by each merge | about 4.5 GB at the end of Names (every cell is new on a cold check, so each is in all three) |
| the Heads stage's `run_items` | about 1.3 GB |
| a body's row: `Row.reads` as `(CellId, ContentId)`, about 72 B a read with `by_cell` | 132,046 B a body (floor the same), 1,793 reads a body: about 35 GB over 267,565 bodies |

No function's size causes it (synthetic single functions of 1,000 statements check in under 1.1 s
and 330 MB). The design already says what a row costs at rest: runtime.md, "The answer's stored
form", has a row's reads as cell ids at 4 B or less, its stand decided by generation, and the reverse
index as sorted signed runs. blaze-answer builds that form, and since D5 (2026-12-03) `check`
reads its last answer and writes its new one in it; the request does not use it until its end.

## The design

1. **D5 first.** `check` runs `Engine<RowsAnswer>` (blaze-cli engine_answer_rows.rs, built and held
   equal to the in-memory form by engine_answer_columns_tests.rs). The last answer is read in place,
   never loaded whole. The page form and its `Answer` load are deleted (rule 24).
2. **A phase's fold.** When a phase's records are committed (engine_check.rs `put_phase`), the engine
   folds that phase's part of the working set into an interim layer: blaze-answer segments of kind
   rows, run and cells, built with the request's `Commit`. Those are the phase's rows, its reader
   edits and the cells it moved. The segments are put in the store like any record (mapped, the page
   cache their only cache, rule 51). `Work.rows`, the reader edits and the three cell tables then
   drop what was folded.
3. **The overlay reads the layers.** The overlay (overlay.rs) answers a row, a read, a cell's digest
   and a cell's readers from, in order: this phase's working set, the interim layers newest first,
   then the last answer. The order is the one shadowing rule the answer already has (newest
   segment first).
4. **Generations inside a request.** An interim row keeps no seen digest. It stands by a
   request-local sequence: the merges are numbered, and a moved cell carries the number it last
   moved at. A row merged at `s` is stale for a cell that moved after `s`. A row already stale when
   merged (`Generations::row`'s rule, applied at the merge) is put at `s - 1`.
5. **The request's end.** The final commit merges the interim layers into the next answer's segments.
   Each row's serial is the request's when it stands by step 4, else the one before. The interim
   segments become unreachable and are reclaimed with the store's other unpinned keys.

**What changes for a program: nothing.** A cell that moved and then moved back within one request
now leaves a folded reader stale where digests would have kept it standing. That reader is entered
again: more work, never another answer. The history simulation states it.

**Open alternative, to decide before step 1:** a checkpoint over the page form, with no D5. At a
phase's end, the request's work so far is saved as pages over the stored base (engine_answer.rs
`save`'s `encode_changes_radix`, without the pointer or lines), and the engine is re-based on
`Answer { stored: the new pages, work: None }`. Request-wide state (moved cells, stale counts,
planned and pending tasks, the reverse-index edits) is kept, and the next phase's work starts
empty. The page form keeps seen digests, so no semantics change. The costs: a read at rest is 81 B
on disk rather than 4 B, and the `Kept` a save takes (causes, record keys, file places) must exist
mid-request. Neither D5 nor the page form's deletion is needed first.

**Losing alternative:** compact the in-memory read lists (two 4 B ids a read). That is smaller, but
it still holds every row and cell for the whole request: about 6 GB of read lists, plus the cell
tables and the reverse index, for blaze alone.

## Cost budget

- A read at rest: at most 4 B (blaze-answer's reads column), against about 72 B now.
- A phase's fold: linear in the rows and cells that phase made, written once. The no-op and one-edit
  requests fold almost nothing. The no-op stays within 10% of its time before the change.
- Peak request arena on the cold blaze check: at most the largest phase in flight plus the
  dictionaries. Target: `blaze check .` cold under 12 GB on 4 cores and 16 GB.

## How it is proven (rule 43)

- **The history simulation** (blaze-engine sim.rs) runs every request with folding after every phase,
  and also with no folding. It holds the answers equal to the in-memory form's: the same rows,
  outs, findings, owed sets and readers. Tasks entered may only rise, and only by moved-back cells.
- **Planted bugs**, each caught by that oracle:
  - a fold that drops a reader edit;
  - an interim row put at `s` when it was already stale;
  - a lookup that reads the last answer before the interim layers.
- **Crash:** a request killed after a phase's fold leaves the last answer's root as it was. The
  interim segments are unpinned: the cut test (engine_answer_rows_tests.rs) cuts at every write.
- **The measurement:** the cold check of blaze on 4 cores, quoting the request arena's peak and the
  footprint before and after, from the profile (rule 16).

## D5's inventory (2026-12-01)

What blaze-cli asks the page form (`engine_answer::Stored`, `StoredPages`) or the in-memory
`blaze_engine::Answer` loaded from it, and the `LastAnswer` question that answers it instead:

| Asked | Where | In the rows form |
|---|---|---|
| a row's facts (`Stored::header`, `Answer::row_facts`) | engine_check.rs (12), engine_scripts.rs, engine_seeds.rs `PagedHeads`, engine_names.rs, engine_shelf_pages.rs, engine_run_answer.rs | `LastAnswer::row` (`LastRow`) |
| a cell's readers (`page_for(readers_slot)`) | engine_check.rs (4), engine_ready_edit.rs `readers`, `forward` | `LastAnswer::readers` |
| a row's reads and defines (`page`) | engine_check.rs, engine_ready_edit.rs `page` | `LastAnswer::reads`, `defines` |
| a body's reads still holding (`Answer::observations`, `BodyReads`) | engine_run_answer.rs (`blaze run`, `blaze test`) | `LastAnswer::stands` (by generation) |
| a cell's digest (`Answer::cell`) | engine_run_answer.rs | `LastAnswer::digest` |
| owed tasks, findings, a file's plan (`owed_tasks`, `with_findings`, `by_file`) | engine_check.rs, wasm64_compile.rs | `owed`, `with_findings`, `file_tasks` |
| the root and its radix records (`Stored::root`, `get_radix_record`) | engine_answer.rs `save`, engine_ready_edit.rs | the rows root (`load_root`, `RowsFolded::commit`) |

**D5's steps (the sealed pointer stays the answer's entry):** the pointer (engine_answer.rs
`Pointer`) keeps its lines, facts, tools digest, sweep leaves and journal cursor, so the certificate,
the journal and the bases are unchanged. Its `root` names the rows root (engine_answer_rows.rs
`RowsRoot`) instead of the page root. Its header-shard index goes (`LastAnswer::row` finds a row's
facts by binary search). A new `places` key names one record of every file's `FilePlace`, sorted,
which the page root carried. The pointer's form version moves, so an older home's answer is
unreadable, reported and answered in full (rule 26).

1. Done: `check`'s engine, view and finished answer are named once (engine_check.rs `CheckLast`,
   `CheckEngine`, `CheckView`). The tail asks the finished answer through `Answered`, held equal
   for both forms by engine_answer_columns_tests.rs.
2. Done: the pointer's new form (`BER1`: the rows root's key; the places record's key is in the
   root's summary), the places record (`encode_places`), and the save (`save_rows`).
3. Done (2026-12-03): `CheckLast` is `RowsAnswer`. The stored answer's questions are one trait,
   `RowHeaders` (engine_answer_rows.rs), which the rows form's `RowsHeld` and an in-memory `Kept`
   answer; `OpenedRows` owns an opened rows answer. The start, the certificate paths, the tail's
   save (`save_rows`, `StoredKeys` of its counts and `Touched`), the bases (`keep_base_rows`,
   `adopt_certified`, `open_named_base`, `keep_toolchain_base_rows`), `blaze run` and
   `blaze test`, engine_why.rs (causes from serials), engine_dry.rs and the start's reuse oracle
   read and write the rows form.
   - The rows answer's names hang under the answer's name (`{name}.{tools}.rows`,
     `.rows.segments`): in its fate group, so they are evicted and expire with its pointer, and
     what unroots or renews an answer by its prefix (`unroot_checkout`, a base slot) reaches them.
     The certificate checks them live with no record read (`rows_live`) and renews them.
4. Done (2026-12-03): blaze-cli's page form deleted: `Stored`, `open_root`, `load_answer`, the
   page writer, the reach shards and their checks, the page-only `Unreadable` variants.
   `PagesAnswer` is a test's adapter over an in-memory `Kept` (`kept_of` reads one from a rows
   answer, `put_kept` writes one).
   - Fixed after the switch (2026-12-04): the ready edit's places start from the stored
     answer's (it plans only the files it woke); a file's stored plan digest is made from its
     rows' stored keys, so an answer under other tools enters what its producers moved
     (blaze-engine `stored_plan_digest`); a segment the store lacks opens as `Missing` (a hole);
     the profile's `stored answer rows asked` line is the rows form's (`RowsAnswer::asked_with`,
     distinct tasks over both readings of the root; plan reads are not asks).
   - blaze-cli's tests are at their pre-D5 baseline (11 known failures and the wasm64
     root-permission test). One test process over the whole suite still passes the cgroup's
     memory limit (13.9 GB); split, every test runs.
5. Left: blaze-engine's page form (pages.rs's encoder, decoder, `Root`, the header shards and
   `StoredPages`), which no blaze-cli code reads now; and the toolchain base keeps rows no request
   makes (the page form retired a stale toolchain `CrateScope` by its file; its test wrote pages
   and was deleted with them).

## Built first: the check in portions (2026-12-04)

Before the interim layer, a check whose plan is large runs as several requests, each committing
its rows as an answer that the next reads in place (blaze-cli engine_portion.rs, engine_check.rs
`check_live`). It spills rows to the store through the commit and the owed set that already
exist, with no new generation rule.

- **The portion** is a `Scope` chosen from the plan alone: the planned tasks the last answer
  holds no row of under today's key, plus the owed ones. At most 40,000 tasks: the whole plan.
  Else Units through Names, then through Heads, then 40,000 bodies by name at a time (no
  Lints), then the rest. Each portion counts only what the one before it did not run, so they
  only advance (a build script owed again by every request holds none back).
- **What a portion does not run** is planned, compared and owed (blaze-engine invariant 5), and
  the next request enters it.
- **Each request after the first** runs in a request frame of its own, given back when it
  returns, and prints nothing (`Shown::quiet_beside`). A last request prints the whole answer:
  the certificate, or the few tasks owed again.
- **Not counted:** a reader entered because a cell it read moved. An edit that moves a cell
  every body reads still runs as one request; the interim layer below covers it.

Measured: `blaze check crates/blaze-emit --workers 1`, cold (empty store), 4 cores, 15 GB.

| | before | portions |
|---|---|---|
| outcome | killed by the kernel in Bodies at 13.9 GB resident | 118 errors, 165 warnings printed; 11 requests, 1,808 s |
| peak resident (VmHWM) | 13.9 GB (the kill) | 10.5 GB (profile: footprint most 11.3 GB) |
| request arena (`Api`) most | 7.2 GB before any body | 9.3 GB in Units..Names, at its commit; 5.8 GB Heads; 2.0 to 2.9 GB a body portion |
| a body's row kept | 132 KB (first 356 bodies) | about 30 KB (22,064 bodies of one portion) |

- **What now sets the peak:** the first request's per-cell tables at the end of Names (6.4 GB of
  `Api`), plus its commit (2.9 GB more).
- **The workspace:** `blaze check .` of blaze, cold, 4 workers: 11 requests, 886 s, peak
  resident 11.45 GB (profile: footprint most 12.3 GB), the same findings. Each request that runs
  Heads or Bodies leaves about 0.6 GB on the process heap (request data kept with `leak_static`
  over the process heap; agents/feature-requests.md, 2026-12-04): 4.3 GB of the last portion's
  footprint. Settling the moved cells instead of owing each first (blaze-engine `finish`,
  2026-12-04) takes the first request's `Api` from 8.7 to 7.9 GB and the peak to 11.39 GB
  (948 s): the heap left by each request now sets the peak. A stretch's `Records` and `Log`
  in the stretch's frame instead of over the process heap (2026-12-04): 0.35 GB kept a Bodies
  portion (from 0.57), peak resident 10.27 GB, the same findings. The listings in a share of
  the request's frame (2026-12-04): about 0.13 GB kept a Bodies portion, 1.43 GB at the last
  request (from 3.33), peak resident 10.09 GB, the same findings; the Heads request now sets
  the peak. Each request's lazy trees and checkout files dropped with it: 0.76 GB at the last
  request, 0.55 GB unfreed at exit (from 4.77 before this work; agents/feature-requests.md,
  2026-12-04). What set the peak then was the Heads request and the first request's `Api`.
- **Smaller portions (2026-12-04, engine_portion.rs):** Names at most 500 crates a portion by
  dependency wave; Heads at most 40,000 tasks a portion by whole package (split by file, 4 of
  the 118 errors were lost: a head read a head of its own package frozen in a later portion),
  the impl tables last; Bodies 20,000 a portion, the last one too. Cold, 4 workers: about 30
  requests, peak resident 8.02 GB (from 10.27), 1,824 s (from 1,103), the same 283 findings.
  Each request's arena is now at most 3.1 GB (a Names portion); the Bodies requests sit at
  about 2 GB of `Api`, 1.8 GB of chunks and 0.9 GB of frames, and the process heap grows about
  35 MB a request. The time is the price: each request plans and opens the world again, and
  about 38% more head tasks are entered (a head read across packages entered again).
  With the Bodies workers' freeze scratch at 1 GiB of address space (the caught `lex_placed`
  panic gone): peak resident 7.72 GB, of it at most 4.70 GB anonymous; what grows across the
  Bodies requests is file-backed (0.4 to 3.1 GB: the store's records mapped, which the kernel
  may reclaim), the anonymous part stays at 4.0 to 4.4 GB. 2,000 s, the same findings.
- **Stood head-note words kept once a command (2026-12-04, run 16):** `Failed::of` leaked every
  stood head note's words again each request; they now go through the command's `KeptWords`.
  Peak resident 7.31 GB (from 7.72), at most 4.54 GB anonymous; the anonymous low point
  between Bodies requests stays at 2.2 to 2.4 GB; the heap at a request's start still grows
  from 0.15 to 0.83 GB over 28 requests, about 10 MB a Bodies request (from about 40) and
  30 to 50 MB a Names request. The same 283 findings.
- **What each request opened, kept once a command (2026-12-04, runs 17 to 23):** a census of the
  live process, gdb on `io_uring_setup` and `mmap`, and heaptrack found values with drop glue
  frozen into frames (`into_bump_ref`, `Box::leak`), made again by each request: the packs and
  shelf files each request mapped (each toolchain pack held mapped about 90 times; now once, in
  the command's `KeptPacks`), the sources records the scripts mapped, the C probes (two io_uring
  drivers and a root reader a request; now one `SharedCommandProbes` a command), the crate
  list's bytes copied and leaked by two stages a request (now `KeptPacks::record`), and a names
  world's `Records` and `Log` on the heap (now in its frame). Run 23: peak resident 6.39 GB (from
  7.31), at most 4.39 GB anonymous, 31 threads at the end (from 187); the heap at a request's
  start grows from 0.14 to 0.53 GB over 30 requests, about 15 MB a Names request and 7 MB a
  Bodies request. The same 283 findings.
- **Run 24 (2026-12-04):** also kept once a command: the lock and its plan (fetch.rs
  `KeptLocks`), the members record, both Wasmtime runtimes (build scripts' and proc macros',
  the latter with its loaded modules) and a fetched caller's shown files (`KeptPacks`). Peak
  resident 6.46 GB, at most 4.25 GB anonymous, the same 283 findings, 32 min on 4 cores. The
  heap's growth from the second request to the 30th fell from 370 MB to 311 MB (about 11 MB a
  request); the peak did not move, as it is the Bodies stage's regions (4.3 GB committed at
  most), not the heap. What still grows is in agents/feature-requests.md.
- **Seen in both portioned runs:** one panic on the main thread, caught, with no job named and
  no frames ("the allocator refused 10240 bytes aligned to 4 for `blaze_expand::tokens::Token`";
  agents/feature-requests.md, 2026-12-04).

## Order of work

1. D5: `Engine<RowsAnswer>` in `check`; blaze-cli's page form deleted (blaze-engine's next);
   answers equal on the fixtures. Done.
1a. The check in portions (above). Done.
2. The interim layer in blaze-engine's overlay, with its simulation and the three plants.
3. The fold at `put_phase` in blaze-cli; the measurement.

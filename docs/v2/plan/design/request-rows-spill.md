---
status: plan
summary: "A request's finished rows leave memory: at each phase's end the engine folds that phase's rows, reader edits and moved cells into blaze-answer segments (4 B or less a read) and reads them in place for the rest of the request, so a request holds the rows in flight, not the workspace's. Measured cause: a cold `blaze check` keeps every row in the request arena (7.2 GB of cell tables before any body, then about 129 KB a body, about 35 GB over blaze's 267,565 bodies). Builds on runtime.md D5 (the rows form read in place). Not built."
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
index as sorted signed runs. blaze-answer builds that form. The request does not use it until its
end, and `check` does not use it at all yet (D5).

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
2. Done: the pointer's new form (engine_answer_rows.rs `seal_rows_pointer`, `open_rows_pointer`,
   `BER1`), the places record (`encode_places`), and the save (`save_rows`) with its loaders
   (`load_rows_pointer`, `load_rows_answer`), each tested with a control. Not yet called by
   `check`; the answer bases (`keep_base`, `keep_toolchain_base`) are not ported yet.
3. The start: the pointer, `load_rows`, the places record; `CheckLast` set to `RowsAnswer`.
   The stored answer's questions are one trait every form answers, `RowHeaders`
   (engine_answer_rows.rs): `row_header`, `cell_readers`, `row_reads`, `row_defines`,
   `file_plan_digest`, `planned_files`, `planner_row`, `cell_digest`, `place`, `refusal`. Its
   implementors: the page form's `Stored` and whole `Kept`, and the rows form's `RowsHeld` (the
   rows read in place with the places record, which also lists the units stage's rows).
   `StoredAnswer` pairs it with the store's snapshot. Ported to it (2026-12-02): the names'
   standing inputs, `PagedHeads`, the shelf, the scripts' probes, `RecordKeys`, `Kept`, the phase
   drive, the ready driver (`wake`, `wakes_script`, `forward`, `entering_tasks`, `ready_setup`,
   `ready_drive`), `preserve_standing_sibling_names`, `seed_pinned_dep_probes`, `AnswerUnits`,
   the scoped whole-lines certificate, and `blaze run` and `blaze test` (`EngineAnswer`,
   `StoredReads`, `Standing`, the typed-record readers). Still on the page form: the pointer and
   the root's opening (`load_pointer`, `open_root`, `Stored::new`), the start's in-memory
   `Answer` (`Stored::answer`), the tail's save, the bases, engine_why.rs, engine_script_reads.rs
   and engine_dry.rs.
   Since 2026-12-02 the planners in `checking` also take the places, plans, owed tasks, units
   and serial through `RowHeaders`, and `OpenedRows` (engine_answer_rows.rs) owns an opened rows
   answer. What the switch commit still does, in one change (the engine over the rows form leaves
   no in-memory answer for the page writer):
   - `Pointer.headers` becomes `places: Key` (form `BER1`); `seal_pointer` writes it.
   - Each `open_root` + `Stored::new` in `checking`, the certificate paths
     (`filter_whole_lines_for_scope`, the pinned and scoped starts, `try_test_selection_from_stored`)
     becomes `OpenedRows::open(pointer.root, pointer.places)` with the store's snapshot
     (`StoredAnswer { rows: &opened.held(), snapshot }`).
   - `CheckLast` becomes `RowsAnswer`: the start and the ready path's `pre_start` are a second
     `RowsAnswer` over the same segments; `Kept.answer` goes (with no stored answer nothing stands).
   - The tail's `save_edit` and `save_changes` become `save_rows`, its `Saved` and `StoredKeys`
     the rows save's counts.
   - The bases (`keep_base`, `adopt_certified`, `open_named_base`, `keep_toolchain_base`,
     `load_toolchain_base`) pin a rows answer's root names under the base's name; the toolchain
     base is a rows commit of the toolchain rows alone.
   - engine_why.rs, engine_script_reads.rs and engine_dry.rs open the rows answer.
4. Every `Stored` reader ported to `LastAnswer`: the standing read-back (`Kept::stood`),
   `PagedHeads`, the scripts', the names', the shelf's, `blaze run` and `blaze test`
   (engine_run_answer.rs), and the ready driver (engine_ready_edit.rs).
5. pages.rs, `Stored`, `PagesAnswer`, the header shards and the page writer deleted.

The port: each consumer takes `&impl LastAnswer` (or the row facts it needs), then `check` loads
`RowsAnswer` (`load_root`, `load_rows`) and saves through `RowsFolded::commit`. Last, pages.rs,
`Stored`, `PagesAnswer` and the page writer go (rule 24). `blaze run` and `blaze test`
(engine_run_answer.rs) read the same answer, so they switch in the same batch.

## Order of work

1. D5: `Engine<RowsAnswer>` in `check`; the page form deleted; answers equal on the fixtures.
2. The interim layer in blaze-engine's overlay, with its simulation and the three plants.
3. The fold at `put_phase` in blaze-cli; the measurement.

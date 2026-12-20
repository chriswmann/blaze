---
status: record
summary: "How a full `blaze check` of blaze gets under the kernel's memory limit: the engine writes each finished phase's entries to a sorted run record and frees them, reads them back through the run, and the save merges the runs page range by page range. Measured: the engine's working set is 5.1 GB live when the save starts, and the save adds 1-3 GB. Built - step 1 (ranges of 1024 pages: the save's peak 9.04 to 7.36-7.59 GB anonymous, below Bodies' 8.47-8.86). Six full runs after it, no kill, peak 5.0 GB under the line: the stopping rule is met, and steps 2 and 3 are not needed."
date: 2026-12-20
---
# Spill the answer by phase

A full `blaze check .` of blaze on 4 cores and 15 GB is at the kernel's memory limit: 4 of 6
full runs were killed within 10 s of Lints ending, which is where the save starts
(`agents/feature-requests.md`, runs `warm1`–`nob2`, `census1`, `full4`). An edit's rerun is
not at risk. A no-edit rerun over a stored answer takes about 5 s and rewrites 1 page (runs
`re4`, `re5`). The ceiling bites wherever most of the answer changes: a cold store, a new blaze
binary (its tools digest moves every key), or a `library/` change.

This spec is the order in which that changes. Each step is measured on its own before the next
is written (rule 16).

## What is held at the save (run `census1`, `full4`)

When the engine finishes, the request arena holds 5.08 GB live and about 6.2 GB resident. The
remainder is free blocks: the trim at the finish gives back 1.6 of their 2.19 GB. By part
(the profile's "tail request arena" line, `engine_check.rs` `EngineAllocs`):

| Part | GB | What it is | Needed by the save as |
|---|---|---|---|
| the engine's rest | 1.46 | grows from 0.26 at the finish: mostly the reader edits column (`ReaderIndex::finish`, engine.rs `finish_with_readers`) | `Work::readers`, read once, in cell order |
| buffers adopted from the phases | about 1.5 | the rows' and cells' bytes the workers wrote | through `Work::rows` and `cells` |
| the engine's cells | 0.98 | `Work::cells`, every cell this request moved | entries of the `cells` section |
| the engine's read pool | 0.81 | `Work::pool`, the distinct reads | the rows' read lists |
| the engine's rows | 0.29 | `Work::rows` | entries of the `rows` section |

The save's own arena (a scoped `blaze_mem::Root`, `engine_answer.rs` `save_changes`) then grows
by 1–3 GB: 2.42 GB in `full4` with the sampler, about 0.76 GB of it one range's page bytes
(4096 pages of about 186 KB; `DELTA_RANGE_PAGES`). Outside the arenas, the sampler shows a
group of 59 64 MB mappings (1.37 GB, not attributed), the heap (0.58 GB, 0.33 GB of it the crate
listings, `engine_heads.rs` `HeadsStage::listings`) and file pages.

Two facts set the design:

1. The save reads every part above once, in page order (`changes.rs` `row_writes`,
   `reader_changes`). A later phase reads a finished phase's entries by name through the
   overlay (`overlay.rs`). Not checked across every stage: that no stage walks `Work`'s tables
   whole before the finish. Step 3 depends on it, and its first act is to grep and test for it.
2. Pages are keyed by the hash of an entry's name (`content_page_of`), so each phase's entries
   are spread over all 65,536 pages. Writing pages per phase would rewrite the whole 12.2 GB
   answer once per phase. That is ruled out by disk alone: the session's disk already fills on a
   single save.

## Step 1: bound the save's arena by range `[██░░░░░░░░]`

**Built (2026-12-20, `6f259aa7`): ranges of 1024 pages.** The profile names the save's arena
at its fullest ("stored answer's own arena", `engine_answer.rs` `SaveArenaPeak`). Each run is a
full check over a stored answer of other tools: two binaries of the same source (one with
debuginfo, one without, so their build ids differ) take turns, each over the other's answer.

| | `base3` (4096) | `step1a` (1024) | `alt1B`–`alt5B` (1024) |
|---|---|---|---|
| save arena live at most | 1.65 GB | 0.46 GB | 0.46 GB, each run |
| save arena carved | 3.09 GB | 1.29 GB | 1.29 GB, each run |
| anonymous memory at most in Lints and the save (sampler) | 9.04 GB | 7.42 GB | 7.36–7.59 GB |
| anonymous memory at most in Bodies | 8.51 GB | 8.56 GB | 8.47–8.86 GB |
| time in main | 1401 s | 1159 s | 882–1071 s |
| killed | no | no | no, in any run |

Every run exited 1 (blaze's own errors) and stored its answer (65,536 pages, 12.2 GB). The save
is no longer a full check's peak: Bodies is, at most 8.86 GB anonymous over the six runs, 5.0
GB under the kernel's kill at about 13.9 GB. That meets the stopping rule below, so steps 2 and
3 are not built. The arena is not reset between ranges: its free blocks are taken again by the
next range.

The text below is the step as planned.

Reset the save's arena between ranges. Keep only what the root accumulates (touched shards,
puts and record keys, a few MB), and lower `DELTA_RANGE_PAGES` until one range's page bytes are
under 0.25 GB (1024 pages).

- Expected: the save adds at most about 0.3 GB instead of 1–3 GB. That moves the peak below the
  kill line by the margin the killed runs missed it by, which was under 1 GB in `warm1` and
  `nob1`. This is an estimate, not a measurement.
- Proof: the census line's save arena peak by range, and 6 full runs with no kill.
- Cost: more `run_pages` calls (64 instead of 16), each with a pool start. Not measured; quote it.

This step does not change what the engine holds. It removes the part of the peak that the
save itself makes.

## Step 2: stream the reader edits into the save `[████░░░░░░]`

**Not built:** the stopping rule was met after step 1. The text below is the step as planned.

`Engine::finish_with_readers` builds the whole reader edits column (about 1.2 GB) while the
reader index it came from is still live, and the save then reads it once, in cell order.
Instead, the save asks the index for one range's edits at a time (a `ReaderIndex::edits_in(range)`
in cell order). The column is never whole, and the index is dropped when the last range is
done.

- The edits are already sorted by cell, and a page range is a range of `readers_slot` hashes,
  so each range's edits are one merge pass over the index's buckets. Not shown: whether the
  index's layout can answer by slot without a full scan per range. If it cannot, the index is
  kept sorted by slot instead (a key change in `readers.rs`, not a new structure).
- Expected: the finish no longer grows the engine's rest by 1.2 GB.

## Step 3: spill each finished phase to a run `[████████░░]`

**Not built:** the stopping rule was met after step 1. The text below is the step as planned.

At each phase's merge (engine.rs `drive_growing`, after `Engine::merge`), the entries that the
phase made final are written to one run record and dropped from `Work`. A final entry is a
row, its cells and its read list, for a task whose phase has passed and that nothing in a later
wave can re-enter. The run is sorted by page index, then by section, then by name: the order
the save consumes.

- **Reads.** `Work` becomes three layers: the stored answer (pages), the request's runs (mapped
  read-only, rule 51) and the live tables. A lookup by name (`row`, `cell`, `read_of`) asks the
  live tables, then the runs newest first through each run's page index, then the stored
  answer. It is the overlay's existing two-layer read with one more layer. The runs are the
  request's own records, so they are verified once when written (rule 74), not on each read.
- **A re-entered entry.** A task that a later wave re-enters (a cell it read moved) puts a new
  row in the live tables, which shadows the run's. Its stale count moves as now (`take_row`,
  `put_row`). The run is never edited: written once.
- **Readers.** The reader index's edits for a finished phase's readers go to the run too, so
  the index holds only the live phases' edges. The forward wake needs readers of a cell only
  while a later wave can move that cell, so an edge whose cell and reader are both final is not
  read again this request. This is the claim to prove first: a DST over the engine (rule 43,
  `blaze-sim`) that spills at every merge, with an oracle that holds every entry live, and a
  planted bug that drops a run's readers.
- **Save.** For each range of pages, the encoder merges the runs' slices of that range with
  the live tables' entries (a k-way merge in page order) into the range's `Changed`. Memory is
  one range per run plus the live tables, which are the last phase's (Lints).
- **Pool.** Each run holds its own read lists, interned per run. `Work::pool` holds only the
  live phases' reads.
- Expected: at the save, the engine holds the last phase's entries and the index's live edges,
  not the whole 5.1 GB. Bodies is the largest phase, so not measured: what Bodies holds alone
  (its merge's live bytes before the spill). That number bounds the gain and is measured
  first, with the census line by phase.
- Disk: the runs are about the size of the answer's changed entries (the 12.2 GB answer is
  pages of these entries plus headers), written once and deleted at the save's end, with the
  request's other unrooted records. A full check then writes about twice the answer. The
  session's disk (21 GB free after the store's 16 GB) holds that only if the gc runs first.
  This cost is not measured, and it ranks last among the tradeoffs (AGENTS.md order: memory
  before disk).

## Order and stopping

Step 1 first. It is the smallest, and it may suffice by itself. If 6 full runs after step 1
pass with no kill and a peak at least 1.5 GB under the kill line, stop and record it. Step 2
next, because it removes a known 1.2 GB. Step 3 only if the peak is still within 1.5 GB of
the line after steps 1 and 2, and only after the DST in step 3's reader claim holds.

## Not in this spec

- Lowering the peak in Bodies itself (heap made in Heads, the crate listings). This is a
  different phase's peak, measured at 9.0–9.2 GB anonymous memory, which is under the line
  (CLAUDE.md).
- Admitting or throttling work by memory: refused by rule 50.

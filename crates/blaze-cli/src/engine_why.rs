//! `blaze why <file or file::item>` (end-state.md D157): why the stored answer's task for a file's
//! outline or an item's body was entered, one line a step back to the edit.
//!
//! The answer is read in place (engine_answer_rows.rs `OpenedRows`), and keeps no cause (runtime.md,
//! "The answer's stored form"): each step is read back from the generations instead. A row was
//! last entered by the request of its serial; a cell it reads that last moved in that same request
//! is a read that moved, and names the task that defines the cell, whose own entry is the next
//! step. A row none of whose reads moved then was entered by its own key (its text or its tool),
//! as new, or as owed: the edit itself, or where the walk stops. Each task is named as a path
//! (rule 19): a file's outline by its path (the leaf table's), a body by its file and its item's
//! chain of names, any other by its kind and the first bytes of its subject.
//!
//! Nothing is written: the store is opened, read and closed as `check`'s certificate does.

use blaze_answer::AnswerView;
use blaze_drive::{Kind, Name};
use blaze_engine::{CellId, EngineError};
use bstd::entry::Status;
use bstd::fs::{Dir, ReadWrite};
use bstd::mem::{Bytes, Frame};
use bstd::out::Out;
use bstd::path::Path;
use bstd::Cx;

use crate::engine_answer_rows::{OpenedRows, RowHeaders as _};
use crate::engine_check::Opts;
use crate::phases::Phases;
use crate::sweep::Leaves;
use crate::{CliError, work};

/// The explanation of `target` from the checkout's stored answer, printed to `out`.
#[expect(clippy::too_many_arguments, reason = "the command's edge: each argument one handle of it")]
pub(crate) fn explain(
    cx: &Cx,
    fs: &bstd::fs::Fs,
    host: &bstd::host::Host,
    rng: &mut bstd::rng::Rng,
    root: &Dir<ReadWrite>,
    opts: &Opts<'_>,
    target: &str,
    phases: &mut Phases,
    out: &Out,
    err: &Out,
) -> Result<Status, CliError> {
    let frame = cx.frame();
    let erased = blaze_own::Erased::new(frame);
    let place = &opts.place;
    let opened = crate::store::open_for_command(cx, fs, host, rng, place.home, place.max_store_bytes, root, place.checkout, phases.clock(), err, opts.heap)?;
    let mut store = crate::store::CommandStore::new(cx, &opened.lent, false, opened.open_ns, None, phases.clock().clone(), err, erased.handle())?;
    let answer_root = crate::engine_answer::root_name(place.checkout, frame);
    let mut text = blaze_own::String::new_in(frame);
    let status = match crate::engine_answer::load_pointer(cx, &mut store, &answer_root)? {
        None => {
            line(&mut text, format_args!("no stored answer here: run `blaze engine-check` first"));
            Status::FAILED
        }
        Some(Err(why)) => {
            line(&mut text, format_args!("{why}"));
            Status::FAILED
        }
        Some(Ok(pointer)) => match OpenedRows::open(cx, &mut store, pointer.root, opts.heap.shared())? {
            Err(why) => {
                line(&mut text, format_args!("{}", crate::engine_answer::Unreadable::from(why)));
                Status::FAILED
            }
            // A file is outlined under its crate's edition, from the stored unit graph (plan row
            // D2): a graph that does not read is said where an edition is needed, never an
            // edition chosen in its place.
            Ok(opened) => {
                let mut records = blaze_engine::SMap::new_in(opts.heap.shared());
                if let Some(record) = opened.held().row_header(Name::unit_graph()).map_err(EngineError::from)?.and_then(|header| header.record) {
                    records.insert(Name::unit_graph(), record);
                }
                let editions = crate::engine_units::stored_editions(cx, &mut store, &records, frame)?;
                let names = Names { cx, root, leaves: &pointer.leaves, opened: &opened, editions: &editions, frame };
                walk(&names, target, &mut text, || crate::engine_answer::load_lines(cx, &mut store, pointer.lines, opts.heap.shared()))?
            }
        },
    };
    out.write_all(cx, text.as_bytes())?;
    crate::store::Store::after_answer(&mut store, cx, &mut blaze_drive::profile::Profile::default())?;
    drop(store);
    crate::store::after_answer_printed(cx, opened.lent, &opened.home, false, phases.clock(), err)?;
    Ok(status)
}

/// One line into `text` (a full frame cuts the explanation short where it stood).
fn line(text: &mut blaze_own::String<&Frame>, args: core::fmt::Arguments<'_>) {
    use core::fmt::Write as _;
    let _ = text.write_fmt(args);
    text.push('\n');
}

/// What names a task as a path: the leaf table's paths, the answer's rows, the checkout's files.
struct Names<'n, 'm, 'a> {
    cx: &'n Cx,
    root: &'n Dir<ReadWrite>,
    leaves: &'n Leaves<'m>,
    opened: &'n OpenedRows<'m, 'a>,
    /// Each member crate's edition, from the stored unit graph, or why that graph did not read.
    editions: &'n Result<crate::engine_units::Editions<'n>, crate::engine_units::BackRefused>,
    frame: &'n Frame,
}

impl<'a> Names<'_, '_, 'a> {
    fn view(&self) -> &AnswerView<'a> {
        self.opened.rows.view()
    }

    /// The edition `path` is outlined under: its crate's, from the stored unit graph. `Err`
    /// says why there is none (rule 3).
    fn edition_of(&self, path: &str) -> Result<blaze_surface::Edition, blaze_own::String<&Frame>> {
        let mut why = blaze_own::String::new_in(self.frame);
        match self.editions {
            Ok(editions) => match editions.of(path) {
                Some(edition) => return Ok(edition),
                None => line_into(&mut why, format_args!("`{path}` is a file of no member crate of the stored unit graph, so no edition reads it")),
            },
            Err(refused) => line_into(&mut why, format_args!("`{path}` has no edition to be read under: {refused}")),
        }
        Err(why)
    }

    /// The checkout path whose outline task is `file`, from the leaf table.
    fn path_of(&self, file: Name) -> Option<&str> {
        (0..self.leaves.len()).map(|k| self.leaves.path(k)).find(|path| Name::file(path.as_bytes()) == file)
    }

    /// `path`'s text outlined under `edition` (its crate's, [`Names::edition_of`]), each item
    /// with a body by its chain of names, as `(chain, body)`.
    fn bodies(&self, path: &str, edition: blaze_surface::Edition) -> Result<blaze_own::Vec<(blaze_own::String<&Frame>, Name), &Frame>, CliError> {
        let mut bytes = Bytes::new_in(self.frame, "a source file `blaze why` names an item in");
        self.root.read_all(self.cx, &Path::new(path)?, &mut bytes)?;
        let text = core::str::from_utf8(bytes.as_slice()).map_err(|_| CliError::Text { what: "a source file is not UTF-8" })?;
        let erased = blaze_own::Erased::new(self.frame);
        let outline = blaze_file_items::outline(text, edition, erased.handle());
        let file = Name::file(path.as_bytes());
        let mut found = blaze_own::Vec::new_in(self.frame);
        for item in outline.items().iter() {
            let mut chain = blaze_own::String::new_in(self.frame);
            let mut at = Some(item);
            let mut names: blaze_own::Vec<&str, &Frame> = blaze_own::Vec::new_in(self.frame);
            while let Some(entry) = at {
                names.push(entry.name.map_or("_", |range| entry.text(text, range)));
                at = entry.parent.map(|up| outline.item(up));
            }
            for (i, name) in names.iter().rev().enumerate() {
                if i > 0 {
                    chain.push_str("::");
                }
                chain.push_str(name);
            }
            found.push((chain, work::body_name(file, &outline, item, text)));
        }
        Ok(found)
    }

    /// `name` as a path: a file's, a body's `file::item`, or its kind and subject.
    fn label(&self, name: Name) -> Result<blaze_own::String<&Frame>, CliError> {
        let mut shown = blaze_own::String::new_in(self.frame);
        let file = self.opened.held().row_header(name).map_err(EngineError::from)?.map_or(name, |row| row.facts.file);
        let path = match name.kind {
            Kind::FileItems | Kind::BodyCheck => self.path_of(if name.kind == Kind::FileItems { name } else { file }),
            _ => None,
        };
        match (name.kind, path) {
            (Kind::FileItems, Some(path)) => line_into(&mut shown, format_args!("`{path}`'s outline")),
            (Kind::BodyCheck, Some(path)) => match self.edition_of(path) {
                Ok(edition) => match self.bodies(path, edition)?.iter().find(|(_, body)| *body == name) {
                    // Its edition said: the one its file was outlined under to find it.
                    Some((chain, _)) => line_into(&mut shown, format_args!("the body of `{path}::{chain}` (read as edition {edition}, its crate's in the stored unit graph)")),
                    None => line_into(&mut shown, format_args!("a body in `{path}` no item of its text names today (read as edition {edition})")),
                },
                Err(why) => line_into(&mut shown, format_args!("a body in `{path}` ({why})")),
            },
            (kind, _) => {
                line_into(&mut shown, format_args!("{} ", kind.name()));
                for byte in &name.subject.0[..4] {
                    line_into(&mut shown, format_args!("{byte:02x}"));
                }
            }
        }
        Ok(shown)
    }
}

fn line_into(text: &mut blaze_own::String<&Frame>, args: core::fmt::Arguments<'_>) {
    use core::fmt::Write as _;
    let _ = text.write_fmt(args);
}

/// The cell's words: an outline's whole record or its surface, or its first bytes.
fn cell_words(id: &CellId, into: &mut blaze_own::String<&Frame>) {
    if id.cell == crate::engine_tasks::WHOLE {
        into.push_str("whole record");
    } else if id.cell == crate::engine_tasks::SURFACE {
        into.push_str("surface (what names read of the file)");
    } else {
        into.push_str("cell ");
        for byte in &id.cell.0[..4] {
            line_into(into, format_args!("{byte:02x}"));
        }
    }
}

/// The task `target` names, then each step of why it was entered, into `text`.
fn walk<'m, 'a>(
    names: &Names<'_, '_, '_>,
    target: &str,
    text: &mut blaze_own::String<&Frame>,
    load_lines: impl FnOnce() -> Result<Result<crate::engine_lines::Last<'m, 'a>, crate::engine_answer::Unreadable>, CliError>,
) -> Result<Status, CliError> {
    let (path, item) = match target.split_once("::") {
        Some((path, item)) => (path, Some(item)),
        None => (target, None),
    };
    let file = Name::file(path.as_bytes());
    let start = match item {
        None => file,
        Some(item) => {
            let edition = match names.edition_of(path) {
                Ok(edition) => edition,
                Err(why) => {
                    line(text, format_args!("{why}"));
                    return Ok(Status::FAILED);
                }
            };
            match names.bodies(path, edition)?.iter().find(|(chain, _)| chain.as_str() == item) {
                Some((_, body)) => *body,
                None => {
                    line(text, format_args!("`{path}` has no item `{item}` with a body today"));
                    return Ok(Status::FAILED);
                }
            }
        }
    };
    let view = names.view();
    let Some(task) = view.task(&start).filter(|task| view.row(*task).is_some()) else {
        line(text, format_args!("{} is no task of the stored answer (request {})", names.label(start)?, view.serial().0));
        return Ok(Status::FAILED);
    };
    // A refused body that stands on its reads (FR1): its stored refusal, and the first read
    // whose move would enter it again. A failed body whose refusal is not stored is an error.
    if start.kind == Kind::BodyCheck
        && !view.is_owed(task)
        && view.stands(task) == Some(true)
        && let Some(row) = view.row(task)
    {
        let refusal = load_lines()?.and_then(|lines| lines.body_refusal(start).map_err(crate::engine_answer::Unreadable::Lines));
        match refusal {
            Ok(Some(cause)) => {
                let mut trigger = blaze_own::String::new_in(names.frame);
                match row.reads().next().and_then(|cell| cell_id(view, cell)) {
                    Some(id) => {
                        line_into(&mut trigger, format_args!("{}'s ", names.label(id.of)?));
                        cell_words(&id, &mut trigger);
                    }
                    None => trigger.push_str("its own key"),
                }
                line(text, format_args!("stands refused: {cause}; reads {}; would be entered if {trigger} moved", row.read_count()));
            }
            Ok(None) if row.flags().0 & blaze_answer::Flags::FAILED != 0 => {
                line(text, format_args!("{}: the failed body's stored refusal is missing", names.label(start)?));
                return Ok(Status::FAILED);
            }
            Ok(None) => {}
            Err(why) => {
                line(text, format_args!("{why}"));
                return Ok(Status::FAILED);
            }
        }
    }
    // One step a task, each task once: the chain ends at the edit, or at a task seen already.
    let mut at = start;
    let mut seen: blaze_own::Vec<Name, &Frame> = blaze_own::Vec::new_in(names.frame);
    loop {
        let label = names.label(at)?;
        let Some(row) = view.task(&at).and_then(|task| view.row(task)) else {
            line(text, format_args!("{label}: no row in the stored answer"));
            break;
        };
        let serial = row.serial();
        let latest = if serial == view.serial() { " (the last request)" } else { "" };
        let n = serial.0;
        // The first read whose cell moved in the request that entered the row.
        let moved = row.reads().find(|cell| view.moved(*cell) == serial).and_then(|cell| cell_id(view, cell).map(|id| (id, view.digest(cell))));
        match moved {
            Some((read, now)) => {
                let mut cell = blaze_own::String::new_in(names.frame);
                cell_words(&read, &mut cell);
                let definer = names.label(read.of)?;
                line(text, format_args!("{label}: entered in request {n}{latest}: a read moved: {definer}'s {cell} (to {})", ContentIdShown(now.0)));
                seen.push(at);
                if seen.scan_for(&read.of).is_some() {
                    break;
                }
                at = read.of;
            }
            None if view.task(&at).is_some_and(|task| view.is_owed(task)) => {
                line(text, format_args!("{label}: owed since request {n}{latest}: an earlier request did not run it"));
                break;
            }
            None => {
                line(text, format_args!("{label}: entered in request {n}{latest}: new, or its key moved (its own text, or its tool); no read of it moved then"));
                break;
            }
        }
    }
    Ok(Status::OK)
}

/// A read's cell as the engine names it: its definer's name and its cell.
fn cell_id(view: &AnswerView<'_>, cell: blaze_answer::CellNo) -> Option<CellId> {
    let (definer, cell) = view.cell_key(cell)?;
    Some(CellId { of: view.name(definer)?, cell })
}

/// A digest's first bytes, as the steps show one.
struct ContentIdShown([u8; blaze_answer::DIGEST_BYTES]);

impl core::fmt::Display for ContentIdShown {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        for byte in &self.0[..8] {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

/// The checkout's stored answer handed to `with`, opened as [`explain`] opens it (`None`: none
/// stored, or one that does not read): what a command-level test asks of the rows' read lists
/// and definitions (engine_check_tests.rs `names_reads_of_bodies`). Nothing is written.
#[cfg(test)]
#[expect(clippy::too_many_arguments, reason = "the test's edge: each argument one specific capability or handle")]
pub(crate) fn with_rows<R>(
    cx: &Cx,
    fs: &bstd::fs::Fs,
    host: &bstd::host::Host,
    rng: &mut bstd::rng::Rng,
    root: &Dir<ReadWrite>,
    opts: &Opts<'_>,
    phases: &mut Phases,
    err: &Out,
    with: impl FnOnce(&OpenedRows<'_, '_>) -> R,
) -> Result<Option<R>, CliError> {
    let frame = cx.frame();
    let erased = blaze_own::Erased::new(frame);
    let place = &opts.place;
    let opened = crate::store::open_for_command(cx, fs, host, rng, place.home, place.max_store_bytes, root, place.checkout, phases.clock(), err, opts.heap)?;
    let mut store = crate::store::CommandStore::new(cx, &opened.lent, false, opened.open_ns, None, phases.clock().clone(), err, erased.handle())?;
    let answer_root = crate::engine_answer::root_name(place.checkout, frame);
    let got = match crate::engine_answer::load_pointer(cx, &mut store, &answer_root)? {
        Some(Ok(pointer)) => match OpenedRows::open(cx, &mut store, pointer.root, opts.heap.shared())? {
            Ok(opened) => Some(with(&opened)),
            Err(_) => None,
        },
        _ => None,
    };
    crate::store::Store::after_answer(&mut store, cx, &mut blaze_drive::profile::Profile::default())?;
    drop(store);
    crate::store::after_answer_printed(cx, opened.lent, &opened.home, false, phases.clock(), err)?;
    Ok(got)
}

/// One stored row as a test judges it ([`rows_map`]).
#[cfg(test)]
pub(crate) struct TestRow {
    pub(crate) out: blaze_ids::ContentId,
    pub(crate) file: Name,
    pub(crate) failed: bool,
    pub(crate) findings: u32,
    /// The request that made the row.
    pub(crate) serial: u64,
    /// The first read whose cell moved in the request that made the row (what entered it, as
    /// `blaze why` reconstructs it); `None` for a row no moved read entered.
    pub(crate) entered_by: Option<CellId>,
    pub(crate) defines: std::vec::Vec<(blaze_drive::cells::Cell, blaze_ids::ContentId)>,
    pub(crate) reads: std::vec::Vec<(CellId, blaze_ids::ContentId)>,
}

/// Every row of the opened answer by name, each with its defines and its reads (each read with
/// the content its cell holds there: the rows form keeps no seen digest, `RowHeaders::row_reads`).
/// A test's whole-answer judgement; nothing in blaze reads an answer whole.
#[cfg(test)]
pub(crate) fn rows_map(opened: &OpenedRows<'_, '_>) -> std::collections::BTreeMap<Name, TestRow> {
    use blaze_engine::last::LastAnswer as _;
    let heap = blaze_own::testing::heap();
    let alloc = blaze_own::Alloc::from(heap.shared());
    let held = opened.held();
    let mut rows = std::collections::BTreeMap::new();
    let mut task = 0u32;
    while let Some(name) = opened.rows.name(blaze_answer::TaskId(task)) {
        task += 1;
        let Some(header) = held.row_header(name).expect("a row header") else { continue };
        let defines = held.row_defines(name, alloc).expect("a row's defines").expect("its defines");
        let reads = held.row_reads(name, alloc).expect("a row's reads").expect("its reads");
        let view = opened.rows.view();
        let row = view.row(blaze_answer::TaskId(task - 1)).expect("a row its header names");
        let entered_by = row.reads().find(|cell| view.moved(*cell) == row.serial()).and_then(|cell| cell_id(view, cell));
        rows.insert(name, TestRow {
            out: header.facts.out,
            file: header.facts.file,
            failed: header.facts.failed,
            findings: header.facts.findings,
            serial: row.serial().0,
            entered_by,
            defines: defines.iter().copied().collect(),
            reads: reads.iter().copied().collect(),
        });
    }
    rows
}

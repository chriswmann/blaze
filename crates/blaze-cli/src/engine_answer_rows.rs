//! `engine-check`'s stored answer in blaze-answer's form (runtime.md, "The answer's stored form",
//! F0), behind the seam blaze-engine last.rs states: since D5 (docs/v2/plan/design/
//! request-rows-spill.md) the only stored form. [`RowsAnswer`] answers the seam over the
//! segments read in place; [`PagesAnswer`] answers it over an answer held whole in memory
//! ([`Kept`], a test's), so a test compares the two by one type parameter (rule 78).
//!
//! ```text
//! names           engine.<16 hex>.<64 hex>.rows   the root's key alone (under the answer's name,
//!                                                 engine_answer.rs `root_name`, then
//!                                                 `tools_digest`: [`root_names`])
//!                 engine.<16 hex>.<64 hex>.rows.segments   an indexed root of the live segments, lines and row payloads
//!                 engine.tree.<64 hex of H(tree digest, every kind's tool)>   and its `.segments`:
//!                 the same keys, so a second worktree at the same tree finds the answer
//! the root        blaze-answer's root bytes, under the key of its bytes ([`root_key`])
//! a segment       its bytes, under its `SegmentRef::id` (the digest of its bytes)
//! the summary     files u32 | printed u8 (bit 0 names checked, 1 bodies whole, 2 replayable) |
//!                 findings u32 | owed u32: the certificate's facts, as the pointer's | the
//!                 places record's key [32]
//! ```
//!
//! A root's keys are a set to the store, not an order ([`save_rows`]), so the root's
//! key is alone under its name and the segments are kept under a second.
//!
//! The write ([`write_effects`]): every new segment, then the root, then the four pins, in that
//! order, all before the store's one commit after the answer. The commit makes them visible at
//! once (the store's generation flip, blaze-cas plain): a crash before it leaves the last root
//! and its segments as they were, because a segment is immutable and no write here deletes one.
//! The order alone, without the flip, already never pins a root whose segment is not put: the
//! cut test in engine_answer_rows_tests.rs cuts the writes at every point.
//!
//! The read: [`load_root`] (the name's one key, the root's bytes), [`certified`] (the root alone:
//! no segment read), then [`load_rows`] (the segments mapped where the store holds them). One
//! that cannot be read is [`RowsUnreadable`]: a note says which and why, and the request answers
//! in full and writes the answer anew (a stated path, rule 3); a root of another form is an old
//! home's, reported and rebuilt (rule 26).
//!
//! The engine over this form: `Engine<RowsAnswer>`'s finish folds the request's writes into a
//! [`RowsFolded`] (blaze-engine overlay.rs `Fold`); the command then hands it what only the
//! request's end knows ([`Close`]: the tree, what it printed, the lines record, each row's record
//! key) and [`RowsFolded::commit`] writes the next answer's segments, each row the request put at
//! the serial blaze-engine's `Generations` gives it. A file's plan, the owed tasks and cells and
//! the rows with findings are each read from their own column (blaze-answer kinds 5 to 8), so no
//! question walks the rows (engine_answer_columns_tests.rs counts them).
#![cfg_attr(not(test), expect(dead_code, reason = "the rows form waits on the switch (runtime.md D5); its tests use it today"))]

use core::fmt;
use core::sync::atomic::{AtomicU64, Ordering};

use blaze_answer::{
    AnswerError, AnswerView, CellDigest, CellNo, Commit, DEFINE_BYTES, Effects, Flags, LinesKey, MAX_READS_PER_ROW, Plant, ROW_COLD_BYTES, ROW_FIXED_BYTES, RowIn, RowView, RunWriter, SegmentKind,
    RootView, SegmentRef, Serial, TaskId, TreeDigest, Write, has_findings,
};
use blaze_core::Driver;
use blaze_drive::cells::Cell;
use blaze_drive::key::ABSENT;
use blaze_drive::{Key, Name};
use blaze_engine::last::{Found, LastAnswer, LastError, LastRow, NextAnswer, NextRow, ReadOf, Touched};
use blaze_engine::pages::Kept;
use blaze_engine::{Answer, CellId, EngineError, Fold, Phase, Planned, Row, Stage, Tools, Work};
use blaze_ids::ContentId;
use blaze_own::{AVec, Alloc, SharedAlloc, Vec};
use bstd::Cx;
use bstd::mem::Frame;

use crate::CliError;
use crate::engine_answer::{Facts, Printed};
use crate::store::{CommandStore, Sharing, Store as _};

/// The domain of a root's store key: the digest of its bytes.
const ROOT_DOMAIN: &str = "blaze-cli engine answer rows root";
const TREE_DOMAIN: &str = "blaze-cli engine answer tree";

/// The summary's bytes: files u32, printed u8, findings u32, owed u32, then the places record's
/// key ([`encode_places`]): the root names every record of its answer.
pub(crate) const SUMMARY_BYTES: usize = 4 + 1 + 4 + 4 + 32;

/// One binary search's probes at the cap of a segment (2^22 rows: 22 steps of a u32).
const PROBE_BYTES: u64 = 4 * 22;
/// A name's search in one dictionary: its filter's three words and 22 steps of an index and a
/// 33-byte name.
const NAME_PROBE_BYTES: u64 = 3 * 8 + 22 * (4 + 33);
/// A cell's search in one dictionary: its filter and 22 steps of an index, a definer and a cell.
const CELL_PROBE_BYTES: u64 = 3 * 8 + 22 * (4 + 4 + 16);
/// A row's fixed and cold fields.
const ROW_BYTES: u64 = (ROW_FIXED_BYTES + ROW_COLD_BYTES) as u64;
/// A read, at most: the widest a read list packs one (32 bits).
const READ_BYTES_MOST: u64 = 4;

/// The certificate's facts and the places record's key as the root's summary.
pub(crate) fn summary(facts: &Facts, places: Key) -> [u8; SUMMARY_BYTES] {
    let mut out = [0u8; SUMMARY_BYTES];
    out[0..4].copy_from_slice(&facts.files.to_le_bytes());
    let printed = facts.printed;
    out[4] = u8::from(printed.names) | u8::from(printed.bodies_whole) << 1 | u8::from(printed.replayable) << 2;
    out[5..9].copy_from_slice(&facts.findings.to_le_bytes());
    out[9..13].copy_from_slice(&facts.owed.to_le_bytes());
    out[13..45].copy_from_slice(&places.0.0);
    out
}

fn word(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

/// The facts and the places record's key a summary holds; `None`: not a summary of this form.
fn facts_of(bytes: &[u8]) -> Option<(Facts, Key)> {
    if bytes.len() != SUMMARY_BYTES || bytes[4] > 7 {
        return None;
    }
    let printed = Printed { names: bytes[4] & 1 != 0, bodies_whole: bytes[4] & 2 != 0, replayable: bytes[4] & 4 != 0 };
    let mut places = [0u8; 32];
    places.copy_from_slice(&bytes[13..45]);
    Some((Facts { files: word(bytes, 0), printed, findings: word(bytes, 5), owed: word(bytes, 9) }, Key(ContentId(places))))
}

/// The store key of a root's bytes.
pub(crate) fn root_key(bytes: &[u8]) -> Key {
    Key(ContentId::of(ROOT_DOMAIN, bytes))
}

/// The four names a rows answer hangs from: the checkout's (its root, its segments) and the
/// tree's (the same two, by the tree's digest).
pub(crate) struct RootNames<'f> {
    pub(crate) checkout: blaze_own::String<&'f Frame>,
    pub(crate) checkout_segments: blaze_own::String<&'f Frame>,
    pub(crate) tree: blaze_own::String<&'f Frame>,
    pub(crate) tree_segments: blaze_own::String<&'f Frame>,
}

/// The names of the rows answer saved under the answer name `name` for `tools`, and of the
/// answer of the tree `tree`. The checkout's are under `name` (engine_answer.rs `root_name`,
/// `scoped_root_name` or a base slot's prefix: local, its path hashed in), [`checkout_names`];
/// the tree's hold only the tree's digest and the tools (rule 25). [`certified`] reads no tools,
/// so the checkout's names keep them: the tools' digest before `.rows`.
pub(crate) fn root_names<'f>(name: &str, tools: &Tools, tree: &TreeDigest, frame: &'f Frame) -> RootNames<'f> {
    let (checkout_name, checkout_segments) = checkout_names(name, tools, frame);
    let mut input = blaze_ids::Hasher::new(TREE_DOMAIN);
    input.update(&tree.0);
    for tool in tools.0.iter() {
        input.id(&tool.0);
    }
    let tree_name = bstd::mem::format_in!(frame, "engine.tree.{:x}", input.finish());
    RootNames {
        checkout: checkout_name,
        checkout_segments,
        tree_segments: bstd::mem::format_in!(frame, "{}.segments", tree_name.as_str()),
        tree: tree_name,
    }
}

/// [`root_names`]' checkout half: the names of the rows root and of its segments' indexes saved
/// under the answer name `name`, which no tree enters. Each starts `{name}.`, so what unroots or
/// renews an answer's names by its prefix (engine_answer.rs `is_checkout_root`) reaches them.
pub(crate) fn checkout_names<'f>(name: &str, tools: &Tools, frame: &'f Frame) -> (blaze_own::String<&'f Frame>, blaze_own::String<&'f Frame>) {
    let base = bstd::mem::format_in!(frame, "{name}.{:x}", crate::engine_answer::tools_digest(tools));
    (bstd::mem::format_in!(frame, "{}.rows", base.as_str()), bstd::mem::format_in!(frame, "{}.rows.segments", base.as_str()))
}

/// Whether every name the rows answer saved under the answer name `name` for `tools` hangs from
/// is live in `lent`'s manifest ([`save_rows`]: `{name}.answer`, the index naming the root, its
/// places and lines; the checkout's rows root and its segments' indexes, [`checkout_names`]):
/// the certificate's check, with no record read, that nothing it would stand on was evicted.
pub(crate) fn rows_live<D: Driver>(lent: &blaze_cas::plain::Lent<D, crate::store::StoreAlloc>, name: &str, tools: &Tools, frame: &Frame) -> bool {
    let answer = bstd::mem::format_in!(frame, "{name}.{}", crate::engine_answer::ANSWER_ROOT);
    let (rows, segments) = checkout_names(name, tools, frame);
    [answer.as_str(), rows.as_str(), segments.as_str()].iter().all(|one| lent.root_named(one).is_some())
}

/// Why the stored rows answer is not read: the request answers in full and writes it anew.
#[derive(Debug)]
pub(crate) enum RowsUnreadable {
    /// The name holds other than one key (its root's).
    Names { bytes: usize },
    /// A record the name names is not in the store.
    Missing { key: Key },
    /// The bytes under the named key do not authenticate as that root.
    RootDigest { expected: Key, found: Key },
    /// The root or a segment (blaze-answer), or the seam's reading of a row.
    Answer(LastError),
    /// The root's summary is not this form's.
    Summary { bytes: usize },
    /// The places record the pointer names (D5, [`decode_places`]).
    Places(PlacesUnreadable),
}

impl fmt::Display for RowsUnreadable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let RowsUnreadable::Answer(LastError::Answer(AnswerError::Format { .. })) = self {
            return write!(f, "the stored engine answer is an old home's answer (another form of blaze-answer's root), rebuilt (rule 26)");
        }
        write!(f, "the stored engine answer's rows are not read (engine_answer_rows.rs `load_rows`): ")?;
        match self {
            RowsUnreadable::Names { bytes } => write!(f, "its name holds {bytes} bytes, not its root's one key")?,
            RowsUnreadable::Missing { key } => write!(f, "{key:?}, which its name names, is not in the store")?,
            RowsUnreadable::RootDigest { expected, found } => write!(f, "the named root {expected:?} has digest {found:?}")?,
            RowsUnreadable::Answer(why) => write!(f, "{why}")?,
            RowsUnreadable::Summary { bytes } => write!(f, "its root's summary is {bytes} bytes, not the certificate's {SUMMARY_BYTES}")?,
            RowsUnreadable::Places(why) => write!(f, "its places record does not read ({why:?})")?,
        }
        write!(f, "; answering in full and writing them anew")
    }
}

/// The root the checkout's name names, as stored.
pub(crate) struct RowsRoot<'m> {
    pub(crate) key: Key,
    directory: RootView<'m>,
    facts: Facts,
    places: Key,
}

impl<'m> RowsRoot<'m> {
    /// The tree the root answers.
    pub(crate) fn tree(&self) -> TreeDigest {
        self.directory.tree()
    }

    /// The live segments the root names.
    pub(crate) fn segments<'s>(&self, alloc: SharedAlloc<'s>) -> Vec<SegmentRef, SharedAlloc<'s>> {
        let mut out = Vec::new_in(alloc);
        out.extend(self.directory.segments());
        out
    }

    /// The places record's key, from the root's summary.
    pub(crate) fn places(&self) -> Key {
        self.places
    }

    /// The root's own bytes' lines record key.
    pub(crate) fn lines(&self) -> Key {
        Key(ContentId(self.directory.lines().0))
    }

    pub(crate) fn open(key: Key, bytes: &'m [u8]) -> Result<Self, RowsUnreadable> {
        if bytes.len() > RootView::MAX_BYTES {
            let why = AnswerError::Cap { what: "root bytes", cap: RootView::MAX_BYTES as u64 };
            return Err(RowsUnreadable::Answer(why.into()));
        }
        let found = root_key(bytes);
        if found != key {
            return Err(RowsUnreadable::RootDigest { expected: key, found });
        }
        let directory = RootView::parse(bytes).map_err(|why| RowsUnreadable::Answer(why.into()))?;
        let summary = directory.summary();
        let (facts, places) = facts_of(summary).ok_or(RowsUnreadable::Summary { bytes: summary.len() })?;
        Ok(Self { key, directory, facts, places })
    }
}

/// The root the name `name` names, in place: `None` when there is none.
pub(crate) fn load_root<'m, D: Driver, S: Sharing>(cx: &Cx, store: &mut CommandStore<'m, '_, D, S>, name: &str) -> Result<Option<Result<RowsRoot<'m>, RowsUnreadable>>, CliError> {
    let Some(keys) = store.named(name)? else { return Ok(None) };
    if keys.len() != 32 {
        return Ok(Some(Err(RowsUnreadable::Names { bytes: keys.len() })));
    }
    let mut id = [0u8; 32];
    id.copy_from_slice(keys);
    let key = Key(ContentId(id));
    let Some(held) = store.get(cx, key)? else { return Ok(Some(Err(RowsUnreadable::Missing { key }))) };
    let bytes: &'m [u8] = held.bytes;
    Ok(Some(RowsRoot::open(key, bytes)))
}

/// The certificate from the root alone, no segment read: the root answers `tree`, nothing is
/// owed, and the last request's every line is in its lines record.
pub(crate) fn certified(root: &RowsRoot<'_>, tree: &TreeDigest) -> bool {
    root.directory.tree() == *tree && root.facts.owed == 0 && root.facts.printed.replayable
}

/// The answer `root` names, its segments as the store holds them (mapped where committed). A
/// store's own error stops the command; an answer that cannot be read is the stated path.
pub(crate) fn load_rows<'m: 'a, 'a, D: Driver, S: Sharing>(cx: &Cx, store: &mut CommandStore<'m, '_, D, S>, root: &RowsRoot<'m>, alloc: SharedAlloc<'a>) -> Result<Result<RowsAnswer<'a>, RowsUnreadable>, CliError> {
    let mut failed: Option<CliError> = None;
    let opened = RowsAnswer::open(
        root,
        |one: &SegmentRef| match store.get(cx, Key(one.id)) {
            Ok(found) => found.map(|held| held.bytes),
            Err(error) => {
                crate::engine_names::keep_first(&mut failed, error);
                None
            }
        },
        Plant::None,
        alloc,
    );
    if let Some(error) = failed {
        return Err(error);
    }
    Ok(opened)
}

/// The certificate's running counts a rows answer carries in its summary, kept as rows are put
/// and retired (never by walking every row): the files outlined and the rows with findings.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) struct Counts {
    pub(crate) files: u32,
    pub(crate) findings: u32,
}

/// The counters of what a form's questions touched.
#[derive(Default)]
struct Counters {
    rows: AtomicU64,
    reads: AtomicU64,
    readers: AtomicU64,
    bytes: AtomicU64,
}

impl Counters {
    fn add(counter: &AtomicU64, n: u64) {
        counter.fetch_add(n, Ordering::Relaxed);
    }

    fn get(&self) -> Touched {
        Touched {
            rows: self.rows.load(Ordering::Relaxed),
            reads: self.reads.load(Ordering::Relaxed),
            readers: self.readers.load(Ordering::Relaxed),
            bytes: self.bytes.load(Ordering::Relaxed),
        }
    }
}

fn len64(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

fn len32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// The engine's stage of a row's stage byte.
fn stage_of(byte: u8) -> Result<Stage, LastError> {
    Stage::ALL.get(usize::from(byte)).copied().ok_or(LastError::Stage { found: byte })
}

fn stage_byte(stage: Stage) -> u8 {
    u8::try_from(stage.index()).unwrap_or(u8::MAX)
}

fn has(flags: Flags, flag: u8) -> bool {
    flags.0 & flag != 0
}

/// A row counted as a file outlined: an `Outlines` row (an owed one with no row of its own is
/// a plan, not a row).
fn is_file(stage: u8, flags: Flags, key: Key) -> bool {
    stage == stage_byte(Stage::Outlines) && !(has(flags, Flags::OWED) && key == Key::default())
}

/// The last answer in blaze-answer's form, read in place: every question probes the segments
/// newest to oldest and reads the fields it needs, nothing decoded whole.
pub(crate) struct RowsAnswer<'a> {
    view: AnswerView<'a>,
    facts: Facts,
    /// The root's and every live segment's bytes.
    bytes: u64,
    rows_segments: u64,
    cells_segments: u64,
    dicts: u64,
    runs: u64,
    plans: u64,
    findings: u64,
    counters: Counters,
    /// The rows asked of this answer by kind ([`RowsAnswer::asked_with`]): the profile's `stored
    /// answer rows asked` line.
    asked: Asked<'a>,
}

/// A request's rows asked of a rows answer by kind: each kind's asks (repeats included), and
/// one bit a task id asked, so distinct tasks are told apart without a map, also across two
/// readings of one root ([`RowsAnswer::asked_with`]; rule 18: sized by the answer's
/// dictionary, fixed when opened).
struct Asked<'a> {
    asks: [AtomicU64; blaze_drive::key::KINDS],
    seen: Vec<AtomicU64, SharedAlloc<'a>>,
}

impl<'a> Asked<'a> {
    fn new_in(tasks: u32, alloc: SharedAlloc<'a>) -> Asked<'a> {
        let words = usize::try_from(tasks.div_ceil(64)).unwrap_or(usize::MAX);
        let mut seen = Vec::with_capacity_in(words, alloc);
        seen.extend((0..words).map(|_| AtomicU64::new(0)));
        Asked { asks: core::array::from_fn(|_| AtomicU64::new(0)), seen }
    }

    fn ask(&self, task: TaskId, kind: blaze_drive::Kind) {
        Counters::add(&self.asks[kind.index()], 1);
        let (word, bit) = (usize::try_from(task.0 / 64).unwrap_or(usize::MAX), 1u64 << (task.0 % 64));
        if let Some(word) = self.seen.get(word) {
            word.fetch_or(bit, Ordering::Relaxed);
        }
    }
}

/// The rows a request asked of its stored answer, by kind: each kind's asks and distinct tasks
/// ([`RowsAnswer::asked_with`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct AskedByKind {
    pub(crate) asks: [u64; blaze_drive::key::KINDS],
    pub(crate) distinct: [u64; blaze_drive::key::KINDS],
}

impl Default for AskedByKind {
    fn default() -> AskedByKind {
        AskedByKind { asks: [0; blaze_drive::key::KINDS], distinct: [0; blaze_drive::key::KINDS] }
    }
}

/// `rows asked N (M distinct): Kind asks/distinct ...`: the profile's `stored answer` line.
impl fmt::Display for AskedByKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (asks, distinct): (u64, u64) = (self.asks.iter().sum(), self.distinct.iter().sum());
        write!(f, "rows asked {asks} ({distinct} distinct):")?;
        for kind in blaze_drive::Kind::ALL {
            let at = kind.index();
            if self.asks[at] > 0 {
                write!(f, " {kind:?} {}/{}", self.asks[at], self.distinct[at])?;
            }
        }
        Ok(())
    }
}

/// A rows answer's reads of one row, in read order, each counted as walked.
pub(crate) struct CountedReads<'r> {
    inner: blaze_answer::Reads<'r>,
    walked: &'r AtomicU64,
}

impl Iterator for CountedReads<'_> {
    type Item = CellNo;

    fn next(&mut self) -> Option<CellNo> {
        let cell = self.inner.next()?;
        Counters::add(self.walked, 1);
        Some(cell)
    }
}

/// A rows answer's defines of one row, by cell.
pub(crate) struct RowDefines<'r> {
    row: RowView<'r>,
    at: usize,
    count: usize,
}

impl Iterator for RowDefines<'_> {
    type Item = (CellNo, CellDigest);

    fn next(&mut self) -> Option<(CellNo, CellDigest)> {
        if self.at == self.count {
            return None;
        }
        let one = self.row.define(self.at);
        self.at += 1;
        Some(one)
    }
}

impl<'a> RowsAnswer<'a> {
    /// `name`'s row's facts and the store key of the record its last entry made (the row's cold
    /// `record`; `None` when it is the zero key: a plan never made), or `None` for no row: what
    /// the page form's header gave (engine_answer.rs `Stored::header`), read in place (D5).
    pub(crate) fn header(&self, name: Name) -> Result<Option<(blaze_engine::RowFacts, Option<Key>)>, LastError> {
        let Some(task) = self.task(&name) else { return Ok(None) };
        let Some(facts) = self.row(task)?.as_ref().and_then(blaze_engine::RowFacts::of_last) else { return Ok(None) };
        let record = self.view().row(task).map(|row| row.record()).filter(|key| *key != Key::default());
        Ok(Some((facts, record)))
    }

    /// Open children of an authenticated root, reusing the checked directory and summary.
    pub(crate) fn open<F: FnMut(&SegmentRef) -> Option<&'a [u8]>>(root: &RowsRoot<'a>, fetch: F, plant: Plant, alloc: SharedAlloc<'a>) -> Result<RowsAnswer<'a>, RowsUnreadable> {
        let view = AnswerView::from_root(root.directory, fetch, plant, alloc).map_err(|why| RowsUnreadable::Answer(why.into()))?;
        let segments = view.segments();
        let count = |kind: SegmentKind| len64(segments.iter().filter(|one| one.kind == kind).count());
        let bytes = len64(root.directory.byte_len()) + segments.iter().map(|one| one.len).sum::<u64>();
        let (rows_segments, cells_segments, dicts, runs) = (count(SegmentKind::Rows), count(SegmentKind::Cells), count(SegmentKind::Dict), count(SegmentKind::Run));
        let (plans, findings) = (count(SegmentKind::Plans), count(SegmentKind::Findings));
        let asked = Asked::new_in(view.tasks(), alloc);
        Ok(RowsAnswer { view, facts: root.facts, bytes, rows_segments, cells_segments, dicts, runs, plans, findings, counters: Counters::default(), asked })
    }

    /// No answer yet (a first request, or one the store could not read): no row, no segment,
    /// serial 0.
    pub(crate) fn empty(alloc: SharedAlloc<'a>) -> RowsAnswer<'a> {
        let view = AnswerView::empty(Plant::None, alloc);
        RowsAnswer { view, facts: Facts::default(), bytes: 0, rows_segments: 0, cells_segments: 0, dicts: 0, runs: 0, plans: 0, findings: 0, counters: Counters::default(), asked: Asked::new_in(0, alloc) }
    }

    /// The view: what the next request's [`RowsNext`] is made over.
    pub(crate) fn view(&self) -> &AnswerView<'a> {
        &self.view
    }

    /// The certificate's facts the root's summary holds.
    pub(crate) fn facts(&self) -> Facts {
        self.facts
    }

    /// The running counts the next request starts from.
    pub(crate) fn counts(&self) -> Counts {
        Counts { files: self.facts.files, findings: self.facts.findings }
    }

    /// The root's and every live segment's bytes: the answer's whole size.
    pub(crate) fn bytes(&self) -> u64 {
        self.bytes
    }

    /// The rows asked of this answer and of `other` (another reading of the same root: one task
    /// dictionary) so far, by kind: asks added, distinct tasks over both readings' union.
    pub(crate) fn asked_with(&self, other: Option<&RowsAnswer<'_>>) -> AskedByKind {
        let mut out = AskedByKind::default();
        for at in 0..blaze_drive::key::KINDS {
            out.asks[at] = self.asked.asks[at].load(Ordering::Relaxed) + other.map_or(0, |other| other.asked.asks[at].load(Ordering::Relaxed));
        }
        let words = self.asked.seen.len().max(other.map_or(0, |other| other.asked.seen.len()));
        for word in 0..words {
            let mine = self.asked.seen.get(word).map_or(0, |one| one.load(Ordering::Relaxed));
            let theirs = other.and_then(|other| other.asked.seen.get(word)).map_or(0, |one| one.load(Ordering::Relaxed));
            let mut bits = mine | theirs;
            while bits != 0 {
                let bit = u64::from(bits.trailing_zeros());
                bits &= bits - 1;
                let task = TaskId(u32::try_from(u64::try_from(word).unwrap_or(u64::MAX) * 64 + bit).unwrap_or(u32::MAX));
                if let Some(name) = self.view.name(task) {
                    out.distinct[name.kind.index()] += 1;
                }
            }
        }
        out
    }

    /// `task`'s plan claim as its file's stored plan digest reads it (blaze-engine pages.rs
    /// `stored_plan_digest`): its row's key, phase and source when it stands for `file` (not owed,
    /// not another file's). A plan read, as the page form's file plan record was: its bytes are
    /// counted, never a row ask ([`RowsAnswer::asked_with`] tells the rows asked).
    fn plan_claim(&self, task: TaskId, file: TaskId) -> Result<Option<(Key, Phase, ContentId)>, LastError> {
        Counters::add(&self.counters.bytes, self.rows_segments * PROBE_BYTES + ROW_BYTES);
        let Some(row) = self.view.row(task) else { return Ok(None) };
        if row.file() != file || self.view.is_owed(task) {
            return Ok(None);
        }
        Ok(Some((row.key(), Phase::new(stage_of(row.stage())?, row.wave()), row.source())))
    }

    fn row_view(&self, task: TaskId) -> Option<RowView<'_>> {
        Counters::add(&self.counters.rows, 1);
        if let Some(name) = self.view.name(task) {
            self.asked.ask(task, name.kind);
        }
        Counters::add(&self.counters.bytes, self.rows_segments * PROBE_BYTES + ROW_BYTES);
        self.view.row(task)
    }

    fn counted<'r>(&'r self, row: RowView<'r>) -> CountedReads<'r> {
        Counters::add(&self.counters.bytes, 4 + len64(row.read_count()) * READ_BYTES_MOST);
        CountedReads { inner: row.reads(), walked: &self.counters.reads }
    }

    fn moved(&self, cell: CellNo) -> Serial {
        Counters::add(&self.counters.bytes, self.cells_segments * (PROBE_BYTES + 8));
        self.view.moved(cell)
    }

    fn name_of(&self, task: TaskId, what: &'static str) -> Result<Name, LastError> {
        self.view.name(task).ok_or(LastError::NoName { what, id: task.0 })
    }

    fn planned(&self, task: TaskId, row: RowView<'_>) -> Result<Planned, LastError> {
        Ok(Planned { name: self.name_of(task, "a task")?, phase: Phase::new(stage_of(row.stage())?, row.wave()), source: row.source(), file: self.name_of(row.file(), "a file")? })
    }
}

impl<'a> LastAnswer for RowsAnswer<'a> {
    type Task = TaskId;
    type Cell = CellNo;
    type Reads<'r>
        = CountedReads<'r>
    where
        Self: 'r;
    type Defines<'r>
        = RowDefines<'r>
    where
        Self: 'r;
    /// The rows form keeps no seen digests: its rows stand by generation (last.rs).
    type Seen<'r>
        = core::iter::Empty<(CellNo, ContentId)>
    where
        Self: 'r;

    fn serial(&self) -> Serial {
        self.view.serial()
    }

    fn certificate(&self, tree: &TreeDigest) -> bool {
        self.view.tree() == *tree && self.facts.owed == 0 && self.facts.printed.replayable
    }

    fn task(&self, name: &Name) -> Option<TaskId> {
        Counters::add(&self.counters.bytes, self.dicts * NAME_PROBE_BYTES);
        self.view.task(name)
    }

    fn name(&self, task: TaskId) -> Option<Name> {
        Counters::add(&self.counters.bytes, 33);
        self.view.name(task)
    }

    fn cell(&self, id: &CellId) -> Option<CellNo> {
        Counters::add(&self.counters.bytes, self.dicts * (NAME_PROBE_BYTES + CELL_PROBE_BYTES));
        self.view.cell(&id.of, &id.cell)
    }

    fn cell_id(&self, cell: CellNo) -> Option<CellId> {
        Counters::add(&self.counters.bytes, 4 + 16 + 33);
        let (definer, key) = self.view.cell_key(cell)?;
        Some(CellId { of: self.view.name(definer)?, cell: key })
    }

    fn row(&self, task: TaskId) -> Result<Option<LastRow>, LastError> {
        let Some(row) = self.row_view(task) else { return Ok(None) };
        Ok(Some(LastRow {
            key: row.key(),
            out: row.out(),
            serial: row.serial(),
            phase: Phase::new(stage_of(row.stage())?, row.wave()),
            file: self.name_of(row.file(), "a file")?,
            source: row.source(),
            flags: row.flags(),
            findings: row.findings(),
            reads: len32(row.read_count()),
            defines: len32(row.define_count()),
        }))
    }

    fn reads(&self, task: TaskId) -> Option<CountedReads<'_>> {
        let row = self.row_view(task)?;
        Some(self.counted(row))
    }

    fn defines(&self, task: TaskId) -> Option<RowDefines<'_>> {
        let row = self.row_view(task)?;
        let count = row.define_count();
        Counters::add(&self.counters.bytes, len64(count) * len64(DEFINE_BYTES));
        Some(RowDefines { row, at: 0, count })
    }

    fn stands(&self, task: TaskId) -> Option<bool> {
        let row = self.row_view(task)?;
        let serial = row.serial();
        let mut reads = self.counted(row);
        Some(reads.all(|cell| self.moved(cell) <= serial))
    }

    /// The read list is in read order: the read is found in the reverse index, in place, one
    /// binary search for the cell and one for the task in each run (blaze-answer
    /// `AnswerView::reads_cell`), O(runs log), never a walk of the row's reads (plan row B1).
    fn read_of(&self, task: TaskId, cell: CellNo) -> Result<ReadOf, LastError> {
        let Some(row) = self.row_view(task) else { return Ok(ReadOf { found: Found::NotRead, compared: 0 }) };
        let (read, compared) = self.view.reads_cell(cell, task)?;
        Counters::add(&self.counters.bytes, self.runs * (2 * PROBE_BYTES + 8));
        let found = match read {
            true => Found::ReadAt(row.serial()),
            false => Found::NotRead,
        };
        Ok(ReadOf { found, compared })
    }

    fn digest(&self, cell: CellNo) -> CellDigest {
        // The definer's row's define entry (blaze-answer `AnswerView::digest`): one row.
        Counters::add(&self.counters.rows, 1);
        Counters::add(&self.counters.bytes, 4 + 16 + self.rows_segments * PROBE_BYTES + ROW_BYTES + PROBE_BYTES + len64(DEFINE_BYTES));
        self.view.digest(cell)
    }

    fn content(&self, cell: CellNo) -> ContentId {
        ContentId(self.digest(cell).0)
    }

    fn moved(&self, cell: CellNo) -> Serial {
        RowsAnswer::moved(self, cell)
    }

    fn seen(&self, _task: TaskId) -> Option<core::iter::Empty<(CellNo, ContentId)>> {
        None
    }

    fn readers<'m>(&self, cell: CellNo, alloc: Alloc<'m>) -> Result<AVec<'m, TaskId>, LastError> {
        let found = self.view.readers(cell, alloc)?;
        Counters::add(&self.counters.readers, len64(found.len()));
        Counters::add(&self.counters.bytes, self.runs * (PROBE_BYTES + 8) + 4 * len64(found.len()));
        Ok(found)
    }

    /// The file's plan: the plans runs (kind 5), one binary search each, O(the plan).
    fn file_tasks<'m>(&self, file: TaskId, alloc: Alloc<'m>) -> Result<AVec<'m, TaskId>, LastError> {
        let out = self.view.file_tasks(file, alloc)?;
        Counters::add(&self.counters.bytes, self.plans * (PROBE_BYTES + 8) + 4 * len64(out.len()));
        Ok(out)
    }

    /// The owed tasks segment (kind 7), then each owed task's row for its plan: O(owed).
    fn owed<'m>(&self, alloc: Alloc<'m>) -> Result<AVec<'m, Planned>, LastError> {
        let mut out = Vec::new_in(alloc);
        for task in self.view.owed() {
            Counters::add(&self.counters.bytes, 4);
            let row = self.row_view(task).ok_or(LastError::Answer(AnswerError::NoRow { task }))?;
            out.push(self.planned(task, row)?);
        }
        Ok(out)
    }

    /// The owed cells segment (kind 8): O(owed cells), no row read.
    fn owed_cells<'m>(&self, alloc: Alloc<'m>) -> Result<AVec<'m, (CellNo, Serial)>, LastError> {
        let mut out = Vec::new_in(alloc);
        out.extend(self.view.owed_cells());
        Counters::add(&self.counters.bytes, 12 * len64(out.len()));
        Ok(out)
    }

    /// The findings runs (kind 6), then each such row's count (cold): O(rows with findings).
    fn with_findings<'m>(&self, alloc: Alloc<'m>) -> Result<AVec<'m, (TaskId, u32)>, LastError> {
        let tasks = self.view.with_findings(alloc)?;
        Counters::add(&self.counters.bytes, self.findings * (PROBE_BYTES + 8) + 4 * len64(tasks.len()));
        let mut out = Vec::with_capacity_in(tasks.len(), alloc);
        for task in tasks.iter() {
            let row = self.row_view(*task).ok_or(LastError::Answer(AnswerError::NoRow { task: *task }))?;
            out.push((*task, row.findings()));
        }
        Ok(out)
    }

    fn touched(&self) -> Touched {
        self.counters.get()
    }
}

/// One request's next answer in blaze-answer's form, over the last ([`RowsAnswer::view`], or
/// `AnswerView::empty` for an answer written anew): the coordinator's `Commit` and one
/// `RunWriter` for the reverse entries (the engine's merge is single-threaded; per-worker runs
/// are the switch's choice). The dictionary is the answer's own: every name and cell gets its
/// dense id from the `Commit`, never from a second table.
pub(crate) struct RowsNext<'v, 'a, 'm> {
    last: &'v AnswerView<'a>,
    commit: Commit<'v, 'a, 'm>,
    run: RunWriter<'m>,
    reads: AVec<'m, CellNo>,
    defines: AVec<'m, (CellNo, CellDigest)>,
    counts: Counts,
    alloc: Alloc<'m>,
}

impl<'v, 'a, 'm> RowsNext<'v, 'a, 'm> {
    /// The request after `last`, whose summary held `counts`.
    pub(crate) fn new(last: &'v AnswerView<'a>, counts: Counts, plant: Plant, alloc: Alloc<'m>) -> RowsNext<'v, 'a, 'm> {
        let commit = Commit::new(last, plant, alloc);
        let run = RunWriter::new(commit.serial(), alloc);
        RowsNext { last, commit, run, reads: Vec::new_in(alloc), defines: Vec::new_in(alloc), counts, alloc }
    }

    /// The running counts after the rows put so far: the next summary's files and findings.
    pub(crate) fn counts(&self) -> Counts {
        self.counts
    }

    /// The cells this request moved so far: whose readers the engine runs again.
    pub(crate) fn moved(&self) -> impl Iterator<Item = CellNo> + '_ {
        self.commit.moved()
    }

    /// The counts with `old` replaced by `new` (stage, flags, key, findings).
    fn recount(&mut self, task: Name, old: Option<RowView<'_>>, new: Option<(u8, Flags, Key, u32)>) -> Result<(), LastError> {
        let (was_file, was_finding) = old.map_or((false, false), |row| (is_file(row.stage(), row.flags(), row.key()), has_findings(row.findings(), row.flags())));
        let (is_file_now, finding_now) = new.map_or((false, false), |(stage, flags, key, findings)| (is_file(stage, flags, key), has_findings(findings, flags)));
        let step = |column, previous: u32, was, now| {
            match (was, now) {
                (false, true) => previous.checked_add(1),
                (true, false) => previous.checked_sub(1),
                _ => Some(previous),
            }.ok_or(LastError::CertificateCount { task, column, previous })
        };
        self.counts = Counts {
            files: step("files", self.counts.files, was_file, is_file_now)?,
            findings: step("findings", self.counts.findings, was_finding, finding_now)?,
        };
        Ok(())
    }

    /// The owed cells from this request on, whole, each with the request it moved in (engine
    /// `Work::owed_cells`): the owed cells segment (kind 8).
    pub(crate) fn owe_cells<I: IntoIterator<Item = (CellId, Serial)>>(&mut self, cells: I) -> Result<(), LastError> {
        let mut given: AVec<'m, (CellNo, Serial)> = Vec::new_in(self.alloc);
        for (id, at) in cells {
            let of = self.commit.task(id.of)?;
            given.push((self.commit.cell(of, id.cell)?, at));
        }
        Ok(self.commit.owe_cells(&given)?)
    }

    fn read_in(&mut self, cell: CellNo) -> Result<(), LastError> {
        if self.reads.len() >= MAX_READS_PER_ROW {
            return Err(AnswerError::Cap { what: "reads a row", cap: len64(MAX_READS_PER_ROW) }.into());
        }
        self.reads.push(cell);
        Ok(())
    }
}

impl<'m> NextAnswer for RowsNext<'_, '_, 'm> {
    type Done = Effects<'m>;

    fn put<R: IntoIterator<Item = CellId>>(&mut self, name: Name, row: &NextRow, reads: R, defines: &[(Cell, ContentId)]) -> Result<(), LastError> {
        let serial = self.commit.serial();
        self.put_from(name, row, reads, defines, serial)
    }

    fn owe(&mut self, planned: &Planned) -> Result<(), LastError> {
        let task = self.commit.task(planned.name)?;
        let file = self.commit.task(planned.file)?;
        let last = self.last;
        let old = last.row(task);
        self.reads.clear();
        self.defines.clear();
        if let Some(old) = old {
            for cell in old.reads() {
                self.read_in(cell)?;
            }
            self.defines.extend(old.defines());
        }
        // Owed and never made: the row holds the plan alone (last.rs, `Flags::UNMADE`).
        let flags = Flags(old.map_or(Flags::UNMADE, |row| row.flags().0) | Flags::OWED);
        let key = old.map_or(Key::default(), |row| row.key());
        let findings = old.map_or(0, |row| row.findings());
        let stage = stage_byte(planned.phase.stage);
        let record = old.map_or(Key::default(), |row| row.record());
        let input = RowIn { key, out: old.map_or(ABSENT, |row| row.out()), file, stage, wave: planned.phase.wave, flags, source: planned.source, findings, record };
        // Owing a row re-validates nothing: it keeps the serial its reads were checked at, so
        // whether it stands stays the generation rule's (a cell its row read that moved in this
        // request or before is still after the row). Stamped with this request's serial, a row
        // owed because a read moved would read as standing: a stale answer (lane RD9, history
        // test, request 2). A plan never made has no reads: this request's serial.
        let from = old.map_or(self.commit.serial(), |row| row.serial());
        self.commit.put_row_from(task, &input, &self.reads, &self.defines, from)?;
        // Its reads are its last row's: no reverse entry changes.
        self.recount(planned.name, old, Some((stage, flags, key, findings)))
    }

    fn retire(&mut self, name: Name) -> Result<(), LastError> {
        let last = self.last;
        let Some(task) = last.task(&name) else { return Ok(()) };
        let Some(old) = last.row(task) else { return Ok(()) };
        self.commit.retire(task)?;
        self.run.row_retired(task, old);
        self.recount(name, Some(old), None)
    }

    fn finish(self, tree: &TreeDigest, summary: &[u8], lines: &LinesKey) -> Result<Effects<'m>, LastError> {
        let RowsNext { mut commit, run, .. } = self;
        if let Some(entries) = run.finish()? {
            commit.add_run(&entries)?;
        }
        Ok(commit.finish(tree, summary, lines)?)
    }
}

impl<'m> RowsNext<'_, '_, 'm> {
    /// Reserve this delta's new dictionary entries before writing any row. Task names sort by
    /// (kind, subject), and cell names by (definer name, selector). Previously assigned numbers
    /// survive. Sorting dictionary keys leaves each task's observation order intact.
    fn assign_ids<'r, 'w: 'r>(
        &mut self,
        rows: impl Iterator<Item = (&'r Name, &'r Row<'w>)> + Clone,
        owed: &blaze_engine::SMap<'_, Name, Planned>,
        other_cells: impl Iterator<Item = CellId>,
    ) -> Result<(), LastError> {
        let mut cells = blaze_own::BTreeSet::new_in(self.alloc);
        let definitions = rows.clone().flat_map(|(name, row)| row.defines.iter().map(move |(cell, _)| CellId { of: *name, cell: *cell }));
        for id in definitions.chain(other_cells) {
            if self.last.cell(&id.of, &id.cell).is_none() {
                cells.insert(id);
                if cells.len() > (blaze_answer::MAX_CELLS - self.last.cells()) as usize {
                    return Err(AnswerError::Cap { what: "cell numbers", cap: u64::from(blaze_answer::MAX_CELLS) }.into());
                }
            }
        }
        let mut tasks = blaze_own::BTreeSet::new_in(self.alloc);
        let made = rows.filter(|(name, _)| !owed.contains_key(*name)).flat_map(|(name, row)| [*name, row.file]);
        let planned = owed.values().flat_map(|plan| [plan.name, plan.file]);
        for name in made.chain(planned).chain(cells.iter().map(|id| id.of)) {
            if self.last.task(&name).is_none() {
                tasks.insert(name);
                if tasks.len() > (blaze_answer::MAX_TASKS - self.last.tasks()) as usize {
                    return Err(AnswerError::Cap { what: "task ids", cap: u64::from(blaze_answer::MAX_TASKS) }.into());
                }
            }
        }
        for name in tasks {
            self.commit.task(name)?;
        }
        for id in cells {
            let definer = self.commit.task(id.of)?;
            self.commit.cell(definer, id.cell)?;
        }
        Ok(())
    }

    /// [`NextAnswer::put`] with the serial the row stands from (blaze-answer
    /// `Commit::put_row_from`): this request's, or the one before for a row already stale.
    pub(crate) fn put_from<R: IntoIterator<Item = CellId>>(&mut self, name: Name, row: &NextRow, reads: R, defines: &[(Cell, ContentId)], from: Serial) -> Result<(), LastError> {
        let task = self.commit.task(name)?;
        let file = self.commit.task(row.file)?;
        self.reads.clear();
        for id in reads {
            let of = self.commit.task(id.of)?;
            let cell = self.commit.cell(of, id.cell)?;
            self.read_in(cell)?;
        }
        self.defines.clear();
        for (cell, digest) in defines.iter() {
            let no = self.commit.cell(task, *cell)?;
            self.defines.push((no, CellDigest::of(digest)));
        }
        let last = self.last;
        let old = last.row(task);
        let stage = stage_byte(row.phase.stage);
        let input = RowIn { key: row.key, out: row.out, file, stage, wave: row.phase.wave, flags: row.flags, source: row.source, findings: row.findings, record: row.record };
        self.commit.put_row_from(task, &input, &self.reads, &self.defines, from)?;
        self.run.row_reads(task, old, &self.reads);
        self.recount(name, old, Some((stage, row.flags, row.key, row.findings)))
    }

    /// `name` is owed no more though this request did not enter it: a plan never made is
    /// retired; a made row is carried with [`Flags::OWED`] cleared and its own serial (its
    /// generation is unchanged: no read of it was checked).
    pub(crate) fn unowe(&mut self, name: Name) -> Result<(), LastError> {
        let last = self.last;
        let Some(task) = last.task(&name) else { return Ok(()) };
        let Some(old) = last.row(task) else { return Ok(()) };
        if has(old.flags(), Flags::UNMADE) {
            return NextAnswer::retire(self, name);
        }
        self.reads.clear();
        for cell in old.reads() {
            self.read_in(cell)?;
        }
        self.defines.clear();
        self.defines.extend(old.defines());
        let flags = Flags(old.flags().0 & !Flags::OWED);
        let input = RowIn { key: old.key(), out: old.out(), file: old.file(), stage: old.stage(), wave: old.wave(), flags, source: old.source(), findings: old.findings(), record: old.record() };
        self.commit.put_row_from(task, &input, &self.reads, &self.defines, old.serial())?;
        self.recount(name, Some(old), Some((old.stage(), flags, old.key(), old.findings())))
    }

    /// `id` moves in this request though no define of it changed (blaze-answer
    /// `Commit::move_cell`). `true`: no define had moved it already.
    pub(crate) fn move_cell(&mut self, id: &CellId) -> Result<bool, LastError> {
        let of = self.commit.task(id.of)?;
        let cell = self.commit.cell(of, id.cell)?;
        Ok(self.commit.move_cell(cell)?)
    }
}

/// `answer` whole, as rows: the path a request takes when no rows answer is kept (the first
/// request after the switch, an unreadable answer, an old home). Every row is put; an owed task
/// with no row is owed; the owed cells are given whole. `records` is the command's record key of
/// each row (pages.rs `records`); a row it holds none for keeps zeros, as an unmade plan does.
pub(crate) fn put_whole(answer: &Answer<'_>, records: &dyn Fn(&Name) -> Option<Key>, next: &mut RowsNext<'_, '_, '_>) -> Result<(), LastError> {
    let reads = answer.rows.values().flat_map(|row| row.reads.iter().map(|(id, _)| *id));
    next.assign_ids(answer.rows.iter(), &answer.owed_tasks, reads.chain(answer.owed_cells.keys().copied()))?;
    for (name, row) in answer.rows.iter() {
        let put = next_row(row, answer.owed_tasks.get(name), records(name).unwrap_or_default());
        next.put(*name, &put, row.reads.iter().map(|(id, _)| *id), &row.defines)?;
    }
    for (name, planned) in answer.owed_tasks.iter() {
        if !answer.rows.contains_key(name) {
            next.owe(planned)?;
        }
    }
    next.owe_cells(answer.owed_cells.iter().map(|(id, at)| (*id, Serial(at.0))))
}

#[cfg(test)]
mod dictionary_tests {
    use super::*;
    use blaze_drive::Kind;
    use blaze_sim::{Broke, Config, Tape};

    fn bytes_of<'b>(write: &'b Write<'_>) -> &'b [u8] {
        match write {
            Write::Segment { bytes, .. } | Write::Root { bytes } => bytes.as_slice(),
        }
    }

    fn segment<'b>(writes: &'b [Write<'_>], one: &SegmentRef) -> Option<&'b [u8]> {
        writes.iter().find_map(|write| match write {
            Write::Segment { at, bytes } if at == one => Some(bytes.as_slice()),
            _ => None,
        })
    }

    fn same_writes(tape: &Tape, arrival_ids: bool) -> Result<(), Broke> {
        let heap = blaze_own::testing::heap();
        let alloc = heap.alloc();
        let shared = heap.shared();
        let empty = AnswerView::empty(Plant::None, shared);
        let name = |v| Name::new(Kind::BodyCheck, ContentId([v; 32]));
        let file = Name::new(Kind::FileItems, ContentId([7; 32]));
        let selector = Cell([1; 16]);
        // The high-sorting name already owns id 0. New keys must be appended to that dictionary.
        let mut base = Commit::new(&empty, Plant::None, alloc);
        let existing = base.task(name(9)).expect("intern the existing task");
        base.cell(existing, selector).expect("intern the existing cell");
        let base = base.finish(&TreeDigest([0; 32]), &[], &LinesKey([0; 32])).expect("commit the base");
        let last = AnswerView::open(base.root(), |one| segment(base.writes(), one), Plant::None, shared).expect("open the base");
        let names = [name(3), name(1), name(2)];
        let rows = names.map(|task| {
            let reads = [name(9), name(8)].map(|of| (CellId { of, cell: selector }, ABSENT));
            Row {
                key: Key(task.subject), phase: Phase::new(Stage::Bodies, 0), file, source: task.subject, out: task.subject,
                serial: blaze_engine::Gen(2), defines: Vec::from_iter_in([(selector, task.subject)], shared),
                reads: Vec::from_iter_in(reads, shared), by_cell: Vec::from_iter_in([1, 0], shared),
                findings: 0, inline: false, failed: false,
            }
        });
        let owed = blaze_own::BTreeMap::new_in(shared);
        let encode = |order: &[usize], reserve: bool| {
            let mut next = RowsNext::new(&last, Counts::default(), Plant::None, alloc);
            let arrivals = order.iter().map(|&i| (&names[i], &rows[i]));
            if reserve {
                let reads = arrivals.clone().flat_map(|(_, row)| row.reads.iter().map(|(id, _)| *id));
                next.assign_ids(arrivals.clone(), &owed, reads).expect("assign ids from stable keys");
            }
            for (task, row) in arrivals {
                next.put(*task, &next_row(row, None, row.key), row.reads.iter().map(|(id, _)| *id), &row.defines).expect("put the changed row");
            }
            next.finish(&TreeDigest([1; 32]), &[], &LinesKey([0; 32])).expect("encode the delta")
        };
        let canonical = encode(&[0, 1, 2], true);
        let mut order = [0, 1, 2];
        tape.shuffle(&mut order, "worker completion order");
        let scheduled = encode(&order, !arrival_ids);
        if !canonical.writes().iter().map(bytes_of).eq(scheduled.writes().iter().map(bytes_of)) {
            return Err(Broke::Oracle(std::string::String::from("worker order changed immutable answer bytes")));
        }
        let fetch = |one: &SegmentRef| segment(scheduled.writes(), one).or_else(|| segment(base.writes(), one));
        let opened = AnswerView::open(scheduled.root(), fetch, Plant::None, shared).expect("open the delta over its base");
        let tasks = [name(9), file, name(1), name(2), name(3), name(8)];
        let cells = [name(9), name(1), name(2), name(3), name(8)];
        for (i, task) in tasks.iter().enumerate() {
            assert_eq!(opened.task(task), Some(TaskId(i as u32)), "existing task numbers persist and new tasks follow stable name order");
        }
        for (i, of) in cells.iter().enumerate() {
            assert_eq!(opened.cell(of, &selector), Some(CellNo(i as u32)), "existing cell numbers persist and new cells follow stable key order");
        }
        Ok(())
    }

    /// The invariant: rows-answer bytes are independent of worker completion arrival order.
    #[test]
    fn worker_order_preserves_answer_bytes() {
        blaze_sim::check(Config::cases(24), |tape| same_writes(tape, false));
    }

    #[test]
    fn the_oracle_catches_arrival_order_ids() {
        blaze_sim::control(Config::cases(24), false, true, "worker order changed immutable answer bytes", same_writes);
    }
}

/// A row of the engine's as the rows form's [`NextRow`]: its flags from the row and whether it
/// is owed, its plan the owed one's when owed (engine.rs keeps both so).
fn next_row(row: &Row<'_>, owed: Option<&Planned>, record: Key) -> NextRow {
    let mut flags = 0u8;
    if row.failed {
        flags |= Flags::FAILED;
    }
    if row.inline {
        flags |= Flags::INLINE;
    }
    if owed.is_some() {
        flags |= Flags::OWED;
    }
    let (phase, file, source) = owed.map_or((row.phase, row.file, row.source), |planned| (planned.phase, planned.file, planned.source));
    NextRow { key: row.key, out: row.out, phase, file, source, flags: Flags(flags), findings: row.findings, record }
}

/// What only a request's end gives the rows form's commit: the tree it answers, what it printed,
/// its lines record's key, and each row's record key.
pub(crate) struct Close<'c> {
    pub(crate) tree: TreeDigest,
    pub(crate) printed: Printed,
    pub(crate) lines: LinesKey,
    /// The phase driver's final disposition for each changed row. A missing disposition stops
    /// publication so a previously reachable record cannot disappear through a missing lookup.
    pub(crate) records: &'c dyn Fn(&Name) -> Option<RowPayload>,
}

#[derive(Clone, Copy)]
pub(crate) enum RowPayload {
    Stored(Key),
    NoPayload,
}

/// A request's end in the rows form (blaze-engine overlay.rs `Fold`): the last answer and the
/// request's writes. The engine's `finish` gives it before the command knows its summary, its
/// lines and its records' keys; [`RowsFolded::commit`] then writes the next answer.
pub(crate) struct RowsFolded<'w, 'a> {
    last: RowsAnswer<'a>,
    work: Work<'w>,
}

impl<'w, 'a> Fold<'w> for RowsAnswer<'a> {
    type Out = RowsFolded<'w, 'a>;

    fn fold(self, work: Work<'w>) -> Result<RowsFolded<'w, 'a>, EngineError> {
        Ok(RowsFolded { last: self, work })
    }
}

/// What a rows commit wrote, for the request's report.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) struct RowsWritten {
    /// Rows put (entered or re-validated), owed afresh, or carried with their owing cleared.
    pub(crate) put: u64,
    pub(crate) retired: u64,
    /// Cells moved by the generation rule alone: a row put saw another digest than the end's.
    pub(crate) stale_moves: u64,
    /// The facts the root's summary holds: what the certificate prints.
    pub(crate) facts: Facts,
}

impl<'w, 'a> RowsFolded<'w, 'a> {
    /// The last answer the request read.
    pub(crate) fn last(&self) -> &RowsAnswer<'a> {
        &self.last
    }

    /// The request's writes.
    pub(crate) fn work(&self) -> &Work<'w> {
        &self.work
    }

    /// The next answer's segments and root: each row the request entered or re-validated, put
    /// at the serial the generation rule gives it (blaze-engine overlay.rs `Generations::row`);
    /// each it took out, retired; each newly owed task, owed; each owed no more and not entered,
    /// carried with its owing cleared; the owed cells whole; the cells the generation rule moves
    /// that no define moved; then the summary of the counts kept row by row. A row the request
    /// did not touch is carried by its generation: not rewritten, not read.
    pub(crate) fn commit<'m>(&self, close: &Close<'_>, places: Key, plant: Plant, alloc: Alloc<'m>) -> Result<(Effects<'m>, RowsWritten), LastError> {
        let view = self.last.view();
        let generations = self.work.generations();
        let mut next = RowsNext::new(view, self.last.counts(), plant, alloc);
        let before = |id: &CellId| view.cell(&id.of, &id.cell).map_or(CellDigest::ABSENT, |cell| view.digest(cell));
        let moved = generations.moved(before);
        // Every newly named read contributes an addition to the reverse index. Unchanged
        // memberships already have dictionary entries, including reads of absent values.
        let additions = self.work.readers.iter().filter_map(|(id, edits)| edits.iter().any(|(_, reads)| reads).then_some(id));
        let cells = additions.chain(self.work.owed_cells.keys().copied()).chain(moved.iter().copied());
        let made = self.work.rows.iter().filter_map(|(name, row)| row.as_ref().map(|row| (name, row)));
        next.assign_ids(made, &self.work.owed_tasks, cells)?;
        let mut written = RowsWritten::default();
        for (name, row) in self.work.rows.iter() {
            match row {
                Some(row) => {
                    let record = match (close.records)(name) {
                        Some(RowPayload::Stored(key)) if key != Key::default() => key,
                        Some(RowPayload::NoPayload) => Key::default(),
                        _ => return Err(LastError::RowPayload { task: *name }),
                    };
                    let put = next_row(row, self.work.owed_tasks.get(name), record);
                    next.put_from(*name, &put, row.reads.iter().map(|(id, _)| *id), &row.defines, Serial(generations.row(row).0))?;
                    written.put += 1;
                }
                None => {
                    NextAnswer::retire(&mut next, *name)?;
                    written.retired += 1;
                }
            }
        }
        for (name, planned) in self.work.owed_tasks.iter() {
            if self.work.rows.contains_key(name) {
                continue;
            }
            let kept = self.last.view().task(name).filter(|task| view.is_owed(*task)).and_then(|task| view.row(task)).is_some_and(|row| {
                stage_byte(planned.phase.stage) == row.stage() && planned.phase.wave == row.wave() && planned.source == row.source() && view.task(&planned.file) == Some(row.file())
            });
            if !kept {
                next.owe(planned)?;
                written.put += 1;
            }
        }
        for task in view.owed() {
            let name = self.last.name_of(task, "an owed task")?;
            if !self.work.owed_tasks.contains_key(&name) && !self.work.rows.contains_key(&name) {
                next.unowe(name)?;
                written.put += 1;
            }
        }
        next.owe_cells(self.work.owed_cells.iter().map(|(id, at)| (*id, Serial(at.0))))?;
        for id in moved.iter() {
            if next.move_cell(id)? {
                written.stale_moves += 1;
            }
        }
        let counts = next.counts();
        let owed = self.work.owed_tasks.len().checked_add(self.work.owed_cells.len()).and_then(|n| u32::try_from(n).ok())
            .ok_or(AnswerError::Cap { what: "obligations in a certificate", cap: u64::from(u32::MAX) })?;
        let facts = Facts { files: counts.files, printed: close.printed, findings: counts.findings, owed };
        written.facts = facts;
        let effects = NextAnswer::finish(next, &close.tree, &summary(&facts, places), &close.lines)?;
        Ok((effects, written))
    }
}

/// Where a commit's writes go: the command's store ([`StoreSink`]), or a test's record of them.
pub(crate) trait AnswerSink {
    type Error;
    fn put(&mut self, key: Key, bytes: &[u8]) -> Result<(), Self::Error>;
    fn pin(&mut self, name: &str, keys: &[Key]) -> Result<(), Self::Error>;
    fn index_rows(&mut self, owner: Key, records: &[Key], scopes: &[(Name, Key)], alloc: Alloc<'_>) -> Result<(), Self::Error>;
    fn pin_children(&mut self, names: &RootNames<'_>, segments: &[SegmentRef], lines: Key, alloc: Alloc<'_>) -> Result<(), Self::Error>;
    fn keep_toolchain(&mut self, scopes: &[(Name, Key)], alloc: Alloc<'_>) -> Result<(), Self::Error>;
}

/// The command's store as a sink: its puts and pins, visible from its one commit after the
/// answer.
pub(crate) struct StoreSink<'s, 'c, 'm, 'r, D: Driver, S: Sharing> {
    pub(crate) cx: &'c Cx,
    pub(crate) store: &'s mut CommandStore<'m, 'r, D, S>,
    pub(crate) lent: &'m blaze_cas::plain::Lent<D, crate::store::StoreAlloc>,
    pub(crate) toolchain: blaze_toolchain::ToolchainId,
}

#[derive(Debug)]
pub(crate) enum PublishError {
    Command(CliError),
    Cas(blaze_cas::plain::LentError),
    /// A `CrateScope` record a page lists whose expansion records could not be read from it.
    ScopeRecord { record: Key, why: ScopeRecordWhy },
    RowsIndex { segment: Key, index: Key },
    RowsReach { segment: Key, cap: usize },
}

/// Why a page's `CrateScope` record did not give the keys of its expansion records
/// ([`StoreSink::index_rows_into`]).
#[derive(Debug)]
pub(crate) enum ScopeRecordWhy {
    /// The store holds no record under the key the page lists.
    Missing,
    /// The record is a shape, not a whole record with a payload.
    NotWhole,
    /// The record is not a drive record.
    Wire(blaze_drive::WireError),
    /// Its payload is not a `CrateScope` payload of this form.
    Sections(crate::names::sections::SectionsError),
    /// Its expansions directory does not read.
    Directory(blaze_scope::expansion_records::ExpansionRecordsError),
}

impl ScopeRecordWhy {
    /// What it says in a page reach error (engine_answer.rs `reach_error`).
    pub(crate) fn says(&self) -> &'static str {
        match self {
            Self::Missing => "a names record its page lists is not in the store",
            Self::NotWhole => "a names record its page lists is a shape, not a whole record",
            Self::Wire(_) => "a names record its page lists is not a drive record",
            Self::Sections(_) => "a names record its page lists has no CrateScope payload of this form",
            Self::Directory(_) => "a names record its page lists has an expansions directory that does not read",
        }
    }
}

impl fmt::Display for ScopeRecordWhy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing | Self::NotWhole => f.write_str(self.says()),
            Self::Wire(why) => write!(f, "{}: {why}", self.says()),
            Self::Sections(why) => write!(f, "{}: {why}", self.says()),
            Self::Directory(why) => write!(f, "{}: {why}", self.says()),
        }
    }
}

impl fmt::Display for PublishError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Command(why) => write!(f, "{why}"),
            Self::Cas(why) => write!(f, "answer publication: {why}"),
            Self::ScopeRecord { record, why } => write!(f, "names record {record:?}: {why} (engine_answer_rows.rs `index_rows_into`)"),
            Self::RowsIndex { segment, index } => write!(f, "rows segment {segment:?} is missing its admitted local payload index {index:?}"),
            Self::RowsReach { segment, cap } => write!(f, "rows segment {segment:?} reaches more than {cap} record keys"),
        }
    }
}

/// The keys of the expansion records the `CrateScope` record `bytes` (under `record`) owns,
/// pushed onto `out`: its expansions directory's record keys, one per call (repeats and all:
/// an index sorts and dedups them). The same keys engine_store.rs `put_all` filed beside it
/// (names.rs `encode_expansions_section`: `extras.records` are the directory's distinct
/// records), read from the record itself, so they are a function of its bytes alone.
fn expansion_keys_into<A: core::alloc::Allocator>(record: Key, bytes: &[u8], out: &mut Vec<blaze_cas::Key, A>) -> Result<(), PublishError> {
    let refused = |why| PublishError::ScopeRecord { record, why };
    let view = match blaze_drive::record::open(bytes) {
        Ok(blaze_drive::record::Stored::Whole(view)) => view,
        Ok(blaze_drive::record::Stored::Shape(_)) => return Err(refused(ScopeRecordWhy::NotWhole)),
        Err(why) => return Err(refused(ScopeRecordWhy::Wire(why))),
    };
    let parts = crate::names::sections::sections(view.payload).map_err(|why| refused(ScopeRecordWhy::Sections(why)))?;
    let directory = blaze_scope::expansion_records::Directory::open(parts.expansions).map_err(|why| refused(ScopeRecordWhy::Directory(why)))?;
    out.reserve(directory.len());
    for i in 0..directory.len() {
        let entry = directory.entry_at(i).map_err(|why| refused(ScopeRecordWhy::Directory(why)))?;
        out.push(blaze_cas::Key(entry.record));
    }
    Ok(())
}

impl<D: Driver, S: Sharing> StoreSink<'_, '_, '_, '_, D, S> {
    /// Builds and stores the CAS reach index beside `owner`, reusing `cas_buf` to avoid repeated
    /// per-page allocations and returning the created beside-index key so callers never recompute
    /// `beside_key` a second time.
    pub(crate) fn index_rows_into<A: core::alloc::Allocator>(
        &mut self,
        owner: Key,
        records: &[Key],
        scopes: &[(Name, Key)],
        cas_buf: &mut Vec<blaze_cas::Key, A>,
    ) -> Result<blaze_cas::Key, PublishError> {
        use blaze_cas::plain::INDEX_KEYS_MOST;

        // Fast path for a single-key page with no CrateScope expansions (e.g. a readers-only page):
        // skip buffer copy/sort/dedup and file the 32-byte beside index directly.
        if scopes.is_empty() && let [only] = records {
            return self.lent.index_beside(blaze_cas::Key(owner.0), &[blaze_cas::Key(only.0)]).map_err(PublishError::Cas);
        }
        // CAS reach follows one index level. Include each expansion's key and its owner's
        // side index so a later carried names row can be indexed again after compaction.
        //
        // The index is filed under the page's key alone (blaze-cas `beside_key`), so what it holds must
        // be a function of the page (rule 21). The expansion keys are therefore read from each
        // names record's own expansions directory (a function of the record's bytes, which its
        // key covers), never from whether the index beside it happens to be held right now: a
        // names record carried while that index was swept, or written by a command that filed
        // none, once made this page's index without them, and the next command that held the
        // index made it with them, under the same key (the store's two-values stop, rule 21).
        // The index beside the names record is filed again from the same keys: equal bytes to
        // `put_all`'s, so a put of what is held is no new value. Use `with_bytes` rather than
        // `get` so the record read never pins the shared arena across commit.
        cas_buf.clear();
        cas_buf.reserve(records.len());
        cas_buf.extend(records.iter().map(|key| blaze_cas::Key(key.0)));
        for &(_, record) in scopes {
            let owned_from = cas_buf.len();
            let read = self
                .lent
                .with_bytes(&blaze_cas::Key(record.0), |_, _, bytes| expansion_keys_into(record, bytes, cas_buf))
                .map_err(PublishError::Cas)?;
            match read {
                Some(read) => read?,
                None => return Err(PublishError::ScopeRecord { record, why: ScopeRecordWhy::Missing }),
            }
            // `put_all` files an index beside a names record only for a nonempty expansion set.
            if cas_buf.len() > owned_from {
                let index = self.lent.index_beside(blaze_cas::Key(record.0), &cas_buf[owned_from..]).map_err(PublishError::Cas)?;
                cas_buf.push(index);
            }
        }
        cas_buf.sort_unstable();
        cas_buf.dedup();
        if cas_buf.len() > INDEX_KEYS_MOST {
            return Err(PublishError::RowsReach { segment: owner, cap: INDEX_KEYS_MOST });
        }
        self.lent.index_beside(blaze_cas::Key(owner.0), cas_buf).map_err(PublishError::Cas)
    }
}

impl<D: Driver, S: Sharing> AnswerSink for StoreSink<'_, '_, '_, '_, D, S> {
    type Error = PublishError;

    fn put(&mut self, key: Key, bytes: &[u8]) -> Result<(), PublishError> {
        self.store.put_local(self.cx, key, bytes).map_err(PublishError::Command)
    }

    fn pin(&mut self, name: &str, keys: &[Key]) -> Result<(), PublishError> {
        self.store.pin(name, keys).map_err(PublishError::Command)
    }

    fn index_rows(&mut self, owner: Key, records: &[Key], scopes: &[(Name, Key)], alloc: Alloc<'_>) -> Result<(), PublishError> {
        let mut cas_buf = Vec::with_capacity_in(records.len(), alloc);
        let _ = self.index_rows_into(owner, records, scopes, &mut cas_buf)?;
        Ok(())
    }

    fn pin_children(&mut self, names: &RootNames<'_>, segments: &[SegmentRef], lines: Key, alloc: Alloc<'_>) -> Result<(), PublishError> {
        use blaze_cas::plain::{INDEX_KEYS_MOST, Namespace, ROOT_LIFE_NS, beside_key};
        use blaze_keyed::kind::ReservedTag;

        let mut direct = Vec::with_capacity_in(segments.len() + 1, alloc);
        direct.extend(segments.iter().map(|one| blaze_cas::Key(one.id)));
        direct.push(blaze_cas::Key(lines.0));
        let mut indexes = Vec::with_capacity_in(segments.len() + 1, alloc);
        indexes.push(self.lent.index(&direct).map_err(PublishError::Cas)?);
        for one in segments.iter().filter(|one| one.kind == SegmentKind::Rows) {
            let index = beside_key(blaze_cas::Key(one.id));
            // A portable segment may arrive before its local reach index. root_through
            // accepts index names, so check presence before publishing those names.
            let held = self.lent.get(&index).map_err(PublishError::Cas)?;
            if !held.is_some_and(|held| held.namespace == Namespace::LOCAL && ReservedTag::Index.is(held.tag) &&held.bytes.len() % 32 == 0 && held.bytes.len() / 32 <= INDEX_KEYS_MOST) {
                return Err(PublishError::RowsIndex { segment: Key(one.id), index: Key(index.0) });
            }
            indexes.push(index);
        }
        for name in [names.checkout_segments.as_str(), names.tree_segments.as_str()] {
            self.lent.root_through(name, &indexes, ROOT_LIFE_NS).map_err(PublishError::Cas)?;
        }
        Ok(())
    }

    fn keep_toolchain(&mut self, scopes: &[(Name, Key)], alloc: Alloc<'_>) -> Result<(), PublishError> {
        let keys = Vec::from_iter_in(scopes.iter().filter_map(|(name, key)| self.store.is_toolchain(*name).then_some(*key)), alloc);
        self.store.keep_toolchain(self.toolchain, &keys).map_err(PublishError::Command)
    }
}

/// What one write put.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RowsSaved {
    /// Records put: the new segments and the root.
    pub(crate) puts: u32,
    /// The live segments the root names, and the bytes of the new ones.
    pub(crate) segments: u32,
    pub(crate) new_segments: u32,
    pub(crate) new_bytes: u64,
}

/// Each rows segment gets one immutable CAS index at creation. A new root shares the
/// indexes of every rows segment it carries. Compaction drops the shadowed row records
/// when it publishes a root that no longer names their segments.
pub(crate) fn write_effects<K: AnswerSink>(sink: &mut K, names: &RootNames<'_>, effects: &Effects<'_>, alloc: Alloc<'_>) -> Result<RowsSaved, K::Error> {
    let root = root_key(effects.root());
    let (records, scopes) = effects.row_records();
    let mut saved = RowsSaved { segments: len32(effects.segments().len()), ..RowsSaved::default() };
    for write in effects.writes() {
        match write {
            Write::Segment { at, bytes } => {
                sink.put(Key(at.id), &bytes[..])?;
                if at.kind == SegmentKind::Rows {
                    sink.index_rows(Key(at.id), records, scopes, alloc)?;
                }
                saved.puts += 1;
                saved.new_segments += 1;
                saved.new_bytes += at.len;
            }
            Write::Root { bytes } => {
                sink.put(root, &bytes[..])?;
                saved.puts += 1;
                sink.keep_toolchain(scopes, alloc)?;
                sink.pin_children(names, effects.segments(), Key(ContentId(effects.lines().0)), alloc)?;
                sink.pin(names.checkout.as_str(), &[root])?;
                sink.pin(names.tree.as_str(), &[root])?;
            }
        }
    }
    Ok(saved)
}

#[cfg(test)]
/// An answer held whole in memory behind the same seam (a test's): the [`Kept`] ([`kept_of`]
/// reads one from a rows answer), the pointer's facts, and the tree it answers (`Some` when
/// nothing it read moved).
pub(crate) struct PagesAnswer<'k, 'a> {
    kept: &'k Kept<'a>,
    facts: Facts,
    answered: Option<TreeDigest>,
    counters: Counters,
}

#[cfg(test)]
impl<'k, 'a> PagesAnswer<'k, 'a> {
    /// `bytes`: the pages' bytes `load_answer` read (`Root::bytes`): the load touched them all.
    pub(crate) fn new(kept: &'k Kept<'a>, bytes: u64, facts: Facts, answered: Option<TreeDigest>) -> PagesAnswer<'k, 'a> {
        let answer = &kept.answer;
        let counters = Counters::default();
        Counters::add(&counters.rows, len64(answer.rows.len()));
        Counters::add(&counters.reads, answer.rows.values().map(|row| len64(row.reads.len())).sum::<u64>());
        Counters::add(&counters.bytes, bytes);
        PagesAnswer { kept, facts, answered, counters }
    }
}

#[cfg(test)]
/// A page row's reads as the seam's cells.
pub(crate) struct PageReads<'r> {
    inner: core::slice::Iter<'r, (CellId, ContentId)>,
    walked: &'r AtomicU64,
}

#[cfg(test)]
impl Iterator for PageReads<'_> {
    type Item = CellId;

    fn next(&mut self) -> Option<CellId> {
        let (id, _) = self.inner.next()?;
        Counters::add(self.walked, 1);
        Some(*id)
    }
}

#[cfg(test)]
/// A page row's defines as the seam's cells.
pub(crate) struct PageDefines<'r> {
    of: Name,
    inner: core::slice::Iter<'r, (Cell, ContentId)>,
}

#[cfg(test)]
impl Iterator for PageDefines<'_> {
    type Item = (CellId, CellDigest);

    fn next(&mut self) -> Option<(CellId, CellDigest)> {
        let (cell, digest) = self.inner.next()?;
        Some((CellId { of: self.of, cell: *cell }, CellDigest::of(digest)))
    }
}

#[cfg(test)]
impl LastAnswer for PagesAnswer<'_, '_> {
    type Task = Name;
    type Cell = CellId;
    type Reads<'r>
        = PageReads<'r>
    where
        Self: 'r;
    type Defines<'r>
        = PageDefines<'r>
    where
        Self: 'r;
    type Seen<'r>
        = core::iter::Copied<core::slice::Iter<'r, (CellId, ContentId)>>
    where
        Self: 'r;

    fn serial(&self) -> Serial {
        Serial(self.kept.answer.serial.0)
    }

    fn certificate(&self, tree: &TreeDigest) -> bool {
        self.answered == Some(*tree) && self.facts.owed == 0 && self.facts.printed.replayable
    }

    fn task(&self, name: &Name) -> Option<Name> {
        Some(*name)
    }

    fn name(&self, task: Name) -> Option<Name> {
        Some(task)
    }

    fn cell(&self, id: &CellId) -> Option<CellId> {
        Some(*id)
    }

    fn cell_id(&self, cell: CellId) -> Option<CellId> {
        Some(cell)
    }

    fn row(&self, task: Name) -> Result<Option<LastRow>, LastError> {
        let answer = &self.kept.answer;
        let owed = answer.owed_tasks.get(&task);
        let Some(row) = answer.rows.get(&task) else {
            return Ok(owed.map(|planned| LastRow {
                key: Key::default(),
                out: ABSENT,
                serial: Serial(answer.serial.0),
                phase: planned.phase,
                file: planned.file,
                source: planned.source,
                flags: Flags(Flags::OWED | Flags::UNMADE),
                findings: 0,
                reads: 0,
                defines: 0,
            }));
        };
        let mut flags = 0u8;
        if row.failed {
            flags |= Flags::FAILED;
        }
        if row.inline {
            flags |= Flags::INLINE;
        }
        if owed.is_some() {
            flags |= Flags::OWED;
        }
        let (phase, file, source) = owed.map_or((row.phase, row.file, row.source), |planned| (planned.phase, planned.file, planned.source));
        Ok(Some(LastRow {
            key: row.key,
            out: row.out,
            serial: Serial(row.serial.0),
            phase,
            file,
            source,
            flags: Flags(flags),
            findings: row.findings,
            reads: len32(row.reads.len()),
            defines: len32(row.defines.len()),
        }))
    }

    fn reads(&self, task: Name) -> Option<PageReads<'_>> {
        let reads = match self.kept.answer.rows.get(&task) {
            Some(row) => &row.reads[..],
            // An owed task with no row: a row of the plan's alone, as the rows form keeps it.
            None if self.kept.answer.owed_tasks.contains_key(&task) => &[],
            None => return None,
        };
        Some(PageReads { inner: reads.iter(), walked: &self.counters.reads })
    }

    fn defines(&self, task: Name) -> Option<PageDefines<'_>> {
        let defines = match self.kept.answer.rows.get(&task) {
            Some(row) => &row.defines[..],
            None if self.kept.answer.owed_tasks.contains_key(&task) => &[],
            None => return None,
        };
        Some(PageDefines { of: task, inner: defines.iter() })
    }

    fn stands(&self, task: Name) -> Option<bool> {
        let answer = &self.kept.answer;
        match answer.rows.get(&task) {
            Some(row) => Some(row.reads.iter().all(|(id, seen)| answer.cell(id) == *seen)),
            None => answer.owed_tasks.contains_key(&task).then_some(true),
        }
    }

    /// A read list is in read order (engine.rs invariant 9), not sorted: the cell is found by a
    /// binary search over the row's order by cell (`Row::read_of`), O(log reads).
    fn read_of(&self, task: Name, cell: CellId) -> Result<ReadOf, LastError> {
        Ok(match self.kept.answer.rows.get(&task) {
            Some(row) => {
                let (seen, compared) = row.read_of(&cell);
                ReadOf { found: seen.map_or(Found::NotRead, Found::Saw), compared }
            }
            None => ReadOf { found: Found::NotRead, compared: 0 },
        })
    }

    fn digest(&self, cell: CellId) -> CellDigest {
        CellDigest::of(&self.kept.answer.cell(&cell))
    }

    fn content(&self, cell: CellId) -> ContentId {
        self.kept.answer.cell(&cell)
    }

    fn moved(&self, cell: CellId) -> Serial {
        let answer = &self.kept.answer;
        match answer.cells.get(&cell) {
            Some((_, at)) => Serial(at.0),
            None => Serial(answer.owed_cells.get(&cell).map_or(0, |at| at.0)),
        }
    }

    fn seen(&self, task: Name) -> Option<core::iter::Copied<core::slice::Iter<'_, (CellId, ContentId)>>> {
        let reads = match self.kept.answer.rows.get(&task) {
            Some(row) => &row.reads[..],
            None if self.kept.answer.owed_tasks.contains_key(&task) => &[],
            None => return None,
        };
        Counters::add(&self.counters.reads, len64(reads.len()));
        Some(reads.iter().copied())
    }

    fn readers<'m>(&self, cell: CellId, alloc: Alloc<'m>) -> Result<AVec<'m, Name>, LastError> {
        let mut out = Vec::new_in(alloc);
        if let Some(readers) = self.kept.answer.readers.get(&cell) {
            out.extend(readers.iter().copied());
        }
        Counters::add(&self.counters.readers, len64(out.len()));
        Ok(out)
    }

    fn file_tasks<'m>(&self, file: Name, alloc: Alloc<'m>) -> Result<AVec<'m, Name>, LastError> {
        let mut out = Vec::new_in(alloc);
        if let Some(names) = self.kept.answer.by_file.get(&file) {
            out.extend(names.iter().copied());
        }
        Ok(out)
    }

    fn owed<'m>(&self, alloc: Alloc<'m>) -> Result<AVec<'m, Planned>, LastError> {
        let mut out = Vec::new_in(alloc);
        out.extend(self.kept.answer.owed_tasks.values().copied());
        Ok(out)
    }

    fn owed_cells<'m>(&self, alloc: Alloc<'m>) -> Result<AVec<'m, (CellId, Serial)>, LastError> {
        let mut out = Vec::new_in(alloc);
        out.extend(self.kept.answer.owed_cells.iter().map(|(id, at)| (*id, Serial(at.0))));
        Ok(out)
    }

    fn with_findings<'m>(&self, alloc: Alloc<'m>) -> Result<AVec<'m, (Name, u32)>, LastError> {
        let answer = &self.kept.answer;
        let mut out = Vec::new_in(alloc);
        out.extend(answer.with_findings.iter().map(|name| (*name, answer.rows.get(name).map_or(0, |row| row.findings))));
        Ok(out)
    }

    fn touched(&self) -> Touched {
        self.counters.get()
    }
}

/// What `check`'s tail asks of a finished request's answer, whichever form it is in: a row's
/// facts, the rows with findings, and the reverse index's edits this request made. The page
/// form's `Answer` (its work folded over its base) and the rows form's [`RowsFolded`] (the last
/// answer read in place under the request's [`Work`]) answer them alike, so the tail is written
/// once (D5, docs/v2/plan/design/request-rows-spill.md).
pub(crate) trait Answered {
    /// `name`'s row as the request ends: this request's, else the last answer's; `None` when it
    /// has none (taken out, owed and never made, or never there).
    fn row_facts(&self, name: Name) -> Result<Option<blaze_engine::RowFacts>, LastError>;
    /// The rows with findings (or failed) as the request ends, sorted by name.
    fn with_findings_in<'m>(&self, alloc: blaze_own::Alloc<'m>) -> Result<blaze_own::AVec<'m, Name>, LastError>;
    /// Whether this request removed any reader of a cell `kind` defines; `true` when it cannot
    /// say (no request's edits are held).
    fn any_reader_removed_of(&self, kind: blaze_drive::Kind) -> bool;
    /// Whether this request removed a reader of `cell`; `true` when it cannot say.
    fn reader_removed(&self, cell: CellId) -> bool;
    /// `cell`'s readers as the request ends.
    fn readers_now<'m>(&self, cell: CellId, alloc: blaze_own::Alloc<'m>) -> Result<blaze_own::AVec<'m, Name>, LastError>;
}

impl Answered for Answer<'_> {
    fn row_facts(&self, name: Name) -> Result<Option<blaze_engine::RowFacts>, LastError> {
        Answer::row_facts(self, name)
    }

    fn with_findings_in<'m>(&self, alloc: blaze_own::Alloc<'m>) -> Result<blaze_own::AVec<'m, Name>, LastError> {
        let mut out = blaze_own::AVec::with_capacity_in(self.with_findings.len(), alloc);
        out.extend(self.with_findings.iter().copied());
        Ok(out)
    }

    fn any_reader_removed_of(&self, kind: blaze_drive::Kind) -> bool {
        Answer::any_reader_removed_of(self, kind)
    }

    fn reader_removed(&self, cell: CellId) -> bool {
        Answer::reader_removed(self, cell)
    }

    fn readers_now<'m>(&self, cell: CellId, alloc: blaze_own::Alloc<'m>) -> Result<blaze_own::AVec<'m, Name>, LastError> {
        LastAnswer::readers(self, cell, alloc)
    }
}

impl Answered for RowsFolded<'_, '_> {
    fn row_facts(&self, name: Name) -> Result<Option<blaze_engine::RowFacts>, LastError> {
        if let Some(slot) = self.work.rows.get(&name) {
            return Ok(slot.as_ref().map(blaze_engine::RowFacts::of));
        }
        let Some(task) = self.last.task(&name) else { return Ok(None) };
        Ok(self.last.row(task)?.as_ref().and_then(blaze_engine::RowFacts::of_last))
    }

    fn with_findings_in<'m>(&self, alloc: blaze_own::Alloc<'m>) -> Result<blaze_own::AVec<'m, Name>, LastError> {
        let mut out = blaze_own::AVec::new_in(alloc);
        for (task, _) in self.last.with_findings(alloc)?.iter() {
            let name = self.last.name(*task).ok_or(LastError::NoName { what: "a task with findings", id: 0 })?;
            if !self.work.findings.contains_key(&name) {
                out.push(name);
            }
        }
        out.extend(self.work.findings.iter().filter(|(_, with)| **with).map(|(name, _)| *name));
        out.sort_unstable();
        Ok(out)
    }

    fn any_reader_removed_of(&self, kind: blaze_drive::Kind) -> bool {
        self.work.readers.any_removed_of(kind)
    }

    fn reader_removed(&self, cell: CellId) -> bool {
        self.work.readers.edits_of(cell).is_some_and(|delta| delta.iter().any(|(_, added)| !added))
    }

    fn readers_now<'m>(&self, cell: CellId, alloc: blaze_own::Alloc<'m>) -> Result<blaze_own::AVec<'m, Name>, LastError> {
        let mut out: blaze_own::AVec<'m, Name> = blaze_own::AVec::new_in(alloc);
        if let Some(at) = self.last.cell(&cell) {
            for task in self.last.readers(at, alloc)?.iter() {
                out.push(self.last.name(*task).ok_or(LastError::NoName { what: "a cell's reader", id: 0 })?);
            }
        }
        // By name, so the request's edits are each one search; the dense ids' order is not it.
        out.sort_unstable();
        if let Some(delta) = self.work.readers.edits_of(cell) {
            for (reader, added) in delta.iter() {
                match (added, out.binary_search(&reader)) {
                    (true, Err(at)) => out.insert_shift(at, reader),
                    (false, Ok(at)) => {
                        out.remove_shift(at);
                    }
                    _ => {}
                }
            }
        }
        Ok(out)
    }
}

/// The domain of a places record's key: the digest of its bytes.
const PLACES_DOMAIN: &str = "blaze-cli engine answer places";
/// A places record's magic.
const PLACES_MAGIC: &[u8; 4] = b"BPL2";
/// One place: the file's name, its unit's name (each a kind byte and a 32-byte subject), its
/// edition byte and its flags.
const PLACE_BYTES: usize = 33 + 33 + 2;
/// One name: its kind byte and its 32-byte subject.
const NAME_BYTES: usize = 33;

/// What the page root carried beside its rows and the rows root has no field for (D5,
/// docs/v2/plan/design/request-rows-spill.md), as one record the rows answer's pointer names:
/// every planned file's place (blaze-engine pages.rs `FilePlace`), sorted by file, then the
/// units stage's rows' names (the page root's `units`), sorted. Each name once in its list.
///
/// ```text
/// "BPL2" | places u32 | place [places] (file 33 B | unit 33 B | edition u8 | flags u8)
///        | units u32 | unit [units] 33 B
/// ```
pub(crate) fn encode_places<'f>(places: &[(Name, blaze_engine::pages::FilePlace)], units: &[Name], frame: &'f Frame) -> (Key, blaze_own::Vec<u8, &'f Frame>) {
    let mut bytes = blaze_own::Vec::with_capacity_in(12 + places.len() * PLACE_BYTES + units.len() * NAME_BYTES, frame);
    bytes.extend_from_slice(PLACES_MAGIC);
    bytes.extend_from_slice(&len32(places.len()).to_le_bytes());
    for (file, place) in places.iter() {
        bytes.push(file.kind as u8);
        bytes.extend_from_slice(&file.subject.0);
        bytes.push(place.unit.kind as u8);
        bytes.extend_from_slice(&place.unit.subject.0);
        bytes.push(place.edition);
        bytes.push(place.flags);
    }
    bytes.extend_from_slice(&len32(units.len()).to_le_bytes());
    for unit in units.iter() {
        bytes.push(unit.kind as u8);
        bytes.extend_from_slice(&unit.subject.0);
    }
    (Key(ContentId::of(PLACES_DOMAIN, &bytes)), bytes)
}

/// Why a places record does not read: the answer is unreadable and the request answers in full.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum PlacesUnreadable {
    /// Not this form's magic, or not the length its counts say.
    Form { bytes: usize },
    /// A name's kind byte names no kind.
    Kind { found: u8 },
    /// A list not sorted, or a name twice in it (`units`: the units list).
    Order { at: u32, units: bool },
}

/// What [`encode_places`] wrote: the places sorted by file, then the units' names sorted; each
/// list's order checked.
pub(crate) struct Places<'a> {
    pub(crate) places: blaze_own::Vec<(Name, blaze_engine::pages::FilePlace), SharedAlloc<'a>>,
    pub(crate) units: blaze_own::Vec<Name, SharedAlloc<'a>>,
}

/// The record [`encode_places`] wrote, read back.
pub(crate) fn decode_places<'a>(bytes: &[u8], alloc: SharedAlloc<'a>) -> Result<Places<'a>, PlacesUnreadable> {
    let form = PlacesUnreadable::Form { bytes: bytes.len() };
    let count_at = |at: usize| -> Result<usize, PlacesUnreadable> {
        let word = bytes.get(at..at + 4).ok_or(form)?;
        usize::try_from(u32::from_le_bytes([word[0], word[1], word[2], word[3]])).map_err(|_| form)
    };
    if bytes.get(..4) != Some(&PLACES_MAGIC[..]) {
        return Err(form);
    }
    let places_n = count_at(4)?;
    let places_end = places_n.checked_mul(PLACE_BYTES).and_then(|n| n.checked_add(8)).ok_or(form)?;
    let units_n = count_at(places_end)?;
    let units_at = places_end + 4;
    if bytes.len() != units_n.checked_mul(NAME_BYTES).and_then(|n| n.checked_add(units_at)).ok_or(form)? {
        return Err(form);
    }
    let name = |at: &[u8]| -> Result<Name, PlacesUnreadable> {
        let kind = blaze_drive::Kind::from_u8(at[0]).ok_or(PlacesUnreadable::Kind { found: at[0] })?;
        let mut subject = [0u8; 32];
        subject.copy_from_slice(&at[1..33]);
        Ok(Name { kind, subject: ContentId(subject) })
    };
    let mut places = blaze_own::Vec::with_capacity_in(places_n, alloc);
    for (at, one) in bytes[8..places_end].chunks_exact(PLACE_BYTES).enumerate() {
        let file = name(&one[..33])?;
        let place = blaze_engine::pages::FilePlace { unit: name(&one[33..66])?, edition: one[66], flags: one[67] };
        if places.last().is_some_and(|(last, _): &(Name, _)| *last >= file) {
            return Err(PlacesUnreadable::Order { at: len32(at), units: false });
        }
        places.push((file, place));
    }
    let mut units = blaze_own::Vec::with_capacity_in(units_n, alloc);
    for (at, one) in bytes[units_at..].chunks_exact(NAME_BYTES).enumerate() {
        let unit = name(one)?;
        if units.last().is_some_and(|last: &Name| *last >= unit) {
            return Err(PlacesUnreadable::Order { at: len32(at), units: true });
        }
        units.push(unit);
    }
    Ok(Places { places, units })
}

/// The digest of the tree a request read (its sweep's leaves): each leaf's kind, path and what a
/// reader sees of it ([`crate::sweep::Leaf::state`]), in (kind, path) order. No stamp is in it
/// (rule 21: a time is the machine's), so two checkouts of one tree name one tree answer
/// ([`root_names`]).
pub(crate) fn tree_of(leaves: &crate::sweep::Rows<'_>, frame: &Frame) -> TreeDigest {
    let mut order: blaze_own::Vec<&crate::sweep::Leaf, &Frame> = blaze_own::Vec::with_capacity_in(leaves.rows.len(), frame);
    order.extend(leaves.rows.iter());
    order.sort_unstable_by(|a, b| (a.kind as u8, leaves.path(a)).cmp(&(b.kind as u8, leaves.path(b))));
    let mut input = blaze_ids::Hasher::new(TREE_DOMAIN);
    for leaf in order.iter() {
        let (flags, id) = leaf.state();
        let path = leaves.path(leaf);
        input.update(&[leaf.kind as u8, flags]);
        input.update(&u32::try_from(path.len()).unwrap_or(u32::MAX).to_le_bytes());
        input.update(path.as_bytes());
        input.id(&id);
    }
    TreeDigest(input.finish().0)
}

/// What a request wrote of the stored answer and read of the last (engine_check.rs
/// `Checked::stored`): the oracle of the drivers' world test (engine_ready_edit_tests.rs).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct StoredKeys {
    /// The new rows root's key: two drivers' answers to one history are equal when it is.
    pub(crate) root: Key,
    /// The live segments the root names, and how many this request wrote.
    pub(crate) segments: (u32, u32),
    /// Rows put and retired by the commit ([`RowsWritten`]).
    pub(crate) changed: (u64, u64),
    /// What this request read of the last answer: the engine's and the readers' asks together.
    pub(crate) touched: blaze_engine::Touched,
    /// The rows it asked, by kind (the engine's and the readers' together).
    pub(crate) asked: AskedByKind,
}

/// The profile's `answer keys:` line: what two drivers' runs of one edit are compared by.
impl fmt::Display for StoredKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (live, new) = self.segments;
        let (put, retired) = self.changed;
        let touched = self.touched;
        write!(f, "answer keys: root {}, {live} segment(s), {new} new; {put} row(s) put, {retired} retired; read of the last: {} row(s), {} read(s), {} reader(s), {} byte(s)", self.root, touched.rows, touched.reads, touched.readers, touched.bytes)
    }
}

impl StoredKeys {
    pub(crate) fn of(stored: &RowsStored, touched: blaze_engine::Touched, asked: AskedByKind) -> StoredKeys {
        StoredKeys { root: stored.root, segments: (stored.saved.segments, stored.saved.new_segments), changed: (stored.written.put, stored.written.retired), touched, asked }
    }
}

/// What a request's end hands the rows answer's save ([`save_rows`]) beside the folded answer.
pub(crate) struct RowsSave<'c> {
    /// The answer's root name (engine_answer.rs `root_name`, `scoped_root_name`): its pointer's
    /// pin, and the base of the rows root's and its index's names.
    pub(crate) name: &'c str,
    pub(crate) toolchain: blaze_toolchain::ToolchainId,
    pub(crate) tools: &'c Tools,
    pub(crate) close: Close<'c>,
    /// Every planned file's place, sorted by file ([`encode_places`]).
    pub(crate) places: &'c [(Name, blaze_engine::pages::FilePlace)],
    /// The units stage's rows' names, sorted ([`encode_places`]).
    pub(crate) units: &'c [Name],
    /// The printed lines' key and bytes; empty bytes when the record is already held.
    pub(crate) lines: (Key, &'c [u8]),
    /// The sweep's leaf rows, the pointer's seal's second part.
    pub(crate) leaves: &'c crate::sweep::Rows<'c>,
    pub(crate) journal: &'c crate::journal_sweep::Taken<'c>,
    /// The records the answer keeps beside its rows' own (member listings, head listings,
    /// typed records): named by its index so they live while it does.
    pub(crate) beside: &'c [Key],
}

/// What [`save_rows`] wrote.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RowsStored {
    pub(crate) pointer: Key,
    pub(crate) root: Key,
    pub(crate) places: Key,
    /// The answer's index (`{name}.answer`): what a workspace base pins beside its rows.
    pub(crate) index: blaze_cas::Key,
    pub(crate) written: RowsWritten,
    pub(crate) saved: RowsSaved,
}

/// The rows answer saved (D5, docs/v2/plan/design/request-rows-spill.md): the request's commit
/// ([`RowsFolded::commit`]) written through the store ([`write_effects`]: its segments, then its
/// root, pinned under the names [`root_names`] gives `save.name`), then the places record and
/// the lines, then the pointer sealed last and pinned under `save.name` and its journal's name,
/// with the answer's index (`{name}.answer`) naming the places, the lines and every record kept
/// beside. All are visible at the store's one commit after the answer, which the caller makes; a
/// crash before it leaves the last pointer and everything it names as they were.
pub(crate) fn save_rows<'m, D: Driver, S: Sharing>(
    cx: &Cx,
    store: &mut CommandStore<'m, '_, D, S>,
    lent: &'m blaze_cas::plain::Lent<D, crate::store::StoreAlloc>,
    folded: &RowsFolded<'_, '_>,
    save: &RowsSave<'_>,
    alloc: Alloc<'_>,
    frame: &Frame,
) -> Result<RowsStored, CliError> {
    let (places, place_bytes) = encode_places(save.places, save.units, frame);
    let (effects, written) = folded.commit(&save.close, places, Plant::None, alloc).map_err(EngineError::from)?;
    let names = root_names(save.name, save.tools, &save.close.tree, frame);
    let mut sink = StoreSink { cx, store: &mut *store, lent, toolchain: save.toolchain };
    let saved = write_effects(&mut sink, &names, &effects, alloc).map_err(crate::engine_answer::reach_error)?;
    let root = root_key(effects.root());
    store.put_local(cx, places, &place_bytes)?;
    if !save.lines.1.is_empty() {
        store.put_local(cx, save.lines.0, save.lines.1)?;
    }
    let leaves = crate::sweep::Leaves::bytes_in(save.leaves, frame)?;
    let (pointer, sealed) = crate::engine_answer::seal_pointer(root, save.lines.0, written.facts, crate::engine_answer::tools_digest(save.tools), |out| save.journal.encode(out), &leaves, frame)?;
    store.put_local(cx, pointer, &sealed)?;
    let mut direct: blaze_own::Vec<blaze_cas::Key, &Frame> = blaze_own::Vec::with_capacity_in(3 + save.beside.len(), frame);
    direct.push(blaze_cas::Key(root.0));
    direct.push(blaze_cas::Key(places.0));
    direct.push(blaze_cas::Key(save.lines.0.0));
    direct.extend(save.beside.iter().map(|key| blaze_cas::Key(key.0)));
    let index = lent.index_beside(blaze_cas::Key(pointer.0), &direct).map_err(crate::store::PlaceError::from)?;
    let answer_name = bstd::mem::format_in!(frame, "{}.{}", save.name, crate::engine_answer::ANSWER_ROOT);
    lent.root_through(answer_name.as_str(), &[index], blaze_cas::plain::ROOT_LIFE_NS).map_err(crate::store::PlaceError::from)?;
    store.pin(save.name, &[pointer])?;
    store.pin(crate::journal_checkpoint::name(save.name, frame).as_str(), &[pointer])?;
    Ok(RowsStored { pointer, root, places, index, written, saved })
}


/// The rows answer whose root is `root` and whose places record is `places` (what a pointer
/// names): the root authenticated as its bytes', its rows read in place, its places read. A
/// record the store does not hold, or bytes not of their form, are the stated path.
pub(crate) fn open_rows<'m: 'a, 'a, D: Driver, S: Sharing>(
    cx: &Cx,
    store: &mut CommandStore<'m, '_, D, S>,
    root_key: Key,
    alloc: SharedAlloc<'a>,
) -> Result<Result<(RowsRoot<'m>, RowsAnswer<'a>, Places<'a>), RowsUnreadable>, CliError> {
    open_rows_with(&mut |key| Ok(store.get(cx, key)?.map(|held| held.bytes)), root_key, alloc)
}

/// [`open_rows`] over any reader of the store's records: `get` gives a key's bytes as the store
/// holds them, `None` when it holds none.
fn open_rows_with<'m: 'a, 'a>(
    get: &mut dyn FnMut(Key) -> Result<Option<&'m [u8]>, CliError>,
    root_key: Key,
    alloc: SharedAlloc<'a>,
) -> Result<Result<(RowsRoot<'m>, RowsAnswer<'a>, Places<'a>), RowsUnreadable>, CliError> {
    let Some(bytes) = get(root_key)? else { return Ok(Err(RowsUnreadable::Missing { key: root_key })) };
    let root = match RowsRoot::open(root_key, bytes) {
        Ok(root) => root,
        Err(why) => return Ok(Err(why)),
    };
    let mut failed: Option<CliError> = None;
    // The first segment the root names that the store does not hold: a hole, said as the
    // missing record (engine_answer.rs `Unreadable::is_hole`), never as the view's refusal.
    let mut missing: Option<Key> = None;
    let rows = RowsAnswer::open(
        &root,
        |one: &SegmentRef| match get(Key(one.id)) {
            Ok(Some(found)) => Some(found),
            Ok(None) => {
                missing.get_or_insert(Key(one.id));
                None
            }
            Err(error) => {
                crate::engine_names::keep_first(&mut failed, error);
                None
            }
        },
        Plant::None,
        alloc,
    );
    if let Some(error) = failed {
        return Err(error);
    }
    if let Some(key) = missing {
        return Ok(Err(RowsUnreadable::Missing { key }));
    }
    let rows = match rows {
        Ok(rows) => rows,
        Err(why) => return Ok(Err(why)),
    };
    let places_key = root.places();
    let Some(bytes) = get(places_key)? else { return Ok(Err(RowsUnreadable::Missing { key: places_key })) };
    let places = match decode_places(bytes, alloc) {
        Ok(places) => places,
        Err(why) => return Ok(Err(RowsUnreadable::Places(why))),
    };
    Ok(Ok((root, rows, places)))
}

/// A row's header as either stored form gives it: its facts and the store key of the record its
/// last entry made (`None`: a plan never made).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct RowHeader {
    pub(crate) facts: blaze_engine::RowFacts,
    pub(crate) record: Option<Key>,
}

/// The one question the planners and the standing read-backs ask of the stored answer: a row's
/// header by name. The page form (engine_answer.rs `Stored`, through its header index) and the
/// rows form ([`RowsAnswer::header`], in place) answer it alike, so a caller ports to the rows
/// form by its type alone (D5, docs/v2/plan/design/request-rows-spill.md).
pub(crate) trait RowHeaders: Sync {
    fn row_header(&self, name: Name) -> Result<Option<RowHeader>, LastError>;
    /// The first read the form refused and kept rather than returned (the page form's workers'
    /// infallible queries, `StoredPages::refusal`); `None` for a form that returns every error.
    fn refusal(&self) -> Option<LastError>;
    /// `cell`'s readers in the stored answer, sorted by name, each once: the page form's readers
    /// section of the cell's own page (pages.rs `readers_slot`), the rows form's reverse-index
    /// runs (`LastAnswer::readers`).
    fn cell_readers<'m>(&self, cell: CellId, alloc: Alloc<'m>) -> Result<AVec<'m, Name>, LastError>;
    /// `name`'s row's reads in read order, each with the digest the row saw; `None` for no row.
    /// The rows form keeps no seen digest: a row standing in a settled answer saw what each cell
    /// holds there (the generation rule), and the ready driver serves no answer that owes a task
    /// or a cell (engine_ready_edit.rs `choose_driver`), so it reads each cell's stored content.
    fn row_reads<'m>(&self, name: Name, alloc: Alloc<'m>) -> Result<Option<AVec<'m, (CellId, ContentId)>>, LastError>;
    /// `name`'s row's defines, sorted by cell, each with its digest; `None` for no row.
    fn row_defines<'m>(&self, name: Name, alloc: Alloc<'m>) -> Result<Option<AVec<'m, (Cell, ContentId)>>, LastError>;
    /// The digest of `file`'s plan as the stored answer holds it (blaze-engine pages.rs
    /// `stored_plan_digest`: each planned task's name and its row's stored key, phase and source,
    /// so a row written under other tools differs from today's `plan_digest`); `None` when it
    /// holds no plan of `file` or a member does not stand (owed, absent, another file's). A file
    /// whose digest equals today's plan's is not edited.
    fn file_plan_digest(&self, file: Name, alloc: SharedAlloc<'_>) -> Result<Option<ContentId>, LastError>;
    /// Every file the stored answer holds a plan of, of `kind` (`None`: of every kind), sorted
    /// by name.
    fn planned_files<'m>(&self, kind: Option<blaze_drive::Kind>, alloc: Alloc<'m>) -> Result<AVec<'m, Name>, LastError>;
    /// The tasks the stored answer owes, each as it would be planned again.
    fn owed_tasks<'m>(&self, alloc: Alloc<'m>) -> Result<AVec<'m, Planned>, LastError>;
    /// Whether nothing is owed: no owed task and no owed cell (a settled answer).
    fn settled(&self) -> bool;
    /// `name`'s whole row as the planner reads it (the units stage's read-back, engine_units.rs
    /// `StoredUnits::row`); `None` for no row.
    fn planner_row<'a>(&self, name: Name, alloc: SharedAlloc<'a>) -> Result<Option<Row<'a>>, EngineError>;
    /// What `id` holds in the stored answer; `None` when the answer holds no such cell.
    fn cell_digest(&self, id: CellId) -> Result<Option<ContentId>, LastError>;
    /// `file`'s place as the stored answer keeps it (the page root's places, the rows answer's
    /// places record); `None` for a file it holds no place of.
    fn place(&self, file: Name) -> Option<blaze_engine::pages::FilePlace>;
    /// Every file's place, sorted by file, each to `each`.
    fn each_place(&self, each: &mut dyn FnMut(Name, blaze_engine::pages::FilePlace));
    /// How many files the stored answer holds a place of.
    fn place_count(&self) -> usize;
    /// The request that wrote the stored answer, in its own numbering.
    fn serial(&self) -> u64;
    /// The units stage's rows' names, sorted.
    fn units<'m>(&self, alloc: Alloc<'m>) -> AVec<'m, Name>;
}

/// The rows form as a stored answer (D5): its rows read in place and its places record.
#[derive(Clone, Copy)]
pub(crate) struct RowsHeld<'r, 'a> {
    pub(crate) rows: &'r RowsAnswer<'a>,
    pub(crate) places: &'r Places<'a>,
}

impl RowHeaders for RowsHeld<'_, '_> {
    fn row_header(&self, name: Name) -> Result<Option<RowHeader>, LastError> {
        Ok(self.rows.header(name)?.map(|(facts, record)| RowHeader { facts, record }))
    }

    fn refusal(&self) -> Option<LastError> {
        None
    }

    fn cell_readers<'m>(&self, cell: CellId, alloc: Alloc<'m>) -> Result<AVec<'m, Name>, LastError> {
        let mut out = AVec::new_in(alloc);
        let Some(at) = self.rows.cell(&cell) else { return Ok(out) };
        for task in self.rows.readers(at, alloc)?.iter() {
            out.push(self.rows.name(*task).ok_or(LastError::NoName { what: "a cell's reader", id: 0 })?);
        }
        out.sort_unstable();
        out.dedup();
        Ok(out)
    }
    fn row_reads<'m>(&self, name: Name, alloc: Alloc<'m>) -> Result<Option<AVec<'m, (CellId, ContentId)>>, LastError> {
        let Some(task) = self.rows.task(&name) else { return Ok(None) };
        let Some(reads) = self.rows.reads(task) else { return Ok(None) };
        let mut out = AVec::new_in(alloc);
        for cell in reads {
            let id = self.rows.cell_id(cell).ok_or(LastError::NoName { what: "a cell a row reads", id: 0 })?;
            out.push((id, self.rows.content(cell)));
        }
        Ok(Some(out))
    }

    fn row_defines<'m>(&self, name: Name, alloc: Alloc<'m>) -> Result<Option<AVec<'m, (Cell, ContentId)>>, LastError> {
        let Some(task) = self.rows.task(&name) else { return Ok(None) };
        let Some(defines) = self.rows.defines(task) else { return Ok(None) };
        let mut out = AVec::new_in(alloc);
        for (cell, _) in defines {
            let id = self.rows.cell_id(cell).ok_or(LastError::NoName { what: "a cell a row defines", id: 0 })?;
            out.push((id.cell, self.rows.content(cell)));
        }
        out.sort_unstable_by_key(|(cell, _)| *cell);
        Ok(Some(out))
    }
    fn file_plan_digest(&self, file: Name, alloc: SharedAlloc<'_>) -> Result<Option<ContentId>, LastError> {
        let Some(at) = self.rows.task(&file) else { return Ok(None) };
        let tasks = self.rows.file_tasks(at, Alloc::from(alloc))?;
        if tasks.is_empty() {
            return Ok(None);
        }
        let mut members: Vec<blaze_engine::pages::StoredMember, SharedAlloc<'_>> = Vec::with_capacity_in(tasks.len(), alloc);
        for task in tasks.iter() {
            let name = self.rows.name(*task).ok_or(LastError::NoName { what: "a task a file's plan lists", id: 0 })?;
            members.push((name, self.rows.plan_claim(*task, at)?));
        }
        members.sort_unstable_by_key(|(name, _)| *name);
        Ok(blaze_engine::pages::stored_plan_digest(file, &members, alloc))
    }
    fn planned_files<'m>(&self, kind: Option<blaze_drive::Kind>, alloc: Alloc<'m>) -> Result<AVec<'m, Name>, LastError> {
        let mut out = AVec::new_in(alloc);
        for task in self.rows.view().files(alloc).map_err(LastError::Answer)?.iter() {
            let name = self.rows.name(*task).ok_or(LastError::NoName { what: "a planned file", id: task.0 })?;
            if kind.is_none_or(|kind| name.kind == kind) {
                out.push(name);
            }
        }
        out.sort_unstable();
        Ok(out)
    }
    fn planner_row<'a>(&self, name: Name, alloc: SharedAlloc<'a>) -> Result<Option<Row<'a>>, EngineError> {
        let Some((facts, _)) = self.rows.header(name)? else { return Ok(None) };
        let reads = RowHeaders::row_reads(self, name, Alloc::from(alloc))?.unwrap_or_else(|| AVec::new_in(Alloc::from(alloc)));
        let defines = RowHeaders::row_defines(self, name, Alloc::from(alloc))?.unwrap_or_else(|| AVec::new_in(Alloc::from(alloc)));
        let reads = Vec::from_slice_in(&reads, alloc);
        let by_cell = blaze_engine::engine::by_cell(name, &reads, alloc)?;
        Ok(Some(Row {
            key: facts.key,
            phase: facts.phase,
            file: facts.file,
            source: facts.source,
            out: facts.out,
            serial: facts.serial,
            defines: Vec::from_slice_in(&defines, alloc),
            reads,
            by_cell,
            findings: facts.findings,
            inline: facts.inline,
            failed: facts.failed,
        }))
    }
    fn cell_digest(&self, id: CellId) -> Result<Option<ContentId>, LastError> {
        Ok(self.rows.cell(&id).map(|cell| self.rows.content(cell)))
    }

    fn place(&self, file: Name) -> Option<blaze_engine::pages::FilePlace> {
        let at = self.places.places.binary_search_by(|(one, _)| one.cmp(&file)).ok()?;
        self.places.places.get(at).map(|(_, place)| *place)
    }
    fn owed_tasks<'m>(&self, alloc: Alloc<'m>) -> Result<AVec<'m, Planned>, LastError> {
        LastAnswer::owed(self.rows, alloc)
    }

    fn settled(&self) -> bool {
        self.rows.view().owed().next().is_none() && self.rows.view().owed_cells().next().is_none()
    }

    fn each_place(&self, each: &mut dyn FnMut(Name, blaze_engine::pages::FilePlace)) {
        for &(file, place) in self.places.places.iter() {
            each(file, place);
        }
    }

    fn place_count(&self) -> usize {
        self.places.places.len()
    }

    fn serial(&self) -> u64 {
        self.rows.view().serial().0
    }

    fn units<'m>(&self, alloc: Alloc<'m>) -> AVec<'m, Name> {
        let mut out = AVec::with_capacity_in(self.places.units.len(), alloc);
        out.extend(self.places.units.iter().copied());
        out
    }
}

/// The stored answer as the read-backs hold it, in either form (D5): its rows' questions
/// ([`RowHeaders`]) and the store's snapshot its rows' records are read from in place.
#[derive(Clone, Copy)]
pub(crate) struct StoredAnswer<'k, 's> {
    pub(crate) rows: &'k dyn RowHeaders,
    pub(crate) snapshot: &'s blaze_cas::plain::Snapshot<SharedAlloc<'s>>,
}

impl<'k, 's> StoredAnswer<'k, 's> {
    /// The rows form's (D5): `rows` read in place, `snapshot` the store's it is read from.
    pub(crate) fn of(rows: &'k RowsHeld<'_, '_>, snapshot: &'s blaze_cas::plain::Snapshot<SharedAlloc<'s>>) -> StoredAnswer<'k, 's> {
        StoredAnswer { rows, snapshot }
    }

    /// The record under `key`, in place in the snapshot.
    pub(crate) fn snapshot_record(&self, key: Key) -> Result<Option<&'s [u8]>, blaze_cas::plain::SnapshotError> {
        Ok(crate::store::plain_place::snapshot_get(self.snapshot, key)?.map(|held| held.bytes))
    }
}

/// An answer held whole in memory (pages.rs `Kept`: a request's own before it is saved, or a
/// test's) as a stored answer: its rows, its records column and its places. Its rows' reads keep
/// the digest each saw.
impl RowHeaders for Kept<'_> {
    fn row_header(&self, name: Name) -> Result<Option<RowHeader>, LastError> {
        Ok(self.answer.row_facts(name)?.map(|facts| RowHeader { facts, record: self.records.get(&name).copied() }))
    }

    fn refusal(&self) -> Option<LastError> {
        LastAnswer::refusal(&self.answer)
    }

    fn cell_readers<'m>(&self, cell: CellId, alloc: Alloc<'m>) -> Result<AVec<'m, Name>, LastError> {
        let mut out = LastAnswer::readers(&self.answer, cell, alloc)?;
        out.sort_unstable();
        out.dedup();
        Ok(out)
    }

    fn row_reads<'m>(&self, name: Name, alloc: Alloc<'m>) -> Result<Option<AVec<'m, (CellId, ContentId)>>, LastError> {
        Ok(self.answer.observations(name)?.map(|seen| {
            let mut out = AVec::new_in(alloc);
            out.extend(seen);
            out
        }))
    }

    fn row_defines<'m>(&self, name: Name, alloc: Alloc<'m>) -> Result<Option<AVec<'m, (Cell, ContentId)>>, LastError> {
        let Some(defines) = LastAnswer::defines(&self.answer, name) else { return Ok(None) };
        let mut out = AVec::new_in(alloc);
        for (id, _) in defines {
            out.push((id.cell, self.answer.cell(&id)));
        }
        out.sort_unstable_by_key(|(cell, _)| *cell);
        Ok(Some(out))
    }

    fn file_plan_digest(&self, file: Name, alloc: SharedAlloc<'_>) -> Result<Option<ContentId>, LastError> {
        let Some(plan) = self.answer.by_file.get(&file) else { return Ok(None) };
        let mut members: Vec<blaze_engine::pages::StoredMember, SharedAlloc<'_>> = Vec::with_capacity_in(plan.len(), alloc);
        for name in plan.iter() {
            let claim = match self.answer.row_facts(*name)? {
                Some(facts) if facts.file == file && !self.answer.owed_tasks.contains_key(name) => Some((facts.key, facts.phase, facts.source)),
                _ => None,
            };
            members.push((*name, claim));
        }
        members.sort_unstable_by_key(|(name, _)| *name);
        Ok(blaze_engine::pages::stored_plan_digest(file, &members, alloc))
    }

    fn planned_files<'m>(&self, kind: Option<blaze_drive::Kind>, alloc: Alloc<'m>) -> Result<AVec<'m, Name>, LastError> {
        let mut out = AVec::new_in(alloc);
        out.extend(self.answer.by_file.keys().copied().filter(|file| kind.is_none_or(|kind| file.kind == kind)));
        Ok(out)
    }

    fn planner_row<'a>(&self, name: Name, alloc: SharedAlloc<'a>) -> Result<Option<Row<'a>>, EngineError> {
        Ok(self.answer.rows.get(&name).map(|row| Row {
            key: row.key,
            phase: row.phase,
            file: row.file,
            source: row.source,
            out: row.out,
            serial: row.serial,
            defines: Vec::from_slice_in(&row.defines, alloc),
            reads: Vec::from_slice_in(&row.reads, alloc),
            by_cell: Vec::from_slice_in(&row.by_cell, alloc),
            findings: row.findings,
            inline: row.inline,
            failed: row.failed,
        }))
    }

    fn cell_digest(&self, id: CellId) -> Result<Option<ContentId>, LastError> {
        Ok(self.answer.has_cell(&id)?.then(|| self.answer.cell(&id)))
    }

    fn place(&self, file: Name) -> Option<blaze_engine::pages::FilePlace> {
        self.places.get(&file).copied()
    }
    fn owed_tasks<'m>(&self, alloc: Alloc<'m>) -> Result<AVec<'m, Planned>, LastError> {
        let mut out = AVec::new_in(alloc);
        out.extend(self.answer.current_owed_tasks().values().copied());
        Ok(out)
    }

    fn settled(&self) -> bool {
        self.answer.current_owed_tasks().is_empty() && self.answer.current_owed_cells().is_empty()
    }

    fn each_place(&self, each: &mut dyn FnMut(Name, blaze_engine::pages::FilePlace)) {
        for (&file, &place) in self.places.iter() {
            each(file, place);
        }
    }

    fn place_count(&self) -> usize {
        self.places.len()
    }

    fn serial(&self) -> u64 {
        self.answer.serial.0
    }

    fn units<'m>(&self, alloc: Alloc<'m>) -> AVec<'m, Name> {
        let mut out = AVec::new_in(alloc);
        out.extend(self.answer.rows.iter().filter(|(_, row)| row.phase.stage == Stage::Units).map(|(name, _)| *name));
        out
    }
}

/// A rows answer opened from its keys ([`open_rows`]), owned: its root, its rows read in place
/// and its places record. [`OpenedRows::held`] is the stored answer the readers ask
/// ([`RowHeaders`]); [`OpenedRows::answer`] the rows the engine runs over (D5).
pub(crate) struct OpenedRows<'m, 'a> {
    pub(crate) root: RowsRoot<'m>,
    pub(crate) rows: RowsAnswer<'a>,
    pub(crate) places: Places<'a>,
}

impl<'m, 'a> OpenedRows<'m, 'a> {
    /// The answer whose root is `root_key` and places record `places_key`, opened; the stated
    /// path ([`RowsUnreadable`]) when it cannot be.
    pub(crate) fn open<D: Driver, S: Sharing>(
        cx: &Cx,
        store: &mut CommandStore<'m, '_, D, S>,
        root_key: Key,
        alloc: SharedAlloc<'a>,
    ) -> Result<Result<OpenedRows<'m, 'a>, RowsUnreadable>, CliError>
    where
        'm: 'a,
    {
        Ok(open_rows(cx, store, root_key, alloc)?.map(|(root, rows, places)| OpenedRows { root, rows, places }))
    }

    /// [`OpenedRows::open`] read through the store's `lent` side alone (a certificate path that
    /// holds no command store).
    pub(crate) fn open_from_lent<D: Driver>(
        lent: &'m blaze_cas::plain::Lent<D, crate::store::StoreAlloc>,
        root_key: Key,
        alloc: SharedAlloc<'a>,
    ) -> Result<Result<OpenedRows<'m, 'a>, RowsUnreadable>, CliError>
    where
        'm: 'a,
    {
        let mut get = |key: Key| -> Result<Option<&'m [u8]>, CliError> { Ok(lent.get(&blaze_cas::Key(key.0)).map_err(crate::store::PlaceError::from)?.map(|held| held.bytes)) };
        Ok(open_rows_with(&mut get, root_key, alloc)?.map(|(root, rows, places)| OpenedRows { root, rows, places }))
    }

    /// [`OpenedRows::open`] through a command's store as the start holds it (`dyn Store`).
    pub(crate) fn open_dyn(cx: &Cx, store: &mut dyn crate::store::Store<'m>, root_key: Key, alloc: SharedAlloc<'a>) -> Result<Result<OpenedRows<'m, 'a>, RowsUnreadable>, CliError>
    where
        'm: 'a,
    {
        let mut get = |key: Key| -> Result<Option<&'m [u8]>, CliError> { Ok(store.get(cx, key)?.map(|held| held.bytes)) };
        Ok(open_rows_with(&mut get, root_key, alloc)?.map(|(root, rows, places)| OpenedRows { root, rows, places }))
    }

    /// The stored answer as its readers ask it.
    pub(crate) fn held(&self) -> RowsHeld<'_, 'a> {
        RowsHeld { rows: &self.rows, places: &self.places }
    }
}

/// The opened answer read whole into the engine's in-memory form, for a test that judges every
/// row: each row as its planners read it ([`RowHeaders::planner_row`]: its reads at the content
/// each cell holds there), its record, its file's plan and every place. No causes: the rows form
/// keeps none (`blaze why` reconstructs them from serials). Nothing in blaze reads an answer whole.
#[cfg(test)]
pub(crate) fn kept_of<'a>(opened: &OpenedRows<'_, '_>, alloc: SharedAlloc<'a>) -> Kept<'a> {
    let mut kept = Kept::new_in(alloc);
    kept.answer.serial = blaze_engine::Gen(opened.rows.serial().0);
    let held = opened.held();
    let mut task = 0u32;
    while let Some(name) = opened.rows.name(blaze_answer::TaskId(task)) {
        task += 1;
        let Some(row) = held.planner_row(name, alloc).expect("a stored row reads") else { continue };
        if let Some(record) = held.row_header(name).expect("a stored header reads").and_then(|header| header.record) {
            kept.records.insert(name, record);
        }
        if !row.inline {
            kept.answer.by_file.entry(row.file).or_insert_with(|| blaze_own::Vec::new_in(alloc)).push(name);
        }
        // Each cell the row defines, with its content and the request it moved in (the rows
        // form holds content only for defined cells: a read of a cell no row defines is ABSENT).
        if let Some(task) = opened.rows.task(&name)
            && let Some(defines) = opened.rows.defines(task)
        {
            for (cell, _) in defines {
                let id = opened.rows.cell_id(cell).expect("a defined cell has an id");
                kept.answer.cells.insert(id, (opened.rows.content(cell), blaze_engine::Gen(opened.rows.view().moved(cell).0)));
            }
        }
        kept.answer.rows.insert(name, row);
    }
    for tasks in kept.answer.by_file.values_mut() {
        tasks.sort_unstable();
    }
    // What the answer owes (its tasks as planned again, its cells with the request they moved
    // in), each row's findings, and the readers its rows' reads make.
    for planned in held.owed_tasks(Alloc::from(alloc)).expect("the owed tasks read").iter() {
        kept.answer.owed_tasks.insert(planned.name, *planned);
    }
    for (cell, at) in opened.rows.view().owed_cells() {
        let id = opened.rows.cell_id(cell).expect("an owed cell has an id");
        kept.answer.owed_cells.insert(id, blaze_engine::Gen(at.0));
    }
    for (name, row) in kept.answer.rows.iter() {
        if row.findings > 0 || row.failed {
            kept.answer.with_findings.insert(*name);
        }
    }
    kept.answer.readers = blaze_engine::engine::Readers::from_rows(&kept.answer.rows, alloc);
    held.each_place(&mut |file, place| {
        kept.places.insert(file, place);
    });
    kept
}

/// `kept` committed whole as a rows answer of its own into `store` (each segment, the root and
/// its places record put; nothing pinned): its root's key, for a test that asks a hand-made
/// answer through [`OpenedRows`]. The inverse of [`kept_of`].
#[cfg(test)]
pub(crate) fn put_kept<D: Driver, S: Sharing>(cx: &Cx, store: &mut CommandStore<'_, '_, D, S>, kept: &Kept<'_>, alloc: SharedAlloc<'_>) -> Key {
    let frame = cx.frame();
    let places: std::vec::Vec<(Name, blaze_engine::pages::FilePlace)> = kept.places.iter().map(|(file, place)| (*file, *place)).collect();
    let (places, place_bytes) = encode_places(&places, &[], frame);
    store.put_local(cx, places, &place_bytes).expect("the places record is put");
    let empty = AnswerView::empty(Plant::None, alloc);
    let mut next = RowsNext::new(&empty, Counts::default(), Plant::None, Alloc::from(alloc));
    put_whole(&kept.answer, &|name| kept.records.get(name).copied(), &mut next).expect("every row is put");
    let effects = next.finish(&TreeDigest([0; 32]), &summary(&Facts::default(), places), &LinesKey([0; 32])).expect("the commit");
    for write in effects.writes() {
        match write {
            Write::Segment { at, bytes } => store.put_local(cx, Key(at.id), &bytes[..]).expect("a segment is put"),
            Write::Root { bytes } => store.put_local(cx, root_key(effects.root()), &bytes[..]).expect("the root is put"),
        }
    }
    root_key(effects.root())
}

/// Pins the rows answer `opened` under the answer name `name` as [`write_effects`] pins a fresh
/// one (its root under [`root_names`]' names, its segments and their record indexes beside them),
/// for an answer this checkout adopts or keeps as a base without rewriting it (D5).
pub(crate) fn pin_opened<'m, D: Driver, S: Sharing>(
    cx: &Cx,
    store: &mut CommandStore<'m, '_, D, S>,
    lent: &'m blaze_cas::plain::Lent<D, crate::store::StoreAlloc>,
    toolchain: blaze_toolchain::ToolchainId,
    name: &str,
    tools: &Tools,
    opened: &OpenedRows<'_, '_>,
    alloc: SharedAlloc<'_>,
    frame: &Frame,
) -> Result<(), CliError> {
    let names = root_names(name, tools, &opened.root.tree(), frame);
    let segments = opened.root.segments(alloc);
    let mut sink = StoreSink { cx, store, lent, toolchain };
    sink.pin_children(&names, &segments, opened.root.lines(), Alloc::from(alloc)).map_err(crate::engine_answer::reach_error)?;
    sink.pin(names.checkout.as_str(), &[opened.root.key]).map_err(crate::engine_answer::reach_error)?;
    sink.pin(names.tree.as_str(), &[opened.root.key]).map_err(crate::engine_answer::reach_error)?;
    Ok(())
}

/// The toolchain-only fallback base (engine_answer.rs `toolchain_base_root`) kept in the rows form
/// (D5): every toolchain row this request made and stored a record for, put over the base's last
/// rows answer (so rows it did not make stay), committed as a rows answer of its own with no
/// places and no lines, and its pointer pinned under the base's name. A base that already holds
/// each such row with its key, out and record is left as it is.
#[expect(clippy::too_many_arguments, reason = "the toolchain base's save: each argument one handle")]
pub(crate) fn keep_toolchain_base_rows<'m: 'a, 'f: 'm, 'a, D: Driver, S: Sharing>(
    cx: &Cx,
    store: &mut CommandStore<'m, '_, D, S>,
    lent: &'m blaze_cas::plain::Lent<D, crate::store::StoreAlloc>,
    toolchain: blaze_toolchain::ToolchainId,
    tools: &Tools,
    folded: &RowsFolded<'_, '_>,
    records: &dyn Fn(&Name) -> Option<Key>,
    alloc: SharedAlloc<'a>,
    frame: &'f Frame,
) -> Result<(), CliError> {
    let mut fresh: Vec<(Name, &Row<'_>), SharedAlloc<'_>> = Vec::new_in(alloc);
    for (name, slot) in folded.work().rows.iter() {
        if let Some(row) = slot
            && !row.failed
            && store.is_toolchain(*name)
            && records(name).is_some()
        {
            fresh.push((*name, row));
        }
    }
    if fresh.is_empty() {
        return Ok(());
    }
    let base = crate::engine_answer::open_toolchain_base(cx, store, toolchain, tools, alloc, frame)?;
    if let Some(base) = &base {
        let held = base.opened.held();
        let mut standing = true;
        for (name, row) in fresh.iter() {
            let header = held.row_header(*name).map_err(EngineError::from)?;
            if !header.is_some_and(|header| header.facts.key == row.key && header.facts.out == row.out && header.record == records(name)) {
                standing = false;
                break;
            }
        }
        if standing {
            return Ok(());
        }
    }
    let empty = AnswerView::empty(Plant::None, alloc);
    let (view, counts) = match &base {
        Some(base) => (base.opened.rows.view(), base.opened.rows.counts()),
        None => (&empty, Counts::default()),
    };
    let mut next = RowsNext::new(view, counts, Plant::None, Alloc::from(alloc));
    let owed = blaze_own::BTreeMap::new_in(alloc);
    next.assign_ids(fresh.iter().map(|(name, row)| (name, *row)), &owed, core::iter::empty()).map_err(EngineError::from)?;
    for (name, row) in fresh.iter() {
        let put = next_row(row, None, records(name).unwrap_or_default());
        next.put(*name, &put, row.reads.iter().map(|(id, _)| *id), &row.defines).map_err(EngineError::from)?;
    }
    let counts = next.counts();
    let facts = Facts { files: counts.files, printed: Printed { names: true, bodies_whole: false, replayable: false }, findings: counts.findings, owed: 0 };
    let (lines_key, lines_bytes) = crate::engine_lines::Lines::new_in(alloc).record();
    let tree = TreeDigest([0; 32]);
    let (places, place_bytes) = encode_places(&[], &[], frame);
    let effects = NextAnswer::finish(next, &tree, &summary(&facts, places), &LinesKey(lines_key.0.0)).map_err(EngineError::from)?;
    let name = crate::engine_answer::toolchain_base_root(toolchain, tools, frame);
    let names = root_names(name.as_str(), tools, &tree, frame);
    let mut sink = StoreSink { cx, store: &mut *store, lent, toolchain };
    write_effects(&mut sink, &names, &effects, Alloc::from(alloc)).map_err(crate::engine_answer::reach_error)?;
    store.put_local(cx, lines_key, &lines_bytes)?;
    store.put_local(cx, places, &place_bytes)?;
    let leaves = crate::sweep::Leaves::bytes_in(&crate::sweep::Rows::new_in(frame), frame)?;
    let root = root_key(effects.root());
    let (pointer, sealed) = crate::engine_answer::seal_pointer(root, lines_key, facts, crate::engine_answer::tools_digest(tools), |out| crate::journal_sweep::Stored::encode_units(core::iter::empty(), None, out), &leaves, frame)?;
    store.put_local(cx, pointer, &sealed)?;
    let direct = [blaze_cas::Key(root.0), blaze_cas::Key(places.0), blaze_cas::Key(lines_key.0)];
    let index = lent.index_beside(blaze_cas::Key(pointer.0), &direct).map_err(crate::store::PlaceError::from)?;
    let answer_name = bstd::mem::format_in!(frame, "{}.{}", name.as_str(), crate::engine_answer::ANSWER_ROOT);
    lent.root_through(answer_name.as_str(), &[index], blaze_cas::plain::ROOT_LIFE_NS).map_err(crate::store::PlaceError::from)?;
    store.pin(name.as_str(), &[pointer])?;
    Ok(())
}

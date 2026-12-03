//! `engine-check`'s stored answer (end-state.md D157, the incremental half): the sealed pointer
//! that names the answer, its bases and the names they hang from. The answer itself is the rows
//! form (engine_answer_rows.rs: blaze-answer's root and segments, read in place, D5,
//! docs/v2/plan/design/request-rows-spill.md); this file holds the pointer that names its root,
//! the lines record and the leaf table of what the request read (sweep.rs `Leaves`), under one
//! root of the store per checkout ([`root_name`]), and the workspace and toolchain bases.
//!
//! THE TOOLS are not in the root's name: the answer is one per checkout whichever blaze wrote it.
//! Every row's key holds its own kind's producer (blaze-engine `Tools::key`), and each file's
//! plan digest holds every kind's (pages.rs `plan_digest`), so a request under other tools reads
//! the same answer: a file whose plan digest moved is in its edit, a task whose key moved is
//! entered, and the rest stand by their keys and reads. Only the certificate, which reads no
//! row, needs the tools: the pointer keeps their digest ([`tools_digest`]), and it stands on
//! equal tools alone.
//!
//! The read, before any work: the root name's one key is the sealed pointer; the sweep follows
//! its leaf table; nothing moved, nothing owed and no findings kept is the certificate, from the
//! pointer and the printed lines' record (engine_lines.rs, one get), no row read. Else the rows
//! answer opens from the pointer's root (engine_answer_rows.rs `OpenedRows`). A pointer of an
//! older form is reported and rebuilt (rule 26).
//!
//! ```text
//! the root name   engine.<16 hex of H(checkout)>
//! it names        the sealed pointer's key; `<it>.answer` reaches the rows root, its places
//!                 record and the lines; `<it>.<tools>.rows` and `.rows.segments` the rows
//!                 answer's root and its segments' indexes (engine_answer_rows.rs `root_names`)
//! sealed pointer  seal.rs form: last = "BER1" | rows root key [32] | lines key [32] |
//!                 files u32 | printed u8 (bit 0 names checked, 1 bodies whole, 2 every
//!                 printed line is in the lines record) | findings u32 | owed u32 (the
//!                 certificate's facts) | tools digest [32] | the journal's places;
//!                 leaves = the BCL table
//! ```

use core::fmt;
use core::fmt::Write as _;

use blaze_core::Driver;
use blaze_drive::Key;
use blaze_engine::Tools;
use blaze_engine::pages::PagesError;
use blaze_ids::ContentId;
use blaze_own::SharedAlloc;
use bstd::Cx;
use bstd::mem::Frame;

use crate::store::{CommandStore, Sharing, Store as _};
use crate::sweep::{Leaves, Rows};
use crate::{CliError, seal};

/// The pointer's form inside its seal.
/// BEL8: a file's lint row is ONE (engine_lints.rs, sparse rows: its units' keys in its record,
/// no row a unit); a BEL7 answer's unit rows are an old home's, reported and rebuilt.
/// BEL9 (2026-11-28): written under blaze-cas's fate groups (core.rs `fate_head`), so an
/// answer's roots are evicted and expire together and a hole is an error
/// ([`Unreadable::is_hole`]); a BEL8 answer may already have lost a `.reach*` root to the
/// per-root eviction before it, so it is an old home's answer, rebuilt (rule 26).
/// BER1 (2026-12-02, D5, docs/v2/plan/design/request-rows-spill.md): the root is the rows answer's
/// (engine_answer_rows.rs `RowsRoot`, whose summary names its places record) and the header
/// index's state is gone; a BEL9 answer is the page form's, an old home's, rebuilt (rule 26).
pub(crate) const POINTER_MAGIC: &[u8; 4] = b"BER1";
/// The magic, the answer's root, the lines record's key, then the [`Facts`]: files u32, printed
/// u8, findings u32, owed u32; then the tools' digest ([`tools_digest`]); then the journal's
/// places, of their own length.
const TOOLS_AT: usize = 4 + 32 + 32 + 4 + 1 + 4 + 4;
const POINTER_BYTES: usize = TOOLS_AT + 32;
const POINTER_DOMAIN: &str = "blaze-cli engine-check pointer";

/// Formats an answer root name from `prefix` and `input` under the checkout root domain.
fn root_name_with<'f>(prefix: &str, input: &[u8], frame: &'f Frame) -> blaze_own::String<&'f Frame> {
    let id = ContentId::of("blaze-cli engine-check root 2", input);
    let mut name = blaze_own::String::new_in(frame);
    name.push_str(prefix);
    // A home made before the root stopped hashing the tools holds its answers under names no
    // request asks for again: dead roots, whose records the store's cleanup takes when their
    // pins expire, `ROOT_LIFE_NS` after their last renewal (store/plain_place.rs `pin`).
    // Nothing reads or migrates them (AGENTS.md: an old home's
    // answer is rebuilt, never migrated).
    for byte in &id.0[..8] {
        // A frame string's write fails only when the frame is full: the name is then short and
        // names no root, so the request answers in full.
        let _ = write!(name, "{byte:02x}");
    }
    name
}

/// The root the checkout's stored answer hangs from, whichever tools wrote it (the module's doc,
/// "THE TOOLS"; a machine's path is hashed here alone: a root is local, never shared).
pub(crate) fn root_name<'f>(checkout: &str, frame: &'f Frame) -> blaze_own::String<&'f Frame> {
    root_name_with("engine.", checkout.as_bytes(), frame)
}

/// Whether `name` is the checkout's own root (`checkout_root`) or one of its auxiliary / scoped
/// roots (`<checkout_root>.*`), so `blaze clean` can discard this checkout's cached answers
/// without touching any other checkout or shared store data.
pub(crate) fn is_checkout_root(name: &str, checkout_root: &str) -> bool {
    name == checkout_root
        || (name.starts_with(checkout_root) && name.as_bytes().get(checkout_root.len()) == Some(&b'.'))
}

/// The root a check of `scope` hangs from: equal to [`root_name`] for whole-workspace checks, and
/// a disjoint `"<root_name>.s.<hex>"` root for scoped `blaze test` / `blaze run` / `blaze export`
/// requests so scoped checks never overwrite the whole-workspace answer while still supporting
/// certificate hits, incremental edits, and per-checkout cleanup (`blaze clean`).
pub(crate) fn scoped_root_name<'f>(checkout: &str, scope: crate::engine_check::CheckScope<'_>, frame: &'f Frame) -> blaze_own::String<&'f Frame> {
    match scope {
        crate::engine_check::CheckScope::Whole => root_name(checkout, frame),
        crate::engine_check::CheckScope::Test { packages, bin, bin_roots } => {
            let mut key = blaze_own::Vec::new_in(frame);
            let push_part = |buf: &mut blaze_own::Vec<u8, &'f Frame>, bytes: &[u8]| {
                let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
                buf.extend_from_slice(&len.to_le_bytes());
                buf.extend_from_slice(bytes);
            };
            push_part(&mut key, checkout.as_bytes());
            push_part(&mut key, b"test");
            let pkg_count = u64::try_from(packages.len()).unwrap_or(u64::MAX);
            key.extend_from_slice(&pkg_count.to_le_bytes());
            for package in packages {
                push_part(&mut key, package.as_bytes());
            }
            match bin {
                Some(name) => {
                    key.push(1);
                    push_part(&mut key, name.as_bytes());
                }
                None => key.push(0),
            }
            let root_count = u64::try_from(bin_roots.len()).unwrap_or(u64::MAX);
            key.extend_from_slice(&root_count.to_le_bytes());
            for root in bin_roots {
                push_part(&mut key, root.as_bytes());
            }
            let prefix = bstd::mem::format_in!(frame, "{}.s.", root_name(checkout, frame).as_str());
            root_name_with(prefix.as_str(), key.as_slice(), frame)
        }
        crate::engine_check::CheckScope::Bin { package, root } => {
            let mut key = blaze_own::Vec::new_in(frame);
            let push_part = |buf: &mut blaze_own::Vec<u8, &'f Frame>, bytes: &[u8]| {
                let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
                buf.extend_from_slice(&len.to_le_bytes());
                buf.extend_from_slice(bytes);
            };
            push_part(&mut key, checkout.as_bytes());
            push_part(&mut key, b"bin");
            push_part(&mut key, package.as_bytes());
            push_part(&mut key, root.as_bytes());
            let prefix = bstd::mem::format_in!(frame, "{}.s.", root_name(checkout, frame).as_str());
            root_name_with(prefix.as_str(), key.as_slice(), frame)
        }
    }
}

/// Unroots every stored answer root (whole-workspace, scoped, reach, journal, grains, members,
/// scripts, view) belonging to `checkout` from `lent`, and removes any pointer owned by this
/// checkout from [`BASES_ROOT`] / [`BASES_KEPT_ROOT`] so a subsequent check does not immediately
/// reload the just-discarded answer as a workspace base. Returns the number of roots unrooted.
pub(crate) fn unroot_checkout<D: Driver>(
    lent: &blaze_cas::plain::Lent<D, crate::store::StoreAlloc>,
    checkout: &str,
    frame: &Frame,
) -> Result<u32, CliError> {
    let prefix = root_name(checkout, frame);
    let mut removed_pointers: blaze_own::Vec<Key, &Frame> = blaze_own::Vec::new_in(frame);
    if let Some(root_rec_key) = lent.root_named(prefix.as_str())
        && let Some(held) = lent.get(&root_rec_key).map_err(crate::store::PlaceError::from)?
        && held.bytes.len() == 32
    {
        removed_pointers.push(key_at(held.bytes, 0));
    }
    let roots = lent.roots();
    let mut unrooted = 0u32;
    for (name, _) in roots.iter() {
        if is_checkout_root(name.as_str(), prefix.as_str()) {
            lent.unroot(name.as_str());
            unrooted = unrooted.saturating_add(1);
        }
    }
    if unrooted == 0 {
        return Ok(0);
    }
    if !removed_pointers.is_empty()
        && let Some(bases_rec_key) = lent.root_named(BASES_ROOT)
        && let Some(held_keys) = lent.get(&bases_rec_key).map_err(crate::store::PlaceError::from)?
        && held_keys.bytes.len() == 32
        && let Some(held_bases) = lent.get(&cas_key_at(held_keys.bytes, 0)).map_err(crate::store::PlaceError::from)?
        && let Some(bases) = decode_bases(held_bases.bytes, frame)
    {
        let mut kept: blaze_own::Vec<Base, &Frame> = blaze_own::Vec::with_capacity_in(bases.len(), frame);
        for base in bases.iter() {
            if removed_pointers.scan_for(&base.pointer).is_none() {
                kept.push(*base);
            } else {
                unroot_base_slot(lent, base.workspace, base.layout, frame);
            }
        }
        if kept.len() != bases.len() {
            if kept.is_empty() {
                lent.unroot(BASES_ROOT);
                if lent.has_root(BASES_KEPT_ROOT) {
                    lent.unroot(BASES_KEPT_ROOT);
                }
            } else {
                let bytes = encode_bases(&kept, frame);
                let record = blaze_cas::Key(ContentId::of(BASES_DOMAIN, &bytes));
                lent.put_parts(
                    &record,
                    blaze_cas::plain::Namespace::LOCAL,
                    blaze_keyed::kind::ReservedTag::Drive.tag(),
                    &[bytes.as_slice()],
                ).map_err(crate::store::PlaceError::from)?;
                lent.root_for(BASES_ROOT, &[record], blaze_cas::plain::ROOT_LIFE_NS).map_err(crate::store::PlaceError::from)?;
                let mut kept_indexes: blaze_own::Vec<blaze_cas::Key, &Frame> = blaze_own::Vec::with_capacity_in(kept.len(), frame);
                for base in kept.iter() {
                    kept_indexes.push(kept_index_for_base(lent, base.pointer)?);
                    renew_base_slot(lent, base.workspace, base.layout, frame);
                }
                lent.root_through(BASES_KEPT_ROOT, &kept_indexes, blaze_cas::plain::ROOT_LIFE_NS).map_err(crate::store::PlaceError::from)?;
            }
        }
    }
    lent.commit().map_err(crate::store::PlaceError::from)?;
    Ok(unrooted)
}

/// Auxiliary per-answer record keys (`<root>.members` and `<root>.grains`) carried beside a
/// saved workspace base so cross-worktree adoption (`adopt_certified`) and `OtherCheckout` starts
/// inherit standing member reach and `ReadGrains` without rebuilding them.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) struct BaseAux {
    pub(crate) members: Option<Key>,
    pub(crate) grains: Option<Key>,
}

/// Whether a saved answer should update the home's shared workspace bases (`BASES_ROOT`): whole-
/// workspace checks keep their base (with optional auxiliary `.members`/`.grains` keys); scoped
/// checks skip it so a partial answer never replaces a workspace base.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum SaveBase {
    Keep,
    KeepWith(BaseAux),
    Skip,
}

/// The control of main.rs tests `a_moved_body_checker_enters_its_bodies_alone` (rule 23):
/// [`RootPlant::PerTools`] reads no stored answer written under other tools, as the root did
/// when its name hashed the tools (BEL6).
#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RootPlant {
    None,
    PerTools,
}

#[cfg(test)]
std::thread_local! {
    pub(crate) static ROOT_PLANT: core::cell::Cell<RootPlant> = const { core::cell::Cell::new(RootPlant::None) };
}

/// The root that named the home's latest sealed pointer, whichever checkout saved it: since
/// 2026-11-21 only the tests' control ([`BasePlant::OnePointer`]); a checkout with no answer of
/// its own starts from its workspace's base ([`BASES_ROOT`], [`load_base`]). What held of the
/// one pointer holds of a base: a checkout with no answer of its own starts from it: every row
/// is valid by its key and reads against today's facts, and the pointer's leaves are
/// checkout-relative, so the sweep follows them here, every row looked at (its journal places
/// are the other checkout's and are not read), and the certificate never stands on it
/// (engine_check.rs, `StoredBase::OtherCheckout`). Its pages stay reachable while the checkout
/// that wrote it keeps them under its own `<root>.pages`; a page that is gone makes the answer
/// unreadable, reported, and the request answers in full (rule 3: a stated path).
#[cfg_attr(not(test), allow(dead_code, reason = "the bases' test control alone (`BasePlant::OnePointer`)"))]
pub(crate) const LATEST_ROOT: &str = "engine.latest";

// ---- The bases: one list of answers to start from, keyed by the workspace (thoughts2 1.5) ----
//
// Until 2026-11-21 a checkout with no answer of its own started from [`LATEST_ROOT`], the
// home's ONE latest pointer: working in repository B replaced the base a new worktree of
// repository A started from, which then entered every body B's answer did not hold. Now the
// home keeps [`BASES_ROOT`]: one record of up to [`BASES_MOST`] entries (workspace, lock digest,
// layout digest, pointer key), at most [`BASES_PER_WORKSPACE`] a workspace, newest first, and a
// checkout with none of its own starts from the newest entry of its lock digest, else of its
// workspace ([`pick_base`]). The single pointer is kept only as the tests' control
// ([`BasePlant`]).
//
// THE WORKSPACE'S IDENTITY ([`workspace_of_lock`]): the digest of the names of the workspace's
// path packages: a lock's packages with no `source` (cargo writes `source` for every registry
// and git package, none for a path package: the members and the path dependencies in the
// repository), or, for a workspace whose layout reads no lock (nothing outside it, units.rs),
// the members' own lock (graph.rs `members_lock`, the same form). It is equal for two
// worktrees of one repository (one lock, or one with the same members on another branch),
// different for two repositories with different members, holds no path, and moves with no
// checkout's place. Two repositories whose members share every name (two forks, or two `cli`
// + `core` pairs) share one list: harmless, since the pick is by an equal lock digest first,
// and every row of any base is valid by its key and reads against today's facts; such a base
// costs entered tasks, never a wrong answer. Versions are left out: a version bump on a branch
// keeps its workspace.
//
// KNOWN WITH NO READ: a save learns its workspace from the request's own read of the lock
// ([`Rows::workspace`]), and on a request whose layout stood (no manifest moved, nothing read)
// from the entry of its layout digest ([`layout_of`]: the manifest rows' paths and ids, which
// the rows hold), else of its lock digest. A request that read nothing and matches no entry
// keeps none ([`BaseKept::Unknown`]: its last base stays, older, still valid). The start
// ([`load_base`], only for a checkout with no answer of its own, after the bases record is
// read) reads the checkout's `Cargo.lock` once: its workspace's entry of that lock, else its
// workspace's newest. With no lock on disk, or no entry of its workspace, it reads the root
// `Cargo.toml` once (the first file the layout reads anyway) and starts from the newest entry
// whose root manifest has those bytes ([`Base::root`], [`pick_by_root`]): a members-only
// workspace (blaze itself; a fixture with no lock) whose save learned its workspace from the
// members' own lock finds its base too, as it did from the one pointer before 2026-11-21
// (main.rs `a_second_worktree_answers_from_the_first_ones_records`).
//
// THE BOUND (rule 18): [`BASES_PER_WORKSPACE`] (4) layouts a workspace and [`BASES_MOST`] (32)
// entries in all; past either the oldest entry (by the record's own counter, never a clock:
// rule 25) is dropped. Each save rewrites the record (about 4.4 KiB at the cap) and pins it
// under [`BASES_ROOT`] and the pointers it lists under [`BASES_KEPT_ROOT`], both through the
// store's root commit (`store.pin`: the pointer/root commit path of blaze-cas plain
// pointer_tests.rs and root_commit_tests.rs), so the list moves with the answer it names, in
// one commit. Two roots, because a root's record holds its keys SORTED (blaze-cas
// `Plain::root_for`, `sorted_keys`): under one root the bases record was wherever its key
// sorted among the pointers, and a read of the root's first key found a pointer, "not of this
// form", on 2026-11-21 (engine_bases_worktrees_tests.rs, every save `Replaced`).

/// The root that names the bases record alone: one key.
pub(crate) const BASES_ROOT: &str = "engine.bases";
/// The root that names every pointer the bases record lists, so cleanup keeps each answer a
/// base names (in key order; the record says which is whose).
pub(crate) const BASES_KEPT_ROOT: &str = "engine.bases.kept";
/// The bases record's form: magic, entries u32, then each entry (workspace 32, lock 32 (zero
/// for a layout that read none), layout 32, root manifest 32 (zero for none), pointer 32, its
/// counter u64), newest first. `BEB1` (no root manifest) is another form: rewritten.
const BASES_MAGIC: &[u8; 4] = b"BEB2";
const BASES_DOMAIN: &str = "blaze-cli engine-check bases 2";
const BASE_ENTRY: usize = 32 * 5 + 8;
/// The checkout's root manifest, the first file every layout reads (its row's path).
const ROOT_MANIFEST: &str = "Cargo.toml";
/// No root manifest row: the entry's [`Base::root`].
const NO_ROOT: ContentId = ContentId([0; 32]);
/// Layouts a workspace keeps a base for.
pub(crate) const BASES_PER_WORKSPACE: usize = 4;
/// Entries the record keeps in all.
pub(crate) const BASES_MOST: usize = 32;
/// The digest's domain of a workspace's identity.
const WORKSPACE_DOMAIN: &str = "blaze-cli workspace of a lock 1";
/// The digest's domain of a layout's manifests ([`layout_of`]).
const LAYOUT_DOMAIN: &str = "blaze-cli engine-check layout of the manifests 1";
/// The checkout's lock, from its root (units.rs `LOCK`).
const LOCK_FILE: &str = "Cargo.lock";
/// No lock read: the entry's lock digest.
const NO_LOCK: ContentId = ContentId([0; 32]);

/// A checkout's workspace ([`workspace_of_lock`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Workspace {
    pub(crate) id: ContentId,
}

impl Workspace {
    /// The workspace of the lock whose bytes are `text` (a `Cargo.lock`, or graph.rs
    /// `members_lock`); `None` for a lock of no path package.
    pub(crate) fn of_lock(text: &[u8], frame: &Frame) -> Option<Workspace> {
        Some(Workspace { id: workspace_of_lock(text, frame)? })
    }
}

/// The digest of the rows' manifests (each `Manifest` row's path, flags and id, by path): equal
/// for two checkouts whose layouts read equal files; `None` with no manifest row.
pub(crate) fn layout_of(rows: &Rows<'_>, frame: &Frame) -> Option<ContentId> {
    let mut manifests: blaze_own::Vec<(&str, u8, ContentId), &Frame> = blaze_own::Vec::new_in(frame);
    manifests.extend(rows.rows.iter().filter(|leaf| leaf.kind == crate::sweep::LeafKind::Manifest).map(|leaf| (rows.path(leaf), leaf.flags, leaf.id)));
    if manifests.is_empty() {
        return None;
    }
    manifests.sort_unstable();
    let mut h = blaze_ids::Hasher::new(LAYOUT_DOMAIN);
    for (path, flags, id) in manifests.iter() {
        h.part(path.as_bytes()).part(&[*flags]).part(&id.0);
    }
    Some(h.finish())
}

/// The digest of the lock's path packages' names (the module's "THE WORKSPACE'S IDENTITY"),
/// sorted and each once; `None` when it has none. Read line by line in cargo's own form
/// (`[[package]]`, then `name = "x"` and, for a fetched package, `source = "..."`): only the
/// names and whether a source is written are read, so a lock this reader cannot follow gives
/// fewer names (a weaker identity, never a wrong answer: the module's doc).
pub(crate) fn workspace_of_lock(text: &[u8], frame: &Frame) -> Option<ContentId> {
    let mut names: blaze_own::Vec<&[u8], &Frame> = blaze_own::Vec::new_in(frame);
    let mut in_package = false;
    let mut name: Option<&[u8]> = None;
    let mut sourced = false;
    fn flush<'t>(in_package: bool, name: Option<&'t [u8]>, sourced: bool, names: &mut blaze_own::Vec<&'t [u8], &Frame>) {
        if let (true, Some(name), false) = (in_package, name, sourced) {
            names.push(name);
        }
    }
    for line in text.split(|b| *b == b'\n') {
        let line = line.trim_ascii();
        if line.starts_with(b"[") {
            flush(in_package, name.take(), sourced, &mut names);
            in_package = line == b"[[package]]";
            sourced = false;
            continue;
        }
        if !in_package {
            continue;
        }
        if let Some(rest) = line.strip_prefix(b"name") {
            let rest = rest.trim_ascii_start();
            if let Some(value) = rest.strip_prefix(b"=") {
                let value = value.trim_ascii();
                name = value.strip_prefix(b"\"").and_then(|it| it.strip_suffix(b"\""));
            }
        } else if line.strip_prefix(b"source").is_some_and(|rest| rest.trim_ascii_start().starts_with(b"=")) {
            sourced = true;
        }
    }
    flush(in_package, name, sourced, &mut names);
    if names.is_empty() {
        return None;
    }
    names.sort_unstable();
    names.dedup();
    let mut h = blaze_ids::Hasher::new(WORKSPACE_DOMAIN);
    for name in names.iter() {
        h.part(name);
    }
    Some(h.finish())
}

/// One base: the answer `pointer` a checkout of `workspace` saved with lock `lock` ([`NO_LOCK`]
/// for a layout that read none) and layout `layout` ([`layout_of`]), and its place in the
/// record's order (`seq`: larger is newer).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Base {
    pub(crate) workspace: ContentId,
    pub(crate) lock: ContentId,
    pub(crate) layout: ContentId,
    /// The id of the root manifest's bytes (its row's, `sweep::FILE_DOMAIN`), [`NO_ROOT`] for
    /// rows with none: how a checkout with no lock on disk finds its base ([`pick_by_root`]).
    pub(crate) root: ContentId,
    pub(crate) pointer: Key,
    pub(crate) seq: u64,
}

/// The id of the rows' root manifest ([`Base::root`]), with no read: its row's.
pub(crate) fn root_of(rows: &Rows<'_>) -> ContentId {
    rows.rows
        .iter()
        .find(|leaf| leaf.kind == crate::sweep::LeafKind::Manifest && !leaf.absent() && rows.path(leaf) == ROOT_MANIFEST)
        .map_or(NO_ROOT, |leaf| leaf.id)
}

/// The base a checkout whose root manifest has the id `root` starts from when its lock names
/// none (sans-IO): the newest entry of an equal root manifest; never a zero-root match.
#[cfg_attr(not(test), allow(dead_code, reason = "tested sans-IO entry point beside candidate_bases"))]
pub(crate) fn pick_by_root(bases: &[Base], root: ContentId) -> Option<Base> {
    bases.iter().find(|it| it.root == root && root != NO_ROOT).copied()
}

/// The bases record's entries, newest first; `None` for bytes not of this form (the record is
/// then written anew, [`BaseKept::Replaced`]).
pub(crate) fn decode_bases<'f>(bytes: &[u8], frame: &'f Frame) -> Option<blaze_own::Vec<Base, &'f Frame>> {
    let rest = bytes.strip_prefix(BASES_MAGIC.as_slice())?;
    let count = usize::try_from(u32::from_le_bytes(rest.get(..4)?.try_into().ok()?)).ok()?;
    let rest = &rest[4..];
    if count > BASES_MOST || rest.len() != count * BASE_ENTRY {
        return None;
    }
    let mut out = blaze_own::Vec::with_capacity_in(count, frame);
    for entry in rest.chunks_exact(BASE_ENTRY) {
        let id = |at: usize| ContentId(entry[at..at + 32].try_into().expect("32 bytes"));
        let seq = u64::from_le_bytes(entry[160..168].try_into().expect("eight bytes"));
        out.push(Base { workspace: id(0), lock: id(32), layout: id(64), root: id(96), pointer: Key(id(128)), seq });
    }
    // Newest first, each seq once: else not a record this writer made.
    out.windows(2).all(|pair| pair[0].seq > pair[1].seq).then_some(out)
}

/// The record's bytes of `bases` (newest first).
pub(crate) fn encode_bases<'f>(bases: &[Base], frame: &'f Frame) -> blaze_own::Vec<u8, &'f Frame> {
    let mut out = blaze_own::Vec::with_capacity_in(8 + bases.len() * BASE_ENTRY, frame);
    out.extend_from_slice(BASES_MAGIC);
    out.extend_from_slice(&u32::try_from(bases.len()).unwrap_or(u32::MAX).to_le_bytes());
    for base in bases {
        out.extend_from_slice(&base.workspace.0);
        out.extend_from_slice(&base.lock.0);
        out.extend_from_slice(&base.layout.0);
        out.extend_from_slice(&base.root.0);
        out.extend_from_slice(&base.pointer.0.0);
        out.extend_from_slice(&base.seq.to_le_bytes());
    }
    out
}

/// `bases` with `now` as its newest entry (sans-IO; `now.seq` is ignored and set past every
/// other): the entry of the same workspace and layout replaced, then the oldest dropped past
/// [`BASES_PER_WORKSPACE`] of one workspace and past [`BASES_MOST`] in all.
pub(crate) fn with_base<'f>(bases: &[Base], now: Base, frame: &'f Frame) -> blaze_own::Vec<Base, &'f Frame> {
    let seq = bases.iter().map(|it| it.seq).max().map_or(0, |most| most.saturating_add(1));
    let mut out = blaze_own::Vec::with_capacity_in(bases.len() + 1, frame);
    out.push(Base { seq, ..now });
    for base in bases {
        if out.len() == BASES_MOST {
            break;
        }
        let same = base.workspace == now.workspace && base.layout == now.layout;
        let of_workspace = out.iter().filter(|it| it.workspace == base.workspace).count();
        if !same && of_workspace < BASES_PER_WORKSPACE {
            out.push(*base);
        }
    }
    out
}

/// The base a checkout of `workspace` with lock `lock` starts from (sans-IO): the newest of its
/// workspace and lock digest, else the newest of its workspace, else none.
#[cfg_attr(not(test), allow(dead_code, reason = "tested sans-IO entry point beside candidate_bases"))]
pub(crate) fn pick_base(bases: &[Base], workspace: Workspace, lock: ContentId) -> Option<Base> {
    let mine = |it: &&Base| it.workspace == workspace.id;
    bases.iter().filter(mine).find(|it| it.lock == lock && lock != NO_LOCK).or_else(|| bases.iter().find(mine)).copied()
}

/// Every candidate base in `bases` matching `(workspace, lock)` or `root` in priority order
/// (sans-IO, newest first within each tier, deduplicated by pointer):
/// 1. Same `workspace` and equal non-zero `lock` digest;
/// 2. Same `workspace` (other lock digest);
/// 3. If neither workspace tier matched, equal non-zero `root` manifest digest.
pub(crate) fn candidate_bases<'f>(
    bases: &[Base],
    workspace: Option<Workspace>,
    lock: ContentId,
    root: ContentId,
    frame: &'f Frame,
) -> blaze_own::Vec<Base, &'f Frame> {
    fn push_unique<'f>(out: &mut blaze_own::Vec<Base, &'f Frame>, base: Base) {
        if !out.iter().any(|existing: &Base| existing.pointer == base.pointer) {
            out.push(base);
        }
    }
    let mut out = blaze_own::Vec::new_in(frame);
    if let Some(ws) = workspace {
        if lock != NO_LOCK {
            for &base in bases {
                if base.workspace == ws.id && base.lock == lock {
                    push_unique(&mut out, base);
                }
            }
        }
        for &base in bases {
            if base.workspace == ws.id {
                push_unique(&mut out, base);
            }
        }
    }
    if out.is_empty() && root != NO_ROOT {
        for &base in bases {
            if base.root == root {
                push_unique(&mut out, base);
            }
        }
    }
    out
}

/// The workspace a save's rows are of, with no read (the module's "KNOWN WITH NO READ"): the
/// request's own read, else the entry of an equal layout, else of an equal lock digest.
pub(crate) fn workspace_of_rows(bases: &[Base], read: Option<Workspace>, layout: ContentId, lock: ContentId) -> Option<Workspace> {
    read.or_else(|| bases.iter().find(|it| it.layout == layout).map(|it| Workspace { id: it.workspace }))
        .or_else(|| bases.iter().find(|it| it.lock == lock && lock != NO_LOCK).map(|it| Workspace { id: it.workspace }))
}

/// What a save did with the bases ([`Saved::base`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum BaseKept {
    /// Not a save that keeps one (a test's plain encode).
    #[default]
    NotAsked,
    /// This answer is its workspace's newest base for its layout.
    Kept { entries: u32 },
    /// The record read was not of this form, and was written anew with this answer alone.
    Replaced,
    /// The rows hold no manifest: no layout, no workspace.
    NoWorkspace,
    /// No workspace was had: this request read no lock (nor the members' own) and no entry has
    /// its layout or lock digest, or what it read names no path package. Known again when the
    /// layout is next read; the last base stays.
    Unknown,
}

impl fmt::Display for BaseKept {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BaseKept::NotAsked => f.write_str("base not kept (not asked)"),
            BaseKept::Kept { entries } => write!(f, "kept as its workspace's newest base ({entries} bases in the home)"),
            BaseKept::Replaced => f.write_str("kept as the one base: the home's bases record was not of this form"),
            BaseKept::NoWorkspace => f.write_str("base not kept: the rows hold no manifest"),
            BaseKept::Unknown => f.write_str("base not kept: this request read no lock and no base has its layout or lock"),
        }
    }
}

/// The tests' control of the bases (rule 23):
/// - [`BasePlant::OnePointer`] keeps and reads the one [`LATEST_ROOT`] as before 2026-11-21, so a
///   second repository's answer replaces the first's.
/// - [`BasePlant::NoStaleFallback`] skips cross-worktree base fallback when the checkout's own
///   stored answer is unreadable or from older tools, proving the stale-answer fallback test
///   catches the pre-fix regression.
#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum BasePlant {
    None,
    OnePointer,
    NoStaleFallback,
}

#[cfg(test)]
std::thread_local! {
    pub(crate) static BASE_PLANT: core::cell::Cell<BasePlant> = const { core::cell::Cell::new(BasePlant::None) };
}

#[cfg(test)]
pub(crate) fn base_plant() -> BasePlant {
    BASE_PLANT.get()
}

/// The digest of every kind's tool, in kind order: what the pointer keeps so the certificate
/// stands only under the tools that wrote the answer (the module's doc, "THE TOOLS").
pub(crate) fn tools_digest(tools: &Tools) -> ContentId {
    let mut h = blaze_ids::Hasher::new("blaze-cli engine-check pointer tools 1");
    for tool in tools.0.iter() {
        h.update(&tool.0.0);
    }
    h.finish()
}

/// Why the stored answer is not read: the request answers in full and writes it anew.
#[derive(Debug)]
pub(crate) enum Unreadable {
    /// The root names other than one key (its pointer's).
    Names { bytes: usize },
    /// A record the root names is not in the store.
    Missing { key: Key },
    /// The pointer is of an older form (`BEL5`, `BEL4`, or older still): an old home's answer.
    Older,
    /// The printed lines' record (engine_lines.rs).
    Lines(crate::engine_lines::LinesError),
    /// The pointer's write was cut short.
    Torn(seal::Torn),
    /// The rows answer the pointer names (D5, engine_answer_rows.rs `open_rows`).
    Rows(crate::engine_answer_rows::RowsUnreadable),
}

impl From<crate::engine_answer_rows::RowsUnreadable> for Unreadable {
    /// A record the rows answer names that the store does not hold is a missing record, a hole
    /// ([`Unreadable::is_hole`]); anything else that does not read is the rows form's own reason.
    fn from(why: crate::engine_answer_rows::RowsUnreadable) -> Unreadable {
        match why {
            crate::engine_answer_rows::RowsUnreadable::Missing { key } => Unreadable::Missing { key },
            other => Unreadable::Rows(other),
        }
    }
}

impl fmt::Display for Unreadable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Unreadable::Older = self {
            return write!(f, "the stored engine answer is an old home's answer (its pointer is of an older form than `BER1`), rebuilt (rule 26)");
        }
        write!(f, "the stored engine answer is not read (engine_answer.rs `load`): ")?;
        self.reason(f)?;
        write!(f, "; answering in full and writing it anew")
    }
}

impl Unreadable {
    /// What is wrong with the stored answer, with no word of what is done about it.
    pub(crate) fn reason(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Unreadable::Names { bytes } => write!(f, "its root names {bytes} bytes, not its pointer's one key")?,
            Unreadable::Missing { key } => write!(f, "{key:?}, which its root names, is not in the store")?,
            Unreadable::Older => {}
            Unreadable::Lines(why) => write!(f, "{why}")?,
            Unreadable::Torn(torn) => write!(f, "{torn}")?,
            Unreadable::Rows(why) => write!(f, "{why}")?,
        }
        Ok(())
    }
}

/// Which [`Unreadable`] a stored answer was, without its payload: what the profile's `base:`
/// line (engine_check.rs `BaseLine`) keeps after the reason itself is printed or replaced.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum UnreadableKind {
    Names,
    Missing,
    Older,
    Lines,
    Torn,
    Rows,
}

impl Unreadable {
    /// A HOLE: a record the stored answer's live root names is not in the store (its pointer, its
    /// lines, its rows root, a segment or its places record). Impossible by construction: a save
    /// puts every record in the one commit that sets the roots naming them
    /// (engine_answer_rows.rs `save_rows`), and blaze-cas evicts and expires an answer's roots as
    /// ONE fate group (`<root>` and every `<root>.*`: blaze-cas core.rs `fate_head`). So a hole is a store or save bug, reported as
    /// [`crate::engine_check::EngineCheckError::AnswerHole`] naming the root and the record,
    /// never answered in full in its place (rule 3). Not holes: an older pointer form, a torn
    /// pointer, a record that does not decode.
    pub(crate) const fn is_hole(&self) -> bool {
        matches!(self, Unreadable::Missing { .. })
    }

    pub(crate) const fn kind(&self) -> UnreadableKind {
        match self {
            Unreadable::Names { .. } => UnreadableKind::Names,
            Unreadable::Missing { .. } => UnreadableKind::Missing,
            Unreadable::Older => UnreadableKind::Older,
            Unreadable::Lines(_) => UnreadableKind::Lines,
            Unreadable::Torn(_) => UnreadableKind::Torn,
            Unreadable::Rows(_) => UnreadableKind::Rows,
        }
    }
}

impl fmt::Display for UnreadableKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            UnreadableKind::Names => "its root names other than one key",
            UnreadableKind::Missing => "a record its root names is not in the store",
            UnreadableKind::Older => "its pointer is of an older form",
            UnreadableKind::Lines => "its lines record",
            UnreadableKind::Torn => "its pointer's write was cut short",
            UnreadableKind::Rows => "its rows answer does not read",
        })
    }
}

/// What the certificate prints, kept in the pointer so a request with nothing changed reads no
/// page: the files outlined, whether the crates' names were checked, the rows with findings,
/// and the cells and tasks owed.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) struct Facts {
    pub(crate) files: u32,
    pub(crate) printed: Printed,
    pub(crate) findings: u32,
    pub(crate) owed: u32,
}

/// What the last request printed that the answer's rows do not say, from the driver: which
/// stages it checked whole, and whether every line it printed beyond the closing one is in the
/// lines record (`replayable`: no note of a count the rows do not keep). The certificate stands
/// only after a replayable request: it prints the lines record and its coverage.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) struct Printed {
    pub(crate) names: bool,
    /// Every body's TYPES were checked to the end (engine_lines.rs `not_checked_whole`). Whether
    /// their borrows were too is not kept here: it is a count of the lines record itself (its
    /// `Class::Borrows` notes, `Tally::borrows`), which the certificate prints whole, so the
    /// two can never disagree.
    pub(crate) bodies_whole: bool,
    pub(crate) replayable: bool,
}

impl Printed {
    fn byte(self) -> u8 {
        u8::from(self.names) | u8::from(self.bodies_whole) << 1 | u8::from(self.replayable) << 2
    }

    fn of_byte(byte: u8) -> Printed {
        Printed { names: byte & 1 != 0, bodies_whole: byte & 2 != 0, replayable: byte & 4 != 0 }
    }
}

/// The pointer as read: the answer's root, the certificate's facts, and the leaf table of what
/// the last request read.
pub(crate) struct Pointer<'m> {
    /// The sealed pointer's own key, as the root named it when read: what a journal
    /// checkpoint extends (journal_checkpoint.rs).
    pub(crate) key: Key,
    pub(crate) root: Key,
    /// The printed lines' record (engine_lines.rs).
    pub(crate) lines: Key,
    pub(crate) facts: Facts,
    /// The digest of the tools that wrote the answer ([`tools_digest`]): the certificate stands
    /// only when today's are equal ([`Pointer::certifies_under`]).
    pub(crate) tools: ContentId,
    pub(crate) leaves: Leaves<'m>,
    /// Where the journal of changes stood when the request that wrote it began its reads.
    pub(crate) journal: crate::journal_sweep::Stored<'m>,
}

impl Pointer<'_> {
    /// THE ONE PLACE the tools decide anything of a stored answer (the module's doc, "THE
    /// TOOLS"): whether the certificate, which reads no row, may stand under `tools`. Equal
    /// digests: yes. Else the request takes the phase path over this same answer, where each
    /// row stands or is entered by its own key (its kind's producer) and reads.
    pub(crate) fn certifies_under(&self, tools: &Tools) -> bool {
        self.tools == tools_digest(tools)
    }
}

fn key_at(bytes: &[u8], at: usize) -> Key {
    let mut id = [0; 32];
    id.copy_from_slice(&bytes[at..at + 32]);
    Key(ContentId(id))
}

fn word(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

/// The pointer the root `name` names, read directly from a lent store handle without creating a
/// [`CommandStore`]: `None` when absent.
pub(crate) fn load_pointer_from_lent<'m, D: Driver>(
    lent: &'m blaze_cas::plain::Lent<D, crate::store::StoreAlloc>,
    name: &str,
) -> Result<Option<Result<Pointer<'m>, Unreadable>>, CliError> {
    let Some(root_key) = lent.root_named(name) else { return Ok(None) };
    let Some(keys) = lent.get(&root_key).map_err(crate::store::PlaceError::from)? else { return Ok(None) };
    if keys.bytes.len() != 32 {
        return Ok(Some(Err(Unreadable::Names { bytes: keys.bytes.len() })));
    }
    let first = key_at(keys.bytes, 0);
    let Some(held) = lent.get(&blaze_cas::Key(first.0)).map_err(crate::store::PlaceError::from)? else {
        return Ok(Some(Err(Unreadable::Missing { key: first })));
    };
    decode_pointer_bytes(first, held.bytes).map(Some)
}

/// The pointer the root `name` names, read in place: `None` when there is none.
pub(crate) fn load_pointer<'m, D: Driver, S: Sharing>(cx: &Cx, store: &mut CommandStore<'m, '_, D, S>, name: &str) -> Result<Option<Result<Pointer<'m>, Unreadable>>, CliError> {
    let Some(keys) = store.named(name)? else { return Ok(None) };
    if keys.len() != 32 {
        return Ok(Some(Err(Unreadable::Names { bytes: keys.len() })));
    }
    pointer_at(cx, store, key_at(keys, 0)).map(Some)
}

/// The pointer record `first`, read in place (a root's one key, or a base's, [`load_base`]).
fn pointer_at<'m, D: Driver, S: Sharing>(cx: &Cx, store: &mut CommandStore<'m, '_, D, S>, first: Key) -> Result<Result<Pointer<'m>, Unreadable>, CliError> {
    let Some(held) = store.get(cx, first)? else { return Ok(Err(Unreadable::Missing { key: first })) };
    decode_pointer_bytes(first, held.bytes)
}

/// Decodes a sealed pointer record `sealed` at key `first` in place (shared by [`load_pointer`]
/// and `daemon_server.rs` when arming `KqueueVnode` directly from the open store mmap).
/// The sealed bytes of a pointer and their key: the magic, the answer's root, the lines record's
/// key, the [`Facts`], the tools' digest, the header index's state ([`Headers`]), then the
/// journal's places (`journal`, which writes them), with the sweep's `leaves` as the seal's second
/// part. The one writer of the pointer's form ([`POINTER_MAGIC`]).
#[expect(clippy::too_many_arguments, reason = "the pointer's fields, each one value")]
pub(crate) fn seal_pointer<'f>(
    root: Key,
    lines: Key,
    facts: Facts,
    tools: ContentId,
    journal: impl FnOnce(&mut blaze_own::Vec<u8, &Frame>),
    leaves: &[u8],
    frame: &'f Frame,
) -> Result<(Key, blaze_own::Vec<u8, &'f Frame>), CliError> {
    let mut pointer: blaze_own::Vec<u8, &Frame> = blaze_own::Vec::with_capacity_in(POINTER_BYTES, frame);
    pointer.extend_from_slice(POINTER_MAGIC);
    pointer.extend_from_slice(&root.0.0);
    pointer.extend_from_slice(&lines.0.0);
    pointer.extend_from_slice(&facts.files.to_le_bytes());
    pointer.push(facts.printed.byte());
    pointer.extend_from_slice(&facts.findings.to_le_bytes());
    pointer.extend_from_slice(&facts.owed.to_le_bytes());
    pointer.extend_from_slice(&tools.0);
    journal(&mut pointer);
    let sealed = seal::seal(&pointer, leaves, frame)?;
    Ok((Key(ContentId::of(POINTER_DOMAIN, &sealed)), sealed))
}

pub(crate) fn decode_pointer_bytes<'m>(first: Key, sealed: &'m [u8]) -> Result<Result<Pointer<'m>, Unreadable>, CliError> {
    if !sealed.starts_with(seal::SEAL_MAGIC) {
        return Ok(Err(Unreadable::Older));
    }
    let (pointer, leaves) = match seal::open(sealed, seal::Plant::None) {
        Ok(opened) => opened,
        Err(torn) => return Ok(Err(Unreadable::Torn(torn))),
    };
    if pointer.len() < POINTER_BYTES || !pointer.starts_with(POINTER_MAGIC) {
        return Ok(Err(Unreadable::Older));
    }
    let Some(journal) = crate::journal_sweep::Stored::of(&pointer[POINTER_BYTES..]) else {
        return Ok(Err(Unreadable::Older));
    };
    let (leaves, older) = Leaves::of(leaves)?;
    if older.is_some() {
        return Ok(Err(Unreadable::Older));
    }
    let facts = Facts { files: word(pointer, 68), printed: Printed::of_byte(pointer[72]), findings: word(pointer, 73), owed: word(pointer, 77) };
    if pointer[72] > 7 {
        return Ok(Err(Unreadable::Older));
    }
    let tools = key_at(pointer, TOOLS_AT).0;
    Ok(Ok(Pointer { key: first, root: key_at(pointer, 4), lines: key_at(pointer, 36), facts, tools, leaves, journal }))
}

/// The printed lines' record the pointer names, every entry checked (engine_lines.rs
/// `decode_in_frame`), decompressing `BZR1`-enveloped lines into `frame` while leaving raw/small
/// records zero-copy.
pub(crate) fn load_lines_in<'m, 'f, 'b, 'a, D: Driver, S: Sharing>(
    cx: &Cx,
    store: &mut CommandStore<'m, '_, D, S>,
    key: Key,
    frame: &'f Frame,
    alloc: SharedAlloc<'a>,
) -> Result<Result<crate::engine_lines::Last<'b, 'a>, Unreadable>, CliError>
where
    'm: 'b,
    'f: 'b,
{
    let Some(held) = store.get(cx, key)? else { return Ok(Err(Unreadable::Missing { key })) };
    let bytes: &'m [u8] = held.bytes;
    Ok(crate::engine_lines::decode_in_frame(bytes, frame, alloc).map_err(Unreadable::Lines))
}

/// The printed lines' record the pointer names, every entry checked (engine_lines.rs `decode`).
pub(crate) fn load_lines<'m, D: Driver, S: Sharing>(
    cx: &Cx,
    store: &mut CommandStore<'m, '_, D, S>,
    key: Key,
    alloc: SharedAlloc<'static>,
) -> Result<Result<crate::engine_lines::Last<'m, 'static>, Unreadable>, CliError> {
    let Some(held) = store.get(cx, key)? else { return Ok(Err(Unreadable::Missing { key })) };
    let bytes: &'m [u8] = held.bytes;
    Ok(crate::engine_lines::decode(bytes, alloc).map_err(Unreadable::Lines))
}

/// The name of the answer's index under its answer name (`{name}.answer`, engine_answer_rows.rs
/// `save_rows`): the places, the lines and every record kept beside, named by the pointer's
/// index.
pub(crate) const ANSWER_ROOT: &str = "answer";

/// Prefix for a kept workspace base's own roots (its answer's index, its rows answer's names and
/// its auxiliary records): `engine.bases.slot.<16 hex of workspace>.<16 hex of layout>`. Each
/// entry in [`BASES_ROOT`] has a unique `(workspace, layout)` pair (bounded by [`BASES_MOST`] =
/// 32), so older kept layouts retain their rows across GC and `blaze clean`.
fn base_slot_prefix<'f>(workspace: ContentId, layout: ContentId, frame: &'f Frame) -> blaze_own::String<&'f Frame> {
    let mut name = blaze_own::String::new_in(frame);
    name.push_str("engine.bases.slot.");
    for byte in workspace.0.iter().take(8) {
        let _ = write!(name, "{byte:02x}");
    }
    name.push('.');
    for byte in layout.0.iter().take(8) {
        let _ = write!(name, "{byte:02x}");
    }
    name
}

/// Unroots every root an evicted or pruned workspace base slot owns: each name under its prefix
/// (its `.answer`, `.members` and `.grains`, and its rows answer's names,
/// engine_answer_rows.rs `checkout_names`).
fn unroot_base_slot<D: Driver>(
    lent: &blaze_cas::plain::Lent<D, crate::store::StoreAlloc>,
    workspace: ContentId,
    layout: ContentId,
    frame: &Frame,
) {
    let prefix = base_slot_prefix(workspace, layout, frame);
    for (name, _) in lent.roots().iter() {
        if is_checkout_root(name.as_str(), prefix.as_str()) {
            lent.unroot(name.as_str());
        }
    }
}

/// Renews every root a workspace base slot still kept owns (each name under its prefix, as
/// [`unroot_base_slot`] finds them), so surviving entries in [`BASES_ROOT`] do not expire while
/// another checkout keeps updating the list.
fn renew_base_slot<D: Driver>(
    lent: &blaze_cas::plain::Lent<D, crate::store::StoreAlloc>,
    workspace: ContentId,
    layout: ContentId,
    frame: &Frame,
) {
    let prefix = base_slot_prefix(workspace, layout, frame);
    for (name, _) in lent.roots().iter() {
        if is_checkout_root(name.as_str(), prefix.as_str()) {
            let _ = lent.renew_root(name.as_str(), blaze_cas::plain::ROOT_LIFE_NS);
        }
    }
}

/// Resolves the `Index` record to pin under [`BASES_KEPT_ROOT`] for `pointer`: uses the
/// deterministic `beside_key(pointer)` index holding `[pointer, root, tree_keys..., lines,
/// headers...]` when present in `lent`, else falls back to a single-key index `[pointer]`.
fn kept_index_for_base<D: Driver>(
    lent: &blaze_cas::plain::Lent<D, crate::store::StoreAlloc>,
    pointer: Key,
) -> Result<blaze_cas::Key, CliError> {
    let cas_ptr = blaze_cas::Key(pointer.0);
    let beside = blaze_cas::plain::beside_key(cas_ptr);
    if let Some(held) = lent.get(&beside).map_err(crate::store::PlaceError::from)?
        && blaze_keyed::kind::ReservedTag::Index.is(held.tag)
        && held.bytes.len() % 32 == 0
    {
        return Ok(beside);
    }
    Ok(lent.index(&[cas_ptr]).map_err(crate::store::PlaceError::from)?)
}


/// This answer as its workspace's newest base ([`BASES_ROOT`]), in the rows form (D5): the base
/// list rewritten, and under the base's `(workspace, layout)` slot the answer's index and its
/// rows answer pinned ([`crate::engine_answer_rows::pin_opened`]'s names, the slot's prefix), so
/// its rows live while the base does whatever this checkout writes next.
#[expect(clippy::too_many_arguments, reason = "the base's save: each argument one handle")]
pub(crate) fn keep_base_rows<'m, D: Driver, S: Sharing>(
    cx: &Cx,
    store: &mut CommandStore<'m, '_, D, S>,
    lent: &'m blaze_cas::plain::Lent<D, crate::store::StoreAlloc>,
    rows: &Rows<'_>,
    pointer: Key,
    base_direct_index: blaze_cas::Key,
    base_aux: BaseAux,
    (toolchain, tools, opened): (blaze_toolchain::ToolchainId, &Tools, &crate::engine_answer_rows::OpenedRows<'_, '_>),
    alloc: SharedAlloc<'_>,
    frame: &Frame,
) -> Result<BaseKept, CliError> {
    let Some(layout) = layout_of(rows, frame) else { return Ok(BaseKept::NoWorkspace) };
    let lock = rows.lock_id().unwrap_or(NO_LOCK);
    let (old_bases, replaced) = match read_bases(cx, store, frame)? {
        Some(Some(bases)) => (bases, false),
        Some(None) => (blaze_own::Vec::new_in(frame), true),
        None => (blaze_own::Vec::new_in(frame), false),
    };
    let Some(workspace) = workspace_of_rows(&old_bases, rows.workspace, layout, lock) else { return Ok(BaseKept::Unknown) };
    let now = Base { workspace: workspace.id, lock, layout, root: root_of(rows), pointer, seq: 0 };
    let bases = with_base(&old_bases, now, frame);
    let bytes = encode_bases(&bases, frame);
    let record = Key(ContentId::of(BASES_DOMAIN, &bytes));
    store.put_local(cx, record, &bytes)?;
    store.pin(BASES_ROOT, &[record])?;

    // Pin this base's page reach roots under its `(workspace, layout)` slot so pages remain live
    // even if this checkout later moves to another layout or expires.
    let prefix = base_slot_prefix(now.workspace, now.layout, frame);
    let base_answer = bstd::mem::format_in!(frame, "{}.{ANSWER_ROOT}", prefix.as_str());
    crate::engine_answer_rows::pin_opened(cx, store, lent, toolchain, prefix.as_str(), tools, opened, alloc, frame)?;
    lent.root_through(base_answer.as_str(), &[base_direct_index], blaze_cas::plain::ROOT_LIFE_NS)
        .map_err(crate::store::PlaceError::from)?;
    // Propagate standing `.members` and `.grains` keys under this `(workspace, layout)` base slot
    // (without changing `BEB2` layout) so cross-worktree `adopt_certified` and `OtherCheckout`
    // starts inherit member reach and `ReadGrains` directly.
    let base_members = bstd::mem::format_in!(frame, "{}.members", prefix.as_str());
    match base_aux.members {
        Some(key) => {
            if read_single_key(store, base_members.as_str())? != Some(key)
                || !lent.renew_root(base_members.as_str(), blaze_cas::plain::ROOT_LIFE_NS).is_live()
            {
                store.pin(base_members.as_str(), &[key])?;
            }
        }
        None => {
            if lent.has_root(base_members.as_str()) {
                lent.unroot(base_members.as_str());
            }
        }
    }
    let base_grains = bstd::mem::format_in!(frame, "{}.grains", prefix.as_str());
    match base_aux.grains {
        Some(key) => {
            if read_single_key(store, base_grains.as_str())? != Some(key)
                || !lent.renew_root(base_grains.as_str(), blaze_cas::plain::ROOT_LIFE_NS).is_live()
            {
                store.pin(base_grains.as_str(), &[key])?;
            }
        }
        None => {
            if lent.has_root(base_grains.as_str()) {
                lent.unroot(base_grains.as_str());
            }
        }
    }

    // Unroot evicted base slots and renew surviving base slots in O(1).
    for old in old_bases.iter() {
        if !bases.iter().any(|it| it.workspace == old.workspace && it.layout == old.layout) {
            unroot_base_slot(lent, old.workspace, old.layout, frame);
        }
    }
    let mut kept_indexes: blaze_own::Vec<blaze_cas::Key, &Frame> = blaze_own::Vec::with_capacity_in(bases.len(), frame);
    for base in bases.iter() {
        if base.workspace == now.workspace && base.layout == now.layout {
            kept_indexes.push(base_direct_index);
        } else {
            renew_base_slot(lent, base.workspace, base.layout, frame);
            kept_indexes.push(kept_index_for_base(lent, base.pointer)?);
        }
    }
    lent.root_through(BASES_KEPT_ROOT, &kept_indexes, blaze_cas::plain::ROOT_LIFE_NS)
        .map_err(crate::store::PlaceError::from)?;
    Ok(match replaced {
        true => BaseKept::Replaced,
        false => BaseKept::Kept { entries: u32::try_from(bases.len()).unwrap_or(u32::MAX) },
    })
}

/// Reads a single 32-byte key from a named store root, or `None` if absent or another length.
fn read_single_key<'m, D: Driver, S: Sharing>(
    store: &mut CommandStore<'m, '_, D, S>,
    root_name: &str,
) -> Result<Option<Key>, CliError> {
    Ok(store.named(root_name)?.filter(|keys| keys.len() == 32).map(|keys| key_at(keys, 0)))
}

/// Reads the optional `<prefix>.members` and `<prefix>.grains` auxiliary keys for a base or root.
fn read_base_aux<'m, D: Driver, S: Sharing>(
    store: &mut CommandStore<'m, '_, D, S>,
    prefix: &str,
    frame: &Frame,
) -> Result<BaseAux, CliError> {
    let members_root = bstd::mem::format_in!(frame, "{prefix}.members");
    let grains_root = bstd::mem::format_in!(frame, "{prefix}.grains");
    Ok(BaseAux {
        members: read_single_key(store, members_root.as_str())?,
        grains: read_single_key(store, grains_root.as_str())?,
    })
}

/// Adopts an identical stored answer from another checkout (`StoredBase::OtherCheckout`, zero
/// moved leaves, matching tools, replayable, 0 owed) under this checkout's own root `name`
/// without re-running the `Phases` driver.
///
/// Writes a fresh sealed pointer carrying this checkout's leaf stamps (`rows`) and journal cursor
/// (`journal`), and pins `{name}`, `{name}.journal`, `{name}.answer`, `{name}.reach` (or
/// sharded reach roots), and any standing `{name}.members` / `{name}.grains` auxiliary keys from
/// `aux` so this checkout's answer is completely independent of the source checkout under GC and
/// `blaze clean` and takes `Ready` on its very first edit with zero `ReadyRefused::Members` and
/// zero `ReadGrains` rebuild.
///
/// Returns `Ok(Some(new_pointer_key))` when adopted, or `Ok(None)` if a legacy radix base lacks
/// its `beside_key(pointer)` root-tree index (caller falls through to `Phases`).
#[expect(clippy::too_many_arguments, reason = "cross-worktree adoption edge: each argument one handle")]
pub(crate) fn adopt_certified<'m, D: Driver, S: Sharing>(
    cx: &Cx,
    store: &mut CommandStore<'m, '_, D, S>,
    lent: &'m blaze_cas::plain::Lent<D, crate::store::StoreAlloc>,
    name: &str,
    pointer: &Pointer<'_>,
    opened: &crate::engine_answer_rows::OpenedRows<'_, '_>,
    (toolchain, tools): (blaze_toolchain::ToolchainId, &Tools),
    aux: BaseAux,
    rows: &Rows<'_>,
    journal: &crate::journal_sweep::Taken<'_>,
    alloc: SharedAlloc<'_>,
    frame: &Frame,
) -> Result<Option<Key>, CliError> {
    // The adopted answer's records, as its pointer's index names them, less the old pointer.
    let old_cas_ptr = blaze_cas::Key(pointer.key.0);
    let old_beside = blaze_cas::plain::beside_key(old_cas_ptr);
    let mut direct: blaze_own::Vec<blaze_cas::Key, SharedAlloc<'_>> = blaze_own::Vec::new_in(alloc);
    if let Some(held) = lent.get(&old_beside).map_err(crate::store::PlaceError::from)?
        && blaze_keyed::kind::ReservedTag::Index.is(held.tag)
        && held.bytes.len() % 32 == 0
    {
        let count = held.bytes.len() / 32;
        direct.reserve(count);
        for i in 0..count {
            let k = cas_key_at(held.bytes, i);
            if k != old_cas_ptr {
                direct.push(k);
            }
        }
    } else {
        direct.push(blaze_cas::Key(pointer.root.0));
        direct.push(blaze_cas::Key(opened.root.places().0));
        direct.push(blaze_cas::Key(pointer.lines.0));
    }
    // The same answer under this checkout's sweep and journal: a new pointer, the rows answer it
    // names pinned under this checkout's names (D5: the rows' segments, not the page form's
    // reach roots).
    let leaves = Leaves::bytes_in(rows, frame)?;
    let (new_key, sealed) = seal_pointer(pointer.root, pointer.lines, pointer.facts, pointer.tools, |out| journal.encode(out), &leaves, frame)?;
    store.put_local(cx, new_key, &sealed)?;
    crate::engine_answer_rows::pin_opened(cx, store, lent, toolchain, name, tools, opened, alloc, frame)?;
    let answer_name = bstd::mem::format_in!(frame, "{name}.{ANSWER_ROOT}");
    let answer_index = lent.index(&direct).map_err(crate::store::PlaceError::from)?;
    lent.root_through(answer_name.as_str(), &[answer_index], blaze_cas::plain::ROOT_LIFE_NS)
        .map_err(crate::store::PlaceError::from)?;
    let mut base_direct: blaze_own::Vec<blaze_cas::Key, SharedAlloc<'_>> = blaze_own::Vec::with_capacity_in(direct.len() + 1, alloc);
    base_direct.push(blaze_cas::Key(new_key.0));
    base_direct.extend_from_slice(&direct);
    let _ = lent.index_beside(blaze_cas::Key(new_key.0), &base_direct).map_err(crate::store::PlaceError::from)?;
    store.pin(name, &[new_key])?;
    store.pin(crate::journal_checkpoint::name(name, frame).as_str(), &[new_key])?;
    let members_name = bstd::mem::format_in!(frame, "{name}.members");
    match aux.members {
        Some(key) => store.pin(members_name.as_str(), &[key])?,
        None if lent.has_root(members_name.as_str()) => lent.unroot(members_name.as_str()),
        None => {}
    }
    let grains_name = bstd::mem::format_in!(frame, "{name}.grains");
    match aux.grains {
        Some(key) => store.pin(grains_name.as_str(), &[key])?,
        None if lent.has_root(grains_name.as_str()) => lent.unroot(grains_name.as_str()),
        None => {}
    }
    Ok(Some(new_key))
}

/// The bases the home keeps: `None` with no [`BASES_ROOT`]; `Some(None)` for a root or record
/// not of this form (written anew by the next save).
fn read_bases<'m, 'f, D: Driver, S: Sharing>(cx: &Cx, store: &mut CommandStore<'m, '_, D, S>, frame: &'f Frame) -> Result<Option<Option<blaze_own::Vec<Base, &'f Frame>>>, CliError> {
    let Some(keys) = store.named(BASES_ROOT)? else { return Ok(None) };
    // The record alone ([`BASES_ROOT`]); a root of more keys is the one-root form before
    // 2026-11-21, not this one.
    if keys.len() != 32 {
        return Ok(Some(None));
    }
    let Some(held) = store.get(cx, key_at(keys, 0))? else { return Ok(Some(None)) };
    Ok(Some(decode_bases(held.bytes, frame)))
}

/// A fully validated fallback base answer: its sealed pointer, printed lines record, decoded
/// root directory, and optional standing auxiliary keys (`.members`/`.grains`) all opened cleanly
/// against `store`.
pub(crate) struct LoadedBase<'m, 'a> {
    pub(crate) pointer: Pointer<'m>,
    pub(crate) lines: crate::engine_lines::Last<'m, 'a>,
    /// The base's rows answer, opened (D5): its root, rows and places record all held.
    pub(crate) opened: crate::engine_answer_rows::OpenedRows<'m, 'a>,
    pub(crate) aux: BaseAux,
}

/// Opens a named root's pointer, lines record, rows answer, and optional `.members`/`.grains`
/// auxiliary keys. Returns `Ok(None)` if the root is absent, unreadable (a record its rows answer
/// names no longer held among them), excluded, or (when `require_current_tools`) written under
/// other tools.
#[expect(clippy::too_many_arguments, reason = "base open helper: each argument one handle or constraint")]
pub(crate) fn open_named_base<'m: 'a, 'f: 'm, 'a, D: Driver, S: Sharing>(
    cx: &Cx,
    store: &mut CommandStore<'m, '_, D, S>,
    name: &str,
    tools: &Tools,
    exclude: Option<Key>,
    require_current_tools: bool,
    alloc: SharedAlloc<'a>,
    frame: &'f Frame,
) -> Result<Option<LoadedBase<'m, 'a>>, CliError> {
    let Some(Ok(pointer)) = load_pointer(cx, store, name)? else { return Ok(None) };
    if exclude == Some(pointer.key) {
        return Ok(None);
    }
    if require_current_tools && !pointer.certifies_under(tools) {
        return Ok(None);
    }
    let Ok(lines) = load_lines_in(cx, store, pointer.lines, frame, alloc)? else { return Ok(None) };
    // Opening the rows answer reads its root, every segment it names and its places record: one
    // the store no longer holds (a base partly evicted) does not open.
    let Ok(opened) = crate::engine_answer_rows::OpenedRows::open(cx, store, pointer.root, alloc)? else { return Ok(None) };
    let aux = read_base_aux(store, name, frame)?;
    Ok(Some(LoadedBase { pointer, lines, opened, aux }))
}

/// Opens the best readable workspace base from [`BASES_ROOT`] for the checkout at `dir_root`:
/// iterates [`candidate_bases`] in priority order (same workspace + lock, then same workspace,
/// else same root manifest; newest first), skipping `exclude` and any unreadable or
/// partially-evicted base, and preferring a base written under `tools` (`certifies_under(tools)`)
/// before falling back to any readable base when `!require_current_tools`.
#[expect(clippy::too_many_arguments, reason = "workspace base open helper: each argument one handle or constraint")]
pub(crate) fn open_base_for_tools<'m: 'a, 'f: 'm, 'a, D: Driver, S: Sharing>(
    cx: &Cx,
    store: &mut CommandStore<'m, '_, D, S>,
    dir_root: &bstd::fs::Dir<bstd::fs::ReadWrite>,
    tools: &Tools,
    exclude: Option<Key>,
    require_current_tools: bool,
    alloc: SharedAlloc<'a>,
    frame: &'f Frame,
) -> Result<Option<LoadedBase<'m, 'a>>, CliError> {
    #[cfg(test)]
    if base_plant() == BasePlant::OnePointer {
        return open_named_base(cx, store, LATEST_ROOT, tools, exclude, require_current_tools, alloc, frame);
    }
    let Some(Some(bases)) = read_bases(cx, store, frame)? else { return Ok(None) };
    let read = |name: &str, text: &mut bstd::mem::Bytes<'_>| -> Result<bool, CliError> {
        match dir_root.read_all(cx, &bstd::path::Path::new(name)?, text) {
            Ok(_) => Ok(true),
            Err(error) if matches!(error.kind, bstd::fs::FsKind::NotFound | bstd::fs::FsKind::IsADirectory) => Ok(false),
            Err(error) => Err(error.into()),
        }
    };
    let mut lock_text = bstd::mem::Bytes::new_in(frame, "the checkout's lock, for its workspace's base");
    let (workspace, lock_id) = match read(LOCK_FILE, &mut lock_text)? {
        true => (Workspace::of_lock(lock_text.as_slice(), frame), ContentId::of(crate::sweep::FILE_DOMAIN, lock_text.as_slice())),
        false => (None, NO_LOCK),
    };
    let mut candidates = candidate_bases(&bases, workspace, lock_id, NO_ROOT, frame);
    if candidates.is_empty() {
        let mut manifest = bstd::mem::Bytes::new_in(frame, "the checkout's root manifest, for its workspace's base");
        if read(ROOT_MANIFEST, &mut manifest)? {
            candidates = candidate_bases(&bases, None, NO_LOCK, ContentId::of(crate::sweep::FILE_DOMAIN, manifest.as_slice()), frame);
        }
    }
    let mut fallback: Option<LoadedBase<'m, 'a>> = None;
    for base in candidates.iter() {
        if exclude == Some(base.pointer) {
            continue;
        }
        let Ok(pointer) = pointer_at(cx, store, base.pointer)? else { continue };
        let current = pointer.certifies_under(tools);
        if require_current_tools && !current {
            continue;
        }
        if !current && fallback.is_some() {
            continue;
        }
        let Ok(lines) = load_lines_in(cx, store, pointer.lines, frame, alloc)? else { continue };
        // Opening its rows answer is the check that every record it names is held (D5).
        let Ok(opened) = crate::engine_answer_rows::OpenedRows::open(cx, store, pointer.root, alloc)? else { continue };
        let prefix = base_slot_prefix(base.workspace, base.layout, frame);
        let aux = read_base_aux(store, prefix.as_str(), frame)?;
        let loaded = LoadedBase { pointer, lines, opened, aux };
        if current {
            return Ok(Some(loaded));
        }
        fallback = Some(loaded);
    }
    Ok(fallback)
}

/// Opens the pre-warmed toolchain-only fallback base (`tool-base.<PINNED>.<TRIPLE>.<tools>`),
/// verifying its pointer, lines and rows answer, and that a base with rows plans some file.
pub(crate) fn open_toolchain_base<'m: 'a, 'f: 'm, 'a, D: Driver, S: Sharing>(
    cx: &Cx,
    store: &mut CommandStore<'m, '_, D, S>,
    toolchain: blaze_toolchain::ToolchainId,
    tools: &Tools,
    alloc: SharedAlloc<'a>,
    frame: &'f Frame,
) -> Result<Option<LoadedBase<'m, 'a>>, CliError> {
    let name = toolchain_base_root(toolchain, tools, frame);
    let Some(loaded) = open_named_base(
        cx,
        store,
        name.as_str(),
        tools,
        None,
        false,
        alloc,
        frame,
    )? else {
        return Ok(None);
    };
    // A toolchain base with rows and no planned file is not one this form wrote whole.
    if loaded.opened.rows.view().tasks() > 0 && loaded.opened.rows.view().files(blaze_own::Alloc::from(alloc)).map_err(|why| CliError::from(blaze_engine::EngineError::from(blaze_engine::last::LastError::Answer(why))))?.is_empty() {
        return Ok(None);
    }
    Ok(Some(loaded))
}

/// The home-wide toolchain-only answer root: `tool-base.<PINNED>.<TRIPLE>.<tools>`.
/// Holds only closed toolchain crate rows (`CrateScope` and `ImplBucket`) with empty checkout
/// leaves so any fresh project or git worktree on the same `(toolchain, target, tools)` starts
/// with `core`/`alloc`/`std`/`bstd` already standing via [`StoredBase::OtherCheckout`].
pub(crate) fn toolchain_base_root<'f>(
    toolchain: blaze_toolchain::ToolchainId,
    tools: &Tools,
    frame: &'f Frame,
) -> blaze_own::String<&'f Frame> {
    let tc_hex = toolchain.hex();
    let tools_id = tools_digest(tools);
    let mut name = blaze_own::String::new_in(frame);
    name.push_str("tool-base.");
    name.push_str(&tc_hex.as_str()[..16]);
    name.push('.');
    name.push_str(crate::graph::TRIPLE);
    name.push('.');
    for byte in &tools_id.0[..8] {
        let _ = write!(name, "{byte:02x}");
    }
    name
}

/// Fallback lookup for a fresh checkout that has neither its own answer nor a matching workspace
/// base: loads the pre-warmed toolchain-only `Answer` pointer under
/// `tool-base.<PINNED>.<TRIPLE>.<tools>`.
#[cfg(test)]
pub(crate) fn load_toolchain_base<'m, D: Driver, S: Sharing>(
    cx: &Cx,
    store: &mut CommandStore<'m, '_, D, S>,
    toolchain: blaze_toolchain::ToolchainId,
    tools: &Tools,
    frame: &Frame,
) -> Result<Option<Result<Pointer<'m>, Unreadable>>, CliError> {
    let name = toolchain_base_root(toolchain, tools, frame);
    load_pointer(cx, store, name.as_str())
}

fn cas_key_at(bytes: &[u8], at: usize) -> blaze_cas::Key {
    blaze_cas::Key(ContentId(bytes[at * 32..at * 32 + 32].try_into().expect("a whole key")))
}

/// A rows answer's write refused by the store or by its reach, as the command's error.
pub(crate) fn reach_error(error: crate::engine_answer_rows::PublishError) -> CliError {
    use crate::engine_answer_rows::PublishError;
    let page_error = |why: PagesError| -> CliError { blaze_engine::EngineError::from(blaze_engine::last::LastError::Pages(why)).into() };
    match error {
        PublishError::Command(error) => error,
        PublishError::Cas(error) => crate::store::PlaceError::from(error).into(),
        PublishError::ScopeRecord { record, why } => page_error(PagesError::Reach { owner: record, index: record, what: why.says() }),
        PublishError::RowsIndex { segment, index } => page_error(PagesError::Reach { owner: segment, index, what: "missing payload index" }),
        PublishError::RowsReach { segment, .. } => page_error(PagesError::Reach {
            owner: segment, index: Key(blaze_cas::plain::beside_key(blaze_cas::Key(segment.0)).0), what: "segment payload reach exceeds the CAS index limit",
        }),
    }
}

#[cfg(test)]
#[path = "tests/engine_bases_tests.rs"]
mod bases_tests;

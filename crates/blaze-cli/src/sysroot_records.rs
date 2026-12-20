//! A self-compile's solved sysroot crates as store records
//! (`docs/v2/plan/design/sysroot-records-in-store.md`).
//!
//! `wasm64_compile.rs` solves the toolchain's crates once per (toolchain, target, tools): a
//! [`SysrootSet`]. Each crate's seven records are kept under keys made from the set, the crate's
//! key and the record's name ([`record_key`]), named by the set's own root (store/roots.rs
//! `keep_sysroot`), so the gc frees a set once no blaze with its tools runs.
//!
//! Module jobs run on the script pool's workers, which hold no store (engine_scripts.rs
//! `LookupStore`). They read through [`SysrootRecords`]: the command's committed snapshot,
//! and the records this command made, which the snapshot does not hold until the next commit.
//! The driver, which holds the store, takes what was made after each module answer
//! ([`SysrootRecords::take_owed`]), puts it, and keeps each set touched.

use std::collections::BTreeMap;
use std::sync::Mutex;

use blaze_drive::Key;
use blaze_ids::ContentId;

use crate::store::SharedSnapshot;

/// The domain of a sysroot record's key.
const RECORD_KEY_DOMAIN: &str = "blaze sysroot record 1";

/// One (toolchain, target, tools) set of solved sysroot crates: the id folds the toolchain id,
/// the producers' ids, the target's triple and its extra cfgs (wasm64_compile.rs
/// `SelfTarget::sysroot_set`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct SysrootSet {
    pub(crate) id: ContentId,
}

/// The records of one solved sysroot crate, by name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Record {
    Exports,
    Inner,
    Read,
    Names,
    Items,
    Expansions,
    /// A host target's alone (wasm64_compile.rs `SelfTarget::keeps_links`).
    Links,
}

impl Record {
    /// Every record a crate of a set has: six, and `Links` when the target links natively.
    pub(crate) fn of_crate(links: bool) -> &'static [Record] {
        const ALL: [Record; 7] = [Record::Exports, Record::Inner, Record::Read, Record::Names, Record::Items, Record::Expansions, Record::Links];
        if links { &ALL } else { &ALL[..6] }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Record::Exports => "exports",
            Record::Inner => "inner",
            Record::Read => "read",
            Record::Names => "names",
            Record::Items => "items",
            Record::Expansions => "expansions",
            Record::Links => "links",
        }
    }
}

/// The key of `record` of the crate keyed `krate` in `set`.
pub(crate) fn record_key(set: SysrootSet, krate: &ContentId, record: Record) -> Key {
    let mut h = blaze_ids::Hasher::new(RECORD_KEY_DOMAIN);
    h.part(&set.id.0);
    h.part(&krate.0);
    h.part(record.name().as_bytes());
    Key(h.finish())
}

/// Why a sysroot record could not be read: the snapshot's refusal, by key.
#[derive(Debug)]
pub(crate) struct ReadRefused {
    pub(crate) key: Key,
    pub(crate) why: blaze_cas::plain::SnapshotError,
}

impl core::fmt::Display for ReadRefused {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "the sysroot record {:?} could not be read from the store: {:?}", self.key.0, self.why)
    }
}

/// What this command made or read and the driver has not kept yet.
#[derive(Default)]
struct Owed {
    /// Each set touched, with the keys of its records made this command and not yet put.
    sets: BTreeMap<SysrootSet, std::vec::Vec<Key>>,
}

/// The records the driver owes the store after a module answer ([`SysrootRecords::take_owed`]).
pub(crate) struct Taken {
    /// Records to put, by key.
    pub(crate) made: std::vec::Vec<(Key, std::vec::Vec<u8>)>,
    /// Each set to keep, with its records made since the last take (empty: renew it).
    pub(crate) sets: std::vec::Vec<(SysrootSet, std::vec::Vec<Key>)>,
}

/// The command's sysroot records as the script pool's workers see them: the committed snapshot
/// and what this command made. Shared by every module job of the command (`Sync`).
pub(crate) struct SysrootRecords {
    /// The store's committed generation when the scripts stage began; `None` in a test world
    /// with no store, where only this command's own records are found.
    snapshot: Mutex<Option<SharedSnapshot>>,
    /// Every record this command made, put or not: the snapshot does not hold them until the
    /// next commit, and a later job of the command reads them here.
    made_here: Mutex<BTreeMap<Key, std::vec::Vec<u8>>>,
    owed: Mutex<Owed>,
}

impl SysrootRecords {
    pub(crate) fn new(snapshot: Option<SharedSnapshot>) -> SysrootRecords {
        SysrootRecords { snapshot: Mutex::new(snapshot), made_here: Mutex::new(BTreeMap::new()), owed: Mutex::new(Owed::default()) }
    }

    /// The record under `key` copied by `copy`, if this command made it or the store holds it.
    /// A poisoned lock guards maps a panic cannot tear (each insert is one call), so it is
    /// taken as it is.
    pub(crate) fn get<R>(&self, key: Key, copy: impl FnOnce(&[u8]) -> R) -> Result<Option<R>, ReadRefused> {
        {
            let made = self.made_here.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(bytes) = made.get(&key) {
                return Ok(Some(copy(bytes)));
            }
        }
        let snapshot = self.snapshot.lock().unwrap_or_else(|p| p.into_inner());
        let Some(snapshot) = snapshot.as_ref() else { return Ok(None) };
        match snapshot.get(key) {
            Ok(found) => Ok(found.map(copy)),
            Err(why) => Err(ReadRefused { key, why }),
        }
    }

    /// `set` was read whole this command: its root is renewed.
    pub(crate) fn read(&self, set: SysrootSet) {
        let mut owed = self.owed.lock().unwrap_or_else(|p| p.into_inner());
        owed.sets.entry(set).or_default();
    }

    /// `bytes` were made as the record `key` of `set`. Written once: a key made again keeps its
    /// first bytes (the solve is deterministic, so they are equal; the store refuses two values
    /// at the put if not).
    pub(crate) fn made(&self, set: SysrootSet, key: Key, bytes: &[u8]) {
        {
            let mut made = self.made_here.lock().unwrap_or_else(|p| p.into_inner());
            if made.contains_key(&key) {
                return;
            }
            made.insert(key, bytes.to_vec());
        }
        let mut owed = self.owed.lock().unwrap_or_else(|p| p.into_inner());
        owed.sets.entry(set).or_default().push(key);
    }

    /// Takes what the driver owes the store: the made records to put and the sets to keep.
    pub(crate) fn take_owed(&self) -> Taken {
        let owed = core::mem::take(&mut *self.owed.lock().unwrap_or_else(|p| p.into_inner()));
        let made_here = self.made_here.lock().unwrap_or_else(|p| p.into_inner());
        let mut made = std::vec::Vec::new();
        for key in owed.sets.values().flatten() {
            // Every owed key was inserted into `made_here` before it was owed, and only
            // `release` (after every job joined) empties it.
            if let Some(bytes) = made_here.get(key) {
                made.push((*key, bytes.clone()));
            }
        }
        Taken { made, sets: owed.sets.into_iter().collect() }
    }

    /// Frees the snapshot and the made bytes once every job has joined (engine_scripts.rs
    /// `ScriptQueue::drain`): the handle lives in a frame, which runs no destructor.
    pub(crate) fn release(&self) {
        drop(self.snapshot.lock().unwrap_or_else(|p| p.into_inner()).take());
        drop(core::mem::take(&mut *self.made_here.lock().unwrap_or_else(|p| p.into_inner())));
        drop(core::mem::take(&mut *self.owed.lock().unwrap_or_else(|p| p.into_inner())));
    }
}

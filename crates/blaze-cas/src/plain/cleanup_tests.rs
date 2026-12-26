//! Cleanup that never blocks, on the deterministic simulation (rules 43 and 64): a
//! [`Liveness::Reached`] store driven by many short processes, as the command's store is. Each
//! command opens, names its checkout's records under its root (putting what its view lacks,
//! reusing the rest by key, an older version of a record now and then), writes one cleanup slice
//! with no lock ([`Plain::fold_slice`]), lets go of its lease and commits once; three run at a
//! time. One command commits records and dies holding its lease. The clock moves a minute a wave.
//!
//! The oracle:
//! - every record an unexpired root of the head names reads back with its own bytes (the model
//!   `value(n)`), after every twentieth wave, after the run, and after a cut at every completion
//!   of a wave that folds (the processes dying alone, and a power cut);
//! - no lock wait finds cleanup holding the flip lock (counted at every `Contended`: 0);
//! - a live lease keeps its holder's records; a lease whose holder died is gone once
//!   [`LEASE_NS`] passed, and its records are swept;
//! - a root past its life is gone;
//! - no commit is refused: one whose roots name a record a slice swept under it carries the
//!   record forward (the reach point: records carried > 0), a pointer among them;
//! - a pointer a command of a wave pointed reads as one of them pointed it, and any other a root
//!   kept through the wave reads as it did: a value carried forward never hides a newer one;
//! - after 1,000 commands, the store's segment bytes are at most twice the live bytes, plus each
//!   segment's header and footer and the last command's own segment.
//!
//! The controls plant one bug each and show the oracle fails: a reach that skips a root
//! (`Plant::ReachSkipsRoot`), a slice's segments unlinked while the generation on disk names
//! them (`Plant::UnlinkEarly`), a lease that never expires (`Plant::LeaseNeverExpires`),
//! cleanup flipping under the lock on its own (`Plant::SliceFlipsAlone`), a commit that
//! flips without carrying what was swept under it (`Plant::CarrySkipped`), and a pointer
//! carried forward as the newest value of its name (`Plant::CarriedNewest`). The control of a
//! carried segment whose file another process is unlinking (`Plant::CarriedUnmarked`) is
//! budget_tests.rs's.

use std::{
    alloc::Global,
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use blaze_core::{
    Completion, Done, Driver, Effect, FileName, Tag as EffectTag,
    sim::{Faults, Sim},
    wait::Deadline,
};
use blaze_ids::ContentId;
use blaze_keyed::{
    kind::{Namespace, ReservedTag, Tag},
    store::{ENTRY, FOOTER, HEADER, StoreError},
};
use blaze_mem::Frame;

use super::{
    core::{Batch, GRACE_NS, LEASE_NS, Liveness, Plain, PlainConfig, Plant, Probe, ROOT_LIFE_NS, TAGS},
    format::aligned,
    snapshot::{Snapshot, SnapshotPlant},
    test_root,
};
use crate::Key;

/// A tag no store owns: the test's own listing.
const OWN: u64 = 1 << 60;
const TAG: Tag = Tag(1);
/// Records a checkout's answer names.
const SLOTS: u32 = 20;
const CHECKOUTS: u64 = 4;
/// Pointers every checkout shares, as programs share a code key's.
const POINTERS: u32 = 12;
const MINUTE: Duration = Duration::from_secs(60);

fn dir() -> FileName {
    FileName::new("plain").expect("a name")
}

fn cfg(n: u64, boot: u64, root: &Frame) -> PlainConfig<&Frame> {
    let mut writes = Vec::new_in(root);
    writes.push(Namespace::LOCAL);
    let mut reads = Vec::new_in(root);
    reads.push(Namespace::LOCAL);
    PlainConfig {
        dir: dir(),
        tags: (n + 1) * TAGS,
        cap_bytes: u64::MAX,
        boot,
        nonce: 5000 + n,
        // A power cut is part of the claim, so a commit syncs (as root_commit_tests.rs).
        durable: true,
        machine: Vec::new_in(root),
        writes,
        reads,
        liveness: Liveness::Reached,
        lock_step: crate::plain::LockStep::Backoff,
    }
}

fn key(n: u32) -> Key {
    Key(ContentId::of("plain cleanup test key", &n.to_le_bytes()))
}

/// Record `n`'s one value: 40 to 440 bytes.
fn value(n: u32) -> Vec<u8> {
    (0..40 + (n as usize * 37) % 400).map(|i| (n as usize).wrapping_mul(17).wrapping_add(i) as u8).collect()
}

/// The record of checkout `c`'s slot `slot` at `version`.
fn record(c: u64, slot: u32, version: u32) -> u32 {
    c as u32 * 100_000 + slot * 1_000 + version
}

/// splitmix64: the history's choices, from its seed.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (z ^ (z >> 31)) % n
    }
}

fn pointer(n: u32) -> Key {
    Key(ContentId::of("plain cleanup test pointer", &n.to_le_bytes()))
}

/// What the store `p` reads pointer `n` as: the target in the newest row holding it.
fn pointed(p: &mut Store<'_>, n: u32, now: u64) -> Option<Key> {
    let mut effects = Vec::new_in(Global);
    match p.find_newest(Namespace::LOCAL, &pointer(n), now, &mut effects).expect("a pointer's probe") {
        Probe::Hit(found) => Some(Key(ContentId(p.got(found).bytes.try_into().expect("a pointer's 32 bytes")))),
        Probe::Absent => None,
        Probe::Map => panic!("a store opened whole had a row to map"),
    }
}

/// One command.
enum Job {
    /// A checkout's: names `records` under `root` for `life_ns`, putting what its view lacks;
    /// with `fold`, one slice before its commit. And `points`, pointers it names with their
    /// targets: `true`, pointed at its first record; `false`, read as they are, or pointed so
    /// when they name nothing the store holds.
    Answer { root: String, records: Vec<u32>, points: Vec<(u32, bool)>, life_ns: u64, fold: bool },
    /// A long command: puts what its view lacks of `records` as it opens and remembers the rest
    /// as held, commits `stages` times under its lease, and only then roots them all.
    Stages { root: String, records: Vec<u32>, stages: u32 },
    /// Commits `records` (taking a lease) and dies before any answer.
    Dies { records: Vec<u32> },
    /// The background gc a command leaves behind: `slices` slices, one after the other, each of
    /// one dead segment (the least a slice takes) or a tier's merge.
    Cleans { slices: u32 },
}

enum Step {
    Opening,
    Folding,
    Committing,
    Cleaning { left: u32 },
    Staging { left: u32 },
    Done,
}

/// A process's store, its tables in the history's frame.
type Store<'f> = Plain<&'f Frame>;

struct Proc<'f> {
    store: Store<'f>,
    effects: Vec<Effect>,
    job: Job,
    step: Step,
    /// The pointers its commit writes, and their targets.
    points: Batch,
    pointed: Vec<(u32, Key)>,
}

struct World<'f> {
    /// The frame every process's store keeps its tables in, made by the test (or per cut).
    root: &'f Frame,
    sim: Sim,
    boot: u64,
    next: u64,
    plant: Plant,
    /// The model: every key a command named, to its record number.
    model: BTreeMap<Key, u32>,
    /// Lock waits that found cleanup holding the flip lock.
    waits_on_cleanup: u32,
    /// Slices a flip applied.
    slices: u32,
    /// Commits refused as [`StoreError::SweptUnder`]: only past `CARRY_ROUNDS` slices
    /// landing under one commit, which a wave of three (two other slices) cannot reach.
    swept_under: u32,
    /// Records commits carried forward, a slice having swept their segment under the commit
    /// (`Plain::carried`): the reach point of the carry.
    carried: u64,
    /// Long commands whose snapshot, not listing the segments named no more, lost a record.
    planted_snapshots: u32,
    /// Every other refusal or break, by what it was.
    errors: Vec<String>,
    /// Completions seen: where a cut is.
    seen: u64,
    /// The first process of a wave hears of each of its effects only after this many completions
    /// of the others: a command that writes far more than the slices beside it.
    lag: u32,
    /// The nonce of the command that died holding its lease.
    dead: Option<u64>,
    /// What each pointer an unexpired root names read as after the last wave.
    pointers: BTreeMap<u32, Key>,
    /// The targets this wave's commits pointed each pointer at.
    repointed: Vec<(u32, Key)>,
}

impl<'f> World<'f> {
    fn new(seed: u64, plant: Plant, root: &'f Frame) -> World<'f> {
        World {
            root,
            sim: Sim::new(seed, Faults::default()),
            boot: 1,
            next: 0,
            plant,
            model: BTreeMap::new(),
            waits_on_cleanup: 0,
            planted_snapshots: 0,
            slices: 0,
            swept_under: 0,
            carried: 0,
            errors: Vec::new_in(Global),
            seen: 0,
            lag: 0,
            dead: None,
            pointers: BTreeMap::new(),
            repointed: Vec::new_in(Global),
        }
    }

    fn process(&mut self, plant: Plant) -> (Store<'f>, Vec<Effect>, u64) {
        let n = self.next;
        self.next += 1;
        let mut store = Plain::planted(cfg(n, self.boot, self.root), self.root, plant);
        let mut effects = Vec::new_in(Global);
        store.open_whole(&mut effects);
        (store, effects, 5000 + n)
    }
}

fn commit(w: &mut World<'_>, p: &mut Proc<'_>) {
    let now = w.sim.wall_ns();
    match p.store.commit(&[&p.points], now, &mut p.effects) {
        Ok(()) => p.step = Step::Committing,
        Err(why) => {
            w.errors.push(format!("a commit was refused at once: {why}"));
            p.step = Step::Done;
        }
    }
}

/// A long command's commit before its answer: one record of its own, under its lease.
fn stage(w: &mut World<'_>, p: &mut Proc<'_>, left: u32) {
    let n = 7_000_000 + left;
    if p.store.get(&key(n)).is_none() {
        p.store.put(key(n), Namespace::LOCAL, TAG, &value(n)).expect("a put");
    }
    if let Err(why) = p.store.commit(&[&p.points], w.sim.wall_ns(), &mut p.effects) {
        w.errors.push(format!("a stage's commit was refused at once: {why}"));
        p.step = Step::Done;
    }
}

/// `p`'s next step, its store ready.
fn next_step(w: &mut World<'_>, p: &mut Proc<'_>) {
    if let Some(why) = p.store.broken() {
        w.errors.push(format!("a command's store broke: {why}"));
        p.step = Step::Done;
        return;
    }
    match p.step {
        Step::Opening => {
            p.store.handed();
            let (records, points, root) = match &p.job {
                Job::Cleans { slices } => {
                    p.store.slice_by(1, 1 << 10);
                    p.step = Step::Cleaning { left: *slices };
                    return;
                }
                Job::Stages { records, stages, .. } => {
                    let (records, left) = (records.clone(), *stages);
                    for n in records {
                        w.model.insert(key(n), n);
                        if p.store.get(&key(n)).is_none() {
                            p.store.put(key(n), Namespace::LOCAL, TAG, &value(n)).expect("a put");
                        }
                    }
                    p.step = Step::Staging { left };
                    return stage(w, p, left);
                }
                Job::Answer { root, records, points, life_ns, fold } => (records.clone(), points.clone(), Some((root.clone(), *life_ns, *fold))),
                Job::Dies { records } => (records.clone(), Vec::new_in(Global), None),
            };
            let first = records.first().map(|n| key(*n));
            let mut named = Vec::new_in(w.root);
            for n in records {
                let k = key(n);
                w.model.insert(k, n);
                if p.store.get(&k).is_none() {
                    p.store.put(k, Namespace::LOCAL, TAG, &value(n)).expect("a put");
                }
                named.push(k);
            }
            let now = w.sim.wall_ns();
            for (n, anew) in points {
                let held = if anew { None } else { pointed(&mut p.store, n, now).filter(|target| p.store.get(target).is_some()) };
                let target = held.unwrap_or_else(|| first.expect("a command that points names a record"));
                if held.is_none() {
                    p.points.put(pointer(n), ReservedTag::Pointer.tag(), &target.0.0).expect("a pointer put");
                    p.pointed.push((n, target));
                }
                named.extend([pointer(n), target]);
            }
            let Some((root, life_ns, fold)) = root else {
                // Dies: its records committed under its lease, never rooted.
                return commit(w, p);
            };
            if let Err(why) = p.store.root_for(&root, &named, life_ns) {
                w.errors.push(format!("a root was refused: {why}"));
                p.step = Step::Done;
                return;
            }
            if fold {
                match p.store.fold_slice(&mut p.effects) {
                    Ok(_) => p.step = Step::Folding,
                    Err(why) => {
                        w.errors.push(format!("a slice was refused: {why}"));
                        p.step = Step::Done;
                    }
                }
                return;
            }
            p.store.release_lease();
            commit(w, p);
        }
        Step::Folding => {
            p.store.release_lease();
            commit(w, p);
        }
        Step::Committing => {
            match p.store.take_committed() {
                Some(Ok(_)) => w.repointed.append(&mut p.pointed),
                Some(Err(StoreError::SweptUnder { .. })) => w.swept_under += 1,
                Some(Err(why)) => w.errors.push(format!("a commit failed: {why}")),
                None => w.errors.push("a commit ended with no outcome".to_owned()),
            }
            // One commit a process: its count is this commit's.
            w.carried += p.store.carried();
            if let Some(slice) = p.store.take_sliced()
                && slice.segments > 0
                && !slice.aborted
            {
                w.slices += 1;
            }
            p.step = Step::Done;
        }
        Step::Staging { left } => {
            match p.store.take_committed() {
                Some(Ok(_)) => {}
                Some(Err(why)) => w.errors.push(format!("a stage's commit failed: {why}")),
                None => w.errors.push("a stage's commit ended with no outcome".to_owned()),
            }
            if left > 1 {
                p.step = Step::Staging { left: left - 1 };
                return stage(w, p, left - 1);
            }
            let Job::Stages { root, records, .. } = &p.job else { unreachable!("a long command's stage") };
            let named: Vec<Key> = records.iter().map(|n| key(*n)).collect();
            if let Some(n) = records.iter().find(|n| p.store.get(&key(**n)).is_none()) {
                w.errors.push(format!("record {n}, held as the command opened, is absent as it answers"));
            }
            // The engine's workers read by a snapshot, never by the store.
            let absent = |plant| {
                let snapshot = Snapshot::of(&p.store, Global, plant).expect("a whole store");
                records.iter().filter(|n| snapshot.get(&key(**n)).expect("a read") != Some(&value(**n)[..])).count()
            };
            let lost = absent(SnapshotPlant::None);
            if lost > 0 {
                w.errors.push(format!("{lost} records, held as the command opened, are absent from its snapshot as it answers"));
            }
            w.planted_snapshots += u32::from(absent(SnapshotPlant::ForgetsUnnamed) > 0);
            p.store.root_for(root, &named, ROOT_LIFE_NS).expect("a root");
            p.store.release_lease();
            commit(w, p);
        }
        Step::Cleaning { left } => {
            if let Some(slice) = p.store.take_sliced()
                && slice.segments > 0
                && !slice.aborted
            {
                w.slices += 1;
            }
            if left == 0 || !p.store.compact(&mut p.effects) {
                p.step = Step::Done;
            } else {
                p.step = Step::Cleaning { left: left - 1 };
            }
        }
        Step::Done => {}
    }
}

/// `jobs` run at once, each a process of its own, until each is done; or, at completion `cut`
/// (counted over the whole history), every process dies there. Whether the cut came.
fn wave(w: &mut World<'_>, jobs: Vec<Job>, cut: Option<u64>) -> bool {
    let mut procs: Vec<Proc<'_>, &Frame> = Vec::new_in(w.root);
    for job in jobs {
        let (store, effects, nonce) = w.process(w.plant);
        if matches!(job, Job::Dies { .. }) {
            w.dead = Some(nonce);
        }
        procs.push(Proc { store, effects, job, step: Step::Opening, points: Batch::new(Namespace::LOCAL), pointed: Vec::new_in(Global) });
    }
    let mut done: Vec<Completion> = Vec::new_in(Global);
    let mut late: Vec<Completion> = Vec::new_in(Global);
    let mut others = 0;
    for _ in 0..10_000_000u32 {
        // A step may end with nothing asked (a commit with nothing left to write ends at once,
        // as one does after a `SliceFlipsAlone` slice flipped its root and lease): the process
        // is ready again, and the next round steps it. A stall is a round that stepped no one
        // with nothing in flight.
        let mut stepped = false;
        for p in procs.iter_mut() {
            if p.store.ready() && p.effects.is_empty() && !matches!(p.step, Step::Done) {
                next_step(w, p);
                stepped = true;
            }
            if p.store.broken().is_some() && !matches!(p.step, Step::Done) {
                next_step(w, p);
                stepped = true;
            }
            w.sim.submit(&mut p.effects);
        }
        if procs.iter().all(|p| matches!(p.step, Step::Done)) {
            drain(&mut w.sim);
            return false;
        }
        if w.sim.in_flight() == 0 && late.is_empty() {
            if stepped {
                continue;
            }
            panic!("a wave stalled: a process neither done nor asking anything");
        }
        w.sim.poll(&mut done, Deadline::after(w.sim.now(), Duration::from_secs(1)));
        let wall = w.sim.wall_ns();
        if w.lag > 0 {
            others += done.iter().filter(|it| !procs[0].store.owns(it.tag)).count();
            late.extend(done.extract_if(.., |it| procs[0].store.owns(it.tag)));
            if others >= w.lag as usize || w.sim.in_flight() == 0 {
                others = 0;
                done.append(&mut late);
            }
        }
        for completion in done.drain(..) {
            if cut == Some(w.seen) {
                return true;
            }
            w.seen += 1;
            if matches!(completion.done, Done::Contended) && procs.iter().any(|q| q.store.cleanup_holds_lock()) {
                w.waits_on_cleanup += 1;
            }
            let p = procs.iter_mut().find(|it| it.store.owns(completion.tag)).expect("a store asked for it");
            p.store.complete(completion, wall, &mut p.effects);
        }
    }
    panic!("a wave did not end in ten million polls");
}

/// What is still in flight, landed and let go of: the processes that asked are gone.
fn drain(sim: &mut Sim) {
    let mut done: Vec<Completion> = Vec::new_in(Global);
    for _ in 0..100_000u32 {
        if sim.in_flight() == 0 {
            return;
        }
        sim.poll(&mut done, Deadline::after(sim.now(), Duration::from_secs(1)));
        done.clear();
    }
    panic!("the simulation did not drain");
}

/// A reader opened on the head as it is now (no plant: the reader is the oracle's).
fn reader<'f>(w: &mut World<'f>) -> Result<Store<'f>, String> {
    let (mut store, mut effects, _) = w.process(Plant::None);
    let mut done: Vec<Completion> = Vec::new_in(Global);
    for _ in 0..1_000_000u32 {
        w.sim.submit(&mut effects);
        if w.sim.in_flight() == 0 {
            break;
        }
        w.sim.poll(&mut done, Deadline::after(w.sim.now(), Duration::from_secs(1)));
        let wall = w.sim.wall_ns();
        for completion in done.drain(..) {
            store.complete(completion, wall, &mut effects);
        }
    }
    if let Some(why) = store.broken() {
        return Err(format!("the reader's open broke: {why}"));
    }
    store.handed();
    Ok(store)
}

/// Every key an unexpired root names, the roots' own records too, each once.
fn rooted(w: &World<'_>, r: &Store<'_>) ->Result<BTreeSet<Key>, String> {
    let now = w.sim.wall_ns();
    let mut out = BTreeSet::new();
    for (name, root, expires_ns) in r.roots_expiring() {
        if expires_ns <= now {
            continue;
        }
        out.insert(root);
        let Some(got) = r.get(&root) else { return Err(format!("the root {name}'s record is gone")) };
        for k in got.bytes.chunks_exact(32) {
            out.insert(Key(ContentId(k.try_into().expect("32 bytes"))));
        }
    }
    Ok(out)
}

/// The oracle's first claim: what does not read back of what an unexpired root names.
fn unreadable(w: &mut World<'_>) -> Vec<String> {
    let r = match reader(w) {
        Ok(r) => r,
        Err(why) => return vec![why],
    };
    let keys = match rooted(w, &r) {
        Ok(keys) => keys,
        Err(why) => return vec![why],
    };
    let mut out = Vec::new_in(Global);
    for k in keys {
        let Some(&n) = w.model.get(&k) else { continue };
        if r.get(&k).map(|it| it.bytes.to_vec()) != Some(value(n)) {
            out.push(format!("record {n}, named by an unexpired root, does not read back"));
        }
    }
    out
}

/// The oracle's claim on pointers, after a wave: each an unexpired root names reads as a target
/// a commit wrote; one a command of the wave pointed reads as one of them pointed it, and any
/// other that a root named before the wave reads as it did.
fn mispointed(w: &mut World<'_>) -> Vec<String> {
    let mut r = match reader(w) {
        Ok(r) => r,
        Err(why) => return vec![why],
    };
    let keys = match rooted(w, &r) {
        Ok(keys) => keys,
        Err(why) => return vec![why],
    };
    let mut out = Vec::new_in(Global);
    let mut now = BTreeMap::new();
    for n in (0..POINTERS).filter(|n| keys.contains(&pointer(*n))) {
        let Some(target) = pointed(&mut r, n, w.sim.wall_ns()) else {
            out.push(format!("pointer {n}, named by an unexpired root, is gone"));
            continue;
        };
        let mut anew = w.repointed.iter().filter(|it| it.0 == n).peekable();
        let fits = match anew.peek() {
            Some(_) => anew.any(|it| it.1 == target),
            None => w.pointers.get(&n).is_none_or(|was| *was == target),
        };
        if !fits {
            out.push(format!("pointer {n} reads neither as it did nor as it was pointed"));
        }
        now.insert(n, target);
    }
    w.pointers = now;
    w.repointed.clear();
    out
}

/// The live bytes (each rooted record's aligned payload and index entry) and the segments'
/// bytes on disk, with their count. A root whose record, or a record it names, does not read
/// is the oracle's finding (a planted run's), returned, not a panic.
fn bytes(w: &mut World<'_>) ->Result<(u64, u64, u64), String> {
    let r = reader(w)?;
    let mut live = 0u64;
    for k in rooted(w, &r)? {
        let Some(got) = r.get(&k) else { return Err(format!("a rooted record {:?} does not read", k.0)) };
        live += aligned(got.bytes.len() as u64) + ENTRY as u64;
    }
    drop(r);
    let mut effects = vec![Effect::List { dir: dir().into(), tag: EffectTag(OWN) }];
    let mut done: Vec<Completion> = Vec::new_in(Global);
    while done.is_empty() {
        w.sim.submit(&mut effects);
        w.sim.poll(&mut done, Deadline::after(w.sim.now(), Duration::from_secs(1)));
    }
    let Some(Completion { done: Done::Listed(listed), .. }) = done.pop() else { panic!("a listing") };
    let segments: Vec<u64> = listed.into_iter().filter(|(name, meta)| !meta.dir && name.as_str().contains("/seg-")).map(|(name, _)| w.sim.contents(&name).len() as u64).collect();
    Ok((live, segments.iter().sum(), segments.len() as u64))
}

/// What a history showed.
struct Outcome {
    problems: Vec<String>,
    waits_on_cleanup: u32,
    slices: u32,
    swept_under: u32,
    carried: u64,
    errors: Vec<String>,
    /// The dead holder's lease, still named after it expired.
    dead_lease_left: bool,
    /// Of the dead holder's records: read back while its lease lived, and after it expired.
    dead_kept: (usize, usize),
    short_root_left: bool,
    /// Live bytes, segment bytes, segments.
    disk: (u64, u64, u64),
}

impl Outcome {
    fn caught(&self) -> bool {
        !self.problems.is_empty() || !self.errors.is_empty()
    }
}

/// The dead command's records.
fn dead_records() -> Vec<u32> {
    (9_000_000..9_000_012).collect()
}

/// `commands` commands of checkouts, `per_wave` at a time, every one folding a slice.
fn history(seed: u64, plant: Plant, commands: u32, per_wave: u32, root: &Frame) -> Outcome {
    let mut w = World::new(seed, plant, root);
    let mut rng = Rng(seed);
    let mut versions = [[0u32; SLOTS as usize]; CHECKOUTS as usize];
    let mut problems = Vec::new_in(Global);
    let short = (8_000_000..8_000_010).collect();
    wave(&mut w, vec![Job::Answer { root: "short".to_owned(), records: short, points: Vec::new_in(Global), life_ns: 30 * 60 * 1_000_000_000, fold: false }], None);
    let mut dead_kept = (0, 0);
    let (mut ran, mut waves) = (0u32, 0u32);
    while ran < commands {
        let mut jobs = Vec::new_in(Global);
        for _ in 0..per_wave {
            let c = rng.below(CHECKOUTS);
            for _ in 0..2 {
                let slot = rng.below(u64::from(SLOTS)) as usize;
                let v = &mut versions[c as usize][slot];
                // Now and then back to an older version: a record reused by key, perhaps dead.
                if *v > 0 && rng.below(4) == 0 { *v -= 1 } else { *v += 1 }
            }
            let records = (0..SLOTS).map(|slot| record(c, slot, versions[c as usize][slot as usize])).collect();
            // A command names a third of the pointers, so now and then no root names one.
            let points = (0..POINTERS).filter(|_| rng.below(3) == 0).collect::<Vec<u32>>();
            let points = points.into_iter().map(|n| (n, rng.below(4) == 0)).collect();
            jobs.push(Job::Answer { root: format!("checkout-{c}"), records, points, life_ns: ROOT_LIFE_NS, fold: true });
            ran += 1;
        }
        if waves == 5 {
            jobs.push(Job::Dies { records: dead_records() });
        }
        wave(&mut w, jobs, None);
        problems.extend(mispointed(&mut w));
        waves += 1;
        w.sim.advance(MINUTE);
        if waves % 20 == 0 {
            problems.extend(unreadable(&mut w));
        }
        if waves == 30 {
            // 25 minutes after the death: only its lease keeps its records.
            let r = reader(&mut w).expect("the reader opens");
            dead_kept.0 = dead_records().into_iter().filter(|n| r.get(&key(*n)).map(|it| it.bytes.to_vec()) == Some(value(*n))).count();
        }
    }
    problems.extend(unreadable(&mut w));
    // Past every lease, then slices with no new records, then past the grace, and one commit
    // whose flip unlinks what they retired.
    w.sim.advance(Duration::from_nanos(LEASE_NS));
    for i in 0..6 {
        wave(&mut w, vec![Job::Answer { root: format!("final-{i}"), records: Vec::new_in(Global), points: Vec::new_in(Global), life_ns: ROOT_LIFE_NS, fold: true }], None);
        w.sim.advance(Duration::from_secs(1));
    }
    w.sim.advance(Duration::from_nanos(GRACE_NS) + Duration::from_secs(1));
    wave(&mut w, vec![Job::Answer { root: "unlink".to_owned(), records: Vec::new_in(Global), points: Vec::new_in(Global), life_ns: ROOT_LIFE_NS, fold: false }], None);
    problems.extend(unreadable(&mut w));
    let dead = w.dead.expect("a command died holding its lease");
    let (dead_lease_left, short_root_left) = match reader(&mut w) {
        Ok(r) => {
            dead_kept.1 = dead_records().into_iter().filter(|n| r.get(&key(*n)).is_some()).count();
            (r.leases().iter().any(|(holder, _)| *holder == dead), r.roots_expiring().iter().any(|(name, _, _)| name == "short"))
        }
        Err(why) => {
            problems.push(why);
            (false, false)
        }
    };
    let disk = match bytes(&mut w) {
        Ok(disk) => disk,
        Err(why) => {
            problems.push(why);
            (0, 0, 0)
        }
    };
    Outcome { problems, waits_on_cleanup: w.waits_on_cleanup, slices: w.slices, swept_under: w.swept_under, carried: w.carried, errors: w.errors, dead_lease_left, dead_kept, short_root_left, disk }
}

/// The invariant: concurrent commands folding cleanup slices without a lock keep every record reached by an unexpired root, never wait on cleanup, expire dead holders' leases, and keep segment bytes bounded.
/// Prints `cleanup: 1000 commands, 3 at a time: S slices folded into commits, 0 waits on
/// cleanup, C records carried forward under a slice, 0 refused; segments B bytes for L live (ratio X, N segments); every
/// rooted record read back; the dead holder's lease and records gone; the short root gone`.
#[test]
fn a_thousand_commands_keep_what_roots_reach_wait_on_no_cleanup_and_hold_twice_the_live_bytes() {
    let root = test_root();
    let out = history(1, Plant::None, 1000, 3, &root);
    assert!(out.errors.is_empty(), "{:?}", out.errors);
    assert!(out.problems.is_empty(), "{:?}", out.problems);
    assert_eq!(out.waits_on_cleanup, 0, "a command waited on cleanup for the flip lock");
    assert!(out.slices > 10, "only {} slices landed: the sweep was not exercised", out.slices);
    // No commit after its answer is refused: one that met a slice under it carried forward.
    assert_eq!(out.swept_under, 0, "a commit was refused as swept under");
    assert!(out.carried > 0, "no commit carried a record forward: the race of a slice landing under a commit was not reached");
    assert_eq!(out.dead_kept.0, dead_records().len(), "a live lease's records were swept");
    assert!(!out.dead_lease_left, "the dead holder's lease outlived LEASE_NS");
    assert_eq!(out.dead_kept.1, 0, "the dead holder's records were not swept after its lease expired");
    assert!(!out.short_root_left, "a root past its life is still named");
    let (live, on_disk, segments) = out.disk;
    // Each segment's header and footer, and the last command's own segment (one root record).
    let slack = segments * (HEADER + FOOTER) as u64 + 4096;
    assert!(on_disk <= 2 * live + slack, "segments hold {on_disk} bytes for {live} live ({segments} segments): past twice the live bytes");
    println!(
        "cleanup: 1000 commands, 3 at a time: {} slices folded into commits, 0 waits on cleanup, {} records carried forward under a slice, 0 refused; segments {on_disk} bytes for {live} live (ratio {:.2}, {segments} segments); every rooted record read back; the dead holder's lease and records gone; the short root gone",
        out.slices,
        out.carried,
        on_disk as f64 / live.max(1) as f64
    );
}

/// The four controls, each on a shorter history. Prints one `cleanup, planted X: caught (...)`
/// line each.
#[test]
fn the_oracle_catches_a_skipped_root_a_lease_that_never_expires_and_cleanup_under_the_lock() {
    let root = test_root();
    let out = history(2, Plant::ReachSkipsRoot, 240, 3, &root);
    assert!(out.caught(), "the planted reach that skips a root went unseen");
    println!("cleanup, planted ReachSkipsRoot: caught ({} unreadable, {} errors)", out.problems.len(), out.errors.len());
    let out = history(3, Plant::LeaseNeverExpires, 240, 3, &root);
    assert!(out.dead_lease_left || out.dead_kept.1 > 0, "the planted lease that never expires went unseen");
    println!("cleanup, planted LeaseNeverExpires: caught (the dead holder's lease left: {}, its records left: {})", out.dead_lease_left, out.dead_kept.1);
    let out = history(4, Plant::SliceFlipsAlone, 240, 4, &root);
    assert!(out.waits_on_cleanup > 0, "the planted cleanup flip under the lock went unseen");
    println!("cleanup, planted SliceFlipsAlone: caught ({} waits on cleanup)", out.waits_on_cleanup);
}

/// A commit that meets a slice under it carries the swept records forward, and the control
/// that flips without carrying them is caught: the root names a record no live segment holds.
/// Prints `cleanup: N records carried over M commands, every rooted record read back`, then
/// `cleanup, planted CarrySkipped: caught (U unreadable)`.
#[test]
fn a_commit_a_slice_lands_under_carries_its_records_forward_and_a_skipped_carry_is_caught() {
    let root = test_root();
    let out = history(5, Plant::None, 600, 4, &root);
    assert!(out.errors.is_empty(), "{:?}", out.errors);
    assert!(out.problems.is_empty(), "{:?}", out.problems);
    assert_eq!(out.swept_under, 0, "a commit was refused as swept under with three other slices at most");
    assert!(out.carried > 0, "no commit carried a record forward: the race was not reached");
    println!("cleanup: {} records carried over 600 commands, 4 at a time, every rooted record read back", out.carried);
    let out = history(5, Plant::CarrySkipped, 600, 4, &root);
    assert!(out.caught(), "the planted commit that skips its carry went unseen");
    println!("cleanup, planted CarrySkipped: caught ({} unreadable, {} errors)", out.problems.len(), out.errors.len());
    let out = history(5, Plant::CarriedNewest, 600, 4, &root);
    assert!(out.caught(), "the planted carry that hides a newer pointer went unseen");
    println!("cleanup, planted CarriedNewest: caught ({} unreadable, {} errors)", out.problems.len(), out.errors.len());
}

/// Forty histories of two to six commands at a time: every rooted record and pointer reads, and
/// no commit is refused.
#[test]
fn forty_histories_refuse_no_commit() {
    let root = test_root();
    for seed in 100..140u64 {
        let out = history(seed, Plant::None, 200, 2 + (seed % 5) as u32, &root);
        assert!(!out.caught() && out.swept_under == 0, "seed {seed}: {:?} {:?}, {} refused", out.problems, out.errors, out.swept_under);
    }
}

/// What [`answer_under_a_gc`] saw.
struct UnderAGc {
    /// How many times a commit was refused.
    refused: u32,
    /// What does not read, and every error.
    wrong: Vec<String>,
    /// Records its commits carried.
    carried: u64,
    /// [`World::planted_snapshots`].
    planted_snapshots: u32,
}

/// One answer whose every record lies dead in one of many segments, committed while the gc the
/// last command left behind takes those segments slice after slice: how many times it was
/// refused, what does not read, and how many records it carried. With `stages`, the answer is a
/// long command's ([`Job::Stages`]).
fn answer_under_a_gc(seed: u64, lag: u32, stages: u32, plant: Plant, root: &Frame) -> UnderAGc {
    let mut w = World::new(seed, Plant::None, root);
    let mut rng = Rng(seed);
    let mut every = Vec::new_in(Global);
    let answer = |root: String, records: Vec<u32>, life_ns: u64| Job::Answer { root, records, points: Vec::new_in(Global), life_ns, fold: false };
    for i in 0..9u32 {
        // Doubling, so no tier is over its count and no merge takes two of them at once.
        let count = (4 << i) + rng.below(4) as u32;
        let records: Vec<u32> = (0..count).map(|n| i * 1_000 + n).collect();
        every.extend_from_slice(&records);
        wave(&mut w, vec![answer(format!("old-{i}"), records, 1_000_000_000)], None);
        w.sim.advance(Duration::from_secs(2));
    }
    w.plant = plant;
    w.lag = lag;
    let long = Job::Stages { root: "all".to_owned(), records: every.clone(), stages };
    let one = if stages == 0 { answer("all".to_owned(), every, ROOT_LIFE_NS) } else { long };
    wave(&mut w, vec![one, Job::Cleans { slices: 40 }], None);
    let mut wrong = unreadable(&mut w);
    wrong.append(&mut w.errors);
    UnderAGc { refused: w.swept_under, wrong, carried: w.carried, planted_snapshots: w.planted_snapshots }
}

/// A gc that takes another of the segments a commit reuses on each of its rounds refuses it no
/// more: from the second round it carries all it reuses. Carrying only what was swept, it is.
#[test]
fn a_commit_outlasts_a_gc_that_sweeps_a_segment_of_its_a_round() {
    let root = test_root();
    let (mut carried, mut planted) = (0, 0);
    for seed in 0..40 {
        for lag in [1, 8, 32] {
            let UnderAGc { refused, wrong, carried: records, .. } = answer_under_a_gc(seed, lag, 0, Plant::None, &root);
            assert!(refused == 0 && wrong.is_empty(), "seed {seed}, lag {lag}: {refused} refused, {wrong:?}");
            carried += u32::from(records > 0);
            planted += answer_under_a_gc(seed, lag, 0, Plant::CarriesOnlySwept, &root).refused;
        }
    }
    assert!(carried > 60, "the gc swept under {carried} of 120 commits");
    assert!(planted > 60, "carrying only what was swept was refused {planted} of 120 times");
    println!("cleanup: 120 commits under a gc, {carried} carried records, none refused; planted CarriesOnlySwept: {planted} refused");
}

/// A long command found records as it opened, committed stages of its own while a gc swept their
/// segments, and names them at its end: they read as they did, and are kept. Its view forgetting
/// the segments its generation names no more, they are gone.
#[test]
fn what_a_command_read_is_there_as_it_answers_whatever_a_gc_swept_meanwhile() {
    let root = test_root();
    let (mut carried, mut planted, mut snapshots) = (0, 0, 0);
    for seed in 0..40 {
        for (lag, stages) in [(1, 2), (8, 4), (32, 1)] {
            let UnderAGc { refused, wrong, carried: records, planted_snapshots } = answer_under_a_gc(seed, lag, stages, Plant::None, &root);
            assert!(refused == 0 && wrong.is_empty(), "seed {seed}, lag {lag}, {stages} stages: {refused} refused, {wrong:?}");
            carried += u32::from(records > 0);
            planted += u32::from(!answer_under_a_gc(seed, lag, stages, Plant::ForgetsUnnamed, &root).wrong.is_empty());
            snapshots += planted_snapshots;
        }
    }
    assert!(carried > 60, "the gc swept under {carried} of 120 commands");
    assert!(snapshots > 60, "a snapshot without the unnamed segments was caught {snapshots} of 120 times");
    assert!(planted > 60, "forgetting the unnamed segments was caught {planted} of 120 times");
    println!("cleanup: 120 staged commands under a gc, {carried} carried records; planted ForgetsUnnamed caught in {planted}");
}

/// Twelve commands of two checkouts that each change half their records, then a wave of two
/// folding commands cut at completion `at` (`None`: not cut).
fn cut_history(plant: Plant, at: Option<u64>, power: bool, root: &Frame) -> (Vec<String>, bool) {
    let mut w = World::new(17, plant, root);
    let mut rng = Rng(17);
    let mut versions = [[0u32; SLOTS as usize]; 2];
    let jobs_of = |rng: &mut Rng, versions: &mut [[u32; SLOTS as usize]; 2], fold: bool| -> Vec<Job> {
        let mut jobs = Vec::new_in(Global);
        for c in 0..2u64 {
            for slot in 0..SLOTS as usize {
                if rng.below(2) == 0 {
                    versions[c as usize][slot] += 1;
                }
            }
            let records = (0..SLOTS).map(|slot| record(c, slot, versions[c as usize][slot as usize])).collect();
            jobs.push(Job::Answer { root: format!("checkout-{c}"), records, points: Vec::new_in(Global), life_ns: ROOT_LIFE_NS, fold });
        }
        jobs
    };
    for _ in 0..6 {
        let jobs = jobs_of(&mut rng, &mut versions, false);
        wave(&mut w, jobs, None);
        w.sim.advance(MINUTE);
    }
    let jobs = jobs_of(&mut rng, &mut versions, true);
    let at = at.map(|it| w.seen + it);
    let cut = wave(&mut w, jobs, at);
    drain(&mut w.sim);
    if power {
        w.sim.crash();
        w.boot += 1;
    } else {
        w.sim.processes_died();
    }
    let mut problems = unreadable(&mut w);
    problems.extend(w.errors.iter().cloned());
    (problems, cut)
}

/// Every cut of a wave whose commands fold slices: the processes dying alone, and a power cut.
/// How many recoveries broke the oracle, of how many cuts. Each cut is a run of its own, its
/// processes' stores in a frame of that run, given back before the next.
fn torn(plant: Plant) -> (u32, u32) {
    let (mut bad, mut cuts) = (0, 0);
    for power in [false, true] {
        for at in 0..2_000u64 {
            let root = test_root();
            let (problems, cut) = cut_history(plant, Some(at), power, &root);
            if !problems.is_empty() {
                bad += 1;
            }
            cuts += 1;
            if !cut {
                break;
            }
        }
    }
    (bad, cuts)
}

/// Prints `cleanup: N cuts of a folding wave (process death and power cut); every rooted record
/// read back`, then `cleanup, planted UnlinkEarly: caught (N recoveries ...)`.
#[test]
fn every_cut_of_a_folded_slice_keeps_what_roots_reach_and_an_early_unlink_is_caught() {
    let root = test_root();
    let (problems, _) = cut_history(Plant::None, None, false, &root);
    assert!(problems.is_empty(), "the uncut history: {problems:?}");
    let (bad, cuts) = torn(Plant::None);
    assert_eq!(bad, 0, "a recovery after a cut lost a record an unexpired root names");
    assert!(cuts > 20, "the wave was cut at too few points ({cuts})");
    println!("cleanup: {cuts} cuts of a folding wave (process death and power cut); every rooted record read back");
    let (bad, _) = torn(Plant::UnlinkEarly);
    assert!(bad > 0, "the planted unlink before the flip went unseen");
    println!("cleanup, planted UnlinkEarly: caught ({bad} recoveries lost a rooted record)");
}

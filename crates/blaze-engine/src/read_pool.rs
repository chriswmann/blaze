//! The request's read pool: each distinct (cell, digest seen) pair a row of this request read,
//! held once and named by a [`ReadId`], so a row's read list is four bytes a read instead of the
//! pair's 81 (traced 2026-12-09: about 900 reads for each of 268,047 bodies of a cold
//! `blaze check .`, mostly the same impl buckets and crate scopes read by many bodies, came to
//! about 20 GB as pairs).
//!
//! One pool is shared by the request's [`crate::Work`] and the phase's workers
//! ([`SharedPool`], a [`crate::Buffer`] made by [`crate::Buffer::sharing_in`]), so a body's
//! result is interned once, where it is made, into the pool its row will be held in: the merge
//! adopts its ids as they are. Measured 2026-12-10 on `blaze check .` (16,000 bodies): 16.6M
//! reads over 1.8M distinct pairs; each item's own pool had held about 39 KB a body.
//!
//! Concurrent: [`ReadPool::intern`] and [`ReadPool::get`] take `&self`. The pairs are split over
//! [`SHARDS`] shards by the pair's hash; each shard's pairs are a [`SharedSegs`] (appended under
//! the shard's lock, read with no lock: an id is had only from an `intern` that published its
//! pair, so its pair is below the published length). Its probe tables are a second
//! [`SharedSegs`] of slots, appended and read only under the lock: table `k` is segment `k` (8 <<
//! k slots), each growth appends the next and places every pair in it, and the lock holds where
//! the current one starts. The lock holds no borrowed data, so a pool stays covariant in its
//! allocator's lifetime as the request's other columns are; the tables it has outgrown stay (as
//! many slots again as the current one: 8 bytes a pair at most, against the pair's 81).
//! Nothing is ever removed: ids stay valid until the pool drops.

use core::sync::atomic::{AtomicU32, Ordering};

use blaze_core::lock::Lock;
use blaze_id::ContentId;
use blaze_own::{Arc, SharedAlloc, segs::SharedSegs};

use crate::engine::CellId;

/// A pair's place in its [`ReadPool`]: its shard in the low [`SHARD_BITS`] bits, its index in
/// the shard above them.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct ReadId(pub u32);

/// `log2` of [`SHARDS`].
const SHARD_BITS: u32 = 4;
/// Shards of a pool: enough that the workers of a phase seldom wait on one lock.
const SHARDS: usize = 1 << SHARD_BITS;
/// Pairs a shard holds at most: an index must fit above the shard bits.
const SHARD_PAIRS: usize = 1 << (u32::BITS - SHARD_BITS);

/// An empty slot of a shard's probe array.
const EMPTY: u32 = u32::MAX;

/// A pool shared by the request's work and the phase's buffers.
pub type SharedPool<'a> = Arc<ReadPool<'a>, SharedAlloc<'a>>;

/// One shard: its pairs, and an open-addressed index over them (the current probe table: a
/// power-of-two run of slots at most half full, each slot an index into `pairs`).
struct Shard<'a> {
    pairs: SharedSegs<(CellId, ContentId), SharedAlloc<'a>>,
    /// Every probe table so far, end to end: table `k` is segment `k`. Read and written only
    /// under `current`'s lock (so `Relaxed`: the lock orders them).
    tables: SharedSegs<AtomicU32, SharedAlloc<'a>>,
    /// The lock every intern of the shard takes: the current table.
    current: Lock<Table>,
}

/// Where the current probe table starts in [`Shard::tables`], and its slots (0: none yet).
#[derive(Clone, Copy)]
struct Table {
    start: usize,
    size: usize,
}

impl Table {
    /// The slot at `at` (below `size`).
    fn slot<'t>(self, tables: &'t SharedSegs<AtomicU32, SharedAlloc<'_>>, at: usize) -> &'t AtomicU32 {
        match tables.get(self.start + at) {
            Some(slot) => slot,
            None => panic!("read pool shard: slot {at} of a {}-slot table at {} is not appended", self.size, self.start),
        }
    }
}

/// The distinct (cell, digest seen) pairs, each once, over [`SHARDS`] shards.
pub struct ReadPool<'a> {
    shards: [Shard<'a>; SHARDS],
}

/// The pair's hash: the cell's digest word folded with the seen digest's first word. Its top
/// [`SHARD_BITS`] bits pick the shard, its low bits the probe start.
fn hash(pair: &(CellId, ContentId)) -> u64 {
    let word = blaze_hash::DigestKey::digest_word(&pair.0);
    blaze_hash::fold_part(word, blaze_hash::digest_word(&pair.1.0))
}

impl<'a> ReadPool<'a> {
    pub fn new_in(alloc: SharedAlloc<'a>) -> ReadPool<'a> {
        ReadPool {
            shards: core::array::from_fn(|_| Shard {
                pairs: SharedSegs::new_in(alloc),
                tables: SharedSegs::new_in(alloc),
                current: Lock::new("engine.read_pool.shard", Table { start: 0, size: 0 }),
            }),
        }
    }

    /// A pool to share ([`SharedPool`]), held in `alloc`.
    pub fn shared_in(alloc: SharedAlloc<'a>) -> SharedPool<'a> {
        Arc::new_in(ReadPool::new_in(alloc), alloc)
    }

    /// Distinct pairs held (published so far).
    pub fn len(&self) -> usize {
        self.shards.iter().map(|shard| shard.pairs.len()).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The pair `id` names.
    ///
    /// # Panics
    ///
    /// When `id` is not of this pool: a pooled row resolved with another request's pool, a bug.
    pub fn get(&self, id: ReadId) -> (CellId, ContentId) {
        let shard = &self.shards[(id.0 as usize) & (SHARDS - 1)];
        let at = (id.0 >> SHARD_BITS) as usize;
        match shard.pairs.get(at) {
            Some(pair) => *pair,
            None => panic!("read id {} is past its shard's {} pairs: a pooled row resolved with another pool", id.0, shard.pairs.len()),
        }
    }

    /// The id of `pair`, added if new.
    ///
    /// # Panics
    ///
    /// Past [`SHARD_PAIRS`] pairs in one shard (rule 18's bound: about 343 GB of pairs in all).
    pub fn intern(&self, pair: (CellId, ContentId)) -> ReadId {
        let hash = hash(&pair);
        let at_shard = (hash >> (u64::BITS - SHARD_BITS)) as usize;
        let shard = &self.shards[at_shard];
        let mut current = shard.current.lock();
        // Under the lock no other thread appends to this shard, so `len` is every pair it holds.
        let len = shard.pairs.len();
        if len * 2 >= current.size {
            *current = grow(shard, *current, len);
        }
        let table = *current;
        let mask = table.size - 1;
        let mut at = hash as usize & mask;
        loop {
            let slot = table.slot(&shard.tables, at).load(Ordering::Relaxed);
            if slot == EMPTY {
                if len >= SHARD_PAIRS - 1 {
                    panic!("a read pool shard past {} pairs", SHARD_PAIRS - 1);
                }
                let Some(mut appender) = shard.pairs.appender() else {
                    panic!("a read pool shard's appender is out while its lock is held: only `intern` takes one, under the lock");
                };
                let index = appender.push(pair);
                // Below `SHARD_PAIRS`, checked above, so it fits in u32 above the shard bits.
                table.slot(&shard.tables, at).store(index as u32, Ordering::Relaxed);
                return ReadId(((index as u32) << SHARD_BITS) | at_shard as u32);
            }
            if shard.pairs.get(slot as usize).is_some_and(|held| *held == pair) {
                return ReadId((slot << SHARD_BITS) | at_shard as u32);
            }
            at = (at + 1) & mask;
        }
    }
}

/// Appends a shard's next probe table (twice the current's slots, the next segment of
/// `tables`), places its `len` pairs in it, and returns it. Called under the shard's lock.
fn grow(shard: &Shard<'_>, old: Table, len: usize) -> Table {
    let Some(mut appender) = shard.tables.appender() else {
        panic!("a read pool shard's table appender is out while its lock is held: only `grow` takes one, under the lock");
    };
    let start = old.start + old.size;
    // Segment `k` of `tables` starts where the `k` tables before it end: 8 << k slots each.
    let size = if old.size == 0 { 8 } else { old.size * 2 };
    for _ in 0..size {
        appender.push(AtomicU32::new(EMPTY));
    }
    drop(appender);
    let table = Table { start, size };
    let mask = size - 1;
    for index in 0..len {
        let Some(pair) = shard.pairs.get(index) else {
            panic!("read pool shard: pair {index} of {len} is not published under the shard's lock");
        };
        let mut at = hash(pair) as usize & mask;
        while table.slot(&shard.tables, at).load(Ordering::Relaxed) != EMPTY {
            at = (at + 1) & mask;
        }
        // `intern` keeps every index below `SHARD_PAIRS`, so it fits.
        table.slot(&shard.tables, at).store(index as u32, Ordering::Relaxed);
    }
    table
}

#[cfg(test)]
mod tests {
    use blaze_drive::key::Name;
    use blaze_id::ContentId;

    use super::{ReadId, ReadPool};
    use crate::engine::CellId;

    fn pair(n: u32, seen: u8) -> (CellId, ContentId) {
        let mut subject = [0u8; 32];
        subject[..4].copy_from_slice(&n.to_le_bytes());
        let id = CellId { of: Name { kind: blaze_drive::key::Kind::Signature, subject: ContentId(subject) }, cell: blaze_drive::cells::Cell([n as u8; 16]) };
        (id, ContentId([seen; 32]))
    }

    /// Equal pairs get one id, any difference (the cell or the digest seen) another; every id
    /// gives its pair back across many growths.
    #[test]
    fn equal_pairs_share_an_id_and_every_id_gives_its_pair_back() {
        let pool = ReadPool::new_in(blaze_own::testing::heap().shared());
        let mut ids = std::vec::Vec::new();
        for n in 0..10_000u32 {
            ids.push((pool.intern(pair(n, 1)), pair(n, 1)));
            ids.push((pool.intern(pair(n, 2)), pair(n, 2)));
        }
        assert_eq!(pool.len(), 20_000);
        for (id, want) in ids.iter() {
            assert_eq!(pool.get(*id), *want);
            assert_eq!(pool.intern(*want), *id, "an equal pair is the same id");
        }
        assert_eq!(pool.len(), 20_000, "interning again adds nothing");
        assert_ne!(pool.intern(pair(3, 1)), pool.intern(pair(3, 2)), "another digest seen is another id");
        assert!(ids.iter().any(|(id, _)| *id != ReadId(id.0 & 0xf)), "ids above the first of a shard");
    }

    /// Threads interning overlapping pairs at once agree: each pair has one id, whichever thread
    /// added it, and every id any thread got gives its pair back.
    #[test]
    fn threads_interning_at_once_agree_on_every_id() {
        let pool = ReadPool::new_in(blaze_own::testing::heap().shared());
        let got: std::vec::Vec<std::vec::Vec<(ReadId, (CellId, ContentId))>> = std::thread::scope(|scope| {
            let pool = &pool;
            let threads: std::vec::Vec<_> = (0..4u32)
                .map(|t| {
                    scope.spawn(move || {
                        // Each thread its own order over the same 20,000 pairs.
                        (0..20_000u32).map(|i| (i * 7 + t * 5_000) % 20_000).map(|n| (pool.intern(pair(n, (n % 3) as u8)), pair(n, (n % 3) as u8))).collect()
                    })
                })
                .collect();
            threads.into_iter().map(|thread| thread.join().expect("an interning thread")).collect()
        });
        assert_eq!(pool.len(), 20_000, "each pair once");
        let mut by_pair = std::collections::BTreeMap::new();
        for (id, want) in got.iter().flatten() {
            assert_eq!(pool.get(*id), *want);
            assert_eq!(*by_pair.entry(*want).or_insert(*id), *id, "one id a pair across threads");
        }
    }
}

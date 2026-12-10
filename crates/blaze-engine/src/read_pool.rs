//! The request's read pool: each distinct (cell, digest seen) pair a row of this request read,
//! held once and named by a [`ReadId`], so a row's read list is four bytes a read instead of the
//! pair's 81 (traced 2026-12-09: about 900 reads for each of 268,047 bodies of a cold
//! `blaze check .`, mostly the same impl buckets and crate scopes read by many bodies, came to
//! about 20 GB as pairs).
//!
//! Interning happens only where a row is made from a result (engine.rs `Engine::apply`, under
//! `&mut`); a pooled read is resolved with the pool its row was made in ([`crate::Reads`]).
//! Nothing is ever removed: ids stay valid until the pool drops with its request's [`crate::Work`].

use blaze_id::ContentId;
use blaze_own::SharedAlloc;

use crate::engine::{CellId, SVec};

/// A pair's place in its [`ReadPool`].
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct ReadId(pub u32);

/// An empty slot of the probe array.
const EMPTY: u32 = u32::MAX;

/// The distinct (cell, digest seen) pairs, each once, and an open-addressed index over them: a
/// power-of-two slot array at most half full, each slot an index into `pairs`.
pub struct ReadPool<'a> {
    pairs: SVec<'a, (CellId, ContentId)>,
    slots: SVec<'a, u32>,
}

/// The pair's probe start: the cell's digest word folded with the seen digest's first word.
fn hash(pair: &(CellId, ContentId)) -> u64 {
    let word = blaze_hash::DigestKey::digest_word(&pair.0);
    blaze_hash::fold_part(word, blaze_hash::digest_word(&pair.1.0))
}

impl<'a> ReadPool<'a> {
    pub fn new_in(alloc: SharedAlloc<'a>) -> ReadPool<'a> {
        ReadPool { pairs: SVec::new_in(alloc), slots: SVec::new_in(alloc) }
    }

    /// Distinct pairs held.
    pub fn len(&self) -> usize {
        self.pairs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pairs.is_empty()
    }

    /// The pair `id` names.
    ///
    /// # Panics
    ///
    /// When `id` is not of this pool: a pooled row resolved with another request's pool, a bug.
    pub fn get(&self, id: ReadId) -> (CellId, ContentId) {
        match self.pairs.get(id.0 as usize) {
            Some(pair) => *pair,
            None => panic!("read id {} is past this pool's {} pairs: a pooled row resolved with another pool", id.0, self.pairs.len()),
        }
    }

    /// The id of `pair`, added if new.
    ///
    /// # Panics
    ///
    /// Past `u32::MAX - 1` distinct pairs (rule 18's bound: 343 GB of pairs).
    pub fn intern(&mut self, pair: (CellId, ContentId)) -> ReadId {
        if self.pairs.len() * 2 >= self.slots.len() {
            self.grow();
        }
        let mask = self.slots.len() - 1;
        let mut at = hash(&pair) as usize & mask;
        loop {
            let slot = self.slots[at];
            if slot == EMPTY {
                let id = u32::try_from(self.pairs.len()).ok().filter(|id| *id != EMPTY).unwrap_or_else(|| panic!("a read pool past {} pairs", EMPTY - 1));
                self.pairs.push(pair);
                self.slots[at] = id;
                return ReadId(id);
            }
            if self.pairs[slot as usize] == pair {
                return ReadId(slot);
            }
            at = (at + 1) & mask;
        }
    }

    /// Doubles the slot array (at least 64 slots) and places every pair again.
    fn grow(&mut self) {
        let size = (self.slots.len() * 2).max(64);
        let mut slots = SVec::from_elem_in(EMPTY, size, *self.slots.allocator());
        let mask = size - 1;
        for (id, pair) in self.pairs.iter().enumerate() {
            let mut at = hash(pair) as usize & mask;
            while slots[at] != EMPTY {
                at = (at + 1) & mask;
            }
            // `intern` keeps every id below `EMPTY`, so it fits.
            slots[at] = id as u32;
        }
        self.slots = slots;
    }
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
        let mut pool = ReadPool::new_in(blaze_own::testing::heap().shared());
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
        assert_eq!(pool.get(ReadId(0)), pair(0, 1));
    }
}

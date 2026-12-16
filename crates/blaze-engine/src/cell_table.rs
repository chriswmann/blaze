//! The cell index shared by a phase's workers. A view borrows it immutably. Insertion,
//! replacement, removal and growth all require an exclusive borrow on the engine thread.
//!
//! Its bytes a cell (traced 2026-12-16 on a cold `blaze check .`: 6.5M cells, 1.14 GB at 16-byte
//! slots, a usize sorted index and `(CellId, V)` rows): an 8-byte slot (a 32-bit tag and a
//! 32-bit row) at most four a cell, the id's 49 bytes, the value's own size, and a 4-byte place in
//! the sorted index.

use blaze_own::SharedAlloc;

use crate::engine::{CellId, SVec};

// NameCell::key and recorder::bucket_cell take the first 16 bytes of domain-separated
// BLAKE3 output. Thus cell[0..8] already supplies uniform bucket bits within one definer.
// WHOLE and the other fixed selectors instead get those bits from the defining name's
// subject (e.g. Name::file hashes the path). A signature_name made from an ItemKey shares
// subject[0..8] with its crate, so include the item's digest bits in subject[8..16] too.
// All three words are little-endian. No key is serialized or hashed here. A slot keeps the
// low 32 bits: its home (below 2^32 slots) and a filter before the whole id is compared.
fn tag(id: &CellId) -> u32 {
    let (subject, _) = id.of.subject.0.as_chunks::<8>();
    let (selector, _) = id.cell.0.as_chunks::<8>();
    let word = u64::from_le_bytes(subject[0]) ^ u64::from_le_bytes(subject[1]).rotate_left(23) ^ u64::from_le_bytes(selector[0]);
    word as u32
}

/// Rows a table holds at most: a row's index is a slot's u32, [`Slot::EMPTY`]'s `u32::MAX`
/// excluded (rule 18's bound: about 210 GB of ids alone).
const ROWS_MOST: usize = u32::MAX as usize - 1;

#[derive(Clone, Copy)]
struct Slot {
    tag: u32,
    row: u32,
}

impl Slot {
    const EMPTY: Self = Self { tag: 0, row: u32::MAX };

    fn is_empty(self) -> bool {
        self.row == u32::MAX
    }
}

/// A dense cell column indexed by linear probing. An allocated slot array has power-of-two
/// length and at least half its slots empty. A slot names exactly one live row. The ids and
/// values occupy space only for live rows, each in its own column (no padding between them).
/// Iteration uses a separate index in ascending CellId order, shared across a finished working
/// set's traversals.
pub struct CellTable<'a, V> {
    slots: SVec<'a, Slot>,
    ids: SVec<'a, CellId>,
    values: SVec<'a, V>,
    order: SVec<'a, u32>,
}

impl<'a, V> CellTable<'a, V> {
    pub fn new_in(alloc: SharedAlloc<'a>) -> Self {
        Self { slots: SVec::new_in(alloc), ids: SVec::new_in(alloc), values: SVec::new_in(alloc), order: SVec::new_in(alloc) }
    }

    pub fn len(&self) -> usize {
        self.ids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    // On a populated slot array, find the exact entry or its first empty slot. The empty
    // half bounds the walk even when all the keys have the same tag. `TAG_ONLY` (the
    // simulation's control alone) skips comparing the whole id.
    fn probe<const TAG_ONLY: bool>(&self, id: &CellId, tag: u32) -> Result<(usize, usize), usize> {
        let mask = self.slots.len() - 1;
        let mut at = tag as usize & mask;
        loop {
            let slot = self.slots[at];
            if slot.is_empty() {
                return Err(at);
            }
            if slot.tag == tag && (TAG_ONLY || self.ids[slot.row as usize] == *id) {
                return Ok((at, slot.row as usize));
            }
            at = (at + 1) & mask;
        }
    }

    pub fn get(&self, id: &CellId) -> Option<&V> {
        self.lookup::<false>(id)
    }

    fn lookup<const TAG_ONLY: bool>(&self, id: &CellId) -> Option<&V> {
        if self.is_empty() {
            return None;
        }
        let (_, row) = self.probe::<TAG_ONLY>(id, tag(id)).ok()?;
        Some(&self.values[row])
    }

    pub fn contains_key(&self, id: &CellId) -> bool {
        self.get(id).is_some()
    }

    fn grow(&mut self) {
        // Slot size bounds any allocated length well below usize::MAX / 2.
        let size = (self.slots.len() * 2).max(2);
        let mut slots = SVec::from_elem_in(Slot::EMPTY, size, *self.slots.allocator());
        for slot in self.slots.iter().filter(|slot| !slot.is_empty()) {
            let mut at = slot.tag as usize & (size - 1);
            while !slots[at].is_empty() {
                at = (at + 1) & (size - 1);
            }
            slots[at] = *slot;
        }
        self.slots = slots;
    }

    /// Puts `value` at `id`, returning the value it replaced.
    ///
    /// # Panics
    ///
    /// Past [`ROWS_MOST`] rows.
    pub fn insert(&mut self, id: CellId, value: V) -> Option<V> {
        let tag = tag(&id);
        if self.slots.is_empty() {
            self.grow();
        }
        let mut at = match self.probe::<false>(&id, tag) {
            Ok((_, row)) => return Some(core::mem::replace(&mut self.values[row], value)),
            Err(at) => at,
        };
        if self.len() == self.slots.len() / 2 {
            self.grow();
            at = self.probe::<false>(&id, tag).expect_err("growing the cell table preserves the missing cell");
        }
        let row = self.len();
        if row >= ROWS_MOST {
            panic!("a cell table past {ROWS_MOST} rows");
        }
        // Below `ROWS_MOST`, checked above.
        let row32 = row as u32;
        // A cold answer is filled by the sorted fold. Keep its order as we append, so
        // encoding it needs no second sort. Unordered writes are sorted together at fold.
        if self.order.len() == row {
            if self.order.last().is_none_or(|&last| self.ids[last as usize] < id) {
                self.order.push(row32);
            } else {
                self.order.clear();
            }
        }
        self.ids.push(id);
        self.values.push(value);
        self.slots[at] = Slot { tag, row: row32 };
        None
    }

    pub fn remove(&mut self, id: &CellId) -> Option<V> {
        if self.is_empty() {
            return None;
        }
        let (mut hole, row) = self.probe::<false>(id, tag(id)).ok()?;
        let mask = self.slots.len() - 1;
        let mut next = (hole + 1) & mask;
        while !self.slots[next].is_empty() {
            let slot = self.slots[next];
            let home = slot.tag as usize & mask;
            // Shift a slot back if its probe from home crosses the hole, including wraparound.
            if (hole.wrapping_sub(home) & mask) < (next.wrapping_sub(home) & mask) {
                self.slots[hole] = slot;
                hole = next;
            }
            next = (next + 1) & mask;
        }
        self.slots[hole] = Slot::EMPTY;
        let last = self.len() - 1;
        if row != last {
            let moved = &self.ids[last];
            let (at, _) = self.probe::<false>(moved, tag(moved)).expect("the last cell has a slot before its row moves");
            // `row` came from a slot, so it fits.
            self.slots[at].row = row as u32;
        }
        self.order.clear();
        self.ids.swap_remove(row);
        Some(self.values.swap_remove(row))
    }

    fn sorted_index(&self) -> SVec<'a, u32> {
        let mut order = SVec::with_capacity_in(self.len(), *self.ids.allocator());
        // Every row is below `ROWS_MOST` (`insert`), so each fits.
        order.extend((0..self.len()).map(|row| row as u32));
        order.sort_unstable_by(|&a, &b| self.ids[a as usize].cmp(&self.ids[b as usize]));
        order
    }

    pub(crate) fn finish_order(&mut self) {
        if self.order.len() != self.len() {
            self.order = self.sorted_index();
        }
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = (&CellId, &V)> + DoubleEndedIterator {
        // Newly assembled answers can also be iterated directly. Their iterator owns the
        // index until it is dropped. Point reads never build an index or take a lock.
        let scratch = (self.order.len() != self.len()).then(|| self.sorted_index());
        (0..self.len()).map(move |at| {
            let row = scratch.as_ref().unwrap_or(&self.order)[at] as usize;
            (&self.ids[row], &self.values[row])
        })
    }

    pub fn keys(&self) -> impl ExactSizeIterator<Item = &CellId> + DoubleEndedIterator {
        self.iter().map(|(id, _)| id)
    }
}

impl<V: PartialEq> PartialEq for CellTable<'_, V> {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.ids.iter().zip(self.values.iter()).all(|(id, value)| other.get(id) == Some(value))
    }
}

impl<V: Eq> Eq for CellTable<'_, V> {}

#[cfg(test)]
#[path = "cell_table_sim.rs"]
mod tests;

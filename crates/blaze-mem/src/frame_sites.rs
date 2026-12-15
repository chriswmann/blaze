//! The frame memory held now, by the place each frame was opened (`Frame::opened_at`): which
//! frames hold the process's frame bytes (the `frames` tag), for the status and a killed run's
//! last line (rule 88: a footprint nobody can attribute is traced blind).
//!
//! A frame's held bytes change a chunk or a span at a time (frame.rs `Frame::hold`), never per
//! allocation, so one atomic add a change is cheap. The table is fixed: [`SITES`] places, found
//! by the place's address; a place past a full table is counted in [`elsewhere`].

use core::panic::Location;
use core::ptr;
use core::sync::atomic::{AtomicI64, AtomicPtr, Ordering};

/// Places counted apart. A command opens frames at a few hundred places at most.
pub const SITES: usize = 1024;

struct Site {
    at: AtomicPtr<Location<'static>>,
    held: AtomicI64,
}

static TABLE: [Site; SITES] = [const { Site { at: AtomicPtr::new(ptr::null_mut()), held: AtomicI64::new(0) } }; SITES];
static ELSEWHERE: AtomicI64 = AtomicI64::new(0);

/// `delta` bytes more (or fewer) held by the frames opened at `at`.
pub(crate) fn add(at: &'static Location<'static>, delta: i64) {
    let key = ptr::from_ref(at).cast_mut();
    let start = (key.addr() >> 3) % SITES;
    for step in 0..SITES {
        let site = &TABLE[(start + step) % SITES];
        let now = site.at.load(Ordering::Acquire);
        let ours = now == key
            || (now.is_null()
                && match site.at.compare_exchange(ptr::null_mut(), key, Ordering::AcqRel, Ordering::Acquire) {
                    Ok(_) => true,
                    Err(other) => other == key,
                });
        if ours {
            site.held.fetch_add(delta, Ordering::Relaxed);
            return;
        }
    }
    ELSEWHERE.fetch_add(delta, Ordering::Relaxed);
}

/// The places holding the most now, most first, into `out` (as many as fit); says how many.
pub fn largest(out: &mut [(&'static Location<'static>, u64)]) -> usize {
    let mut len = 0;
    for site in TABLE.iter() {
        let at = site.at.load(Ordering::Acquire);
        if at.is_null() {
            continue;
        }
        let held = u64::try_from(site.held.load(Ordering::Relaxed)).unwrap_or(0);
        if held == 0 {
            continue;
        }
        // SAFETY: every pointer in the table came from a `&'static Location<'static>` (`add`).
        let at: &'static Location<'static> = unsafe { &*at };
        // Insertion into the sorted prefix, the smallest dropped when full.
        let mut slot = len;
        while slot > 0 && out[slot - 1].1 < held {
            slot -= 1;
        }
        if slot >= out.len() {
            continue;
        }
        let end = if len < out.len() { len } else { out.len() - 1 };
        let mut i = end;
        while i > slot {
            out[i] = out[i - 1];
            i -= 1;
        }
        out[slot] = (at, held);
        if len < out.len() {
            len += 1;
        }
    }
    len
}

#[cfg(test)]
mod tests {
    /// A frame's pages are counted at the line that opened it while it holds them, and no
    /// longer once it drops.
    #[test]
    fn a_frame_is_counted_at_its_opening_line_until_it_drops() {
        let held_here = |line: u32| {
            let mut out = [(core::panic::Location::caller(), 0u64); super::SITES];
            let len = super::largest(&mut out);
            out[..len].iter().filter(|(at, _)| at.file() == file!() && at.line() == line).map(|(_, held)| *held).sum::<u64>()
        };
        let line = line!() + 1;
        let frame = crate::frame::Frame::with_reserve(64 << 20, crate::tag::Tag::Other).expect("a frame");
        let filled = frame.alloc_slice_fill_with(8 << 20, |at| at as u8);
        assert_eq!(filled.len(), 8 << 20);
        assert!(held_here(line) >= 8 << 20, "the frame's 8 MiB are counted at its line: {}", held_here(line));
        drop(frame);
        assert_eq!(held_here(line), 0, "a dropped frame holds nothing");
    }
}

/// Bytes held by frames opened at places past a full table.
pub fn elsewhere() -> u64 {
    u64::try_from(ELSEWHERE.load(Ordering::Relaxed)).unwrap_or(0)
}

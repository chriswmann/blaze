//! The global allocator of a blaze binary: the system's, counted into blaze-mem's tags, so no
//! byte of the process's heap is outside blaze's one memory measure (rule 50).
//!
//! Why it exists: tempo's `blaze check` peaked at 30.19 GB of footprint while every region
//! blaze-mem counts held at most 2.67 GB (port27/tempo-deps/mem-g080807, 2026-11-17): the rest
//! was the system malloc heap, which nothing counted, so the profile could not name it. With this
//! installed (`#[global_allocator] static HEAP: blaze_mem::counted::Counted = Counted;` in the
//! binary's root), every allocation through `std::alloc::Global` (explicitly named, as rule 11
//! asks, or a std collection's default) is counted to [`crate::tag::Snapshot::heap_outside`],
//! with its churn ([`crate::tag::heap_churned`]) and high water
//! ([`crate::tag::heap_outside_high_water`]); on macOS the malloc zones' own committed bytes are
//! [`crate::tag::Snapshot::heap_committed`] (`malloc_zone_statistics`), so the gap between what
//! live blocks hold and what the zones keep is seen too.
//!
//! The thread's counts are the meter's (blaze-meter, D169; rule 30, one counter of a thread's
//! heap): an allocation adds its size class's count and its bytes to the meter's cells, a free
//! its count and bytes, and a `realloc` is a free of the old size and an allocation of the new
//! (the allocator's own two acts: a block given back, a block handed out). This file keeps only
//! the meter's totals at the last fold, and folds into blaze-mem's shared counters when the
//! thread's bytes held moved by [`BATCH`] since.
//!
//! The cost: two thread-local adds per call (the meter's), a compare against the last fold,
//! and two relaxed atomic adds once per [`BATCH`] bytes a thread's count moves. Each shared
//! count is exact to [`BATCH`] per thread; what a thread had not folded when it exited is not in
//! the shared counters (at most [`BATCH`] each), though it is in the thread's meter.

use core::alloc::{GlobalAlloc, Layout};
use core::cell::Cell;
// The definition of the process allocator (blaze-cli's `#[global_allocator]`): std's `System`
// counted, with the counts in a per-thread cell (`thread_local!`).
use std::alloc::System;

/// How far a thread's count moves before it is folded into the shared counters.
pub const BATCH: i64 = 256 << 10;

/// The system allocator, every call counted ([module docs](self)).
pub struct Counted;

/// The meter's heap totals of this thread ([`blaze_meter::heap_totals`]) when last folded.
struct Local {
    allocated: Cell<u64>,
    freed: Cell<u64>,
}

std::thread_local! {
    // `const` and no destructor: reached from inside the allocator, it must neither allocate
    // nor register anything at a thread's first use.
    static LOCAL: Local = const { Local { allocated: Cell::new(0), freed: Cell::new(0) } };
}

/// `bytes` handed out on this thread.
#[inline(always)]
fn allocated(bytes: usize) {
    blaze_meter::heap_allocated(bytes);
    moved();
}

/// `bytes` taken back on this thread.
#[inline(always)]
fn freed(bytes: usize) {
    blaze_meter::heap_freed(bytes);
    moved();
}

/// Folds when the bytes held since the last fold moved by [`BATCH`].
#[inline(always)]
fn moved() {
    let (allocated, freed) = blaze_meter::heap_totals();
    LOCAL.with(|local| {
        let into = allocated.wrapping_sub(local.allocated.get());
        let out = freed.wrapping_sub(local.freed.get());
        let moved = (into as i64).wrapping_sub(out as i64);
        if moved >= BATCH || moved <= -BATCH {
            fold(local, (allocated, freed), (into, out), moved);
        }
    });
}

#[cold]
#[inline(never)]
fn fold(local: &Local, totals: (u64, u64), churn: (u64, u64), moved: i64) {
    committed_said();
    local.allocated.set(totals.0);
    local.freed.set(totals.1);
    crate::tag::heap_moved(None, moved);
    crate::tag::heap_churned(None, churn.0, churn.1);
}

/// Tells blaze-mem how to read what the malloc zones committed, at the first fold: takes no
/// lock and allocates nothing (`tag::heap_committed_by`).
#[inline]
fn committed_said() {
    #[cfg(target_os = "macos")]
    crate::tag::heap_committed_by(zones::committed);
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    crate::tag::heap_committed_by(arenas::committed);
}

/// Gives the pages of the system allocator's free blocks back to the kernel, in every arena.
/// Called where a phase's workers have ended and their churn is free, and where a phase's records
/// are put (blaze-cli engine_phase_mem.rs), never by the allocator. On glibc, `malloc_trim(0)`.
///
/// Why: glibc returns a thread arena's free pages only from the top of its heap, so a free run
/// below a live block stays resident. Measured on `blaze check .` of blaze, 2026-12-15 (4 cores,
/// 15 GB), at Bodies' last body, by calling it from gdb: anonymous RSS 13.21 → 12.26 GB, with
/// malloc holding 4.63 GB for 2.19 GB live.
///
/// On other systems it does nothing yet (macOS's `malloc_zone_pressure_relief` is the like call).
pub fn give_back_free_heap() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    arenas::trim();
}

/// glibc's malloc arenas, asked what they hold (`<malloc.h>`, glibc 2.33 and later).
///
/// Why: on Linux the footprint took the heap's live bytes alone, so what glibc's arenas keep
/// beyond them was in no measure. `blaze check .` of blaze, 2026-12-15 (4 cores, 15 GB), at
/// Bodies' last body: the status said heap 1.9 GB live; resident were `[heap]` 1.12 GB, 68
/// thread-arena heaps of 64 MiB 2.74 GB, and 1.48 GB of smaller anonymous maps.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[allow(unsafe_code)]
mod arenas {
    /// `struct mallinfo2`: ten `size_t` fields in the header's order.
    #[repr(C)]
    struct MallInfo2 {
        /// Bytes the arenas took from the system (the main arena's `sbrk` and every other
        /// arena's heaps), live blocks and free ones together.
        arena: usize,
        ordblks: usize,
        smblks: usize,
        /// Chunks mapped on their own (`mmap`, past the mapping threshold).
        hblks: usize,
        /// Their bytes.
        hblkhd: usize,
        usmblks: usize,
        fsmblks: usize,
        uordblks: usize,
        fordblks: usize,
        keepcost: usize,
    }

    unsafe extern "C" {
        /// `struct mallinfo2 mallinfo2(void)`: every arena's totals, taken under each arena's lock.
        fn mallinfo2() -> MallInfo2;
        /// `int malloc_trim(size_t pad)`: gives back free pages of every arena, keeping `pad`
        /// bytes at the main heap's top; 1 when any were given back.
        fn malloc_trim(pad: usize) -> core::ffi::c_int;
    }

    /// Every arena's free pages back to the kernel ([`super::give_back_free_heap`]).
    pub(super) fn trim() {
        // SAFETY: `malloc_trim` takes a byte count and touches only malloc's own state under
        // each arena's lock; it allocates nothing. Whether any page was given back is not an
        // error either way, so its answer is not read.
        let _ = unsafe { malloc_trim(0) };
    }

    /// The bytes glibc's malloc has taken from the system: its arenas' (live and free blocks)
    /// and its separately mapped chunks'. Takes every arena's lock; called by a snapshot, never
    /// by the allocator.
    pub(super) fn committed() -> u64 {
        // SAFETY: `mallinfo2` takes no argument and returns its struct by value; it allocates
        // nothing, so it does not reenter the global allocator.
        let info = unsafe { mallinfo2() };
        (info.arena as u64).saturating_add(info.hblkhd as u64)
    }
}

/// macOS's malloc zones, asked what they hold (public API, `<malloc/malloc.h>`).
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod zones {
    /// `malloc_statistics_t`.
    #[repr(C)]
    #[derive(Default)]
    struct Statistics {
        blocks_in_use: u32,
        size_in_use: usize,
        max_size_in_use: usize,
        size_allocated: usize,
    }

    unsafe extern "C" {
        /// `void malloc_zone_statistics(malloc_zone_t *zone, malloc_statistics_t *stats)`: with
        /// a null zone, every zone's summed.
        fn malloc_zone_statistics(zone: *mut core::ffi::c_void, stats: *mut Statistics);
    }

    /// The bytes every malloc zone has allocated from the system: its live blocks and the free
    /// ones it keeps. Takes the zones' locks; called by a snapshot, never by the allocator.
    pub(super) fn committed() -> u64 {
        let mut stats = Statistics::default();
        // SAFETY: a null zone asks for every zone's sum (malloc.h); `stats` is a live, writable
        // `malloc_statistics_t` of the C layout (`repr(C)`, the header's four fields in order).
        unsafe { malloc_zone_statistics(core::ptr::null_mut(), &mut stats) };
        stats.size_allocated as u64
    }
}

// SAFETY: every call goes to `System` with the caller's own arguments, so `System`'s guarantees
// hold; the counting beside it touches only this thread's `const` thread-locals (this file's and
// blaze-meter's `#[thread_local]` cells), which have no destructor and so register nothing, and
// relaxed atomics (`tag::heap_moved`,
// `tag::heap_churned`, `tag::heap_committed_by`'s once-cell store of a `fn` pointer, which
// allocates nothing). Nothing here allocates, so no call reenters the allocator.
#[allow(unsafe_code)]
unsafe impl GlobalAlloc for Counted {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller upholds `alloc`'s contract for `layout`.
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            allocated(layout.size());
        }
        ptr
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller upholds `alloc_zeroed`'s contract for `layout`.
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            allocated(layout.size());
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller says `ptr` was allocated by this allocator, which is `System`'s,
        // with `layout`.
        unsafe { System.dealloc(ptr, layout) };
        freed(layout.size());
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: the caller upholds `realloc`'s contract for `ptr`, `layout` and `new_size`.
        let new = unsafe { System.realloc(ptr, layout, new_size) };
        if !new.is_null() {
            blaze_meter::heap_freed(layout.size());
            allocated(new_size);
        }
        new
    }
}

/// An allocator handle that counts what it holds, live and at most, under a name: give one to
/// each owner whose memory a profile must name (rule 16). Its blocks are `inner`'s (by default
/// the process heap, `Global`, counted by [`Counted`] as before; or an arena's handle, to name
/// who holds the arena); this adds two relaxed counters a call.
pub struct Tally<A = std::alloc::Global> {
    name: &'static str,
    live: core::sync::atomic::AtomicI64,
    most: core::sync::atomic::AtomicI64,
    inner: A,
}

impl Tally {
    /// A tally named `name` over the process heap, holding nothing.
    pub const fn new(name: &'static str) -> Tally {
        Tally::over(name, std::alloc::Global)
    }
}

impl<A> Tally<A> {
    /// A tally named `name` over `inner`, holding nothing.
    pub const fn over(name: &'static str, inner: A) -> Tally<A> {
        Tally {
            name,
            live: core::sync::atomic::AtomicI64::new(0),
            most: core::sync::atomic::AtomicI64::new(0),
            inner,
        }
    }

    fn moved(&self, by: i64) {
        use core::sync::atomic::Ordering::Relaxed;
        let now = self.live.fetch_add(by, Relaxed).saturating_add(by);
        self.most.fetch_max(now, Relaxed);
    }

    /// Its name, its live bytes now and its most.
    pub fn held(&self) -> (&'static str, i64, i64) {
        use core::sync::atomic::Ordering::Relaxed;
        (self.name, self.live.load(Relaxed), self.most.load(Relaxed))
    }
}

fn signed(size: usize) -> i64 {
    i64::try_from(size).unwrap_or(i64::MAX)
}

// SAFETY: every call goes to `inner` with the caller's own arguments, so `inner`'s guarantees
// are the caller's (a block is given back to the allocator that made it, as `inner` is the same
// for every call); the counters move only after a call that succeeded, by the sizes it was
// asked for, and never touch the blocks.
unsafe impl<A: core::alloc::Allocator> core::alloc::Allocator for Tally<A> {
    fn allocate(&self, layout: Layout) -> Result<core::ptr::NonNull<[u8]>, core::alloc::AllocError> {
        let got = self.inner.allocate(layout)?;
        self.moved(signed(layout.size()));
        Ok(got)
    }

    unsafe fn deallocate(&self, ptr: core::ptr::NonNull<u8>, layout: Layout) {
        // SAFETY: the caller's contract for `deallocate`, passed on to the allocator that made
        // the block.
        unsafe { self.inner.deallocate(ptr, layout) };
        self.moved(-signed(layout.size()));
    }

    unsafe fn grow(
        &self,
        ptr: core::ptr::NonNull<u8>,
        old: Layout,
        new: Layout,
    ) -> Result<core::ptr::NonNull<[u8]>, core::alloc::AllocError> {
        // SAFETY: the caller's contract for `grow`, passed on.
        let got = unsafe { self.inner.grow(ptr, old, new) }?;
        self.moved(signed(new.size()) - signed(old.size()));
        Ok(got)
    }

    unsafe fn grow_zeroed(
        &self,
        ptr: core::ptr::NonNull<u8>,
        old: Layout,
        new: Layout,
    ) -> Result<core::ptr::NonNull<[u8]>, core::alloc::AllocError> {
        // SAFETY: the caller's contract for `grow_zeroed`, passed on.
        let got = unsafe { self.inner.grow_zeroed(ptr, old, new) }?;
        self.moved(signed(new.size()) - signed(old.size()));
        Ok(got)
    }

    unsafe fn shrink(
        &self,
        ptr: core::ptr::NonNull<u8>,
        old: Layout,
        new: Layout,
    ) -> Result<core::ptr::NonNull<[u8]>, core::alloc::AllocError> {
        // SAFETY: the caller's contract for `shrink`, passed on.
        let got = unsafe { self.inner.shrink(ptr, old, new) }?;
        self.moved(signed(new.size()) - signed(old.size()));
        Ok(got)
    }
}

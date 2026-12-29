//! `core::ffi::VaList` as each target lays it out (library/core/src/ffi/va_list.rs), and how its
//! LIR is made: by a C-variadic definition for its `...` parameter ([`start_pointer`], [`start_sysv64`]) and by
//! `va_arg`, which reads the next argument ([`Form::next`]). One home for both walks (walk.rs and
//! blaze-body-build).
//!
//! - One pointer (Apple arm64, wasm): the next argument, each in an 8-byte slot.
//! - System V x86-64 (AMD64 psABI 3.5.7, "The Variable Argument List"): 24 bytes, `gp_offset:
//!   i32`, `fp_offset: i32`, `overflow_arg_area` and `reg_save_area`. The definition saves its
//!   argument registers in its frame, and an argument is read from there while its class has
//!   registers left, then from the caller's stacked arguments.
//!
//! Linux AAPCS64's (32 bytes) is not built.

use core::alloc::Allocator;

use blaze_lir::{
    Builder, Flags, IntCond, Op, Ty, Value,
    builder::{MemAttrs, Param, Variadic},
    func::Conv,
};

use crate::layout::{Layout, Prim};

/// Where System V's `VaList` holds each part.
const GP_OFFSET: i32 = 0;
const FP_OFFSET: i32 = 4;
const OVERFLOW: i32 = 8;
const SAVE: i32 = 16;
/// The save area's general registers end, and its vector ones start, here.
const GP_END: u32 = 48;
/// Its vector registers end here.
const FP_END: u32 = 176;

/// A target's `VaList`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Form {
    /// One pointer to the next argument.
    Pointer,
    /// System V x86-64's 24 bytes.
    SysV64,
}

impl Form {
    /// The form `layout`, a `VaList`'s, has; `None` for one no target built here has.
    pub fn of(layout: &Layout) -> Option<Form> {
        match (layout.size, layout.align, layout.scalar.map(|s| s.prim)) {
            (8, 3, Some(Prim::Ptr)) => Some(Form::Pointer),
            (24, 3, None) => Some(Form::SysV64),
            _ => None,
        }
    }
}

/// Emits intrinsic `name` of no arguments and one result of `ty`.
fn said<A: Allocator + Clone, S: blaze_lir::Sink>(b: &mut Builder<A, S>, name: &str, ty: Ty) -> Value {
    let sig = b.sig(Conv::C, Variadic::No, &[], &[Param::of(ty)]);
    let row = b.intrinsic(name, sig);
    b.target_intrinsic(row, &[])
}

/// A C-variadic definition's `VaList` of form [`Form::Pointer`]: the address of its first
/// unnamed argument.
pub fn start_pointer<A: Allocator + Clone, S: blaze_lir::Sink>(b: &mut Builder<A, S>) -> Value {
    said(b, "blaze.va_start", Ty::PTR)
}

/// Writes a C-variadic definition's `VaList` of form [`Form::SysV64`] at `at + off`: every
/// write of it is a store here, and the emitter answers only what the frame alone knows
/// (blaze-emit sota/x86_64.rs).
pub fn start_sysv64<A: Allocator + Clone, S: blaze_lir::Sink>(b: &mut Builder<A, S>, at: Value, off: i32) {
    // Both offsets, `fp_offset` the high half: the two `i32`s, little-endian.
    let offsets = said(b, "blaze.va_offsets", Ty::I64);
    let stacked = said(b, "blaze.va_start", Ty::PTR);
    let save = said(b, "blaze.va_save", Ty::PTR);
    for (value, part) in [(offsets, GP_OFFSET), (stacked, OVERFLOW), (save, SAVE)] {
        b.store(Flags::NONE, value, at, off + part, MemAttrs::aligned(3));
    }
}

/// `cursor` rounded up to 16 when the argument is `size` 16.
fn aligned<A: Allocator + Clone, S: blaze_lir::Sink>(b: &mut Builder<A, S>, cursor: Value, size: u64) -> Value {
    if size != 16 {
        return cursor;
    }
    let addr = b.convert(Op::Expose, Flags::NONE, Ty::I64, cursor);
    let fifteen = b.iconst(Ty::I64, 15);
    let mask = b.iconst(Ty::I64, u128::from(!15u64));
    let bumped = b.binary(Op::Add, Flags::NONE, addr, fifteen);
    let addr = b.binary(Op::And, Flags::NONE, bumped, mask);
    b.convert(Op::FromExposed, Flags::NONE, Ty::PTR, addr)
}

/// `cursor` past an argument of `size`, in 8-byte slots.
fn past<A: Allocator + Clone, S: blaze_lir::Sink>(b: &mut Builder<A, S>, cursor: Value, size: u64) -> Value {
    let step = b.iconst(Ty::I64, if size == 16 { 16 } else { 8 });
    b.ptr_add(Flags::NONE, cursor, step)
}

impl Form {
    /// `va_arg::<T>(ap)` of `T` a scalar of `prim` (LIR type `ty`, log2 alignment `align`):
    /// the next argument of the `VaList` at `ap`, which moves past it.
    pub fn next<A: Allocator + Clone, S: blaze_lir::Sink>(self, b: &mut Builder<A, S>, ap: Value, prim: Prim, ty: Ty, align: u8) -> Value {
        let size = prim.size();
        if self == Form::Pointer {
            let cursor = b.load(Ty::PTR, Flags::NONE, ap, 0, MemAttrs::aligned(3));
            let cursor = aligned(b, cursor, size);
            let next = past(b, cursor, size);
            b.store(Flags::NONE, next, ap, 0, MemAttrs::aligned(3));
            return b.load(ty, Flags::NONE, cursor, 0, MemAttrs::aligned(align));
        }
        // The registers of its class: where the `VaList` counts them, the bytes the argument
        // takes, and the offset past which too few are left (a 128-bit integer is in two
        // general registers or in none).
        let (counter, taken, end) = match prim {
            Prim::F64 | Prim::F128 => (FP_OFFSET, 16, FP_END),
            _ if size == 16 => (GP_OFFSET, 16, GP_END - 8),
            _ => (GP_OFFSET, 8, GP_END),
        };
        let offset = b.load(Ty::I32, Flags::NONE, ap, counter, MemAttrs::aligned(2));
        let end = b.iconst(Ty::I32, u128::from(end));
        let held = b.icmp(IntCond::Ult, offset, end);
        let save = b.load(Ty::PTR, Flags::NONE, ap, SAVE, MemAttrs::aligned(3));
        let wide = b.convert(Op::Zext, Flags::NONE, Ty::I64, offset);
        let in_save = b.ptr_add(Flags::NONE, save, wide);
        let overflow = b.load(Ty::PTR, Flags::NONE, ap, OVERFLOW, MemAttrs::aligned(3));
        let stacked = aligned(b, overflow, size);
        let taken = b.iconst(Ty::I32, taken);
        let offset_past = b.binary(Op::Add, Flags::NONE, offset, taken);
        let overflow_past = past(b, stacked, size);
        let offset = b.select(Flags::NONE, held, offset_past, offset);
        let overflow = b.select(Flags::NONE, held, overflow, overflow_past);
        b.store(Flags::NONE, offset, ap, counter, MemAttrs::aligned(2));
        b.store(Flags::NONE, overflow, ap, OVERFLOW, MemAttrs::aligned(3));
        let at = b.select(Flags::NONE, held, in_save, stacked);
        // The save area's general registers are 8 bytes apart, so a 128-bit integer there is
        // aligned to no more.
        b.load(ty, Flags::NONE, at, 0, MemAttrs::aligned(align.min(3)))
    }
}

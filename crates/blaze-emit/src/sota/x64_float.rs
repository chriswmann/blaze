//! The x86-64 selector's scalar float operations of more than one instruction: rounding to an
//! integral value, conversion to an integer (saturating, Rust's `as`), and the two-operand
//! operations IEEE 754 gives NaN and signed-zero rules `minsd`/`maxsd` do not have.
//!
//! Each takes its operands in any XMM register and leaves its result in [`XMM14`] (a float) or
//! [`R10`] (an integer), writing no register but the selector's four scratch ones: `xmm14`,
//! `xmm15`, `r10`, `r11`. Instructions are the base set's (SSE2); [`round`] takes SSE4.1's one
//! instruction where the machine or the function has it.
//!
//! From the Intel SDM, vol. 2:
//!
//! - `cvttsd2si r64`: truncated; "if a converted result ... is larger than the maximum signed
//!   doubleword/quadword integer" or the source is a NaN, "the indefinite integer value"
//!   (`1 << 63`) is returned. `cvtsd2si` rounds by MXCSR, which a Rust program leaves at
//!   round-to-nearest-even (Rust Reference, "Behavior considered undefined": changing it is UB);
//! - `ucomisd a, b`: CF is 1 where `a < b` or unordered, ZF where equal or unordered, PF where
//!   unordered;
//! - `minsd a, b` / `maxsd a, b`: "if a value in the second operand is an SNaN or QNaN", or in
//!   either, or both are zeros, `b` is returned.

use core::alloc::Allocator;

use blaze_lir::Op;
use blaze_own::Vec;

use super::enc_x64::{self as x64, Cc, R10, R11, RAX, RDX, XReg};
use super::x86_64::patch_rel32;

const XMM14: XReg = 14;
const XMM15: XReg = 15;

/// `f64`'s or `f32`'s constants as bits.
#[derive(Clone, Copy)]
struct Bits {
    sign: u64,
    /// The first magnitude with no fraction bits: `2^52`, `2^23`.
    whole: u64,
    /// The largest value below one half.
    below_half: u64,
    /// The exponent's bias, and its field's place.
    bias: u32,
    mantissa: u32,
}

impl Bits {
    const fn of(double: bool) -> Bits {
        if double {
            Bits { sign: 1 << 63, whole: (1023 + 52) << 52, below_half: 0x3FDF_FFFF_FFFF_FFFF, bias: 1023, mantissa: 52 }
        } else {
            Bits { sign: 1 << 31, whole: (127 + 23) << 23, below_half: 0x3EFF_FFFF, bias: 127, mantissa: 23 }
        }
    }

    /// The bits of `2^exp`.
    const fn power(self, exp: u32) -> u64 {
        ((self.bias + exp) as u64) << self.mantissa
    }
}

fn land<A: Allocator>(buf: &mut Vec<u8, A>, jump: usize) {
    let here = buf.len();
    patch_rel32(buf, jump, here);
}

fn constant<A: Allocator>(buf: &mut Vec<u8, A>, double: bool, xmm: XReg, bits: u64) {
    x64::mov_imm64(buf, R11, bits);
    x64::mov_gpr_to_xmm(buf, double, xmm, R11);
}

fn copy<A: Allocator>(buf: &mut Vec<u8, A>, double: bool, to: XReg, from: XReg) {
    if to != from {
        x64::movfp_rr(buf, double, to, from);
    }
}

/// `xmm14 = |vs|`.
pub(super) fn abs<A: Allocator>(buf: &mut Vec<u8, A>, double: bool, vs: XReg) {
    copy(buf, double, XMM14, vs);
    constant(buf, double, XMM15, Bits::of(double).sign - 1);
    x64::vec_fp_bin(buf, double, 0x54, XMM14, XMM15);
}

/// `xmm14 =` the magnitude of `va` with the sign of `vb`.
pub(super) fn copysign<A: Allocator>(buf: &mut Vec<u8, A>, double: bool, va: XReg, vb: XReg) {
    let top = if double { 63 } else { 31 };
    x64::mov_xmm_to_gpr(buf, double, R10, va);
    x64::mov_xmm_to_gpr(buf, double, R11, vb);
    x64::shift_ri(buf, double, 4, R10, 1);
    x64::shift_ri(buf, double, 5, R10, 1);
    x64::shift_ri(buf, double, 5, R11, top);
    x64::shift_ri(buf, double, 4, R11, top);
    x64::alu_rr(buf, double, 0x09, R10, R11);
    x64::mov_gpr_to_xmm(buf, double, XMM14, R10);
}

/// `xmm14 =` `vs` rounded to an integral value: `Floor`, `Ceil`, `Ftrunc`, `Nearest` (ties to
/// even) or `Fround` (ties away from zero). The sign is `vs`'s, of a zero result too.
pub(super) fn round<A: Allocator>(buf: &mut Vec<u8, A>, op: Op, double: bool, sse41: bool, vs: XReg) {
    let bits = Bits::of(double);
    // SSE4.1 has no ties-away mode. In the others bit 3 keeps the inexact flag clear.
    let mode = match op {
        Op::Nearest => Some(8),
        Op::Floor => Some(9),
        Op::Ceil => Some(10),
        Op::Ftrunc => Some(11),
        _ => None,
    };
    if let (true, Some(mode)) = (sse41, mode) {
        x64::sse_0f3a(buf, if double { 0x0b } else { 0x0a }, XMM14, vs, mode);
        return;
    }
    // A magnitude of `2^52` up has no fraction, and a NaN's bits are past it: `vs` itself.
    copy(buf, double, XMM14, vs);
    x64::mov_xmm_to_gpr(buf, double, R10, vs);
    x64::shift_ri(buf, double, 4, R10, 1);
    x64::shift_ri(buf, double, 5, R10, 1);
    x64::mov_imm64(buf, R11, bits.whole);
    x64::alu_rr(buf, true, 0x39, R10, R11);
    let done = x64::jcc_rel32(buf, Cc::Ae);
    // Below that the integral value fits a signed 64-bit integer.
    match op {
        Op::Nearest => x64::cvts2si(buf, double, false, true, R10, XMM14),
        Op::Fround => {
            // The largest value below a half added, away from zero, then truncated: a half
            // reaches the next integer, and nothing below one does (adding a half itself
            // rounds `0.49999999999999994` up to 1).
            x64::mov_xmm_to_gpr(buf, double, R10, XMM14);
            let top = if double { 63 } else { 31 };
            x64::shift_ri(buf, double, 5, R10, top);
            x64::shift_ri(buf, double, 4, R10, top);
            x64::mov_imm64(buf, R11, bits.below_half);
            x64::alu_rr(buf, true, 0x09, R10, R11);
            x64::mov_gpr_to_xmm(buf, double, XMM15, R10);
            x64::fp_bin(buf, double, 0x58, XMM15, XMM14);
            x64::cvts2si(buf, double, true, true, R10, XMM15);
        }
        _ => x64::cvts2si(buf, double, true, true, R10, XMM14),
    }
    x64::cvtsi2s(buf, double, XMM15, R10);
    if matches!(op, Op::Floor | Op::Ceil) {
        // Truncation went the wrong way: up for a negative (floor), down for a positive (ceil).
        x64::ucomis(buf, double, XMM15, XMM14);
        let right = x64::jcc_rel32(buf, if op == Op::Floor { Cc::Be } else { Cc::Ae });
        x64::alu_ri(buf, true, if op == Op::Floor { 5 } else { 0 }, R10, 1);
        x64::cvtsi2s(buf, double, XMM15, R10);
        land(buf, right);
    }
    // The operand's sign, which an integer zero has lost.
    let top = if double { 63 } else { 31 };
    x64::mov_xmm_to_gpr(buf, double, R10, XMM14);
    x64::shift_ri(buf, double, 5, R10, top);
    x64::shift_ri(buf, double, 4, R10, top);
    x64::mov_gpr_to_xmm(buf, double, XMM14, R10);
    x64::vec_fp_bin(buf, double, 0x56, XMM14, XMM15);
    land(buf, done);
}

/// `xmm14 =` the smaller (`FminNum`, `Fminimum`) or larger of `va` and `vb`. The `..Num` ones
/// give the other operand for a NaN, the others a NaN, and `-0.0` as smaller than `0.0`.
pub(super) fn min_max<A: Allocator>(buf: &mut Vec<u8, A>, op: Op, double: bool, va: XReg, vb: XReg) {
    let smaller = matches!(op, Op::FminNum | Op::Fminimum);
    let which = if smaller { 0x5d } else { 0x5f };
    copy(buf, double, XMM15, vb);
    copy(buf, double, XMM14, va);
    let mut ends = [None; 2];
    if matches!(op, Op::FminNum | Op::FmaxNum) {
        // `xmm15 = min(b, a)` is `a` for a NaN in `b`; for a NaN in `a` it stays `b`.
        x64::ucomis(buf, double, XMM14, XMM14);
        ends[0] = Some(x64::jcc_rel32(buf, Cc::P));
        x64::fp_bin(buf, double, which, XMM15, XMM14);
    } else {
        x64::ucomis(buf, double, XMM14, XMM15);
        let unordered = x64::jcc_rel32(buf, Cc::P);
        let differ = x64::jcc_rel32(buf, Cc::Ne);
        // Equal: the same bits, or the two zeros, whose signs are or'd (smaller) or and'd.
        x64::vec_fp_bin(buf, double, if smaller { 0x56 } else { 0x54 }, XMM15, XMM14);
        ends[0] = Some(x64::jmp_rel32(buf));
        land(buf, unordered);
        x64::fp_bin(buf, double, 0x58, XMM15, XMM14);
        ends[1] = Some(x64::jmp_rel32(buf));
        land(buf, differ);
        x64::fp_bin(buf, double, which, XMM15, XMM14);
    }
    for jump in ends.into_iter().flatten() {
        land(buf, jump);
    }
    x64::movfp_rr(buf, double, XMM14, XMM15);
}

/// `r10 =` `vs` as an integer of `bits` (at most 64), zero-extended: truncated, saturated at the
/// type's ends, 0 for a NaN.
pub(super) fn to_int<A: Allocator>(buf: &mut Vec<u8, A>, double: bool, signed: bool, bits: u32, vs: XReg) {
    let float = Bits::of(double);
    if !signed && bits == 64 {
        copy(buf, double, XMM14, vs);
        constant(buf, double, XMM15, float.power(63));
        x64::ucomis(buf, double, XMM14, XMM15);
        // Unordered is "below" too.
        let large = x64::jcc_rel32(buf, Cc::Ae);
        x64::cvts2si(buf, double, true, true, R10, XMM14);
        x64::mov_imm64(buf, R11, 0);
        x64::test_rr(buf, true, R10, R10);
        x64::cmovcc(buf, true, Cc::L, R10, R11);
        let done = x64::jmp_rel32(buf);
        land(buf, large);
        // `2^63` taken off first and put back; from `2^64` up that conversion is the
        // indefinite integer, whose sign says so.
        x64::fp_bin(buf, double, 0x5c, XMM14, XMM15);
        x64::cvts2si(buf, double, true, true, R10, XMM14);
        x64::mov_imm64(buf, R11, 1 << 63);
        x64::alu_rr(buf, true, 0x31, R10, R11);
        x64::mov_imm64(buf, R11, u64::MAX);
        x64::test_rr(buf, true, R10, R10);
        x64::cmovcc(buf, true, Cc::Ge, R10, R11);
        land(buf, done);
        return;
    }
    let (least, most, past) = match signed {
        true => ((u64::MAX) << (bits - 1), (1u64 << (bits - 1)) - 1, bits - 1),
        false => (0, (1u64 << bits) - 1, bits),
    };
    // The indefinite integer is the least of the 64-bit ones, so what is too small, and a NaN,
    // end at the type's least value here.
    x64::cvts2si(buf, double, true, true, R10, vs);
    x64::mov_imm64(buf, R11, least);
    x64::alu_rr(buf, true, 0x39, R10, R11);
    x64::cmovcc(buf, true, Cc::L, R10, R11);
    constant(buf, double, XMM15, float.power(past));
    x64::mov_imm64(buf, R11, most);
    x64::ucomis(buf, double, vs, XMM15);
    x64::cmovcc(buf, true, Cc::Ae, R10, R11);
    if signed {
        x64::mov_imm64(buf, R11, 0);
        x64::ucomis(buf, double, vs, vs);
        x64::cmovcc(buf, true, Cc::P, R10, R11);
    }
}

/// The part of a conversion to 128 bits decided without the routine: 0 for a NaN, the type's ends
/// for what is past them, in `rax:rdx`. It writes `xmm15` and `r11` too. The jumps returned are
/// taken when it is decided; the caller calls the routine where this ends, and lands them past it.
///
/// The routine is `libgcc_s`'s, not compiler_builtins': its answer for a value outside the type
/// is whatever its shifts leave (`__fixunsdfti(f64::MAX)` is 0).
pub(super) fn to_wide_ends<A: Allocator>(buf: &mut Vec<u8, A>, double: bool, signed: bool, vs: XReg) -> [usize; 3] {
    let float = Bits::of(double);
    let words = |buf: &mut Vec<u8, A>, low: u64, high: u64| {
        x64::mov_imm64(buf, RAX, low);
        x64::mov_imm64(buf, RDX, high);
    };
    words(buf, 0, 0);
    x64::ucomis(buf, double, vs, vs);
    let nan = x64::jcc_rel32(buf, Cc::P);
    // Ordered from here on.
    let (most, past) = if signed { (u64::MAX >> 1, 127) } else { (u64::MAX, 128) };
    words(buf, u64::MAX, most);
    // `2^128` as an `f32` is its infinity, the one value that is not below it.
    constant(buf, double, XMM15, float.power(past));
    x64::ucomis(buf, double, vs, XMM15);
    let above = x64::jcc_rel32(buf, Cc::Ae);
    let (least, floor) = if signed { (1 << 63, float.power(127) | float.sign) } else { (0, 0) };
    words(buf, 0, least);
    constant(buf, double, XMM15, floor);
    x64::ucomis(buf, double, vs, XMM15);
    let below = x64::jcc_rel32(buf, Cc::Be);
    [nan, above, below]
}

//! The x86-64 selector's `memcpy`, `memmove` and `memset`.
//!
//! `rep movsb` and `rep stosb` take tens of cycles to start (Intel's Optimization Reference Manual,
//! "Enhanced REP MOVSB and STOSB Operation": worse than vector moves for short lengths), and most
//! copies of a program are a few words. So: a short length is done by loads and stores that
//! overlap in the middle, a longer one by 16-byte steps, and a string instruction only from
//! [`STRING_LEAST`] bytes.
//!
//! Every routine writes only the selector's scratch registers (`r10`, `r11`, `xmm14`, `xmm15`)
//! and `rcx`, where it takes a run-time length: the caller saves that one.

use core::alloc::Allocator;

use blaze_own::Vec;

use super::enc_x64::{self as x64, Cc, R10, R11, RAX, RCX, RDI, RSI, XReg};
use super::x86_64::patch_rel32;

const XMM14: XReg = 14;
const XMM15: XReg = 15;

/// The longest constant length of a `memcpy` or `memset` written out in line: eight steps.
pub(super) const INLINE_MOST: u64 = 128;

/// The least run-time length a string instruction is started for.
const STRING_LEAST: i32 = 512;

/// `add`, `sub` and `cmp` of a register and an immediate ([`x64::alu_ri`]'s extension).
const ADD: u8 = 0;
const SUB: u8 = 5;
const CMP: u8 = 7;
/// `shr` ([`x64::shift_ri`]'s extension).
const SHR: u8 = 5;

/// Patches every forward jump of `jumps` to the end of `code`.
fn land<A: Allocator>(code: &mut Vec<u8, A>, jumps: &[usize]) {
    let here = code.len();
    for &at in jumps {
        patch_rel32(code, at, here);
    }
}

/// A backward jump on `cc` to the offset `to`.
fn back_to<A: Allocator>(code: &mut Vec<u8, A>, cc: Cc, to: usize) {
    let at = x64::jcc_rel32(code, cc);
    patch_rel32(code, at, to);
}

/// Copies the constant `len` bytes at `src` to `dst`, which do not overlap (`memcpy`), for a
/// length of 17 to [`INLINE_MOST`]: whole steps, the last one ending at the last byte.
pub(super) fn copy_const<A: Allocator>(code: &mut Vec<u8, A>, dst: XReg, src: XReg, len: i32) {
    let mut at = 0;
    while at < len {
        let from = at.min(len - 16);
        x64::movdqu_load(code, XMM14, src, from);
        x64::movdqu_store(code, XMM14, dst, from);
        at += 16;
    }
}

/// Copies `rcx` bytes from `r11` to `r10`. `overlap`: the two may share bytes (`memmove`).
pub(super) fn copy<A: Allocator>(code: &mut Vec<u8, A>, overlap: bool) {
    x64::alu_ri(code, true, CMP, RCX, 32);
    let long = x64::jcc_rel32(code, Cc::A);
    let mut done = [0; 6];

    // 4 to 32 bytes: the first and the last `width`, both read before either is written.
    for (width, slot) in [(16, 0), (8, 1), (4, 2)] {
        x64::alu_ri(code, true, CMP, RCX, width);
        let shorter = x64::jcc_rel32(code, Cc::B);
        let load = |code: &mut Vec<u8, A>, x: XReg, disp: i32| match width {
            16 => x64::movdqu_load(code, x, R11, disp),
            _ => x64::load_fp_disp(code, width == 8, x, R11, disp),
        };
        let store = |code: &mut Vec<u8, A>, x: XReg, disp: i32| match width {
            16 => x64::movdqu_store(code, x, R10, disp),
            _ => x64::store_fp_disp(code, width == 8, x, R10, disp),
        };
        load(code, XMM14, 0);
        x64::alu_rr(code, true, 0x01, R11, RCX);
        load(code, XMM15, -width);
        store(code, XMM14, 0);
        x64::alu_rr(code, true, 0x01, R10, RCX);
        store(code, XMM15, -width);
        done[slot] = x64::jmp_rel32(code);
        land(code, &[shorter]);
    }

    // 1 to 3 bytes: the first, the last (at `rcx`, less one) and the middle one (at half the
    // length), all read before any is written.
    x64::alu_ri(code, true, SUB, RCX, 1);
    done[3] = x64::jcc_rel32(code, Cc::B);
    x64::push_r64(code, RAX);
    x64::load_disp(code, 1, RAX, R11, 0);
    x64::mov_gpr_to_xmm(code, false, XMM14, RAX);
    x64::load_sib(code, 1, RAX, R11, RCX, 0);
    x64::mov_gpr_to_xmm(code, false, XMM15, RAX);
    x64::mov_rr(code, true, RAX, RCX);
    x64::alu_ri(code, true, ADD, RAX, 1);
    x64::shift_ri(code, true, SHR, RAX, 1);
    x64::load_sib(code, 1, R11, R11, RAX, 0);
    x64::store_sib(code, 1, R11, R10, RAX, 0);
    x64::mov_xmm_to_gpr(code, false, RAX, XMM15);
    x64::store_sib(code, 1, RAX, R10, RCX, 0);
    x64::mov_xmm_to_gpr(code, false, RAX, XMM14);
    x64::store_disp(code, 1, RAX, R10, 0);
    x64::pop_r64(code, RAX);
    done[4] = x64::jmp_rel32(code);

    land(code, &[long]);
    if overlap {
        // Forward while `dst - src` (unsigned) is at least the length: no byte is read after it
        // is written. Else from the end. (`pop` leaves the flags.)
        x64::push_r64(code, RAX);
        x64::mov_rr(code, true, RAX, R10);
        x64::alu_rr(code, true, 0x29, RAX, R11);
        x64::alu_rr(code, true, 0x39, RAX, RCX);
        x64::pop_r64(code, RAX);
        let forward = x64::jcc_rel32(code, Cc::Ae);
        // The first step is read before the loop writes over it, and written last.
        x64::movdqu_load(code, XMM15, R11, 0);
        x64::alu_rr(code, true, 0x01, R11, RCX);
        x64::alu_rr(code, true, 0x01, R10, RCX);
        let step = code.len();
        x64::movdqu_load(code, XMM14, R11, -16);
        x64::movdqu_store(code, XMM14, R10, -16);
        x64::alu_ri(code, true, SUB, R11, 16);
        x64::alu_ri(code, true, SUB, R10, 16);
        x64::alu_ri(code, true, SUB, RCX, 16);
        x64::alu_ri(code, true, CMP, RCX, 16);
        back_to(code, Cc::A, step);
        x64::alu_rr(code, true, 0x29, R10, RCX);
        x64::movdqu_store(code, XMM15, R10, 0);
        done[5] = x64::jmp_rel32(code);
        land(code, &[forward]);
    } else {
        x64::alu_ri(code, true, CMP, RCX, STRING_LEAST);
        let steps = x64::jcc_rel32(code, Cc::B);
        x64::push_r64(code, RDI);
        x64::push_r64(code, RSI);
        x64::mov_rr(code, true, RDI, R10);
        x64::mov_rr(code, true, RSI, R11);
        x64::rep_movsb(code);
        x64::pop_r64(code, RSI);
        x64::pop_r64(code, RDI);
        done[5] = x64::jmp_rel32(code);
        land(code, &[steps]);
    }
    // The last step is read before the loop writes over it, and written last.
    x64::alu_rr(code, true, 0x01, R11, RCX);
    x64::movdqu_load(code, XMM15, R11, -16);
    x64::alu_rr(code, true, 0x29, R11, RCX);
    let step = code.len();
    x64::movdqu_load(code, XMM14, R11, 0);
    x64::movdqu_store(code, XMM14, R10, 0);
    x64::alu_ri(code, true, ADD, R11, 16);
    x64::alu_ri(code, true, ADD, R10, 16);
    x64::alu_ri(code, true, SUB, RCX, 16);
    x64::alu_ri(code, true, CMP, RCX, 16);
    back_to(code, Cc::A, step);
    x64::alu_rr(code, true, 0x01, R10, RCX);
    x64::movdqu_store(code, XMM15, R10, -16);
    land(code, &done);
}

/// Makes the byte in `r11` (its upper bits any) eight times over in `r11`, and sixteen in
/// `xmm14`. `with` is written: a register the caller saved, or has yet to load.
fn spread<A: Allocator>(code: &mut Vec<u8, A>, with: XReg) {
    x64::movzx_b(code, R11, R11);
    x64::mov_imm64(code, with, 0x0101_0101_0101_0101);
    x64::imul_rr(code, true, R11, with);
    x64::mov_gpr_to_xmm(code, true, XMM14, R11);
    x64::punpcklqdq(code, XMM14, XMM14);
}

/// Fills the constant `len` bytes (at most [`INLINE_MOST`]) at `dst`, any register but `r11`,
/// with the constant `byte`.
pub(super) fn fill_const<A: Allocator>(code: &mut Vec<u8, A>, dst: XReg, byte: u8, len: i32) {
    if len == 0 {
        return;
    }
    x64::mov_imm64(code, R11, u64::from(byte) * 0x0101_0101_0101_0101);
    if len >= 16 {
        x64::mov_gpr_to_xmm(code, true, XMM14, R11);
        x64::punpcklqdq(code, XMM14, XMM14);
        let mut at = 0;
        while at < len {
            x64::movdqu_store(code, XMM14, dst, at.min(len - 16));
            at += 16;
        }
        return;
    }
    // The widest store that fits, and again at the end; three bytes are two and one.
    let (width, bytes) = match len {
        8.. => (8, 8),
        4.. => (4, 4),
        2.. => (2, 2),
        _ => (1, 1),
    };
    x64::store_disp(code, bytes, R11, dst, 0);
    if len > width {
        x64::store_disp(code, bytes, R11, dst, len - width);
    }
}

/// Fills the bytes at `r10` with the byte in `r11`, as many as `load_len` puts in `rcx` (called
/// once, after `rcx` was used for the byte).
pub(super) fn fill<A: Allocator>(code: &mut Vec<u8, A>, load_len: impl FnOnce(&mut Vec<u8, A>)) {
    spread(code, RCX);
    load_len(code);
    let mut done = [0; 4];
    x64::alu_ri(code, true, CMP, RCX, 16);
    let long = x64::jcc_rel32(code, Cc::Ae);
    for (width, bytes, slot) in [(8, 8, 0), (4, 4, 1)] {
        x64::alu_ri(code, true, CMP, RCX, width);
        let shorter = x64::jcc_rel32(code, Cc::B);
        x64::store_disp(code, bytes, R11, R10, 0);
        x64::alu_rr(code, true, 0x01, R10, RCX);
        x64::store_disp(code, bytes, R11, R10, -width);
        done[slot] = x64::jmp_rel32(code);
        land(code, &[shorter]);
    }
    // 1 to 3 bytes, a byte each from the last.
    x64::alu_ri(code, true, SUB, RCX, 1);
    done[2] = x64::jcc_rel32(code, Cc::B);
    let byte = code.len();
    x64::store_sib(code, 1, R11, R10, RCX, 0);
    x64::alu_ri(code, true, SUB, RCX, 1);
    back_to(code, Cc::Ae, byte);
    done[3] = x64::jmp_rel32(code);

    land(code, &[long]);
    x64::alu_ri(code, true, CMP, RCX, STRING_LEAST);
    let steps = x64::jcc_rel32(code, Cc::B);
    x64::push_r64(code, RDI);
    x64::push_r64(code, RAX);
    x64::mov_rr(code, true, RDI, R10);
    x64::mov_rr(code, true, RAX, R11);
    x64::rep_stosb(code);
    x64::pop_r64(code, RAX);
    x64::pop_r64(code, RDI);
    let filled = x64::jmp_rel32(code);
    land(code, &[steps]);
    // Steps from the start, and one ending at the last byte.
    x64::alu_rr(code, true, 0x01, R10, RCX);
    x64::movdqu_store(code, XMM14, R10, -16);
    x64::alu_rr(code, true, 0x29, R10, RCX);
    let step = code.len();
    x64::movdqu_store(code, XMM14, R10, 0);
    x64::alu_ri(code, true, ADD, R10, 16);
    x64::alu_ri(code, true, SUB, RCX, 16);
    x64::alu_ri(code, true, CMP, RCX, 16);
    back_to(code, Cc::Ae, step);
    land(code, &done);
    land(code, &[filled]);
}

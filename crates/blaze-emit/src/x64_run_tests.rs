//! x86-64 code run on an x86-64 host (docs/v2/plan/design/x86-64.md): Sota's x86-64 selector's
//! machine code mapped and called, so what it does is seen, not read off its bytes.

use blaze_text::{Writes, show_with};
use blaze_own::Alloc;

/// The tests' allocator (blaze-own's testing heap).
pub(crate) type A = Alloc<'static>;

pub(crate) fn heap() -> A {
    blaze_own::testing::heap().alloc()
}

use blaze_inproc::exec::Executable;
use blaze_lir::{
    Builder, Flags, Full, IntCond, Op, Ty,
    builder::{AsmOperand, AsmPiece, MemAttrs, Param, RegKind, Variadic},
    func::{AsmOperandKind, AsmRec, BlockKind, Conv, Func},
};
use blaze_tier::{Arch, Machine, Names, Os, Tier};

use crate::{Named, Outside, RoutinePlaces, Sota};

/// No reference: the test functions name nothing outside themselves.
struct NoNames;

impl Names for NoNames {
    fn name(&self, _: Outside) -> Option<Named<'_>> {
        None
    }

    fn routines(&self) -> RoutinePlaces {
        RoutinePlaces::NONE
    }
}

pub(crate) const X86_64_LINUX: Machine = Machine { arch: Arch::X86_64, os: Os::Linux, features: 0 };

/// `f(dst, src_or_byte, len) -> ptr`: `op` (memcpy or memset) of `len` bytes, then `dst` returned,
/// so a value held in `rdi` across the operation is seen to survive it.
fn bulk_then_dst(op: Op) -> Func<A> {
    let mut b = Builder::<A, Full>::new_in(64, heap());
    let second = if op == Op::Memset { Ty::I8 } else { Ty::PTR };
    let sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::PTR), Param::of(second), Param::of(Ty::I64)], &[Param::of(Ty::PTR)]);
    b.set_signature(sig);
    let entry = b.create_block(BlockKind::Normal);
    b.begin(entry);
    let (dst, src, len) = (b.param(Ty::PTR), b.param(second), b.param(Ty::I64));
    b.bulk(op, Flags::NONE, dst, src, len, MemAttrs::default());
    b.ret(&[dst]);
    b.finish_checked().expect("builds")
}

fn placed(func: &Func<A>) -> Executable {
    placed_on(func, X86_64_LINUX)
}

fn call3(exec: &Executable, a: u64, b: u64, c: u64) -> u64 {
    // SAFETY: the code is an emitted System V function of three integer parameters and one
    // integer return, mapped executable for as long as `exec` lives, naming nothing outside.
    let f = unsafe { core::mem::transmute::<usize, extern "C" fn(u64, u64, u64) -> u64>(exec.code_address() as usize) };
    f(a, b, c)
}

/// The lengths the bulk operations are run at: every one to past 128, where each way of copying
/// hands over to the next, and those around the string instructions' least.
fn bulk_lengths() -> impl Iterator<Item = usize> {
    (0..=150).chain(500..=530).chain([1000, 4096])
}

/// [`bulk_then_dst`] of the constant `len` bytes (and, for a fill, the constant `byte`).
fn bulk_const_then_dst(op: Op, byte: Option<u8>, len: usize) -> Func<A> {
    let mut b = Builder::<A, Full>::new_in(64, heap());
    let second = if op == Op::Memset { Ty::I8 } else { Ty::PTR };
    let sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::PTR), Param::of(second)], &[Param::of(Ty::PTR)]);
    b.set_signature(sig);
    let entry = b.create_block(BlockKind::Normal);
    b.begin(entry);
    let (dst, given) = (b.param(Ty::PTR), b.param(second));
    let src = match byte {
        Some(byte) => b.iconst(Ty::I8, u128::from(byte)),
        None => given,
    };
    let len = b.iconst(Ty::I64, len as u128);
    b.bulk(op, Flags::NONE, dst, src, len, MemAttrs::default());
    b.ret(&[dst]);
    b.finish_checked().expect("builds")
}

/// `memcpy`, `memmove` and `memset` of each constant length write what those of a run-time length
/// do, and nothing past it; a `memmove` onto itself shifted by one, both ways.
#[test]
fn bulk_operations_of_a_constant_length_write_exactly_their_bytes() {
    let src: [u8; 160] = core::array::from_fn(|i| (i as u8).wrapping_mul(7).wrapping_add(1));
    for len in 0..=150usize {
        let shown = || show_with(|o| _ = o.str("len ").int(len));
        for op in [Op::Memcpy, Op::Memmove] {
            let exec = placed(&bulk_const_then_dst(op, None, len));
            let (mut got, mut want) = ([0xEEu8; 160], [0xEEu8; 160]);
            want[..len].copy_from_slice(&src[..len]);
            let r = call3(&exec, got.as_mut_ptr() as u64, src.as_ptr() as u64, 0);
            bstd::test::assert_eq!((r, got), (got.as_ptr() as u64, want), shown());
            if op == Op::Memmove {
                for (from, to) in [(3, 4), (4, 3)] {
                    let (mut got, mut want) = (src, src);
                    want.copy_within(from..from + len, to);
                    let base = got.as_mut_ptr() as u64;
                    call3(&exec, base + to as u64, base + from as u64, 0);
                    bstd::test::assert_eq!(got, want, shown());
                }
            }
        }
        for byte in [Some(0), Some(0xA5), None] {
            let exec = placed(&bulk_const_then_dst(Op::Memset, byte, len));
            let (mut got, mut want) = ([0x11u8; 160], [0x11u8; 160]);
            want[..len].fill(byte.unwrap_or(0x3C));
            call3(&exec, got.as_mut_ptr() as u64, 0x3C, 0);
            bstd::test::assert_eq!(got, want, shown());
        }
    }
}

/// `memcpy` copies exactly `len` bytes for each of [`bulk_lengths`] (the bytes past them untouched),
/// and `dst`, held across it, is returned unchanged.
#[test]
fn memcpy_copies_exactly_its_bytes() {
    let exec = placed(&bulk_then_dst(Op::Memcpy));
    let src: [u8; 4200] = core::array::from_fn(|i| (i as u8).wrapping_mul(7).wrapping_add(1));
    for len in bulk_lengths() {
        let mut dst = [0xEEu8; 4200];
        let got = call3(&exec, dst.as_mut_ptr() as u64, src.as_ptr() as u64, len as u64);
        bstd::test::assert_eq!(got, dst.as_ptr() as u64, show_with(|o| _ = o.str("dst survives the copy (len ").int(len).str(")")));
        bstd::test::assert_eq!(&dst[..len], &src[..len], show_with(|o| _ = o.str("the copied bytes (len ").int(len).str(")")));
        assert!(dst[len..].iter().all(|&b| b == 0xEE), "nothing past len {len} written");
    }
}

/// `memmove` of a run-time length matches `copy_within` for overlap in both directions and none,
/// each of [`bulk_lengths`] and shift 1..=20, the bytes outside untouched; `dst` survives.
#[test]
fn memmove_matches_copy_within_both_ways() {
    let exec = placed(&bulk_then_dst(Op::Memmove));
    for len in bulk_lengths() {
        for shift in 1..=20usize {
            for forward in [true, false] {
                let fresh: [u8; 4200] = core::array::from_fn(|i| i as u8);
                let (src_at, dst_at) = if forward { (20, 20 + shift) } else { (20 + shift, 20) };
                let mut want = fresh;
                want.copy_within(src_at..src_at + len, dst_at);
                let mut got = fresh;
                let base = got.as_mut_ptr() as u64;
                let r = call3(&exec, base + dst_at as u64, base + src_at as u64, len as u64);
                bstd::test::assert_eq!(r, base + dst_at as u64, show_with(|o| _ = o.str("dst survives (len ").int(len).str(", shift ").int(shift).str(")")));
                bstd::test::assert_eq!(got, want, show_with(|o| _ = o.str("len ").int(len).str(", shift ").int(shift).str(", dst ").str(if forward { "above" } else { "below" }).str(" src")));
            }
        }
    }
}

/// `f(x: ty) -> i64 = match x { cases[i] => 10 * (i + 1), _ => 99 }`, one block per arm.
fn switch_of(ty: Ty, cases: &[u128]) -> Func<A> {
    let mut b = Builder::<A, Full>::new_in(64, heap());
    let sig = b.sig(Conv::C, Variadic::No, &[Param::of(ty)], &[Param::of(Ty::I64)]);
    b.set_signature(sig);
    let entry = b.create_block(BlockKind::Normal);
    let mut arms = blaze_own::Vec::new_in(heap());
    for _ in cases {
        arms.push(b.create_block(BlockKind::Normal));
    }
    let default = b.create_block(BlockKind::Normal);
    b.begin(entry);
    let x = b.param(ty);
    let mut pairs: blaze_own::Vec<(u128, blaze_lir::builder::To<'_>), A> = blaze_own::Vec::new_in(heap());
    for (&v, &blk) in cases.iter().zip(arms.iter()) {
        pairs.push((v, (blk, &[][..])));
    }
    b.switch(x, (default, &[]), &pairs);
    for (i, &blk) in arms.iter().enumerate() {
        b.begin(blk);
        let r = b.iconst(Ty::I64, 10 * (i as u128 + 1));
        b.ret(&[r]);
    }
    b.begin(default);
    let r = b.iconst(Ty::I64, 99);
    b.ret(&[r]);
    b.finish_checked().expect("builds")
}

fn call1(exec: &Executable, a: u64) -> u64 {
    call3(exec, a, 0, 0)
}

/// A 64-bit switch takes each case, a value past 32 bits and a negative one included, and the
/// default otherwise; an 8-bit one compares only its byte, garbage above it ignored.
#[test]
fn switch_takes_its_case_or_the_default() {
    let neg = u128::from((-3i64).cast_unsigned());
    let exec = placed(&switch_of(Ty::I64, &[0, 5, 1 << 40, neg]));
    bstd::test::assert_eq!(call1(&exec, 0), 10);
    bstd::test::assert_eq!(call1(&exec, 5), 20);
    bstd::test::assert_eq!(call1(&exec, 1 << 40), 30);
    bstd::test::assert_eq!(call1(&exec, (-3i64).cast_unsigned()), 40);
    bstd::test::assert_eq!(call1(&exec, 6), 99);
    bstd::test::assert_eq!(call1(&exec, (1 << 40) + 1), 99);
    let byte = placed(&switch_of(Ty::I8, &[1, 200]));
    bstd::test::assert_eq!(call1(&byte, 0xDEAD_BE00 | 1), 10, "only the low byte is the value");
    bstd::test::assert_eq!(call1(&byte, 0xFF00 | 200), 20);
    bstd::test::assert_eq!(call1(&byte, 2), 99);
}

/// Two integer words, returned in `rax` and `rdx` (System V's two-eightbyte aggregate).
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Pair {
    a: u64,
    b: u64,
}

fn call3_pair(exec: &Executable, a: u64, b: u64, c: u64) -> Pair {
    // SAFETY: the code is an emitted System V function of three integer parameters and two
    // integer results (`rax`, `rdx`), mapped executable for as long as `exec` lives.
    let f = unsafe { core::mem::transmute::<usize, extern "C" fn(u64, u64, u64) -> Pair>(exec.code_address() as usize) };
    f(a, b, c)
}

/// `f(a: ty, b: ty) -> (ty, i1)`: overflow operation `op`, both members returned.
fn overflow_of(op: Op, ty: Ty) -> Func<A> {
    let mut b = Builder::<A, Full>::new_in(64, heap());
    let sig = b.sig(Conv::C, Variadic::No, &[Param::of(ty), Param::of(ty)], &[Param::of(ty), Param::of(Ty::I1)]);
    b.set_signature(sig);
    let entry = b.create_block(BlockKind::Normal);
    b.begin(entry);
    let (x, y) = (b.param(ty), b.param(ty));
    let both = b.overflow(op, x, y);
    let (r, o) = (b.project(both, 0), b.project(both, 1));
    b.ret(&[r, o]);
    b.finish_checked().expect("builds")
}

/// Every overflow operation at 8, 16, 32 and 64 bits gives `overflowing_*`'s result and flag,
/// for edge values and a spread of others, with garbage above a narrow operand ignored.
#[test]
fn overflow_ops_match_overflowing() {
    let ops = [Op::UaddOverflow, Op::SaddOverflow, Op::UsubOverflow, Op::SsubOverflow, Op::UmulOverflow, Op::SmulOverflow];
    let mut values = blaze_own::Vec::new_in(heap());
    values.extend_from_slice(&[0u64, 1, 2, 3, 0x7f, 0x80, 0xff, 0x7fff, 0x8000, 0xffff, 0x7fff_ffff, 0x8000_0000, 0xffff_ffff]);
    values.extend_from_slice(&[i64::MAX as u64, i64::MIN as u64, u64::MAX, u64::MAX - 1, 1 << 32, (1 << 32) + 1]);
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    for _ in 0..40 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        values.push(seed);
        values.push(seed >> (seed % 61));
    }
    for (ty, w) in [(Ty::I8, 8u32), (Ty::I16, 16), (Ty::I32, 32), (Ty::I64, 64)] {
        let mask = if w == 64 { u64::MAX } else { (1u64 << w) - 1 };
        let sext = |v: u64| ((v << (64 - w)) as i64) >> (64 - w);
        for op in ops {
            let exec = placed(&overflow_of(op, ty));
            for &x in values.iter() {
                for &y in values.iter() {
                    let (a, b) = (x & mask, y & mask);
                    let want = match op {
                        Op::UaddOverflow => {
                            let (r, o) = a.overflowing_add(b);
                            (r & mask, o || (w < 64 && a + b > mask))
                        }
                        Op::UsubOverflow => (a.wrapping_sub(b) & mask, a < b),
                        Op::UmulOverflow => {
                            let p = u128::from(a) * u128::from(b);
                            (p as u64 & mask, p > u128::from(mask))
                        }
                        _ => {
                            let (sa, sb) = (i128::from(sext(a)), i128::from(sext(b)));
                            let exact = match op {
                                Op::SaddOverflow => sa + sb,
                                Op::SsubOverflow => sa - sb,
                                _ => sa * sb,
                            };
                            let (lo, hi) = (-(1i128 << (w - 1)), (1i128 << (w - 1)) - 1);
                            (exact as u64 & mask, exact < lo || exact > hi)
                        }
                    };
                    // Garbage above a narrow operand's bits: the parameter's own width is the value.
                    let got = call3_pair(&exec, x | !mask & 0xA5A5_0000_0000_0000, y, 0);
                    bstd::test::assert_eq!((got.a, got.b), (want.0, u64::from(want.1)), show_with(|o| _ = o.str(op.name()).str(" i").int(w).str(" ").str("0x").hex(a).str(", ").str("0x").hex(b)));
                }
            }
        }
    }
}

/// `f(ptr, expected: ty, new: ty) -> (ty, i1)`: `cmpxchg`, both members returned.
fn cmpxchg_of(ty: Ty) -> Func<A> {
    let mut b = Builder::<A, Full>::new_in(64, heap());
    let sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::PTR), Param::of(ty), Param::of(ty)], &[Param::of(ty), Param::of(Ty::I1)]);
    b.set_signature(sig);
    let entry = b.create_block(BlockKind::Normal);
    b.begin(entry);
    let (p, e, n) = (b.param(Ty::PTR), b.param(ty), b.param(ty));
    let both = b.cmpxchg(Flags::NONE, p, e, n, MemAttrs::default());
    let (old, ok) = (b.project(both, 0), b.project(both, 1));
    b.ret(&[old, ok]);
    b.finish_checked().expect("builds")
}

/// `cmpxchg` at 8, 16, 32 and 64 bits swaps exactly when the memory equals the expected value,
/// gives the old value and the flag either way, and touches no byte past its own.
#[test]
fn cmpxchg_swaps_only_on_equal() {
    for (ty, bytes) in [(Ty::I8, 1usize), (Ty::I16, 2), (Ty::I32, 4), (Ty::I64, 8)] {
        let exec = placed(&cmpxchg_of(ty));
        let mask = if bytes == 8 { u64::MAX } else { (1u64 << (8 * bytes)) - 1 };
        let held = 0x1122_3344_5566_7788u64 & mask;
        for (expected, swaps) in [(held, true), (held ^ 1, false), (0, false)] {
            let mut mem = [0xEEu8; 24];
            mem[8..8 + bytes].copy_from_slice(&held.to_le_bytes()[..bytes]);
            let new = 0xCAFE_F00D_DEAD_BEEFu64 & mask;
            let got = call3_pair(&exec, mem[8..].as_mut_ptr() as u64, expected, new);
            bstd::test::assert_eq!(got, Pair { a: held, b: u64::from(swaps) }, show_with(|o| _ = o.str("i").int(8 * bytes).str(" expected ").str("0x").hex(expected)));
            let want = if swaps { new } else { held };
            bstd::test::assert_eq!(&mem[8..8 + bytes], &want.to_le_bytes()[..bytes], show_with(|o| _ = o.str("i").int(8 * bytes).str(" memory")));
            assert!(mem[..8].iter().chain(&mem[8 + bytes..]).all(|&b| b == 0xEE), "i{}: no byte outside written", 8 * bytes);
        }
    }
}

extern "C" fn pair_of(a: u64, b: u64) -> Pair {
    Pair { a: a.wrapping_mul(3), b: b ^ 0xFF }
}

/// `f(callee, a, b) = { let r = callee(a, b); (r.1 + a, r.0) }`: a call's two results read
/// from `rax`/`rdx` into their members, swapped on return (a parallel move), with `a` held
/// across the call.
#[test]
fn a_call_gives_two_results() {
    let mut b = Builder::<A, Full>::new_in(64, heap());
    let two = [Param::of(Ty::I64), Param::of(Ty::I64)];
    let callee_sig = b.sig(Conv::C, Variadic::No, &two, &two);
    let sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::PTR), Param::of(Ty::I64), Param::of(Ty::I64)], &two);
    b.set_signature(sig);
    let entry = b.create_block(BlockKind::Normal);
    b.begin(entry);
    let (f, x, y) = (b.param(Ty::PTR), b.param(Ty::I64), b.param(Ty::I64));
    let both = b.call_indirect(Flags::NONE, f, callee_sig, &[x, y]);
    let (r0, r1) = (b.project(both, 0), b.project(both, 1));
    let sum = b.binary(Op::Add, Flags::NONE, r1, x);
    b.ret(&[sum, r0]);
    let exec = placed(&b.finish_checked().expect("builds"));
    let got = call3_pair(&exec, pair_of as usize as u64, 7, 0x1234);
    bstd::test::assert_eq!(got, Pair { a: (0x1234 ^ 0xFF) + 7, b: 21 });
}

/// `r = p0; r = r * 31 + p_k` over the parameters in order: a value that tells their order.
fn fold_params(b: &mut Builder<A, Full>, ps: &[blaze_lir::Value]) -> blaze_lir::Value {
    let k31 = b.iconst(Ty::I64, 31);
    let mut r = ps[0];
    for &p in &ps[1..] {
        let m = b.binary(Op::Mul, Flags::NONE, r, k31);
        r = b.binary(Op::Add, Flags::NONE, m, p);
    }
    r
}

fn fold_u64(ps: &[u64]) -> u64 {
    ps[1..].iter().fold(ps[0], |r, &p| r.wrapping_mul(31).wrapping_add(p))
}

/// A definition of eight integer parameters reads the last two from above its return address,
/// in order, and a narrow stacked one by its own width.
#[test]
fn a_definition_reads_stacked_parameters() {
    let mut b = Builder::<A, Full>::new_in(64, heap());
    let mut tys = [Param::of(Ty::I64); 8];
    tys[7] = Param::of(Ty::I32);
    let sig = b.sig(Conv::C, Variadic::No, &tys, &[Param::of(Ty::I64)]);
    b.set_signature(sig);
    let entry = b.create_block(BlockKind::Normal);
    b.begin(entry);
    let mut ps = blaze_own::Vec::new_in(heap());
    for _ in 0..7 {
        ps.push(b.param(Ty::I64));
    }
    let last = b.param(Ty::I32);
    ps.push(b.convert(Op::Zext, Flags::NONE, Ty::I64, last));
    let r = fold_params(&mut b, &ps);
    b.ret(&[r]);
    let exec = placed(&b.finish_checked().expect("builds"));
    // SAFETY: an emitted System V function of eight integer parameters (the last `u32`) and one
    // integer result, mapped executable while `exec` lives.
    let f = unsafe {
        core::mem::transmute::<usize, extern "C" fn(u64, u64, u64, u64, u64, u64, u64, u32) -> u64>(exec.code_address() as usize)
    };
    let args = [3u64, 1, 4, 1, 5, 9, 2, 6];
    bstd::test::assert_eq!(f(3, 1, 4, 1, 5, 9, 2, 6), fold_u64(&args));
    bstd::test::assert_eq!(f(1 << 40, 0, 0, 0, 0, 0, 7, 0xFFFF_FFFF), fold_u64(&[1 << 40, 0, 0, 0, 0, 0, 7, 0xFFFF_FFFF]));
}

extern "C" fn eight(a: u64, b: u64, c: u64, d: u64, e: u64, f: u64, g: u64, h: u64) -> u64 {
    fold_u64(&[a, b, c, d, e, f, g, h])
}

extern "C" fn ten_doubles(a: f64, b: f64, c: f64, d: f64, e: f64, f: f64, g: f64, h: f64, i: f64, j: f64) -> f64 {
    [b, c, d, e, f, g, h, i, j].iter().fold(a, |r, &p| r * 3.0 + p)
}

/// A call of eight integer arguments writes the last two in its outgoing area, in order, and a
/// value held across it survives; ten doubles put two in the area the same way.
#[test]
fn a_call_writes_stacked_arguments() {
    let mut b = Builder::<A, Full>::new_in(64, heap());
    let callee_sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::I64); 8], &[Param::of(Ty::I64)]);
    let sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::PTR), Param::of(Ty::I64), Param::of(Ty::I64)], &[Param::of(Ty::I64)]);
    b.set_signature(sig);
    let entry = b.create_block(BlockKind::Normal);
    b.begin(entry);
    let (f, x, y) = (b.param(Ty::PTR), b.param(Ty::I64), b.param(Ty::I64));
    let args: [blaze_lir::Value; 8] = core::array::from_fn(|k| {
        let c = b.iconst(Ty::I64, k as u128 * 1000);
        b.binary(Op::Add, Flags::NONE, x, c)
    });
    let r = b.call_indirect(Flags::NONE, f, callee_sig, &args);
    let sum = b.binary(Op::Add, Flags::NONE, r, y);
    b.ret(&[sum]);
    let exec = placed(&b.finish_checked().expect("builds"));
    let got = call3(&exec, eight as usize as u64, 5, 1 << 50);
    let want: [u64; 8] = core::array::from_fn(|k| 5 + k as u64 * 1000);
    bstd::test::assert_eq!(got, fold_u64(&want).wrapping_add(1 << 50));

    let mut b = Builder::<A, Full>::new_in(64, heap());
    let callee_sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::F64); 10], &[Param::of(Ty::F64)]);
    let sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::PTR)], &[Param::of(Ty::F64)]);
    b.set_signature(sig);
    let entry = b.create_block(BlockKind::Normal);
    b.begin(entry);
    let f = b.param(Ty::PTR);
    let args: [blaze_lir::Value; 10] = core::array::from_fn(|k| b.fconst(Ty::F64, u128::from((k as f64 + 0.5).to_bits())));
    let r = b.call_indirect(Flags::NONE, f, callee_sig, &args);
    b.ret(&[r]);
    let exec = placed(&b.finish_checked().expect("builds"));
    // SAFETY: an emitted System V function of one pointer parameter and an `f64` result.
    let g = unsafe { core::mem::transmute::<usize, extern "C" fn(usize) -> f64>(exec.code_address() as usize) };
    let want = ten_doubles(0.5, 1.5, 2.5, 3.5, 4.5, 5.5, 6.5, 7.5, 8.5, 9.5);
    bstd::test::assert_eq!(g(ten_doubles as usize), want);
}

unsafe extern "C" {
    fn snprintf(buf: *mut u8, len: usize, fmt: *const u8, ...) -> i32;
}

/// A C-variadic call passes its `...` values as further arguments and the count of vector
/// registers in `al`: glibc's `snprintf` formats a double and an integer from them.
#[test]
fn a_variadic_call_formats() {
    let mut b = Builder::<A, Full>::new_in(64, heap());
    let fixed = [Param::of(Ty::PTR), Param::of(Ty::I64), Param::of(Ty::PTR)];
    let callee_sig = b.sig(Conv::C, Variadic::Yes, &fixed, &[Param::of(Ty::I32)]);
    let sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::PTR), Param::of(Ty::PTR), Param::of(Ty::PTR)], &[Param::of(Ty::I32)]);
    b.set_signature(sig);
    let entry = b.create_block(BlockKind::Normal);
    b.begin(entry);
    let (f, buf, fmt) = (b.param(Ty::PTR), b.param(Ty::PTR), b.param(Ty::PTR));
    let len = b.iconst(Ty::I64, 32);
    let d = b.fconst(Ty::F64, u128::from(1.5f64.to_bits()));
    let n = b.iconst(Ty::I64, 42);
    let r = b.call_indirect(Flags::NONE, f, callee_sig, &[buf, len, fmt, d, n]);
    b.ret(&[r]);
    let exec = placed(&b.finish_checked().expect("builds"));
    let mut out = [0u8; 32];
    let wrote = call3(&exec, snprintf as usize as u64, out.as_mut_ptr() as u64, c"%.1f %ld".as_ptr() as u64);
    bstd::test::assert_eq!(&out[..wrote as usize], b"1.5 42");
}

/// `f(ptr, v: ty) -> ty`: `atomic_rmw kind`, the old value returned.
fn rmw_of(kind: blaze_lir::AtomicRmw, ty: Ty) -> Func<A> {
    let mut b = Builder::<A, Full>::new_in(64, heap());
    let sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::PTR), Param::of(ty)], &[Param::of(ty)]);
    b.set_signature(sig);
    let entry = b.create_block(BlockKind::Normal);
    b.begin(entry);
    let (p, v) = (b.param(Ty::PTR), b.param(ty));
    let old = b.atomic_rmw(kind, Flags::NONE, p, v, MemAttrs::default());
    b.ret(&[old]);
    b.finish_checked().expect("builds")
}

/// Every `atomic_rmw` kind at 8, 16, 32 and 64 bits returns the old value and leaves what Rust's
/// own operation would, signed bounds compared signed, no byte past its own touched.
#[test]
fn atomic_rmw_matches_rust() {
    use blaze_lir::AtomicRmw as K;
    let values = [0u64, 1, 2, 0x7f, 0x80, 0xff, 0x7fff, 0x8000, 0xffff, 0x7fff_ffff, 0x8000_0000, 0xffff_ffff, i64::MAX as u64, i64::MIN as u64, u64::MAX, 0x0123_4567_89ab_cdef];
    for (ty, w) in [(Ty::I8, 8u32), (Ty::I16, 16), (Ty::I32, 32), (Ty::I64, 64)] {
        let bytes = (w / 8) as usize;
        let mask = if w == 64 { u64::MAX } else { (1u64 << w) - 1 };
        let sext = |v: u64| ((v << (64 - w)) as i64) >> (64 - w);
        for kind in K::ALL {
            let exec = placed(&rmw_of(kind, ty));
            for &x in &values {
                for &y in &values {
                    let (held, v) = (x & mask, y & mask);
                    let want = match kind {
                        K::Xchg => v,
                        K::Add => held.wrapping_add(v),
                        K::Sub => held.wrapping_sub(v),
                        K::And => held & v,
                        K::Nand => !(held & v),
                        K::Or => held | v,
                        K::Xor => held ^ v,
                        K::Max => if sext(held) >= sext(v) { held } else { v },
                        K::Min => if sext(held) <= sext(v) { held } else { v },
                        K::Umax => held.max(v),
                        K::Umin => held.min(v),
                    } & mask;
                    let mut mem = [0xEEu8; 24];
                    mem[8..8 + bytes].copy_from_slice(&held.to_le_bytes()[..bytes]);
                    let got = call3(&exec, mem[8..].as_mut_ptr() as u64, v, 0);
                    bstd::test::assert_eq!(got, held, show_with(|o| _ = o.str(kind.name()).str(" i").int(w).str(" ").str("0x").hex(held).str(" ").str("0x").hex(v).str(": the old value")));
                    bstd::test::assert_eq!(&mem[8..8 + bytes], &want.to_le_bytes()[..bytes], show_with(|o| _ = o.str(kind.name()).str(" i").int(w).str(" ").str("0x").hex(held).str(" ").str("0x").hex(v).str(": memory")));
                    assert!(mem[..8].iter().chain(&mem[8 + bytes..]).all(|&b| b == 0xEE), "{kind:?} i{w}: no byte outside");
                }
            }
        }
    }
}

/// `f(a, b) -> ty`: the two-operand operation `op` (`b` unused by a one-operand one).
fn binary_of(op: Op, ty: Ty) -> Func<A> {
    let mut b = Builder::<A, Full>::new_in(64, heap());
    let sig = b.sig(Conv::C, Variadic::No, &[Param::of(ty), Param::of(ty)], &[Param::of(ty)]);
    b.set_signature(sig);
    let entry = b.create_block(BlockKind::Normal);
    b.begin(entry);
    let (x, y) = (b.param(ty), b.param(ty));
    let r = match op {
        Op::Bitrev | Op::Bswap | Op::Clz | Op::Ctz | Op::Popcnt => b.unary(op, Flags::NONE, x),
        _ => b.binary(op, Flags::NONE, x, y),
    };
    b.ret(&[r]);
    b.finish_checked().expect("builds")
}

/// `bswap`, `clz`, `ctz`, `popcnt`, `rotl` and `rotr` at 8, 16, 32 and 64 bits match Rust's
/// `swap_bytes`, `leading_zeros`, `trailing_zeros`, `count_ones`, `rotate_left` and
/// `rotate_right` (a rotate's count taken modulo the width, as LIR's evaluator takes it): each
/// done at its own width, not the register's.
#[test]
fn bit_ops_below_32_bits_keep_their_width() {
    let values = [0u64, 1, 2, 0x0a0b, 0x7f, 0x80, 0xfe, 0xff, 0x7fff, 0x8000, 0xffff, 0x1234_5678, 0xffff_ffff, u64::MAX, 0x0123_4567_89ab_cdef];
    let counts = [0u64, 1, 3, 7, 8, 9, 15, 16, 17, 31, 33, 63, 64, 100];
    for (ty, w) in [(Ty::I8, 8u32), (Ty::I16, 16), (Ty::I32, 32), (Ty::I64, 64)] {
        let mask = if w == 64 { u64::MAX } else { (1u64 << w) - 1 };
        for op in [Op::Bswap, Op::Clz, Op::Ctz, Op::Popcnt, Op::Rotl, Op::Rotr, Op::Shl, Op::Lshr, Op::Ashr] {
            if op == Op::Bswap && w == 8 {
                continue;
            }
            let exec = placed(&binary_of(op, ty));
            let takes_a_count = matches!(op, Op::Rotl | Op::Rotr | Op::Shl | Op::Lshr | Op::Ashr);
            for &x in &values {
                for &n in if takes_a_count { &counts[..] } else { &counts[..1] } {
                    let (a, k) = (x & mask, (n & mask) % u64::from(w));
                    let want = match (op, w) {
                        (Op::Bswap, 16) => u64::from((a as u16).swap_bytes()),
                        (Op::Bswap, 32) => u64::from((a as u32).swap_bytes()),
                        (Op::Bswap, _) => a.swap_bytes(),
                        (Op::Clz, _) => u64::from(a.leading_zeros() - (64 - w)),
                        (Op::Ctz, _) if a == 0 => u64::from(w),
                        (Op::Ctz, _) => u64::from(a.trailing_zeros()),
                        (Op::Popcnt, _) => u64::from(a.count_ones()),
                        (Op::Rotl, _) if k == 0 => a,
                        (Op::Rotl, _) => ((a << k) | (a >> (u64::from(w) - k))) & mask,
                        (Op::Shl, _) => (a << k) & mask,
                        (Op::Lshr, _) => a >> k,
                        (Op::Ashr, _) => ((((a << (64 - w)) as i64) >> (64 - w) >> k) as u64) & mask,
                        (_, _) if k == 0 => a,
                        (_, _) => ((a >> k) | (a << (u64::from(w) - k))) & mask,
                    };
                    let got = call3(&exec, a, n & mask, 0) & mask;
                    bstd::test::assert_eq!(got, want, show_with(|o| _ = o.str(op.name()).str(" i").int(w).str(" 0x").hex(a).str(" by ").int(n & mask)));
                }
            }
        }
    }
}

/// `uadd_sat`, `usub_sat` and `bitrev` at 8, 16, 32 and 64 bits match Rust's `saturating_*`
/// and `reverse_bits`.
#[test]
fn saturating_and_bitrev_match_rust() {
    let values = [0u64, 1, 2, 0x7f, 0x80, 0xfe, 0xff, 0x7fff, 0xffff, 0xffff_fffe, 0xffff_ffff, u64::MAX - 1, u64::MAX, 0x0123_4567_89ab_cdef];
    for (ty, w) in [(Ty::I8, 8u32), (Ty::I16, 16), (Ty::I32, 32), (Ty::I64, 64)] {
        let mask = if w == 64 { u64::MAX } else { (1u64 << w) - 1 };
        for op in [Op::UaddSat, Op::UsubSat, Op::Bitrev] {
            let exec = placed(&binary_of(op, ty));
            for &x in &values {
                for &y in &values {
                    let (a, b) = (x & mask, y & mask);
                    let want = match op {
                        Op::UaddSat => a.saturating_add(b).min(mask),
                        Op::UsubSat => a.saturating_sub(b),
                        _ => a.reverse_bits() >> (64 - w),
                    };
                    bstd::test::assert_eq!(call3(&exec, a, b, 0), want, show_with(|o| _ = o.str(op.name()).str(" i").int(w).str(" ").str("0x").hex(a).str(" ").str("0x").hex(b)));
                }
            }
        }
    }
}

fn memcmp_of() -> Func<A> {
    let mut b = Builder::<A, Full>::new_in(64, heap());
    let sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::PTR), Param::of(Ty::PTR), Param::of(Ty::I64)], &[Param::of(Ty::I32)]);
    b.set_signature(sig);
    let entry = b.create_block(BlockKind::Normal);
    b.begin(entry);
    let (x, y, n) = (b.param(Ty::PTR), b.param(Ty::PTR), b.param(Ty::I64));
    let r = b.memcmp(x, y, n, MemAttrs::default());
    b.ret(&[r]);
    b.finish_checked().expect("builds")
}

/// `memcmp` orders as the slices do (unsigned bytes, first difference), zero when equal or of
/// length zero, for every length 0..=40 and a difference at each position.
#[test]
fn memcmp_orders_as_slices() {
    let exec = placed(&memcmp_of());
    for len in 0..=40usize {
        let whole: [u8; 40] = core::array::from_fn(|i| (i as u8).wrapping_mul(37));
        let (a, same) = (&whole[..len], whole);
        bstd::test::assert_eq!(call3(&exec, a.as_ptr() as u64, same.as_ptr() as u64, len as u64), 0, show_with(|o| _ = o.str("equal, len ").int(len)));
        for at in 0..len {
            for delta in [1u8, 0x80, 0xff] {
                let mut changed = whole;
                changed[at] = changed[at].wrapping_add(delta);
                let b = &changed[..len];
                let got = call3(&exec, a.as_ptr() as u64, b.as_ptr() as u64, len as u64) as u32 as i32;
                bstd::test::assert_eq!(got.signum(), a.cmp(&b) as i32, show_with(|o| _ = o.str("len ").int(len).str(", at ").int(at).str(", +").str("0x").hex(delta)));
            }
        }
    }
}

/// `f(a: *const i128, b: *const i128) -> i8 = (*a cond *b) as i8`, through a block edge that
/// swaps the two loaded values (each into the other's parameter) before comparing them the
/// other way round, so a swap that overwrote a home before reading it shows.
fn wide_icmp_of(cond: IntCond) -> Func<A> {
    let mut b = Builder::<A, Full>::new_in(64, heap());
    let sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::PTR), Param::of(Ty::PTR)], &[Param::of(Ty::I8)]);
    b.set_signature(sig);
    let entry = b.create_block(BlockKind::Normal);
    let next = b.create_block(BlockKind::Normal);
    b.begin(entry);
    let (pa, pb) = (b.param(Ty::PTR), b.param(Ty::PTR));
    let (x, y) = (b.load(Ty::I128, Flags::NONE, pa, 0, MemAttrs::default()), b.load(Ty::I128, Flags::NONE, pb, 0, MemAttrs::default()));
    b.jump((next, &[y, x]));
    b.begin(next);
    let (q, p) = (b.param(Ty::I128), b.param(Ty::I128));
    let c = b.icmp(cond, p, q);
    let r = b.convert(Op::Zext, Flags::NONE, Ty::I8, c);
    b.ret(&[r]);
    b.finish_checked().expect("builds")
}

/// Every `icmp` of two 128-bit integers, loaded from memory and passed over an edge that swaps
/// them, gives Rust's answer for words differing in either half and the sign.
#[test]
fn i128_compares_match_rust() {
    let values: [i128; 9] = [0, 1, -1, i128::MAX, i128::MIN, 1 << 64, (1 << 64) - 1, -(1 << 64), 0x1234_5678_9abc_def0_1122_3344_5566_7788];
    for cond in IntCond::ALL {
        let exec = placed(&wide_icmp_of(cond));
        for &a in &values {
            for &bv in &values {
                let want = match cond {
                    IntCond::Eq => a == bv,
                    IntCond::Ne => a != bv,
                    IntCond::Slt => a < bv,
                    IntCond::Sle => a <= bv,
                    IntCond::Sgt => a > bv,
                    IntCond::Sge => a >= bv,
                    IntCond::Ult => (a as u128) < (bv as u128),
                    IntCond::Ule => (a as u128) <= (bv as u128),
                    IntCond::Ugt => (a as u128) > (bv as u128),
                    IntCond::Uge => (a as u128) >= (bv as u128),
                };
                let got = call3(&exec, &a as *const i128 as u64, &bv as *const i128 as u64, 0);
                bstd::test::assert_eq!(got, u64::from(want), show_with(|o| _ = o.str(cond.name()).str(" ").str("0x").hex(a).str(" ").str("0x").hex(bv)));
            }
        }
    }
}

extern "C" fn wide_of(p: *const u64) -> u128 {
    // SAFETY: the test passes two readable words.
    let (lo, hi) = unsafe { (*p, *p.add(1)) };
    (u128::from(hi) << 64 | u128::from(lo)).wrapping_add(1)
}

/// A call returning a 128-bit integer (rax:rdx) into its home, stored to memory whole, and a
/// constant of both halves stored beside it.
#[test]
fn i128_call_result_and_constant_are_stored() {
    let mut b = Builder::<A, Full>::new_in(64, heap());
    let callee_sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::PTR)], &[Param::of(Ty::I128)]);
    let sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::PTR), Param::of(Ty::PTR), Param::of(Ty::PTR)], &[]);
    b.set_signature(sig);
    let entry = b.create_block(BlockKind::Normal);
    b.begin(entry);
    let (f, src, dst) = (b.param(Ty::PTR), b.param(Ty::PTR), b.param(Ty::PTR));
    let r = b.call_indirect(Flags::NONE, f, callee_sig, &[src]);
    b.store(Flags::NONE, r, dst, 0, MemAttrs::default());
    let k = b.iconst(Ty::I128, 0xfedc_ba98_7654_3210_0123_4567_89ab_cdef);
    b.store(Flags::NONE, k, dst, 16, MemAttrs::default());
    let small = b.iconst(Ty::I128, (-5i128).cast_unsigned());
    b.store(Flags::NONE, small, dst, 32, MemAttrs::default());
    b.ret(&[]);
    let exec = placed(&b.finish_checked().expect("builds"));
    let src = [u64::MAX, 7u64];
    let mut out = [0u128; 3];
    call3(&exec, wide_of as usize as u64, src.as_ptr() as u64, out.as_mut_ptr() as u64);
    bstd::test::assert_eq!(out, [(8u128 << 64), 0xfedc_ba98_7654_3210_0123_4567_89ab_cdef, (-5i128).cast_unsigned()]);
}

/// `f(a, b, out)`: `*out = sext(icmp eq (*a, *b))` of `<16 x i8>`, `_mm_cmpeq_epi8` as core
/// writes it.
fn cmpeq_sext() -> Func<A> {
    let v = Ty::vector(blaze_lir::Scalar::I8, 16).expect("a vector type");
    let mut b = Builder::<A, Full>::new_in(64, heap());
    let sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::PTR), Param::of(Ty::PTR), Param::of(Ty::PTR)], &[]);
    b.set_signature(sig);
    let entry = b.create_block(BlockKind::Normal);
    b.begin(entry);
    let (pa, pb, out) = (b.param(Ty::PTR), b.param(Ty::PTR), b.param(Ty::PTR));
    let (x, y) = (b.load(v, Flags::NONE, pa, 0, MemAttrs::default()), b.load(v, Flags::NONE, pb, 0, MemAttrs::default()));
    let m = b.icmp(IntCond::Eq, x, y);
    let s = b.convert(Op::Sext, Flags::NONE, v, m);
    b.store(Flags::NONE, s, out, 0, MemAttrs::default());
    b.ret(&[]);
    b.finish_checked().expect("builds")
}

/// A compare's mask widened back to its type is 0xFF where the bytes are equal and 0 elsewhere.
#[test]
fn a_compare_mask_sign_extends_to_its_lanes() {
    let exec = placed(&cmpeq_sext());
    let a: [u8; 16] = core::array::from_fn(|i| i as u8 * 3);
    let mut b = a;
    for i in [0usize, 5, 15] {
        b[i] ^= 0x40;
    }
    let mut out = [0x55u8; 16];
    call3(&exec, a.as_ptr() as u64, b.as_ptr() as u64, out.as_mut_ptr() as u64);
    let want: [u8; 16] = core::array::from_fn(|i| if a[i] == b[i] { 0xff } else { 0 });
    bstd::test::assert_eq!(out, want);
}

/// `f(p) -> i16 = bitmask(icmp ne (*p, splat 0))` of `<lanes x iK>` (128 bits).
fn bitmask_of(elem: blaze_lir::Scalar, lanes: u32) -> Func<A> {
    let v = Ty::vector(elem, lanes).expect("a vector type");
    let mut b = Builder::<A, Full>::new_in(64, heap());
    let sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::PTR)], &[Param::of(Ty::I16)]);
    b.set_signature(sig);
    let entry = b.create_block(BlockKind::Normal);
    b.begin(entry);
    let p = b.param(Ty::PTR);
    let x = b.load(v, Flags::NONE, p, 0, MemAttrs::default());
    let zero = b.iconst(v.lane(), 0);
    let z = b.convert(Op::Splat, Flags::NONE, v, zero);
    let m = b.icmp(IntCond::Ne, x, z);
    let r = b.convert(Op::Bitmask, Flags::NONE, Ty::I16, m);
    b.ret(&[r]);
    b.finish_checked().expect("builds")
}

/// `bitmask` sets bit `k` exactly when lane `k` is not zero, at 8-, 16- and 32-bit lanes (a
/// 64-bit lane compare needs SSE4.1's `pcmpeqq`, past the baseline machine these tests use).
#[test]
fn bitmask_gives_one_bit_a_lane() {
    use blaze_lir::Scalar;
    for (elem, lanes) in [(Scalar::I8, 16u32), (Scalar::I16, 8), (Scalar::I32, 4)] {
        let exec = placed(&bitmask_of(elem, lanes));
        let lane_bytes = 16 / lanes as usize;
        for pattern in [0u32, 1, 0b1010_0101, 0xffff, 0x8001, 0x7ffe, 0x1234] {
            let pattern = pattern & ((1u32 << lanes) - 1);
            let mut bytes = [0u8; 16];
            for k in 0..lanes as usize {
                if pattern & (1 << k) != 0 {
                    // One set byte anywhere in the lane makes it not zero.
                    bytes[k * lane_bytes + (k % lane_bytes)] = 0x10;
                }
            }
            let got = call1(&exec, bytes.as_ptr() as u64) as u32 & 0xffff;
            bstd::test::assert_eq!(got, pattern, show_with(|o| _ = o.int(lanes).str(" lanes, pattern ").str("0b").bin(pattern)));
        }
    }
}

/// `f(n, w: *mut u128, v: *mut u64)`: `n` rounds of `w = w + w` and `v[k] = v[k] + k` (sixteen of
/// them, each from `n`), every value a loop parameter and written out at the end.
/// Each round's new `v`s are made after the old `w` is dead, so they may be kept where it was
/// when the back edge writes the new `w` there.
fn wide_loop() -> Func<A> {
    const K: usize = 16;
    let mut b = Builder::<A, Full>::new_in(64, heap());
    let sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::I64), Param::of(Ty::PTR), Param::of(Ty::PTR)], &[]);
    b.set_signature(sig);
    let entry = b.create_block(BlockKind::Normal);
    let body = b.create_block(BlockKind::Normal);
    let done = b.create_block(BlockKind::Normal);
    b.begin(entry);
    let (n, pw, pv) = (b.param(Ty::I64), b.param(Ty::PTR), b.param(Ty::PTR));
    let w = b.load(Ty::I128, Flags::NONE, pw, 0, MemAttrs::default());
    // One starting value for all: the entry block leaves few homes to reuse before `w`'s.
    let mut args = [n; K + 2];
    args[1] = w;
    b.jump((body, &args));
    b.begin(body);
    let left = b.param(Ty::I64);
    let w = b.param(Ty::I128);
    let mut v = [left; K];
    for x in &mut v {
        *x = b.param(Ty::I64);
    }
    let one = b.iconst(Ty::I64, 1);
    let next_w = b.binary(Op::Add, Flags::NONE, w, w);
    let next_left = b.binary(Op::Sub, Flags::NONE, left, one);
    args[0] = next_left;
    args[1] = next_w;
    for k in 0..K {
        let kth = b.iconst(Ty::I64, k as u128);
        args[k + 2] = b.binary(Op::Add, Flags::NONE, v[k], kth);
    }
    let zero = b.iconst(Ty::I64, 0);
    let more = b.icmp(IntCond::Ne, next_left, zero);
    b.br(Flags::NONE, more, (body, &args), (done, &[]));
    b.begin(done);
    b.store(Flags::NONE, args[1], pw, 0, MemAttrs::default());
    for k in 0..K {
        b.store(Flags::NONE, args[k + 2], pv, 8 * k as i32, MemAttrs::default());
    }
    b.ret(&[]);
    b.finish_checked().expect("builds")
}

/// A loop's back edge that writes a 128-bit parameter's home while another argument is held in
/// that home (dead since the round's first use) moves both: `pack`'s loop in blaze-columns.
#[test]
fn a_back_edge_reads_a_wide_home_before_writing_it() {
    let exec = placed(&wide_loop());
    // SAFETY: an emitted System V function of a count and two pointers, no result.
    let f = unsafe { core::mem::transmute::<usize, extern "C" fn(u64, *mut u128, *mut u64)>(exec.code_address() as usize) };
    for rounds in 1..=5u64 {
        let first: u128 = 0x0123_4567_89ab_cdef_fedc_ba98_7654_3210;
        let mut w = first;
        let mut v = [0u64; 16];
        let mut want: [u64; 16] = core::array::from_fn(|_| rounds);
        for _ in 0..rounds {
            want = core::array::from_fn(|k| want[k] + k as u64);
        }
        f(rounds, &mut w, v.as_mut_ptr());
        bstd::test::assert_eq!((w, v), (first << rounds, want));
    }
}

/// `f(a: i128, b: i128, out)`: `out[k]` the `k`th of `ops` over `a` and `b`, passed in
/// rdi:rsi and rdx:rcx, the out pointer in r8.
fn wide_ops(ops: &[Op]) -> Func<A> {
    let mut b = Builder::<A, Full>::new_in(64, heap());
    let sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::I128), Param::of(Ty::I128), Param::of(Ty::PTR)], &[]);
    b.set_signature(sig);
    let entry = b.create_block(BlockKind::Normal);
    b.begin(entry);
    let (x, y, out) = (b.param(Ty::I128), b.param(Ty::I128), b.param(Ty::PTR));
    for (k, &op) in ops.iter().enumerate() {
        let r = b.binary(op, Flags::NONE, x, y);
        b.store(Flags::NONE, r, out, 16 * k as i32, MemAttrs::default());
    }
    b.ret(&[]);
    b.finish_checked().expect("builds")
}

/// 128-bit add, sub, and, or, xor, mul, min and max, and shifts and rotates by amounts across
/// the word boundary, match Rust's wrapping operations; the operands arrive in two register pairs.
#[test]
fn i128_arithmetic_matches_rust() {
    let ops = [Op::Add, Op::Sub, Op::And, Op::Or, Op::Xor, Op::Mul];
    let exec = placed(&wide_ops(&ops));
    let shifts = placed(&wide_ops(&[Op::Shl, Op::Lshr, Op::Ashr, Op::Rotl, Op::Rotr]));
    let ordered = placed(&wide_ops(&[Op::Umin, Op::Umax, Op::Smin, Op::Smax]));
    // SAFETY: emitted System V functions of two 128-bit integers and a pointer, no result.
    let f = unsafe { core::mem::transmute::<usize, extern "C" fn(u128, u128, *mut u128)>(exec.code_address() as usize) };
    let g = unsafe { core::mem::transmute::<usize, extern "C" fn(u128, u128, *mut u128)>(shifts.code_address() as usize) };
    let h = unsafe { core::mem::transmute::<usize, extern "C" fn(u128, u128, *mut u128)>(ordered.code_address() as usize) };
    let values: [u128; 8] = [0, 1, u128::MAX, 1 << 64, (1 << 64) - 1, 1 << 127, 0x0123_4567_89ab_cdef_fedc_ba98_7654_3210, 3];
    for &a in &values {
        for &bv in &values {
            let mut out = [0u128; 6];
            f(a, bv, out.as_mut_ptr());
            bstd::test::assert_eq!(out, [a.wrapping_add(bv), a.wrapping_sub(bv), a & bv, a | bv, a ^ bv, a.wrapping_mul(bv)], show_with(|o| _ = o.str("0x").hex(a).str(" ").str("0x").hex(bv)));
            let mut out = [0u128; 4];
            h(a, bv, out.as_mut_ptr());
            let (sa, sb) = (a.cast_signed(), bv.cast_signed());
            bstd::test::assert_eq!(out, [a.min(bv), a.max(bv), sa.min(sb).cast_unsigned(), sa.max(sb).cast_unsigned()], show_with(|o| _ = o.str("0x").hex(a).str(" ").str("0x").hex(bv)));
        }
        for n in [0u32, 1, 31, 63, 64, 65, 100, 127] {
            let mut out = [0u128; 5];
            g(a, u128::from(n), out.as_mut_ptr());
            bstd::test::assert_eq!(out, [a << n, a >> n, ((a as i128) >> n) as u128, a.rotate_left(n), a.rotate_right(n)], show_with(|o| _ = o.str("0x").hex(a).str(" by ").int(n)));
        }
    }
}

extern "C" fn wide_mix(a: u128, b: u128) -> u128 {
    a.wrapping_mul(3) ^ b
}

/// A call passing two 128-bit arguments in register pairs and taking a 128-bit result, then
/// the result truncated, and a narrow value sign- and zero-extended to 128 bits.
#[test]
fn i128_calls_extensions_and_truncation() {
    let mut b = Builder::<A, Full>::new_in(64, heap());
    let callee_sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::I128), Param::of(Ty::I128)], &[Param::of(Ty::I128)]);
    let sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::PTR), Param::of(Ty::I32), Param::of(Ty::PTR)], &[Param::of(Ty::I64)]);
    b.set_signature(sig);
    let entry = b.create_block(BlockKind::Normal);
    b.begin(entry);
    let (f, n, out) = (b.param(Ty::PTR), b.param(Ty::I32), b.param(Ty::PTR));
    let s = b.convert(Op::Sext, Flags::NONE, Ty::I128, n);
    let z = b.convert(Op::Zext, Flags::NONE, Ty::I128, n);
    b.store(Flags::NONE, s, out, 0, MemAttrs::default());
    b.store(Flags::NONE, z, out, 16, MemAttrs::default());
    let r = b.call_indirect(Flags::NONE, f, callee_sig, &[s, z]);
    b.store(Flags::NONE, r, out, 32, MemAttrs::default());
    let t = b.convert(Op::Trunc, Flags::NONE, Ty::I64, r);
    b.ret(&[t]);
    let exec = placed(&b.finish_checked().expect("builds"));
    for n in [5i32, -5, i32::MIN, i32::MAX] {
        let mut out = [0u128; 3];
        let got = call3(&exec, wide_mix as usize as u64, u64::from(n.cast_unsigned()), out.as_mut_ptr() as u64);
        let (s, z) = ((n as i128) as u128, u128::from(n.cast_unsigned()));
        let r = wide_mix(s, z);
        bstd::test::assert_eq!(out, [s, z, r], show_with(|o| _ = o.int(n)));
        bstd::test::assert_eq!(got, r as u64, show_with(|o| _ = o.int(n).str(": the low word")));
    }
}

/// `f(p: ptr, a: i128, b: i128, c: i128, out: ptr)`: `out[0..3] = [-a, !b, bswap c]`, so `c`
/// is the stacked one (ptr, a and b take five registers) and `out` the sixth register.
fn wide_unary_stacked() -> Func<A> {
    let mut b = Builder::<A, Full>::new_in(64, heap());
    let w = Param::of(Ty::I128);
    let sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::PTR), w, w, w, Param::of(Ty::PTR)], &[]);
    b.set_signature(sig);
    let entry = b.create_block(BlockKind::Normal);
    b.begin(entry);
    let _p = b.param(Ty::PTR);
    let (x, y, z) = (b.param(Ty::I128), b.param(Ty::I128), b.param(Ty::I128));
    let out = b.param(Ty::PTR);
    for (k, (op, v)) in [(Op::Neg, x), (Op::Not, y), (Op::Bswap, z)].into_iter().enumerate() {
        let r = b.unary(op, Flags::NONE, v);
        b.store(Flags::NONE, r, out, 16 * k as i32, MemAttrs::default());
    }
    b.ret(&[]);
    b.finish_checked().expect("builds")
}

/// System V's places as Rust's own `extern "C"` uses them: with a pointer and two i128s in five
/// registers, a third i128 goes on the stack whole and the next pointer takes the sixth
/// register. Its `neg`, `not` and `bswap` match Rust's.
#[test]
fn i128_stacked_parameter_and_unary_ops() {
    let exec = placed(&wide_unary_stacked());
    // SAFETY: an emitted System V function of that signature and no result.
    let f = unsafe { core::mem::transmute::<usize, extern "C" fn(usize, u128, u128, u128, *mut u128)>(exec.code_address() as usize) };
    for &(a, b, c) in &[(1u128, 0u128, 0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10u128), (0, u128::MAX, 1 << 64), (1 << 64, 1 << 127, u128::MAX - 7)] {
        let mut out = [0u128; 3];
        f(0, a, b, c, out.as_mut_ptr());
        bstd::test::assert_eq!(out, [a.wrapping_neg(), !b, c.swap_bytes()], show_with(|o| _ = o.str("0x").hex(a).str(" ").str("0x").hex(b).str(" ").str("0x").hex(c)));
    }
}

extern "C" fn three_wide(_p: usize, a: u128, b: u128, c: u128, out: *mut u128) {
    // SAFETY: the test passes room for three.
    unsafe { core::ptr::copy_nonoverlapping([a, b, c].as_ptr(), out, 3) };
}

/// A call whose third i128 argument goes on the stack (16-aligned in the outgoing area) and
/// whose last pointer still takes a register, received by Rust's own `extern "C"` function.
#[test]
fn i128_stacked_argument() {
    let mut b = Builder::<A, Full>::new_in(64, heap());
    let w = Param::of(Ty::I128);
    let callee_sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::PTR), w, w, w, Param::of(Ty::PTR)], &[]);
    let sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::PTR), Param::of(Ty::I64), Param::of(Ty::PTR)], &[]);
    b.set_signature(sig);
    let entry = b.create_block(BlockKind::Normal);
    b.begin(entry);
    let (f, n, out) = (b.param(Ty::PTR), b.param(Ty::I64), b.param(Ty::PTR));
    let a = b.convert(Op::Zext, Flags::NONE, Ty::I128, n);
    let k = b.iconst(Ty::I128, 0x1111_2222_3333_4444_5555_6666_7777_8888);
    let c = b.binary(Op::Shl, Flags::NONE, k, a);
    b.call_indirect(Flags::NONE, f, callee_sig, &[f, a, k, c, out]);
    b.ret(&[]);
    let exec = placed(&b.finish_checked().expect("builds"));
    let mut out = [0u128; 3];
    call3(&exec, three_wide as usize as u64, 4, out.as_mut_ptr() as u64);
    let k = 0x1111_2222_3333_4444_5555_6666_7777_8888u128;
    bstd::test::assert_eq!(out, [4, k, k << 4]);
}

/// `f(a: i128, b: i128, out)`: for each overflow op, `out` gets its value and its flag (as a
/// word); then `select(a < b, a, b)` (the smaller, signed).
fn wide_overflow_select(ops: &[Op]) -> Func<A> {
    let mut b = Builder::<A, Full>::new_in(64, heap());
    let sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::I128), Param::of(Ty::I128), Param::of(Ty::PTR)], &[]);
    b.set_signature(sig);
    let entry = b.create_block(BlockKind::Normal);
    b.begin(entry);
    let (x, y, out) = (b.param(Ty::I128), b.param(Ty::I128), b.param(Ty::PTR));
    for (k, &op) in ops.iter().enumerate() {
        let both = b.overflow(op, x, y);
        let (r, o) = (b.project(both, 0), b.project(both, 1));
        b.store(Flags::NONE, r, out, 32 * k as i32, MemAttrs::default());
        let o64 = b.convert(Op::Zext, Flags::NONE, Ty::I64, o);
        b.store(Flags::NONE, o64, out, 32 * k as i32 + 16, MemAttrs::default());
    }
    let less = b.icmp(IntCond::Slt, x, y);
    let min = b.select(Flags::NONE, less, x, y);
    b.store(Flags::NONE, min, out, 32 * ops.len() as i32, MemAttrs::default());
    b.ret(&[]);
    b.finish_checked().expect("builds")
}

/// 128-bit `uadd`/`sadd`/`usub`/`ssub_overflow` give Rust's `overflowing_*`, and a 128-bit
/// `select` takes the chosen home's two words.
#[test]
fn i128_overflow_and_select_match_rust() {
    let ops = [Op::UaddOverflow, Op::SaddOverflow, Op::UsubOverflow, Op::SsubOverflow];
    let exec = placed(&wide_overflow_select(&ops));
    // SAFETY: an emitted System V function of two 128-bit integers and a pointer.
    let f = unsafe { core::mem::transmute::<usize, extern "C" fn(u128, u128, *mut u128)>(exec.code_address() as usize) };
    let values: [u128; 6] = [0, 1, u128::MAX, 1 << 127, (1 << 127) - 1, 1 << 64];
    for &a in &values {
        for &bv in &values {
            let mut out = [0u128; 9];
            f(a, bv, out.as_mut_ptr());
            let (sa, sb) = (a as i128, bv as i128);
            let want = [
                a.overflowing_add(bv),
                {
                    let (r, o) = sa.overflowing_add(sb);
                    (r as u128, o)
                },
                a.overflowing_sub(bv),
                {
                    let (r, o) = sa.overflowing_sub(sb);
                    (r as u128, o)
                },
            ];
            for (k, &(r, o)) in want.iter().enumerate() {
                bstd::test::assert_eq!((out[2 * k], out[2 * k + 1] as u64), (r, u64::from(o)), show_with(|o| _ = o.str(ops[k].name()).str(" ").str("0x").hex(a).str(" ").str("0x").hex(bv)));
            }
            bstd::test::assert_eq!(out[8], sa.min(sb) as u128, show_with(|o| _ = o.str("select ").str("0x").hex(a).str(" ").str("0x").hex(bv)));
        }
    }
}

/// `f(c: i64, x: f64, y: f64) -> f64 = select(c != 0, x, y)`.
#[test]
fn a_float_select_takes_its_side() {
    let mut b = Builder::<A, Full>::new_in(64, heap());
    let sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::I64), Param::of(Ty::F64), Param::of(Ty::F64)], &[Param::of(Ty::F64)]);
    b.set_signature(sig);
    let entry = b.create_block(BlockKind::Normal);
    b.begin(entry);
    let (c, x, y) = (b.param(Ty::I64), b.param(Ty::F64), b.param(Ty::F64));
    let zero = b.iconst(Ty::I64, 0);
    let ne = b.icmp(IntCond::Ne, c, zero);
    let r = b.select(Flags::NONE, ne, x, y);
    b.ret(&[r]);
    let exec = placed(&b.finish_checked().expect("builds"));
    // SAFETY: an emitted System V function of an integer and two doubles, a double result.
    let f = unsafe { core::mem::transmute::<usize, extern "C" fn(u64, f64, f64) -> f64>(exec.code_address() as usize) };
    bstd::test::assert_eq!(f(1, 1.5, -2.5), 1.5);
    bstd::test::assert_eq!(f(0, 1.5, -2.5), -2.5);
    bstd::test::assert_eq!(f(7, -0.0, 3.0).to_bits(), (-0.0f64).to_bits());
}

/// 128-bit `umul_overflow` gives Rust's `overflowing_mul`: high words both set, a cross
/// product past 64 bits, and the carries of the cross and final sums.
#[test]
fn i128_umul_overflow_matches_rust() {
    let exec = placed(&wide_overflow_select(&[Op::UmulOverflow]));
    // SAFETY: an emitted System V function of two 128-bit integers and a pointer.
    let f = unsafe { core::mem::transmute::<usize, extern "C" fn(u128, u128, *mut u128)>(exec.code_address() as usize) };
    let values: [u128; 10] = [0, 1, 2, u128::MAX, 1 << 64, (1 << 64) - 1, (1 << 64) + 1, 1 << 127, 0xffff_ffff_ffff_ffff_0000_0000_0000_0001, 0x0123_4567_89ab_cdef];
    for &a in &values {
        for &bv in &values {
            let mut out = [0u128; 3];
            f(a, bv, out.as_mut_ptr());
            let (r, o) = a.overflowing_mul(bv);
            bstd::test::assert_eq!((out[0], out[1] as u64), (r, u64::from(o)), show_with(|o| _ = o.str("0x").hex(a).str(" * ").str("0x").hex(bv)));
        }
    }
}

/// 128-bit `smul_overflow` gives Rust's `overflowing_mul` for every pair of signs, the least
/// value and products at each bound included.
#[test]
fn i128_smul_overflow_matches_rust() {
    let exec = placed(&wide_overflow_select(&[Op::SmulOverflow]));
    // SAFETY: an emitted System V function of two 128-bit integers and a pointer.
    let f = unsafe { core::mem::transmute::<usize, extern "C" fn(i128, i128, *mut u128)>(exec.code_address() as usize) };
    let values: [i128; 14] = [0, 1, -1, 2, -2, i128::MIN, i128::MAX, i128::MIN + 1, 1 << 63, -(1 << 63), 1 << 64, -(1 << 64), i128::MIN / 2, 0x0123_4567_89ab_cdef_0123];
    for &a in &values {
        for &bv in &values {
            let mut out = [0u128; 3];
            f(a, bv, out.as_mut_ptr());
            let (r, o) = a.overflowing_mul(bv);
            bstd::test::assert_eq!((out[0], out[1] as u64), (r as u128, u64::from(o)), show_with(|o| _ = o.str("0x").hex(a as u128).str(" * ").str("0x").hex(bv as u128)));
        }
    }
}

/// `f(x: i128, y: i128, out: ptr)`: each of `unary` over `x`, then each of `binary` over both,
/// 16 bytes apart.
fn wide_bit_ops(unary: &[Op], binary: &[Op]) -> Func<A> {
    let mut b = Builder::<A, Full>::new_in(64, heap());
    let sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::I128), Param::of(Ty::I128), Param::of(Ty::PTR)], &[]);
    b.set_signature(sig);
    let entry = b.create_block(BlockKind::Normal);
    b.begin(entry);
    let (x, y, out) = (b.param(Ty::I128), b.param(Ty::I128), b.param(Ty::PTR));
    for (k, &op) in unary.iter().enumerate() {
        let r = b.unary(op, Flags::NONE, x);
        b.store(Flags::NONE, r, out, 16 * k as i32, MemAttrs::default());
    }
    for (k, &op) in binary.iter().enumerate() {
        let r = b.binary(op, Flags::NONE, x, y);
        b.store(Flags::NONE, r, out, 16 * (unary.len() + k) as i32, MemAttrs::default());
    }
    b.ret(&[]);
    b.finish_checked().expect("builds")
}

/// 128-bit bit counts, `reverse_bits` and saturating sums and differences give Rust's.
#[test]
fn i128_bit_counts_and_saturating_sums_match_rust() {
    let unary = [Op::Popcnt, Op::Clz, Op::Ctz, Op::Bitrev];
    let binary = [Op::UaddSat, Op::UsubSat, Op::SaddSat, Op::SsubSat];
    let exec = placed(&wide_bit_ops(&unary, &binary));
    // SAFETY: an emitted System V function of two 128-bit integers and a pointer.
    let f = unsafe { core::mem::transmute::<usize, extern "C" fn(u128, u128, *mut u128)>(exec.code_address() as usize) };
    let values: [u128; 11] = [0, 1, 2, u128::MAX, 1 << 63, 1 << 64, 1 << 127, (1 << 127) - 1, (1 << 64) - 1, 0x0123_4567_89ab_cdef_0f1e_2d3c_4b5a_6978, 0x00f0 << 80];
    for &a in &values {
        for &bv in &values {
            let mut out = [0u128; 8];
            f(a, bv, out.as_mut_ptr());
            let (sa, sb) = (a as i128, bv as i128);
            let want = [
                u128::from(a.count_ones()),
                u128::from(a.leading_zeros()),
                u128::from(a.trailing_zeros()),
                a.reverse_bits(),
                a.saturating_add(bv),
                a.saturating_sub(bv),
                sa.saturating_add(sb) as u128,
                sa.saturating_sub(sb) as u128,
            ];
            for (k, op) in unary.iter().chain(&binary).enumerate() {
                bstd::test::assert_eq!(out[k], want[k], show_with(|o| _ = o.str(op.name()).str(" ").str("0x").hex(a).str(" ").str("0x").hex(bv)));
            }
        }
    }
}

/// `f(x: ty) -> fty`: one conversion or `fneg`.
fn to_float(op: Op, from: Ty, to: Ty) -> Func<A> {
    let mut b = Builder::<A, Full>::new_in(64, heap());
    let sig = b.sig(Conv::C, Variadic::No, &[Param::of(from)], &[Param::of(to)]);
    b.set_signature(sig);
    let entry = b.create_block(BlockKind::Normal);
    b.begin(entry);
    let x = b.param(from);
    let r = match op {
        Op::Fneg => b.unary(Op::Fneg, Flags::NONE, x),
        _ => b.convert(op, Flags::NONE, to, x),
    };
    b.ret(&[r]);
    b.finish_checked().expect("builds")
}

/// `uitofp` and `sitofp` to f64 and f32 give Rust's `as` (one rounding, to nearest) for every
/// width, an unsigned 64-bit value with its top bit set included; `fneg` flips the sign only.
#[test]
fn int_to_float_and_fneg_match_rust() {
    let values = [0u64, 1, 2, 3, 0x7f, 0xff, 0xffff, 0x7fff_ffff, 0xffff_ffff, 1 << 53, (1 << 53) + 1, 1 << 63, (1 << 63) + 1, u64::MAX, u64::MAX - 1024, 0x8000_0000_0000_0401];
    for (ty, w) in [(Ty::I8, 8u32), (Ty::I16, 16), (Ty::I32, 32), (Ty::I64, 64)] {
        let mask = if w == 64 { u64::MAX } else { (1u64 << w) - 1 };
        let sext = |v: u64| ((v << (64 - w)) as i64) >> (64 - w);
        let uf = placed(&to_float(Op::UitoFp, ty, Ty::F64));
        let sf = placed(&to_float(Op::SitoFp, ty, Ty::F64));
        let us = placed(&to_float(Op::UitoFp, ty, Ty::F32));
        // SAFETY: emitted System V functions of one integer and one float result.
        let (uf, sf, us) = unsafe {
            (
                core::mem::transmute::<usize, extern "C" fn(u64) -> f64>(uf.code_address() as usize),
                core::mem::transmute::<usize, extern "C" fn(u64) -> f64>(sf.code_address() as usize),
                core::mem::transmute::<usize, extern "C" fn(u64) -> f32>(us.code_address() as usize),
            )
        };
        for &v in &values {
            let v = v & mask;
            bstd::test::assert_eq!(uf(v).to_bits(), (v as f64).to_bits(), show_with(|o| _ = o.str("uitofp i").int(w).str(" ").str("0x").hex(v).str(" -> f64")));
            bstd::test::assert_eq!(us(v).to_bits(), (v as f32).to_bits(), show_with(|o| _ = o.str("uitofp i").int(w).str(" ").str("0x").hex(v).str(" -> f32")));
            bstd::test::assert_eq!(sf(v).to_bits(), (sext(v) as f64).to_bits(), show_with(|o| _ = o.str("sitofp i").int(w).str(" ").str("0x").hex(v)));
        }
    }
    let neg = placed(&to_float(Op::Fneg, Ty::F64, Ty::F64));
    // SAFETY: an emitted System V function of one f64 and an f64 result.
    let neg = unsafe { core::mem::transmute::<usize, extern "C" fn(f64) -> f64>(neg.code_address() as usize) };
    for x in [0.0f64, -0.0, 1.5, -2.25, f64::INFINITY, f64::MIN_POSITIVE] {
        bstd::test::assert_eq!(neg(x).to_bits(), (-x).to_bits(), show_with(|o| _ = o.str("fneg ").float(x)));
    }
}

/// `sadd_sat` and `ssub_sat` at 8, 16, 32 and 64 bits match Rust's `saturating_*`.
#[test]
fn signed_saturation_matches_rust() {
    let values = [0u64, 1, 2, 0x7f, 0x80, 0xff, 0x7fff, 0x8000, 0x7fff_ffff, 0x8000_0000, i64::MAX as u64, i64::MIN as u64, u64::MAX, 0x0123_4567_89ab_cdef];
    for (ty, w) in [(Ty::I8, 8u32), (Ty::I16, 16), (Ty::I32, 32), (Ty::I64, 64)] {
        let mask = if w == 64 { u64::MAX } else { (1u64 << w) - 1 };
        let sext = |v: u64| i128::from(((v << (64 - w)) as i64) >> (64 - w));
        let (lo, hi) = (-(1i128 << (w - 1)), (1i128 << (w - 1)) - 1);
        for op in [Op::SaddSat, Op::SsubSat] {
            let exec = placed(&binary_of(op, ty));
            for &x in &values {
                for &y in &values {
                    let (a, b) = (x & mask, y & mask);
                    let exact = if op == Op::SaddSat { sext(a) + sext(b) } else { sext(a) - sext(b) };
                    let want = (exact.clamp(lo, hi) as u64) & mask;
                    bstd::test::assert_eq!(call3(&exec, a, b, 0), want, show_with(|o| _ = o.str(op.name()).str(" i").int(w).str(" ").str("0x").hex(a).str(" ").str("0x").hex(b)));
                }
            }
        }
    }
}

/// `memset` fills exactly `len` bytes with the byte for each of [`bulk_lengths`], and `dst` survives.
#[test]
fn memset_fills_exactly_its_bytes() {
    let exec = placed(&bulk_then_dst(Op::Memset));
    for len in bulk_lengths() {
        let mut dst = [0x11u8; 4200];
        let got = call3(&exec, dst.as_mut_ptr() as u64, 0xA5, len as u64);
        bstd::test::assert_eq!(got, dst.as_ptr() as u64, show_with(|o| _ = o.str("dst survives the fill (len ").int(len).str(")")));
        assert!(dst[..len].iter().all(|&b| b == 0xA5), "the filled bytes (len {len})");
        assert!(dst[len..].iter().all(|&b| b == 0x11), "nothing past len {len} written");
    }
}

/// `f(a, b, out)`: `s = shuffle(*a, *b, first)`, `t = shuffle(s, *a, second)`, then `out[0..16]
/// = s` and `out[16..32] = t`, of `<lanes x elem>` (128 bits); `t` reads `s`, so one shuffle's
/// result is the next one's operand.
fn shuffle_pair_of(elem: blaze_lir::Scalar, lanes: u32, first: &[u32], second: &[u32]) -> Func<A> {
    let v = Ty::vector(elem, lanes).expect("a vector type");
    let mut b = Builder::<A, Full>::new_in(64, heap());
    let sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::PTR), Param::of(Ty::PTR), Param::of(Ty::PTR)], &[]);
    b.set_signature(sig);
    let entry = b.create_block(BlockKind::Normal);
    b.begin(entry);
    let (pa, pb, out) = (b.param(Ty::PTR), b.param(Ty::PTR), b.param(Ty::PTR));
    let (x, y) = (b.load(v, Flags::NONE, pa, 0, MemAttrs::default()), b.load(v, Flags::NONE, pb, 0, MemAttrs::default()));
    let s = b.shuffle(v, x, y, first);
    let t = b.shuffle(v, s, x, second);
    b.store(Flags::NONE, s, out, 0, MemAttrs::default());
    b.store(Flags::NONE, t, out, 16, MemAttrs::default());
    b.ret(&[]);
    b.finish_checked().expect("builds")
}

/// The lanes `mask` names of `a` then `b`, each `lane_bytes` wide: what a shuffle means.
fn shuffled(a: &[u8; 16], b: &[u8; 16], mask: &[u32], lane_bytes: usize) -> [u8; 16] {
    let mut both = [0u8; 32];
    both[..16].copy_from_slice(a);
    both[16..].copy_from_slice(b);
    let mut out = [0u8; 16];
    for (lane, &from) in mask.iter().enumerate() {
        let from = from as usize * lane_bytes;
        out[lane * lane_bytes..(lane + 1) * lane_bytes].copy_from_slice(&both[from..from + lane_bytes]);
    }
    out
}

/// A 128-bit `shuffle` (baseline SSE2, no `pshufb`) gives the lanes its mask names, for 8-, 16-,
/// 32- and 64-bit integer lanes and 32- and 64-bit float lanes, over fixed masks (identity,
/// reverse, a rotate across both operands as `concat_swizzle` makes, one lane repeated) and
/// pseudo-random ones.
#[test]
fn shuffle_gives_the_lanes_its_mask_names() {
    use blaze_lir::Scalar;
    let a: [u8; 16] = core::array::from_fn(|i| i as u8 + 1);
    let b: [u8; 16] = core::array::from_fn(|i| 0xA0 + i as u8);
    let mut seed = 0x9E37_79B9u32;
    for (elem, lanes) in [(Scalar::I8, 16u32), (Scalar::I16, 8), (Scalar::I32, 4), (Scalar::I64, 2), (Scalar::F32, 4), (Scalar::F64, 2)] {
        let lane_bytes = 16 / lanes as usize;
        let mut masks: blaze_own::Vec<blaze_own::Vec<u32, A>, A> = blaze_own::Vec::new_in(heap());
        let mut push = |f: &dyn Fn(u32) -> u32| {
            let mut m = blaze_own::Vec::new_in(heap());
            (0..lanes).for_each(|k| m.push(f(k)));
            masks.push(m);
        };
        push(&|k| k);
        push(&|k| lanes - 1 - k);
        push(&|k| (k + 1) % (2 * lanes));
        push(&|k| (k + lanes - 1) % (2 * lanes));
        push(&|_| lanes);
        for _ in 0..6 {
            let start = seed;
            push(&|k| start.wrapping_mul(2_654_435_761).wrapping_add(k.wrapping_mul(40_503)).rotate_left(k) % (2 * lanes));
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        }
        for first in masks.iter() {
            for second in masks.iter() {
                let exec = placed(&shuffle_pair_of(elem, lanes, first, second));
                let mut out = [0x55u8; 32];
                call3(&exec, a.as_ptr() as u64, b.as_ptr() as u64, out.as_mut_ptr() as u64);
                let s = shuffled(&a, &b, first, lane_bytes);
                let t = shuffled(&s, &a, second, lane_bytes);
                bstd::test::assert_eq!(&out[..16], &s[..], show_with(|o| _ = o.int(lanes).str(" lanes: the first shuffle")));
                bstd::test::assert_eq!(&out[16..], &t[..], show_with(|o| _ = o.int(lanes).str(" lanes: the second shuffle, of the first's result")));
            }
        }
    }
}

/// `f(x) = { pause(); x + 1 }`: core's `hint::spin_loop` on x86-64.
fn pause_then_increment() -> Func<A> {
    let mut b = Builder::<A, Full>::new_in(64, heap());
    let sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::I64)], &[Param::of(Ty::I64)]);
    b.set_signature(sig);
    let entry = b.create_block(BlockKind::Normal);
    b.begin(entry);
    let x = b.param(Ty::I64);
    let void = b.sig(Conv::C, Variadic::No, &[], &[]);
    let id = b.intrinsic("llvm.x86.sse2.pause", void);
    b.target_intrinsic(id, &[]);
    let one = b.iconst(Ty::I64, 1);
    let y = b.binary(Op::Add, Flags::NONE, x, one);
    b.ret(&[y]);
    b.finish_checked().expect("builds")
}

/// `llvm.x86.sse2.pause` is encoded as `pause` (`F3 90`) and changes nothing else.
#[test]
fn pause_is_a_hint_and_nothing_else() {
    let func = pause_then_increment();
    let verified = blaze_lir::verify(func.view()).expect("the test's function is LIR");
    let emitted = Sota::standalone().emit(verified, &NoNames, X86_64_LINUX, heap()).unwrap_or_else(|e| panic!("x86-64 emits: {e:?}"));
    assert!(emitted.code.windows(2).any(|w| w == [0xf3, 0x90]), "no pause in {:02x?}", emitted.code.as_slice());
    let exec = placed(&func);
    bstd::test::assert_eq!(call1(&exec, 41), 42);
}

/// `f(xcr, k, j) = xgetbv(xcr as u32) + k + j`: std_detect's `_xgetbv`, with two values live
/// across it (`k` and `j` arrive in `rsi` and `rdx`; `xgetbv` writes `rdx`).
fn xgetbv_plus() -> Func<A> {
    let mut b = Builder::<A, Full>::new_in(64, heap());
    let sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::I64); 3], &[Param::of(Ty::I64)]);
    b.set_signature(sig);
    let entry = b.create_block(BlockKind::Normal);
    b.begin(entry);
    let xcr = b.param(Ty::I64);
    let k = b.param(Ty::I64);
    let j = b.param(Ty::I64);
    let xcr = b.convert(Op::Trunc, Flags::NONE, Ty::I32, xcr);
    let read_sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::I32)], &[Param::of(Ty::I64)]);
    let id = b.intrinsic("llvm.x86.xgetbv", read_sig);
    let read = b.target_intrinsic(id, &[xcr]);
    let y = b.binary(Op::Add, Flags::NONE, read, k);
    let y = b.binary(Op::Add, Flags::NONE, y, j);
    b.ret(&[y]);
    b.finish_checked().expect("builds")
}

/// `llvm.x86.xgetbv` reads XCR0 as the processor's own `xgetbv` does (`edx:eax` joined) and
/// leaves the values live across it whole. Expected: the host's XCR0 plus the two addends.
#[test]
fn xgetbv_reads_xcr0_and_keeps_live_values() {
    let func = xgetbv_plus();
    let verified = blaze_lir::verify(func.view()).expect("the test's function is LIR");
    let emitted = Sota::standalone().emit(verified, &NoNames, X86_64_LINUX, heap()).unwrap_or_else(|e| panic!("x86-64 emits: {e:?}"));
    assert!(emitted.code.windows(3).any(|w| w == [0x0f, 0x01, 0xd0]), "no xgetbv in {:02x?}", emitted.code.as_slice());
    let (eax, edx): (u32, u32);
    // SAFETY: `xgetbv` of XCR0 is defined wherever the OS set CR4.OSXSAVE, as every x86-64
    // Linux this test runs on does (std_detect asks it the same way).
    unsafe { core::arch::asm!("xgetbv", in("ecx") 0u32, out("eax") eax, out("edx") edx, options(nomem, nostack)) };
    let xcr0 = (u64::from(edx) << 32) | u64::from(eax);
    let exec = placed(&func);
    bstd::test::assert_eq!(call3(&exec, 0, 1000, 7), xcr0 + 1007);
}

/// `f(leaf, sub, k)`: std_detect's `__cpuid_count` on x86-64, as the library writes it
/// (`"mov {0:r}, rbx", "cpuid", "xchg {0:r}, rbx"`, `out(reg) ebx`, `inout("eax") leaf => eax`,
/// `inout("ecx") sub => ecx`, `out("edx") edx`, `options(nostack, preserves_flags)`), returning
/// `(ebx << 32 | eax) + k` when `high` is false and `(edx << 32 | ecx) + k` when it is. `k`
/// arrives in `rdx`, which the block writes, and is used after it.
fn cpuid_count(high: bool) -> Func<A> {
    let mut b = Builder::<A, Full>::new_in(64, heap());
    let sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::I64); 3], &[Param::of(Ty::I64)]);
    b.set_signature(sig);
    let entry = b.create_block(BlockKind::Normal);
    b.begin(entry);
    let leaf = b.param(Ty::I64);
    let sub = b.param(Ty::I64);
    let k = b.param(Ty::I64);
    let leaf = b.convert(Op::Trunc, Flags::NONE, Ty::I32, leaf);
    let sub = b.convert(Op::Trunc, Flags::NONE, Ty::I32, sub);
    let pieces = [
        AsmPiece::Text("mov "),
        AsmPiece::Operand { index: 0, modifier: Some('r') },
        AsmPiece::Text(", rbx\ncpuid\nxchg "),
        AsmPiece::Operand { index: 0, modifier: Some('r') },
        AsmPiece::Text(", rbx"),
    ];
    let ops = [
        AsmOperand { kind: AsmOperandKind::Out, reg: "reg", reg_kind: RegKind::Class, aux: 0 },
        AsmOperand { kind: AsmOperandKind::InOut, reg: "eax", reg_kind: RegKind::Reg, aux: 0 },
        AsmOperand { kind: AsmOperandKind::InOut, reg: "ecx", reg_kind: RegKind::Reg, aux: 0 },
        AsmOperand { kind: AsmOperandKind::Out, reg: "edx", reg_kind: RegKind::Reg, aux: 0 },
    ];
    let id = b.asm_block(&pieces, &ops, AsmRec::NOSTACK | AsmRec::PRESERVES_FLAGS, "");
    let ty = b.compound(&[Ty::I32; 4]);
    let out = b.asm(id, ty, &[leaf, sub]);
    let ebx = b.project(out, 0);
    let eax = b.project(out, 1);
    let ecx = b.project(out, 2);
    let edx = b.project(out, 3);
    let (hi, lo) = if high { (edx, ecx) } else { (ebx, eax) };
    let hi = b.convert(Op::Zext, Flags::NONE, Ty::I64, hi);
    let lo = b.convert(Op::Zext, Flags::NONE, Ty::I64, lo);
    let shift = b.iconst(Ty::I64, 32);
    let hi = b.binary(Op::Shl, Flags::NONE, hi, shift);
    let word = b.binary(Op::Or, Flags::NONE, hi, lo);
    let y = b.binary(Op::Add, Flags::NONE, word, k);
    b.ret(&[y]);
    b.finish_checked().expect("builds")
}

/// std_detect's `cpuid` template assembles and runs: each of its four outputs equals the
/// processor's own answer (`core::arch::x86_64::__cpuid_count`), for leaves 0, 1 and 7, and
/// `rbx` (callee-saved, written by `cpuid`) and `k` (in `rdx`) survive it.
#[test]
fn cpuid_template_answers_as_the_processor() {
    let low = placed(&cpuid_count(false));
    let high = placed(&cpuid_count(true));
    for (leaf, sub) in [(0u32, 0u32), (1, 0), (7, 0)] {
        let want = core::arch::x86_64::__cpuid_count(leaf, sub);
        let k = 0x1234u64;
        let lo_want = ((u64::from(want.ebx) << 32) | u64::from(want.eax)).wrapping_add(k);
        let hi_want = ((u64::from(want.edx) << 32) | u64::from(want.ecx)).wrapping_add(k);
        bstd::test::assert_eq!(call3(&low, u64::from(leaf), u64::from(sub), k), lo_want, show_with(|o| _ = o.str("ebx:eax of leaf ").int(leaf)));
        bstd::test::assert_eq!(call3(&high, u64::from(leaf), u64::from(sub), k), hi_want, show_with(|o| _ = o.str("edx:ecx of leaf ").int(leaf)));
    }
}

/// `f(x, p, k)`: `x`'s bits as an `f64` (or its low half as an `f32`) through libm's `sqrt`
/// template (`x = inout(xmm_reg)`), then event-listener's fence, which flips every bit of `*p`;
/// returns the root's bits plus `k`, which lives across both blocks.
fn sqrt_then_locked_not(double: bool) -> Func<A> {
    let mut b = Builder::<A, Full>::new_in(64, heap());
    let sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::I64); 3], &[Param::of(Ty::I64)]);
    b.set_signature(sig);
    let entry = b.create_block(BlockKind::Normal);
    b.begin(entry);
    let (x, p, k) = (b.param(Ty::I64), b.param(Ty::I64), b.param(Ty::I64));
    let (word, float) = if double { (Ty::I64, Ty::F64) } else { (Ty::I32, Ty::F32) };
    let x = if double { x } else { b.convert(Op::Trunc, Flags::NONE, word, x) };
    let x = b.convert(Op::Bitcast, Flags::NONE, float, x);
    let place = AsmPiece::Operand { index: 0, modifier: None };
    let pieces = [AsmPiece::Text(if double { "sqrtsd " } else { "sqrtss " }), place, AsmPiece::Text(", "), place];
    let ops = [AsmOperand { kind: AsmOperandKind::InOut, reg: "xmm_reg", reg_kind: RegKind::Class, aux: 0 }];
    let id = b.asm_block(&pieces, &ops, AsmRec::NOSTACK | AsmRec::NOMEM | AsmRec::PURE, "");
    let root = b.asm(id, float, &[x]);
    let pieces = [AsmPiece::Text("lock not qword ptr ["), place, AsmPiece::Text("]")];
    let ops = [AsmOperand { kind: AsmOperandKind::In, reg: "reg", reg_kind: RegKind::Class, aux: 0 }];
    let id = b.asm_block(&pieces, &ops, AsmRec::NOSTACK | AsmRec::PRESERVES_FLAGS, "");
    b.asm(id, Ty::NONE, &[p]);
    let bits = b.convert(Op::Bitcast, Flags::NONE, word, root);
    let bits = if double { bits } else { b.convert(Op::Zext, Flags::NONE, Ty::I64, bits) };
    let y = b.binary(Op::Add, Flags::NONE, bits, k);
    b.ret(&[y]);
    b.finish_checked().expect("builds")
}

/// libm's `sqrt` and event-listener's fence run: the root is the processor's own, the word in
/// memory is flipped, and `k` and the root survive the second block.
#[test]
fn xmm_and_locked_memory_operands_run() {
    for (double, x, root) in [
        (true, 2.0f64.to_bits(), 2.0f64.sqrt().to_bits()),
        (false, u64::from(2.0f32.to_bits()), u64::from(2.0f32.sqrt().to_bits())),
    ] {
        let exec = placed(&sqrt_then_locked_not(double));
        let mut word = 0x00ff_1234_5678_9abcu64;
        let got = call3(&exec, x, (&raw mut word) as u64, 7);
        bstd::test::assert_eq!(got, root + 7);
        bstd::test::assert_eq!(word, !0x00ff_1234_5678_9abcu64);
    }
}

/// `f(nr, k, _) = syscall(nr) + k`: blaze-sys's `raw_asm!` with no argument (`"syscall"`,
/// `inlateout("rax") nr => r`, `lateout("rcx") _`, `lateout("r11") _`), `k` live across it.
fn syscall0_plus() -> Func<A> {
    let mut b = Builder::<A, Full>::new_in(64, heap());
    let sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::I64); 3], &[Param::of(Ty::I64)]);
    b.set_signature(sig);
    let entry = b.create_block(BlockKind::Normal);
    b.begin(entry);
    let nr = b.param(Ty::I64);
    let k = b.param(Ty::I64);
    let _unused = b.param(Ty::I64);
    let ops = [
        AsmOperand { kind: AsmOperandKind::InLateOut, reg: "rax", reg_kind: RegKind::Reg, aux: 0 },
        AsmOperand { kind: AsmOperandKind::LateOut, reg: "rcx", reg_kind: RegKind::Reg, aux: 0 },
        AsmOperand { kind: AsmOperandKind::LateOut, reg: "r11", reg_kind: RegKind::Reg, aux: 0 },
    ];
    let id = b.asm_block(&[AsmPiece::Text("syscall")], &ops, AsmRec::NOSTACK | AsmRec::PRESERVES_FLAGS, "");
    let ty = b.compound(&[Ty::I64; 3]);
    let out = b.asm(id, ty, &[nr]);
    let r = b.project(out, 0);
    let y = b.binary(Op::Add, Flags::NONE, r, k);
    b.ret(&[y]);
    b.finish_checked().expect("builds")
}

/// blaze-sys's `syscall` template runs: `getpid` (39) answers the process's id, and a value
/// live across the block (in `rsi`) is whole after it. Expected: the pid plus 1000.
#[test]
fn syscall_template_answers_getpid() {
    let exec = placed(&syscall0_plus());
    bstd::test::assert_eq!(call3(&exec, 39, 1000, 0), u64::from(std::process::id()) + 1000);
}

/// `f(a, n, out, keep) -> keep + 1`: `*out = op(*a, count)` of `<lanes x elem>`, the count `*n`
/// or, given `k`, a splat of the constant `k`. `keep` arrives in `rcx`, which the lane-by-lane
/// form borrows for its counts, so its return shows `rcx` restored.
fn vector_shift_of(op: Op, elem: blaze_lir::Scalar, lanes: u32, k: Option<u64>) -> Func<A> {
    let v = Ty::vector(elem, lanes).expect("a vector type");
    let mut b = Builder::<A, Full>::new_in(64, heap());
    let sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::PTR), Param::of(Ty::PTR), Param::of(Ty::PTR), Param::of(Ty::I64)], &[Param::of(Ty::I64)]);
    b.set_signature(sig);
    let entry = b.create_block(BlockKind::Normal);
    b.begin(entry);
    let (pa, pn, out, keep) = (b.param(Ty::PTR), b.param(Ty::PTR), b.param(Ty::PTR), b.param(Ty::I64));
    let x = b.load(v, Flags::NONE, pa, 0, MemAttrs::default());
    let n = match k {
        Some(k) => {
            let lane = b.iconst(v.lane(), u128::from(k));
            b.convert(Op::Splat, Flags::NONE, v, lane)
        }
        None => b.load(v, Flags::NONE, pn, 0, MemAttrs::default()),
    };
    let r = b.binary(op, Flags::NONE, x, n);
    b.store(Flags::NONE, r, out, 0, MemAttrs::default());
    let one = b.iconst(Ty::I64, 1);
    let kept = b.binary(Op::Add, Flags::NONE, keep, one);
    b.ret(&[kept]);
    b.finish_checked().expect("builds")
}

/// What LIR's shift gives one lane of `bits` bits (`blaze_lir::arith::binary`): the count taken
/// modulo `bits`.
fn shifted_lane(op: Op, a: u64, n: u64, bits: u32) -> u64 {
    let m = if bits == 64 { u64::MAX } else { (1u64 << bits) - 1 };
    let amount = (n % u64::from(bits)) as u32;
    match op {
        Op::Shl => (a << amount) & m,
        Op::Lshr => a >> amount,
        _ => {
            let up = 64 - bits;
            ((((a << up) as i64) >> up >> amount) as u64) & m
        }
    }
}

/// A vector `shl`/`lshr`/`ashr` matches LIR's lane-wise shift for 8-, 16-, 32- and 64-bit
/// lanes, by loaded counts (in range and past the lane's width) and by constant splats, on the
/// baseline machine (SSE2 immediates, lane by lane otherwise) and with AVX2 (`vpsllv`/`vpsrlv`/
/// `vpsrav`, and 256-bit vectors). `rcx` (the fourth argument) is whole after it.
#[test]
fn vector_shifts_match_lir() {
    use blaze_lir::Scalar;
    let avx2 = Machine { arch: Arch::X86_64, os: Os::Linux, features: Machine::AVX2 };
    let host_avx2 = std::arch::is_x86_feature_detected!("avx2");
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for (machine, width) in [(X86_64_LINUX, 16usize), (avx2, 16), (avx2, 32)] {
        if machine.features != 0 && !host_avx2 {
            continue;
        }
        for elem in [Scalar::I8, Scalar::I16, Scalar::I32, Scalar::I64] {
            let lane_bytes = match elem {
                Scalar::I8 => 1usize,
                Scalar::I16 => 2,
                Scalar::I32 => 4,
                _ => 8,
            };
            let bits = 8 * lane_bytes as u32;
            let lanes = (width / lane_bytes) as u32;
            for op in [Op::Shl, Op::Lshr, Op::Ashr] {
                let consts = [None, Some(0), Some(1), Some(u64::from(bits) - 1), Some(u64::from(bits) + 3)];
                for k in consts {
                    let exec = placed_on(&vector_shift_of(op, elem, lanes, k), machine);
                    for round in 0..4 {
                        let a: [u8; 32] = core::array::from_fn(|_| next() as u8);
                        // Counts in range, then (round 3) any byte, past the lane's width too.
                        let n: [u8; 32] = core::array::from_fn(|i| {
                            let r = next() as u8;
                            if i % lane_bytes != 0 { 0 } else if round < 3 { r % bits as u8 } else { r }
                        });
                        let mut out = [0x55u8; 32];
                        let got = call4(&exec, a.as_ptr() as u64, n.as_ptr() as u64, out.as_mut_ptr() as u64, 0x1234_5678);
                        bstd::test::assert_eq!(got, 0x1234_5679, show_with(|o| _ = o.str("rcx whole after the shift")));
                        for lane in 0..lanes as usize {
                            let at = lane * lane_bytes;
                            let read = |bytes: &[u8]| bytes[at..at + lane_bytes].iter().rev().fold(0u64, |acc, &x| (acc << 8) | u64::from(x));
                            let count = k.unwrap_or_else(|| read(&n));
                            let want = shifted_lane(op, read(&a), count, bits);
                            bstd::test::assert_eq!(
                                read(&out),
                                want,
                                show_with(|o| _ = o.str(op.name()).str(" of ").int(lanes).str(" x i").int(bits).str(", lane ").int(lane).str(", count ").int(count).str(", features ").int(machine.features))
                            );
                        }
                        assert!(out[width..].iter().all(|&x| x == 0x55), "nothing past the vector written");
                    }
                }
            }
        }
    }
}

pub(crate) fn placed_on(func: &Func<A>, machine: Machine) -> Executable {
    let alloc = blaze_own::testing::heap().alloc();
    let verified = blaze_lir::verify(func.view()).expect("the test's function is LIR");
    let emitted = Sota::standalone().emit(verified, &NoNames, machine, alloc).unwrap_or_else(|e| panic!("x86-64 emits: {e:?}"));
    assert!(emitted.relocs.is_empty(), "the function names nothing outside itself");
    let code = emitted.code;
    Executable::written(code.len(), 0, |out, _| out.copy_from_slice(&code)).expect("the code maps")
}

/// [`placed_on`] for a function that calls C routines: each call's GOT slot is a word of the data
/// beside the code, holding this process's own routine of that name.
pub(crate) fn linked_on(func: &Func<A>, machine: Machine) -> Executable {
    unsafe extern "C" {
        fn fmod(x: f64, y: f64) -> f64;
        fn fmodf(x: f32, y: f32) -> f32;
        fn fma(x: f64, y: f64, z: f64) -> f64;
        fn fmaf(x: f32, y: f32, z: f32) -> f32;
        fn __fixdfti(x: f64) -> i128;
        fn __fixsfti(x: f32) -> i128;
        fn __fixunsdfti(x: f64) -> u128;
        fn __fixunssfti(x: f32) -> u128;
        fn __floattidf(x: i128) -> f64;
        fn __floattisf(x: i128) -> f32;
        fn __floatuntidf(x: u128) -> f64;
        fn __floatuntisf(x: u128) -> f32;
    }
    let alloc = blaze_own::testing::heap().alloc();
    let verified = blaze_lir::verify(func.view()).expect("the test's function is LIR");
    let emitted = Sota::standalone().emit(verified, &NoNames, machine, alloc).unwrap_or_else(|e| panic!("x86-64 emits: {e:?}"));
    let routine = |target: u32| -> usize {
        let symbol = emitted.targets[target as usize].symbol;
        let &(_, start, len) = emitted.names.iter().find(|row| row.0 == symbol).expect("a routine's name");
        match &emitted.text[start as usize..(start + len) as usize] {
            b"fmod" => fmod as usize,
            b"fmodf" => fmodf as usize,
            b"fma" => fma as usize,
            b"fmaf" => fmaf as usize,
            b"__fixdfti" => __fixdfti as usize,
            b"__fixsfti" => __fixsfti as usize,
            b"__fixunsdfti" => __fixunsdfti as usize,
            b"__fixunssfti" => __fixunssfti as usize,
            b"__floattidf" => __floattidf as usize,
            b"__floattisf" => __floattisf as usize,
            b"__floatuntidf" => __floatuntidf as usize,
            b"__floatuntisf" => __floatuntisf as usize,
            other => panic!("a routine the tests do not link: {}", core::str::from_utf8(other).unwrap_or("?")),
        }
    };
    assert!(!emitted.relocs.is_empty(), "the function calls a routine");
    Executable::written(emitted.code.len(), 8 * emitted.relocs.len(), |code, slots| {
        code.copy_from_slice(&emitted.code);
        for (reloc, slot) in emitted.relocs.iter().zip(slots.chunks_exact_mut(8)) {
            assert!(reloc.kind == blaze_tier::RelocKind::GotPc32 && !reloc.in_relro, "a routine's GOT slot");
            slot.copy_from_slice(&(routine(reloc.target) as u64).to_le_bytes());
            let field = &mut code[reloc.at as usize..][..4];
            let distance = slot.as_ptr() as i64 + reloc.addend - field.as_ptr() as i64;
            field.copy_from_slice(&i32::try_from(distance).expect("the slot in reach").to_le_bytes());
        }
    })
    .expect("the code maps")
}

fn call4(exec: &Executable, a: u64, b: u64, c: u64, d: u64) -> u64 {
    // SAFETY: the code is an emitted System V function of four integer parameters and one
    // integer return, mapped executable for as long as `exec` lives, naming nothing outside.
    let f = unsafe { core::mem::transmute::<usize, extern "C" fn(u64, u64, u64, u64) -> u64>(exec.code_address() as usize) };
    f(a, b, c, d)
}

/// A `switch` on an `i128` (`Option<u128>`'s tag) reads all 128 bits: values that differ from a
/// case in one word take the default. Cases with and without block arguments.
#[test]
fn a_switch_on_a_128_bit_value_reads_both_words() {
    let cases = [0u128, 1, u128::from(u64::MAX), 1 << 64, (5 << 64) | 9, 1 << 100, u128::MAX];
    let mut b = Builder::<A, Full>::new_in(64, heap());
    let sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::I128), Param::of(Ty::I64)], &[Param::of(Ty::I64)]);
    b.set_signature(sig);
    let entry = b.create_block(BlockKind::Normal);
    let (join, plain, other) = (b.create_block(BlockKind::Normal), b.create_block(BlockKind::Normal), b.create_block(BlockKind::Normal));
    b.begin(entry);
    let (x, y) = (b.param(Ty::I128), b.param(Ty::I64));
    let numbers: std::vec::Vec<_> = (0..cases.len()).map(|i| [b.iconst(Ty::I64, i as u128 + 10)]).collect();
    let to: std::vec::Vec<_> = cases.iter().zip(&numbers).enumerate().map(|(i, (&c, n))| (c, if i == 0 { (plain, &[][..]) } else { (join, &n[..]) })).collect();
    b.switch(x, (other, &[]), &to);
    b.begin(plain);
    let ten = b.iconst(Ty::I64, 10);
    b.ret(&[ten]);
    b.begin(other);
    b.ret(&[y]);
    b.begin(join);
    let n = b.param(Ty::I64);
    b.ret(&[n]);
    let placed = placed_on(&b.finish_checked().expect("builds"), X86_64_LINUX);
    // SAFETY: an emitted System V function of an `i128` and an `i64`.
    let f = unsafe { core::mem::transmute::<usize, extern "C" fn(u128, u64) -> u64>(placed.code_address() as usize) };
    for (i, c) in cases.into_iter().enumerate() {
        assert_eq!(f(c, 7), i as u64 + 10, "case {c:#x}");
        for near in [c ^ 1 << 127, c ^ 1 << 65, c ^ 2, c.rotate_left(64)] {
            let want = cases.iter().position(|&k| k == near).map_or(7, |k| k as u64 + 10);
            assert_eq!(f(near, 7), want, "{near:#x}, near case {c:#x}");
        }
    }
}

/// An access through `ptr + (i << k)` of `1 << k` bytes: a scalar's shift is folded into its
/// address, a 16- or 32-byte vector's is not (an address scales by 8 at most). Folded, the vector's
/// address was never made and the function was refused ("unallocated x64 GPR").
#[test]
fn an_index_scaled_by_the_size_of_its_access_is_read_and_written() {
    let vector = |lanes| Ty::vector(blaze_lir::Scalar::I8, lanes).expect("a vector type");
    let avx = Machine { features: Machine::AVX2, ..X86_64_LINUX };
    let shapes = [(Ty::I8, 0, X86_64_LINUX), (Ty::I16, 1, X86_64_LINUX), (Ty::I32, 2, X86_64_LINUX), (Ty::I64, 3, X86_64_LINUX), (vector(16), 4, X86_64_LINUX), (vector(32), 5, avx)];
    for (ty, shift, machine) in shapes {
        if machine.features != 0 && !std::is_x86_feature_detected!("avx2") {
            continue;
        }
        let mut b = Builder::<A, Full>::new_in(64, heap());
        let sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::PTR), Param::of(Ty::PTR), Param::of(Ty::I64)], &[Param::of(Ty::I64)]);
        b.set_signature(sig);
        let entry = b.create_block(BlockKind::Normal);
        b.begin(entry);
        let (dst, src, i) = (b.param(Ty::PTR), b.param(Ty::PTR), b.param(Ty::I64));
        let k = b.iconst(Ty::I64, shift);
        let from = b.binary(Op::Shl, Flags::NONE, i, k);
        let from = b.ptr_add(Flags::NONE, src, from);
        let v = b.load(ty, Flags::NONE, from, 0, MemAttrs::default());
        // Another index: the builder shares one shift between equal ones, and a shared one is not folded.
        let one = b.iconst(Ty::I64, 1);
        let next = b.binary(Op::Add, Flags::NONE, i, one);
        let to = b.binary(Op::Shl, Flags::NONE, next, k);
        let to = b.ptr_add(Flags::NONE, dst, to);
        b.store(Flags::NONE, v, to, 0, MemAttrs::default());
        b.ret(&[i]);
        let exec = placed_on(&b.finish_checked().expect("builds"), machine);
        let src: [u8; 160] = core::array::from_fn(|i| i as u8 + 1);
        for i in 0..4usize {
            let mut dst = [0u8; 160];
            call3(&exec, dst.as_mut_ptr() as u64, src.as_ptr() as u64, i as u64);
            let at = (i + 1) << shift..(i + 2) << shift;
            for (j, &b) in dst.iter().enumerate() {
                assert_eq!(b, if at.contains(&j) { src[j - (1 << shift)] } else { 0 }, "{} bytes, index {i}, byte {j}", 1 << shift);
            }
        }
    }
}

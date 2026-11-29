//! x86-64 code run on an x86-64 host (docs/v2/plan/design/x86-64.md): Sota's x86-64 selector's
//! machine code mapped and called, so what it does is seen, not read off its bytes.

use std::alloc::Global;

use blaze_inproc::exec::Executable;
use blaze_lir::{
    Builder, Flags, Full, Op, Ty,
    builder::{MemAttrs, Param, Variadic},
    func::{BlockKind, Conv, Func},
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

const X86_64_LINUX: Machine = Machine { arch: Arch::X86_64, os: Os::Linux, features: 0 };

/// `f(dst, src_or_byte, len) -> ptr`: `op` (memcpy or memset) of `len` bytes, then `dst` returned,
/// so a value held in `rdi` across the operation is seen to survive it.
fn bulk_then_dst(op: Op) -> Func<Global> {
    let mut b = Builder::<Global, Full>::new_in(64, Global);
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

fn placed(func: &Func<Global>) -> Executable {
    let alloc = blaze_own::testing::heap().alloc();
    let verified = blaze_lir::verify(func.view()).expect("the test's function is LIR");
    let emitted = Sota::standalone().emit(verified, &NoNames, X86_64_LINUX, alloc).unwrap_or_else(|e| panic!("x86-64 emits: {e:?}"));
    assert!(emitted.relocs.is_empty(), "the function names nothing outside itself");
    let code = emitted.code;
    Executable::written(code.len(), 0, |out, _| out.copy_from_slice(&code)).expect("the code maps")
}

fn call3(exec: &Executable, a: u64, b: u64, c: u64) -> u64 {
    // SAFETY: the code is an emitted System V function of three integer parameters and one
    // integer return, mapped executable for as long as `exec` lives, naming nothing outside.
    let f = unsafe { std::mem::transmute::<usize, extern "C" fn(u64, u64, u64) -> u64>(exec.code_address() as usize) };
    f(a, b, c)
}

/// `memcpy` copies exactly `len` bytes for every length 0..=70 (the bytes past them untouched),
/// and `dst`, held across it, is returned unchanged.
#[test]
fn memcpy_copies_exactly_its_bytes() {
    let exec = placed(&bulk_then_dst(Op::Memcpy));
    let src: Vec<u8> = (0..80u8).map(|i| i.wrapping_mul(7).wrapping_add(1)).collect();
    for len in 0..=70usize {
        let mut dst = vec![0xEEu8; 80];
        let got = call3(&exec, dst.as_mut_ptr() as u64, src.as_ptr() as u64, len as u64);
        assert_eq!(got, dst.as_ptr() as u64, "dst survives the copy (len {len})");
        assert_eq!(&dst[..len], &src[..len], "the copied bytes (len {len})");
        assert!(dst[len..].iter().all(|&b| b == 0xEE), "nothing past len {len} written");
    }
}

/// `memmove` of a run-time length matches `copy_within` for overlap in both directions and none,
/// every length 0..=70 and shift 1..=9, the bytes outside untouched; `dst` survives.
#[test]
fn memmove_matches_copy_within_both_ways() {
    let exec = placed(&bulk_then_dst(Op::Memmove));
    for len in 0..=70usize {
        for shift in 1..=9usize {
            for forward in [true, false] {
                let fresh: Vec<u8> = (0..100u8).collect();
                let (src_at, dst_at) = if forward { (20, 20 + shift) } else { (20 + shift, 20) };
                let mut want = fresh.clone();
                want.copy_within(src_at..src_at + len, dst_at);
                let mut got = fresh.clone();
                let base = got.as_mut_ptr() as u64;
                let r = call3(&exec, base + dst_at as u64, base + src_at as u64, len as u64);
                assert_eq!(r, base + dst_at as u64, "dst survives (len {len}, shift {shift})");
                assert_eq!(got, want, "len {len}, shift {shift}, dst {} src", if forward { "above" } else { "below" });
            }
        }
    }
}

/// `f(x: ty) -> i64 = match x { cases[i] => 10 * (i + 1), _ => 99 }`, one block per arm.
fn switch_of(ty: Ty, cases: &[u128]) -> Func<Global> {
    let mut b = Builder::<Global, Full>::new_in(64, Global);
    let sig = b.sig(Conv::C, Variadic::No, &[Param::of(ty)], &[Param::of(Ty::I64)]);
    b.set_signature(sig);
    let entry = b.create_block(BlockKind::Normal);
    let arms: Vec<_> = cases.iter().map(|_| b.create_block(BlockKind::Normal)).collect();
    let default = b.create_block(BlockKind::Normal);
    b.begin(entry);
    let x = b.param(ty);
    let pairs: Vec<(u128, blaze_lir::builder::To<'_>)> = cases.iter().zip(&arms).map(|(&v, &blk)| (v, (blk, &[][..]))).collect();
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
    assert_eq!(call1(&exec, 0), 10);
    assert_eq!(call1(&exec, 5), 20);
    assert_eq!(call1(&exec, 1 << 40), 30);
    assert_eq!(call1(&exec, (-3i64).cast_unsigned()), 40);
    assert_eq!(call1(&exec, 6), 99);
    assert_eq!(call1(&exec, (1 << 40) + 1), 99);
    let byte = placed(&switch_of(Ty::I8, &[1, 200]));
    assert_eq!(call1(&byte, 0xDEAD_BE00 | 1), 10, "only the low byte is the value");
    assert_eq!(call1(&byte, 0xFF00 | 200), 20);
    assert_eq!(call1(&byte, 2), 99);
}

/// `memset` fills exactly `len` bytes with the byte for every length 0..=70, and `dst` survives.
#[test]
fn memset_fills_exactly_its_bytes() {
    let exec = placed(&bulk_then_dst(Op::Memset));
    for len in 0..=70usize {
        let mut dst = vec![0x11u8; 80];
        let got = call3(&exec, dst.as_mut_ptr() as u64, 0xA5, len as u64);
        assert_eq!(got, dst.as_ptr() as u64, "dst survives the fill (len {len})");
        assert!(dst[..len].iter().all(|&b| b == 0xA5), "the filled bytes (len {len})");
        assert!(dst[len..].iter().all(|&b| b == 0x11), "nothing past len {len} written");
    }
}

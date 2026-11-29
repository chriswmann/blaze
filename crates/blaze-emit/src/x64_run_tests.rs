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

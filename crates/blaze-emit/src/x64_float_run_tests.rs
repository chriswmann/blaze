//! The x86-64 selector's float operations run on an x86-64 host, each against Rust's own.
//!
//! Every value of a table of the hard ones (zeros, infinities, NaNs, halves, the integer types'
//! ends and their neighbours) and of pseudo-random bit patterns goes through each operation, on
//! the base machine and on one with AVX2. Each function returns its first operand, so an
//! operation that wrote over a live register is seen.

use blaze_lir::{
    Builder, Flags, Full, Op, Ty,
    builder::{MemAttrs, Param, Variadic},
    func::{BlockKind, Conv, Func},
};
use blaze_text::{Writes, show_with};
use blaze_tier::Machine;

use super::x64_run_tests::{A, X86_64_LINUX, heap, linked_on, placed_on};

const MACHINES: [Machine; 2] = [X86_64_LINUX, Machine { features: Machine::AVX2, ..X86_64_LINUX }];

/// `f(x, y, z, out) -> x`: `*out = op(x[, y[, z]])` of type `to`.
fn stored(op: Op, from: Ty, to: Ty) -> Func<A> {
    let mut b = Builder::<A, Full>::new_in(64, heap());
    let sig = b.sig(Conv::C, Variadic::No, &[Param::of(from), Param::of(from), Param::of(from), Param::of(Ty::PTR)], &[Param::of(from)]);
    b.set_signature(sig);
    let entry = b.create_block(BlockKind::Normal);
    b.begin(entry);
    let (x, y, z, out) = (b.param(from), b.param(from), b.param(from), b.param(Ty::PTR));
    let r = match op {
        Op::Fpext | Op::Fptrunc | Op::FptoSi | Op::FptoUi | Op::UitoFp | Op::SitoFp => b.convert(op, Flags::NONE, to, x),
        Op::FminNum | Op::FmaxNum | Op::Fminimum | Op::Fmaximum | Op::Fcopysign | Op::Frem => b.binary(op, Flags::NONE, x, y),
        Op::Fma => b.ternary(op, Flags::NONE, x, y, z),
        _ => b.unary(op, Flags::NONE, x),
    };
    b.store(Flags::NONE, r, out, 0, MemAttrs::default());
    b.ret(&[x]);
    b.finish_checked().expect("builds")
}

fn doubles() -> impl Iterator<Item = f64> {
    let ends = [7i32, 8, 15, 16, 31, 32, 52, 53, 63, 64, 127, 128].into_iter().flat_map(|e| {
        let p = 2f64.powi(e);
        [p, p.next_down(), p.next_up(), p - 1.0, p - 0.5, p + 0.5]
    });
    let small = [0.0, 0.5, 0.49999999999999994, 0.5f64.next_up(), 1.0, 1.0f64.next_down(), 1.5, 2.5, 3.5, 4503599627370495.5];
    let odd = [f64::INFINITY, f64::NAN, f64::MIN_POSITIVE, 5e-324, f64::MAX];
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let random = core::iter::repeat_with(move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        // Half of them with an exponent near 1, where the rounding is.
        let near = (state & 0x000f_ffff_ffff_ffff) | ((1023 - 4 + (state >> 58)) << 52);
        f64::from_bits(if state & 1 == 0 { state } else { near })
    });
    ends.chain(small).chain(odd).chain(random.take(400)).flat_map(|x| [x, -x])
}

fn singles() -> impl Iterator<Item = f32> {
    let near = [0.49999997f32, 8388607.5, 8388608.0, 4194303.5, 1.0f32.next_down()].into_iter().flat_map(|x| [x, -x]);
    doubles().map(|x| x as f32).chain(near)
}

/// Equal bits, or both NaN (whose payload LIR does not fix).
fn same64(a: f64, b: f64) -> bool {
    a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan())
}

fn same32(a: f32, b: f32) -> bool {
    a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan())
}

/// The one of `x` and `y` that `op` chooses, or `None` for "either" (`..Num` of the two zeros).
fn chosen(op: Op, x: f64, y: f64) -> Option<f64> {
    let smaller = matches!(op, Op::FminNum | Op::Fminimum);
    let number = matches!(op, Op::FminNum | Op::FmaxNum);
    if x.is_nan() || y.is_nan() {
        return Some(match (number, x.is_nan()) {
            (false, _) => f64::NAN,
            (true, true) => y,
            (true, false) => x,
        });
    }
    if x == y {
        if number && x == 0.0 {
            return None;
        }
        return Some(if x.is_sign_negative() == smaller { x } else { y });
    }
    Some(if (x < y) == smaller { x } else { y })
}

/// `sqrt`, `abs`, the five roundings, `fpext` and `fptrunc` match Rust's.
#[test]
fn one_operand_operations_match_rust() {
    let ops: [(Op, fn(f64) -> f64, fn(f32) -> f32); 7] = [
        (Op::Sqrt, f64::sqrt, f32::sqrt),
        (Op::Fabs, f64::abs, f32::abs),
        (Op::Floor, f64::floor, f32::floor),
        (Op::Ceil, f64::ceil, f32::ceil),
        (Op::Ftrunc, f64::trunc, f32::trunc),
        (Op::Nearest, f64::round_ties_even, f32::round_ties_even),
        (Op::Fround, f64::round, f32::round),
    ];
    for machine in MACHINES {
        for (op, double, single) in ops {
            let (of64, of32) = (placed_on(&stored(op, Ty::F64, Ty::F64), machine), placed_on(&stored(op, Ty::F32, Ty::F32), machine));
            // SAFETY: emitted System V functions of three floats and a pointer.
            let (f, g) = unsafe {
                (
                    core::mem::transmute::<usize, extern "C" fn(f64, f64, f64, *mut f64) -> f64>(of64.code_address() as usize),
                    core::mem::transmute::<usize, extern "C" fn(f32, f32, f32, *mut f32) -> f32>(of32.code_address() as usize),
                )
            };
            for x in doubles() {
                let mut out = 7.0;
                let kept = f(x, 1.0, 2.0, &mut out);
                assert!(same64(kept, x), "{} f64 keeps its operand 0x{:x}", op.name(), x.to_bits());
                assert!(same64(out, double(x)), "{} f64 of 0x{:x}: 0x{:x}, not 0x{:x}, features {}", op.name(), x.to_bits(), out.to_bits(), double(x).to_bits(), machine.features);
            }
            for x in singles() {
                let mut out = 7.0;
                let kept = g(x, 1.0, 2.0, &mut out);
                assert!(same32(kept, x), "{} f32 keeps its operand 0x{:x}", op.name(), x.to_bits());
                assert!(same32(out, single(x)), "{} f32 of 0x{:x}: 0x{:x}, not 0x{:x}, features {}", op.name(), x.to_bits(), out.to_bits(), single(x).to_bits(), machine.features);
            }
        }
    }
    let (wide, narrow) = (placed_on(&stored(Op::Fpext, Ty::F32, Ty::F64), X86_64_LINUX), placed_on(&stored(Op::Fptrunc, Ty::F64, Ty::F32), X86_64_LINUX));
    // SAFETY: emitted System V functions of three floats and a pointer.
    let (f, g) = unsafe {
        (
            core::mem::transmute::<usize, extern "C" fn(f32, f32, f32, *mut f64) -> f32>(wide.code_address() as usize),
            core::mem::transmute::<usize, extern "C" fn(f64, f64, f64, *mut f32) -> f64>(narrow.code_address() as usize),
        )
    };
    for x in singles() {
        let mut out = 7.0;
        assert!(same32(f(x, 1.0, 2.0, &mut out), x) && same64(out, f64::from(x)), "fpext of 0x{:x}: 0x{:x}", x.to_bits(), out.to_bits());
    }
    for x in doubles() {
        let mut out = 7.0;
        assert!(same64(g(x, 1.0, 2.0, &mut out), x) && same32(out, x as f32), "fptrunc of 0x{:x}: 0x{:x}", x.to_bits(), out.to_bits());
    }
}

/// `fmin_num`, `fmax_num` give the number for a NaN; `fminimum`, `fmaximum` give the NaN and
/// order the zeros; `fcopysign` takes only the sign of its second operand.
#[test]
fn two_operand_operations_follow_their_nan_and_zero_rules() {
    let hard = [0.0f64, 1.0, 1.5, 1e300, f64::INFINITY, f64::NAN, 5e-324].map(|x| [x, -x]);
    for op in [Op::FminNum, Op::FmaxNum, Op::Fminimum, Op::Fmaximum, Op::Fcopysign] {
        let (of64, of32) = (placed_on(&stored(op, Ty::F64, Ty::F64), X86_64_LINUX), placed_on(&stored(op, Ty::F32, Ty::F32), X86_64_LINUX));
        // SAFETY: emitted System V functions of three floats and a pointer.
        let (f, g) = unsafe {
            (
                core::mem::transmute::<usize, extern "C" fn(f64, f64, f64, *mut f64) -> f64>(of64.code_address() as usize),
                core::mem::transmute::<usize, extern "C" fn(f32, f32, f32, *mut f32) -> f32>(of32.code_address() as usize),
            )
        };
        for &x in hard.as_flattened() {
            for &y in hard.as_flattened() {
                let (mut wide, mut narrow) = (7.0, 7.0);
                assert!(same64(f(x, y, 2.0, &mut wide), x), "{} keeps its operand", op.name());
                let (xs, ys) = (x as f32, y as f32);
                assert!(same32(g(xs, ys, 2.0, &mut narrow), xs), "{} keeps its operand", op.name());
                if op == Op::Fcopysign {
                    bstd::test::assert_eq!(wide.to_bits(), x.copysign(y).to_bits(), show_with(|o| _ = o.str("fcopysign f64")));
                    bstd::test::assert_eq!(narrow.to_bits(), xs.copysign(ys).to_bits(), show_with(|o| _ = o.str("fcopysign f32")));
                    continue;
                }
                let want = chosen(op, x, y);
                assert!(want.map_or(wide == 0.0, |w| same64(wide, w)), "{} f64 (0x{:x}, 0x{:x}): 0x{:x}", op.name(), x.to_bits(), y.to_bits(), wide.to_bits());
                let want = chosen(op, f64::from(xs), f64::from(ys));
                assert!(want.map_or(narrow == 0.0, |w| same32(narrow, w as f32)), "{} f32 (0x{:x}, 0x{:x}): 0x{:x}", op.name(), xs.to_bits(), ys.to_bits(), narrow.to_bits());
            }
        }
    }
}

/// `fptosi` and `fptoui` are Rust's `as` at 8, 16, 32 and 64 bits: truncated, saturated, 0 for
/// a NaN.
#[test]
fn float_to_int_matches_rust() {
    macro_rules! check {
        ($($op:expr, $ty:expr, $int:ty;)*) => {$({
            let (of64, of32) = (placed_on(&stored($op, Ty::F64, $ty), X86_64_LINUX), placed_on(&stored($op, Ty::F32, $ty), X86_64_LINUX));
            // SAFETY: emitted System V functions of three floats and a pointer.
            let (f, g) = unsafe {
                (
                    core::mem::transmute::<usize, extern "C" fn(f64, f64, f64, *mut $int) -> f64>(of64.code_address() as usize),
                    core::mem::transmute::<usize, extern "C" fn(f32, f32, f32, *mut $int) -> f32>(of32.code_address() as usize),
                )
            };
            for x in doubles() {
                let mut out: $int = 7;
                assert!(same64(f(x, 1.0, 2.0, &mut out), x), "the operand is kept");
                assert!(out == x as $int, "0x{:x} f64 as {}: 0x{:x}, not 0x{:x}", x.to_bits(), stringify!($int), out, x as $int);
            }
            for x in singles() {
                let mut out: $int = 7;
                assert!(same32(g(x, 1.0, 2.0, &mut out), x), "the operand is kept");
                assert!(out == x as $int, "0x{:x} f32 as {}: 0x{:x}, not 0x{:x}", x.to_bits(), stringify!($int), out, x as $int);
            }
        })*};
    }
    check! {
        Op::FptoSi, Ty::I8, i8; Op::FptoSi, Ty::I16, i16; Op::FptoSi, Ty::I32, i32; Op::FptoSi, Ty::I64, i64;
        Op::FptoUi, Ty::I8, u8; Op::FptoUi, Ty::I16, u16; Op::FptoUi, Ty::I32, u32; Op::FptoUi, Ty::I64, u64;
    }
}

/// `frem`, and `fma` on a machine without the instruction, call libm's routines, and the
/// 128-bit conversions compiler_builtins', with the first operand live across each call.
#[test]
fn routine_operations_match_rust() {
    let (rem, fused) = (linked_on(&stored(Op::Frem, Ty::F64, Ty::F64), X86_64_LINUX), linked_on(&stored(Op::Fma, Ty::F64, Ty::F64), X86_64_LINUX));
    let (rem32, fused32) = (linked_on(&stored(Op::Frem, Ty::F32, Ty::F32), X86_64_LINUX), linked_on(&stored(Op::Fma, Ty::F32, Ty::F32), X86_64_LINUX));
    type Of64 = extern "C" fn(f64, f64, f64, *mut f64) -> f64;
    type Of32 = extern "C" fn(f32, f32, f32, *mut f32) -> f32;
    // SAFETY: emitted System V functions of three floats and a pointer, their routines linked.
    let (rem, fused, rem32, fused32) = unsafe {
        (
            core::mem::transmute::<usize, Of64>(rem.code_address() as usize),
            core::mem::transmute::<usize, Of64>(fused.code_address() as usize),
            core::mem::transmute::<usize, Of32>(rem32.code_address() as usize),
            core::mem::transmute::<usize, Of32>(fused32.code_address() as usize),
        )
    };
    for (x, y, z) in [(5.5f64, 2.0, 1.0), (-5.5, 2.0, 0.1), (1.0 + f64::EPSILON, 1.0 - f64::EPSILON, -1.0), (0.1, 10.0, -1.0), (7.0, 0.0, 1.0)] {
        let mut out = 7.0;
        assert!(rem(x, y, z, &mut out) == x && same64(out, x % y), "frem f64");
        assert!(fused(x, y, z, &mut out) == x && same64(out, x.mul_add(y, z)), "fma f64");
        let (x, y, z) = (x as f32, y as f32, z as f32);
        let mut out = 7.0;
        assert!(rem32(x, y, z, &mut out) == x && same32(out, x % y), "frem f32");
        assert!(fused32(x, y, z, &mut out) == x && same32(out, x.mul_add(y, z)), "fma f32");
    }
    macro_rules! to_wide {
        ($($op:expr, $float:ident, $ty:expr, $values:expr, $int:ty;)*) => {$({
            let exec = linked_on(&stored($op, $ty, Ty::I128), X86_64_LINUX);
            // SAFETY: as above.
            let f = unsafe { core::mem::transmute::<usize, extern "C" fn($float, $float, $float, *mut $int) -> $float>(exec.code_address() as usize) };
            for x in $values {
                let mut out: $int = 7;
                assert!(f(x, 1.0, 2.0, &mut out).to_bits() == x.to_bits() && out == x as $int, "0x{:x} as {}: 0x{:x}", x.to_bits(), stringify!($int), out);
            }
        })*};
    }
    to_wide! {
        Op::FptoSi, f64, Ty::F64, doubles(), i128; Op::FptoUi, f64, Ty::F64, doubles(), u128;
        Op::FptoSi, f32, Ty::F32, singles(), i128; Op::FptoUi, f32, Ty::F32, singles(), u128;
    }
    macro_rules! from_wide {
        ($($op:expr, $float:ident, $ty:expr, $int:ty;)*) => {$({
            let mut b = Builder::<A, Full>::new_in(64, heap());
            let sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::I128)], &[Param::of($ty)]);
            b.set_signature(sig);
            let entry = b.create_block(BlockKind::Normal);
            b.begin(entry);
            let x = b.param(Ty::I128);
            let r = b.convert($op, Flags::NONE, $ty, x);
            b.ret(&[r]);
            let exec = linked_on(&b.finish_checked().expect("builds"), X86_64_LINUX);
            // SAFETY: an emitted System V function of one 128-bit integer, its routine linked.
            let f = unsafe { core::mem::transmute::<usize, extern "C" fn($int) -> $float>(exec.code_address() as usize) };
            for x in [0u128, 1, u128::MAX, 1 << 127, (1 << 127) - 1, (1 << 64) + 1, 0x0123_4567_89ab_cdef_fedc_ba98_7654_3210] {
                assert!(f(x as $int).to_bits() == (x as $int as $float).to_bits(), "0x{:x} as {}", x, stringify!($float));
            }
        })*};
    }
    from_wide! {
        Op::SitoFp, f64, Ty::F64, i128; Op::UitoFp, f64, Ty::F64, u128;
        Op::SitoFp, f32, Ty::F32, i128; Op::UitoFp, f32, Ty::F32, u128;
    }
}

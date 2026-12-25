//! The x86-64 selector's vector operations and the instructions of LIR's x86-64 table, run on an
//! x86-64 host.
//!
//! A table row is checked against `core::arch`'s function of the same instruction, on fixed
//! pseudo-random operands; a vector operation against the same operation lane by lane in Rust.
//! Each test function is built twice: with its operands dead after the operation, so the result may
//! take an operand's register, and with them stored after it, so an operation that wrote over a
//! live register is seen.

use core::arch::x86_64::*;

use blaze_inproc::exec::Executable;
use blaze_lir::{
    Builder, Flags, Full, IntCond, Op, Scalar, Ty, Value,
    builder::{MemAttrs, Param, Variadic},
    func::{BlockKind, Conv, Func},
    x86_target::{self, Form, Row, VECTOR},
};
use blaze_text::{Writes, show_with};
use blaze_tier::Machine;

use super::x64_run_tests::{A, X86_64_LINUX, heap, placed_on};

type V = [u8; 16];

/// How many vectors a `live` function holds across the operation besides its operands, enough that
/// with them every allocated `xmm` register is taken: the one loaded from byte `k + 1` of the
/// operands, for each `k`.
const PRESSURE: usize = 11;

/// The result and the operands' copies of `f(in: &[V; 3], out: &mut [V; 4 + PRESSURE])`; the vectors
/// held besides them are checked here.
fn call(exec: &Executable, operands: &[V; 3]) -> [V; 4] {
    let mut out = [[0xEE; 16]; 4 + PRESSURE];
    // SAFETY: an emitted System V function of two pointers that reads three 16-byte vectors at the
    // first and writes at most `4 + PRESSURE` at the second, mapped as long as `exec` lives.
    let f = unsafe { core::mem::transmute::<usize, extern "C" fn(*const V, *mut V)>(exec.code_address() as usize) };
    f(operands.as_ptr(), out.as_mut_ptr());
    let held = &out[4..];
    if held.iter().any(|v| *v != [0xEE; 16]) {
        for (k, vector) in held.iter().enumerate() {
            bstd::test::assert_eq!(vector[..], operands.as_flattened()[k + 1..][..16], show_with(|o| _ = o.str("held vector ").int(k)));
        }
    }
    core::array::from_fn(|k| out[k])
}

/// `f(in, out)`: `out[0] = make(in[0], in[1], in[2])`, each operand loaded as `ty`; with `live`, the
/// operands stored after it at `out[1..4]` and [`PRESSURE`] more vectors held across it.
fn function(features: &str, ty: Ty, live: bool, make: impl Fn(&mut Builder<A, Full>, [Value; 3]) -> Value) -> Func<A> {
    let mut b = Builder::<A, Full>::new_in(64, heap());
    let sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::PTR), Param::of(Ty::PTR)], &[]);
    b.set_signature(sig);
    b.set_features(features);
    let entry = b.create_block(BlockKind::Normal);
    b.begin(entry);
    let (from, to) = (b.param(Ty::PTR), b.param(Ty::PTR));
    let operands = [0, 16, 32].map(|at| b.load(ty, Flags::NONE, from, at, MemAttrs::default()));
    let held: Vec<Value> = match live {
        true => (0..PRESSURE).map(|k| b.load(ty, Flags::NONE, from, k as i32 + 1, MemAttrs::aligned(0))).collect(),
        false => Vec::new(),
    };
    let made = make(&mut b, operands);
    b.store(Flags::NONE, made, to, 0, MemAttrs::default());
    for (k, &value) in held.iter().enumerate() {
        b.store(Flags::NONE, value, to, 16 * (k as i32 + 4), MemAttrs::default());
    }
    if live {
        for (k, value) in operands.into_iter().enumerate() {
            b.store(Flags::NONE, value, to, 16 * (k as i32 + 1), MemAttrs::default());
        }
    }
    b.ret(&[]);
    b.finish_checked().expect("builds")
}

/// Pseudo-random operands, the same each run: whole ones, ones of small lanes and ones whose lanes
/// repeat between operands, so equalities, saturations and counts in range all happen.
fn operands() -> impl Iterator<Item = [V; 3]> {
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    (0..96).map(move |case| {
        let mut made = [[0u8; 16]; 3];
        for (k, vector) in made.iter_mut().enumerate() {
            for byte in vector.iter_mut() {
                let r = next();
                *byte = match case % 4 {
                    0 => (r >> 9) as u8,
                    1 => [0, 1, 0x7f, 0x80, 0xff, 2][(r % 6) as usize],
                    2 => 0,
                    _ => (r >> 60) as u8,
                };
            }
            if case % 4 == 2 {
                // Four small floats, or counts.
                for (lane, bytes) in vector.chunks_exact_mut(4).enumerate() {
                    let r = next();
                    let word = if k == 1 && lane % 2 == 1 { (r % 40) as u32 } else { ((r % 4000) as f32 / 16.0 - 100.0).to_bits() };
                    bytes.copy_from_slice(&word.to_le_bytes());
                }
            }
        }
        if case % 3 == 0 {
            let first = made[0];
            made[1][4..12].copy_from_slice(&first[4..12]);
        }
        made
    })
}

/// The immediate operand each immediate row is tried with, and its function: `f(a, b, c)`.
type Oracle = unsafe fn(__m128i, __m128i, __m128i) -> __m128i;

fn vector(v: V) -> __m128i {
    // SAFETY: the same 16 bytes.
    unsafe { core::mem::transmute::<V, __m128i>(v) }
}

fn bytes(v: __m128i) -> V {
    // SAFETY: the same 16 bytes.
    unsafe { core::mem::transmute::<__m128i, V>(v) }
}

macro_rules! oracles {
    ($($name:literal, $imm:expr, $feature:tt, |$a:ident, $b:ident, $c:ident| $body:expr;)*) => {
        &[$((
            concat!("blaze.x86.", $name),
            $imm,
            $feature,
            || std::is_x86_feature_detected!($feature),
            {
                #[target_feature(enable = $feature)]
                #[allow(unused_variables)]
                unsafe fn oracle($a: __m128i, $b: __m128i, $c: __m128i) -> __m128i {
                    $body
                }
                oracle
            },
        )),*]
    };
}

/// A row's name, the immediate it is given (0 for none), the feature it needs, whether this CPU has
/// it, and `core::arch`'s function.
type Case = (&'static str, u32, &'static str, fn() -> bool, Oracle);

fn ps(v: __m128i) -> __m128 {
    // SAFETY: a cast of the same 16 bytes.
    unsafe { core::mem::transmute(v) }
}

fn pd(v: __m128i) -> __m128d {
    // SAFETY: a cast of the same 16 bytes.
    unsafe { core::mem::transmute(v) }
}

fn si(v: __m128) -> __m128i {
    // SAFETY: a cast of the same 16 bytes.
    unsafe { core::mem::transmute(v) }
}

fn sid(v: __m128d) -> __m128i {
    // SAFETY: a cast of the same 16 bytes.
    unsafe { core::mem::transmute(v) }
}

const CASES: &[Case] = oracles! {
    "pavgb", 0, "sse2", |a, b, c| _mm_avg_epu8(a, b);
    "pavgw", 0, "sse2", |a, b, c| _mm_avg_epu16(a, b);
    "pmaddwd", 0, "sse2", |a, b, c| _mm_madd_epi16(a, b);
    "pmulhw", 0, "sse2", |a, b, c| _mm_mulhi_epi16(a, b);
    "pmulhuw", 0, "sse2", |a, b, c| _mm_mulhi_epu16(a, b);
    "psadbw", 0, "sse2", |a, b, c| _mm_sad_epu8(a, b);
    "psllw", 0, "sse2", |a, b, c| _mm_sll_epi16(a, b);
    "pslld", 0, "sse2", |a, b, c| _mm_sll_epi32(a, b);
    "psllq", 0, "sse2", |a, b, c| _mm_sll_epi64(a, b);
    "psraw", 0, "sse2", |a, b, c| _mm_sra_epi16(a, b);
    "psrad", 0, "sse2", |a, b, c| _mm_sra_epi32(a, b);
    "psrlw", 0, "sse2", |a, b, c| _mm_srl_epi16(a, b);
    "psrld", 0, "sse2", |a, b, c| _mm_srl_epi32(a, b);
    "psrlq", 0, "sse2", |a, b, c| _mm_srl_epi64(a, b);
    "packsswb", 0, "sse2", |a, b, c| _mm_packs_epi16(a, b);
    "packssdw", 0, "sse2", |a, b, c| _mm_packs_epi32(a, b);
    "packuswb", 0, "sse2", |a, b, c| _mm_packus_epi16(a, b);
    "minps", 0, "sse", |a, b, c| si(_mm_min_ps(ps(a), ps(b)));
    "minpd", 0, "sse2", |a, b, c| sid(_mm_min_pd(pd(a), pd(b)));
    "minss", 0, "sse", |a, b, c| si(_mm_min_ss(ps(a), ps(b)));
    "minsd", 0, "sse2", |a, b, c| sid(_mm_min_sd(pd(a), pd(b)));
    "maxps", 0, "sse", |a, b, c| si(_mm_max_ps(ps(a), ps(b)));
    "maxpd", 0, "sse2", |a, b, c| sid(_mm_max_pd(pd(a), pd(b)));
    "maxss", 0, "sse", |a, b, c| si(_mm_max_ss(ps(a), ps(b)));
    "maxsd", 0, "sse2", |a, b, c| sid(_mm_max_sd(pd(a), pd(b)));
    "rcpps", 0, "sse", |a, b, c| si(_mm_rcp_ps(ps(a)));
    "rsqrtps", 0, "sse", |a, b, c| si(_mm_rsqrt_ps(ps(a)));
    "cmpps", 1, "sse", |a, b, c| si(_mm_cmplt_ps(ps(a), ps(b)));
    "cmppd", 2, "sse2", |a, b, c| sid(_mm_cmple_pd(pd(a), pd(b)));
    "cmpss", 4, "sse", |a, b, c| si(_mm_cmpneq_ss(ps(a), ps(b)));
    "cmpsd", 0, "sse2", |a, b, c| sid(_mm_cmpeq_sd(pd(a), pd(b)));
    "cvtps2dq", 0, "sse2", |a, b, c| _mm_cvtps_epi32(ps(a));
    "cvttps2dq", 0, "sse2", |a, b, c| _mm_cvttps_epi32(ps(a));
    "cvtpd2dq", 0, "sse2", |a, b, c| _mm_cvtpd_epi32(pd(a));
    "cvttpd2dq", 0, "sse2", |a, b, c| _mm_cvttpd_epi32(pd(a));
    "cvtsd2ss", 0, "sse2", |a, b, c| si(_mm_cvtsd_ss(ps(a), pd(b)));
    "pshufb", 0, "ssse3", |a, b, c| _mm_shuffle_epi8(a, b);
    "pmaddubsw", 0, "ssse3", |a, b, c| _mm_maddubs_epi16(a, b);
    "psignb", 0, "ssse3", |a, b, c| _mm_sign_epi8(a, b);
    "psignw", 0, "ssse3", |a, b, c| _mm_sign_epi16(a, b);
    "psignd", 0, "ssse3", |a, b, c| _mm_sign_epi32(a, b);
    "pmulhrsw", 0, "ssse3", |a, b, c| _mm_mulhrs_epi16(a, b);
    "packusdw", 0, "sse4.1", |a, b, c| _mm_packus_epi32(a, b);
    "phminposuw", 0, "sse4.1", |a, b, c| _mm_minpos_epu16(a);
    "roundps", 9, "sse4.1", |a, b, c| si(_mm_round_ps::<9>(ps(a)));
    "roundpd", 10, "sse4.1", |a, b, c| sid(_mm_round_pd::<10>(pd(a)));
    "roundss", 11, "sse4.1", |a, b, c| si(_mm_round_ss::<11>(ps(a), ps(b)));
    "roundsd", 8, "sse4.1", |a, b, c| sid(_mm_round_sd::<8>(pd(a), pd(b)));
    "insertps", 0x62, "sse4.1", |a, b, c| si(_mm_insert_ps::<0x62>(ps(a), ps(b)));
    "dpps", 0x71, "sse4.1", |a, b, c| si(_mm_dp_ps::<0x71>(ps(a), ps(b)));
    "dppd", 0x33, "sse4.1", |a, b, c| sid(_mm_dp_pd::<0x33>(pd(a), pd(b)));
    "mpsadbw", 5, "sse4.1", |a, b, c| _mm_mpsadbw_epu8::<5>(a, b);
    "aesimc", 0, "aes", |a, b, c| _mm_aesimc_si128(a);
    "aesenc", 0, "aes", |a, b, c| _mm_aesenc_si128(a, b);
    "aesenclast", 0, "aes", |a, b, c| _mm_aesenclast_si128(a, b);
    "aesdec", 0, "aes", |a, b, c| _mm_aesdec_si128(a, b);
    "aesdeclast", 0, "aes", |a, b, c| _mm_aesdeclast_si128(a, b);
    "aeskeygenassist", 0x1b, "aes", |a, b, c| _mm_aeskeygenassist_si128::<0x1b>(a);
    "pclmulqdq", 0x10, "pclmulqdq", |a, b, c| _mm_clmulepi64_si128::<0x10>(a, b);
    "sha1nexte", 0, "sha", |a, b, c| _mm_sha1nexte_epu32(a, b);
    "sha1msg1", 0, "sha", |a, b, c| _mm_sha1msg1_epu32(a, b);
    "sha1msg2", 0, "sha", |a, b, c| _mm_sha1msg2_epu32(a, b);
    "sha1rnds4", 2, "sha", |a, b, c| _mm_sha1rnds4_epu32::<2>(a, b);
    "sha256rnds2", 0, "sha", |a, b, c| _mm_sha256rnds2_epu32(a, b, c);
    "sha256msg1", 0, "sha", |a, b, c| _mm_sha256msg1_epu32(a, b);
    "sha256msg2", 0, "sha", |a, b, c| _mm_sha256msg2_epu32(a, b);
    "vcmpps", 13, "avx", |a, b, c| si(_mm_cmp_ps::<13>(ps(a), ps(b)));
    "vcmppd", 14, "avx", |a, b, c| sid(_mm_cmp_pd::<14>(pd(a), pd(b)));
    "vcmpss", 9, "avx", |a, b, c| si(_mm_cmp_ss::<9>(ps(a), ps(b)));
    "vcmpsd", 30, "avx", |a, b, c| sid(_mm_cmp_sd::<30>(pd(a), pd(b)));
    "vpermilps", 0, "avx", |a, b, c| si(_mm_permutevar_ps(ps(a), b));
    "vpermilpd", 0, "avx", |a, b, c| sid(_mm_permutevar_pd(pd(a), b));
    "vpsllvd", 0, "avx2", |a, b, c| _mm_sllv_epi32(a, b);
    "vpsllvq", 0, "avx2", |a, b, c| _mm_sllv_epi64(a, b);
    "vpsrlvd", 0, "avx2", |a, b, c| _mm_srlv_epi32(a, b);
    "vpsrlvq", 0, "avx2", |a, b, c| _mm_srlv_epi64(a, b);
    "vpsravd", 0, "avx2", |a, b, c| _mm_srav_epi32(a, b);
    "vcvtps2ph", 0, "f16c", |a, b, c| _mm_cvtps_ph::<0>(ps(a));
};

/// The function of `row` on the operands its form takes, its immediate `imm`.
fn of_row(row: &'static Row, imm: u32, feature: &str, live: bool) -> Func<A> {
    let mut features = String::from("+");
    features.push_str(feature);
    function(&features, VECTOR, live, |b, [x, y, z]| {
        let (params, ret) = row.signature();
        let count = params.iter().take_while(|&&ty| ty != Ty::NONE).count();
        let sig = b.sig(Conv::C, Variadic::No, &params.map(Param::of)[..count], &[Param::of(ret)]);
        let id = b.intrinsic(row.name, sig);
        let mut args = [x, y, z];
        if row.takes_imm() {
            args[count - 1] = b.iconst(Ty::I32, u128::from(imm));
        }
        b.target_intrinsic(id, &args[..count])
    })
}

/// `sse2`, `avx` and the like are not all names a function lists; the CPU's own machine is
/// baseline in every case.
#[test]
fn every_vector_row_is_its_instruction() {
    let mut ran = 0;
    for &(name, imm, feature, here, oracle) in CASES {
        let row = x86_target::named(name.as_bytes()).expect("a row");
        if !here() {
            continue;
        }
        ran += 1;
        for live in [false, true] {
            let exec = placed_on(&of_row(row, imm, feature, live), X86_64_LINUX);
            for (case, operands) in operands().enumerate() {
                let [a, b, c] = operands.map(vector);
                // SAFETY: `here` found the feature.
                let want = bytes(unsafe { oracle(a, b, c) });
                let got = call(&exec, &operands);
                let at = || show_with(move |o| _ = o.str(name).str(" case ").int(case).str(if live { ", live" } else { "" }));
                bstd::test::assert_eq!(got[0], want, at());
                if live {
                    bstd::test::assert_eq!(&got[1..], &operands[..], at());
                }
            }
        }
    }
    // Every row of vectors to a vector has a case but the two estimates of one lane, whose first
    // operand's upper lanes `core::arch` gives from the same one.
    let of_vectors = x86_target::ROWS.iter().filter(|row| row.signature().1 == VECTOR);
    let untried = of_vectors.filter(|row| CASES.iter().all(|case| case.0 != row.name)).map(|row| row.name);
    bstd::test::assert_eq!(untried.collect::<Vec<_>>(), ["blaze.x86.rcpss", "blaze.x86.rsqrtss"]);
    assert!(ran >= 60, "only {ran} rows ran: this CPU lacks AES, SHA or AVX2");
}

/// `f(in, out)`: `out[0]` the lanes of `op(in[0], in[1])` as `ty`; every vector operation with a form
/// of its own or made of lanes, on the base machine and with AVX2.
fn of_op(op: Op, ty: Ty, live: bool) -> Func<A> {
    function("", ty, live, |b, [x, y, _]| match op {
        Op::Neg | Op::Not | Op::Fneg | Op::Fabs | Op::Sqrt | Op::Bswap | Op::Popcnt => b.unary(op, Flags::NONE, x),
        Op::SitoFp => {
            let ints = b.convert(Op::Bitcast, Flags::NONE, Ty::vector(Scalar::I32, 4).expect("<4 x i32>"), x);
            b.convert(op, Flags::NONE, ty, ints)
        }
        _ => b.binary(op, Flags::NONE, x, y),
    })
}

macro_rules! lanes {
    ($int:ty, $n:literal, $a:expr, $b:expr, $f:expr) => {{
        let mut out = [0u8; 16];
        let each = size_of::<$int>();
        for k in 0..$n {
            let lane = |v: &V| <$int>::from_le_bytes(core::array::from_fn(|i| v[k * each + i]));
            let made: $int = $f(lane($a), lane($b));
            out[k * each..][..each].copy_from_slice(&made.to_le_bytes());
        }
        out
    }};
}

/// Rust's own `op`, lane by lane.
fn want(op: Op, scalar: Scalar, a: &V, b: &V) -> V {
    macro_rules! ints {
        ($u:ty, $s:ty, $n:literal) => {
            lanes!($u, $n, a, b, |x: $u, y: $u| match op {
                Op::Add => x.wrapping_add(y),
                Op::Sub => x.wrapping_sub(y),
                Op::Mul => x.wrapping_mul(y),
                Op::UaddSat => x.saturating_add(y),
                Op::UsubSat => x.saturating_sub(y),
                Op::SaddSat => x.cast_signed().saturating_add(y.cast_signed()).cast_unsigned(),
                Op::SsubSat => x.cast_signed().saturating_sub(y.cast_signed()).cast_unsigned(),
                Op::Umin => x.min(y),
                Op::Umax => x.max(y),
                Op::Smin => x.cast_signed().min(y.cast_signed()).cast_unsigned(),
                Op::Smax => x.cast_signed().max(y.cast_signed()).cast_unsigned(),
                Op::Neg => x.wrapping_neg(),
                Op::Not => !x,
                Op::Popcnt => x.count_ones() as $u,
                Op::Bswap => x.swap_bytes(),
                _ => unreachable!("not an integer operation of this test"),
            })
        };
    }
    macro_rules! floats {
        ($f:ty, $n:literal) => {
            lanes!($f, $n, a, b, |x: $f, y: $f| match op {
                Op::Fadd => x + y,
                Op::Fsub => x - y,
                Op::Fmul => x * y,
                Op::Fdiv => x / y,
                Op::Fneg => -x,
                Op::Fabs => x.abs(),
                Op::Sqrt => x.sqrt(),
                Op::SitoFp => x.to_bits().cast_signed() as $f,
                _ => unreachable!("not a float operation of this test"),
            })
        };
    }
    match scalar {
        Scalar::I8 => ints!(u8, i8, 16),
        Scalar::I16 => ints!(u16, i16, 8),
        Scalar::I32 => ints!(u32, i32, 4),
        Scalar::I64 => ints!(u64, i64, 2),
        Scalar::F32 => floats!(f32, 4),
        _ => floats!(f64, 2),
    }
}

const BASE_AND_AVX2: [Machine; 2] = [X86_64_LINUX, Machine { features: Machine::AVX2, ..X86_64_LINUX }];

/// Every lane-by-lane operation, held whole or made of lanes, is Rust's operation on each lane.
/// The two answers of a NaN are not told apart: LIR does not fix its payload.
#[test]
fn vector_operations_are_their_lanes() {
    let ints = [
        Op::Add, Op::Sub, Op::Mul, Op::UaddSat, Op::UsubSat, Op::SaddSat, Op::SsubSat, Op::Umin, Op::Umax, Op::Smin, Op::Smax, Op::Neg,
        Op::Not, Op::Popcnt,
    ];
    let floats = [Op::Fadd, Op::Fsub, Op::Fmul, Op::Fdiv, Op::Fneg, Op::Fabs, Op::Sqrt];
    let of_ints = [(Scalar::I8, 16), (Scalar::I16, 8), (Scalar::I32, 4), (Scalar::I64, 2)];
    let mut cases = Vec::new();
    for (scalar, n) in of_ints {
        cases.extend(ints.iter().map(|&op| (op, scalar, n)));
    }
    for (scalar, n) in [(Scalar::F32, 4), (Scalar::F64, 2)] {
        cases.extend(floats.iter().map(|&op| (op, scalar, n)));
    }
    cases.push((Op::SitoFp, Scalar::F32, 4));
    for machine in BASE_AND_AVX2 {
        for &(op, scalar, n) in &cases {
            let ty = Ty::vector(scalar, n).expect("a 128-bit vector");
            for live in [false, true] {
                let exec = placed_on(&of_op(op, ty, live), machine);
                for (case, operands) in operands().enumerate() {
                    let (got, want) = (call(&exec, &operands), want(op, scalar, &operands[0], &operands[1]));
                    let nan_blind = |v: V| match scalar {
                        Scalar::F32 => lanes!(f32, 4, &v, &v, |x: f32, _| if x.is_nan() { f32::NAN } else { x }),
                        Scalar::F64 => lanes!(f64, 2, &v, &v, |x: f64, _| if x.is_nan() { f64::NAN } else { x }),
                        _ => v,
                    };
                    let at = || {
                        show_with(move |o| {
                            _ = o.str(op.name()).str(" x").int(n).str(" case ").int(case).str(if live { ", live" } else { "" }).str(if machine.features == 0 { "" } else { ", avx2" });
                        })
                    };
                    bstd::test::assert_eq!(nan_blind(got[0]), nan_blind(want), at());
                    if live {
                        bstd::test::assert_eq!(&got[1..], &operands[..], at());
                    }
                }
            }
        }
    }
}

/// `<x cond y>`, each lane all ones or all zeros, for every condition and lane width: SSE2's own
/// compares, the 64-bit equality made of two halves, SSE4.2's 64-bit order (the function's own
/// feature), and the ones made of lanes.
#[test]
fn compares_are_their_lanes() {
    type Holds = fn(i128, i128) -> bool;
    let conds: [(IntCond, bool, Holds); 10] = [
        (IntCond::Eq, false, |a, b| a == b),
        (IntCond::Ne, false, |a, b| a != b),
        (IntCond::Ult, false, |a, b| a < b),
        (IntCond::Ule, false, |a, b| a <= b),
        (IntCond::Ugt, false, |a, b| a > b),
        (IntCond::Uge, false, |a, b| a >= b),
        (IntCond::Slt, true, |a, b| a < b),
        (IntCond::Sle, true, |a, b| a <= b),
        (IntCond::Sgt, true, |a, b| a > b),
        (IntCond::Sge, true, |a, b| a >= b),
    ];
    for (features, machine) in [("", X86_64_LINUX), ("+sse4.2", X86_64_LINUX), ("", BASE_AND_AVX2[1])] {
        for (scalar, n, each) in [(Scalar::I8, 16u32, 1usize), (Scalar::I16, 8, 2), (Scalar::I32, 4, 4), (Scalar::I64, 2, 8)] {
            let ty = Ty::vector(scalar, n).expect("a 128-bit vector");
            for (cond, signed, holds) in conds {
                for live in [false, true] {
                    let func = function(features, ty, live, |b, [x, y, _]| {
                        let on = b.icmp(cond, x, y);
                        b.convert(Op::Sext, Flags::NONE, ty, on)
                    });
                    let exec = placed_on(&func, machine);
                    for (case, operands) in operands().enumerate() {
                        let lane = |v: &V, k: usize| {
                            let mut wide = [0u8; 16];
                            wide[..each].copy_from_slice(&v[k * each..][..each]);
                            let bits = u128::from_le_bytes(wide).cast_signed();
                            let up = 128 - 8 * each as u32;
                            if signed { (bits << up) >> up } else { bits }
                        };
                        let mut want = [0u8; 16];
                        for k in 0..n as usize {
                            if holds(lane(&operands[0], k), lane(&operands[1], k)) {
                                want[k * each..][..each].fill(0xff);
                            }
                        }
                        let got = call(&exec, &operands);
                        let at = || {
                            show_with(move |o| {
                                _ = o.str(cond.name()).str(" x").int(n).str(" case ").int(case).str(if live { ", live " } else { " " }).str(features);
                            })
                        };
                        bstd::test::assert_eq!(got[0], want, at());
                        if live {
                            bstd::test::assert_eq!(&got[1..], &operands[..], at());
                        }
                    }
                }
            }
        }
    }
}

/// A vector constant, a lane written into a vector, and a masked load that leaves a lane off a page
/// alone (its address is never read: it is not mapped).
#[test]
fn constants_inserts_and_masked_lanes() {
    let v4 = Ty::vector(Scalar::I32, 4).expect("<4 x i32>");
    for live in [false, true] {
        let func = function("", v4, live, |b, [x, y, _]| {
            let lane = b.extract(y, 2);
            let made = b.insert(x, lane, 1);
            let constant = b.vconst(v4, &[1, 2, 3, 0xffff_fff0]);
            b.binary(Op::Add, Flags::NONE, made, constant)
        });
        let exec = placed_on(&func, X86_64_LINUX);
        for operands in operands() {
            let word = |v: &V, k: usize| u32::from_le_bytes(core::array::from_fn(|i| v[4 * k + i]));
            let (x, y) = (&operands[0], &operands[1]);
            let lanes = [word(x, 0).wrapping_add(1), word(y, 2).wrapping_add(2), word(x, 2).wrapping_add(3), word(x, 3).wrapping_sub(16)];
            let got = call(&exec, &operands);
            bstd::test::assert_eq!(core::array::from_fn::<u32, 4, _>(|k| word(&got[0], k)), lanes);
        }
    }
    // `out[0]`: the lanes of the unmapped address where `in[0] < in[1]`, which is nowhere, else
    // `in[2]`'s.
    let func = function("", v4, true, |b, [x, y, z]| {
        let nowhere = b.iconst(Ty::I64, 16);
        let null = b.convert(Op::FromExposed, Flags::NONE, Ty::PTR, nowhere);
        let least = b.binary(Op::Umin, Flags::NONE, x, y);
        let on = b.icmp(IntCond::Ult, x, least);
        b.masked_load(Op::MaskedLoad, v4, null, on, z, MemAttrs::default())
    });
    let exec = placed_on(&func, X86_64_LINUX);
    for operands in operands() {
        bstd::test::assert_eq!(call(&exec, &operands)[0], operands[2]);
    }
}

/// The rows that give or take integers and memory, each on its instruction's own answer.
#[test]
fn integer_rows_are_their_instructions() {
    let row = |name: &str| x86_target::named(name.as_bytes()).expect("a row");
    let of = |name: &'static str, features: &str, args: usize| -> Executable {
        // `f(a, b, _) -> i64`, the row's result zero-extended; its integer operands truncated.
        let row = row(name);
        let (params, ret) = row.signature();
        let mut b = Builder::<A, Full>::new_in(64, heap());
        let sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::I64), Param::of(Ty::I64)], &[Param::of(Ty::I64)]);
        b.set_signature(sig);
        b.set_features(features);
        let entry = b.create_block(BlockKind::Normal);
        b.begin(entry);
        let given = [b.param(Ty::I64), b.param(Ty::I64)];
        let taken = [0, 1].map(|k| match params[k] {
            Ty::I64 | Ty::NONE => given[k],
            Ty::PTR => b.convert(Op::FromExposed, Flags::NONE, Ty::PTR, given[k]),
            narrow => b.convert(Op::Trunc, Flags::NONE, narrow, given[k]),
        });
        let returned = [Param::of(ret)];
        let inner = b.sig(Conv::C, Variadic::No, &params.map(Param::of)[..args], if ret == Ty::NONE { &[] } else { &returned });
        let id = b.intrinsic(row.name, inner);
        let made = b.target_intrinsic(id, &taken[..args]);
        // The operands are read again after it, so they were not written over.
        let sum = b.binary(Op::Xor, Flags::NONE, given[0], given[1]);
        let out = match ret {
            Ty::I64 => b.binary(Op::Xor, Flags::NONE, made, sum),
            Ty::NONE => sum,
            _ => {
                let wide = b.convert(Op::Zext, Flags::NONE, Ty::I64, made);
                b.binary(Op::Xor, Flags::NONE, wide, sum)
            }
        };
        b.ret(&[out]);
        placed_on(&b.finish_checked().expect("builds"), X86_64_LINUX)
    };
    let run = |exec: &Executable, a: u64, b: u64| -> u64 {
        // SAFETY: an emitted System V function of two integers giving one.
        let f = unsafe { core::mem::transmute::<usize, extern "C" fn(u64, u64) -> u64>(exec.code_address() as usize) };
        f(a, b) ^ a ^ b
    };
    let pairs = || operands().map(|[a, b, _]| (u64::from_le_bytes(core::array::from_fn(|i| a[i])), u64::from_le_bytes(core::array::from_fn(|i| b[i]))));

    #[target_feature(enable = "sse4.2")]
    unsafe fn crc(name: &str, a: u64, b: u64) -> u64 {
        match name {
            "blaze.x86.crc32b" => u64::from(_mm_crc32_u8(a as u32, b as u8)),
            "blaze.x86.crc32w" => u64::from(_mm_crc32_u16(a as u32, b as u16)),
            "blaze.x86.crc32l" => u64::from(_mm_crc32_u32(a as u32, b as u32)),
            _ => _mm_crc32_u64(a, b),
        }
    }
    #[target_feature(enable = "bmi1,bmi2")]
    unsafe fn bits(name: &str, a: u64, b: u64) -> u64 {
        match name {
            "blaze.x86.pdepl" => u64::from(_pdep_u32(a as u32, b as u32)),
            "blaze.x86.pdepq" => _pdep_u64(a, b),
            "blaze.x86.pextl" => u64::from(_pext_u32(a as u32, b as u32)),
            "blaze.x86.pextq" => _pext_u64(a, b),
            "blaze.x86.bzhil" => u64::from(_bzhi_u32(a as u32, b as u32)),
            "blaze.x86.bzhiq" => _bzhi_u64(a, b as u32),
            "blaze.x86.bextrl" => u64::from(_bextr2_u32(a as u32, b as u32)),
            _ => _bextr2_u64(a, b),
        }
    }
    type Of = unsafe fn(&str, u64, u64) -> u64;
    let families: [(&str, bool, Of, &[&'static str]); 2] = [
        ("+sse4.2", std::is_x86_feature_detected!("sse4.2"), crc, &["blaze.x86.crc32b", "blaze.x86.crc32w", "blaze.x86.crc32l", "blaze.x86.crc32q"]),
        (
            "+bmi1,+bmi2",
            std::is_x86_feature_detected!("bmi2") && std::is_x86_feature_detected!("bmi1"),
            bits,
            &[
                "blaze.x86.pdepl", "blaze.x86.pdepq", "blaze.x86.pextl", "blaze.x86.pextq", "blaze.x86.bzhil", "blaze.x86.bzhiq", "blaze.x86.bextrl",
                "blaze.x86.bextrq",
            ],
        ),
    ];
    for (features, here, oracle, names) in families {
        assert!(here, "this CPU lacks {features}");
        for &name in names {
            let exec = of(name, features, 2);
            for (a, b) in pairs() {
                // SAFETY: `here` found the features.
                bstd::test::assert_eq!(run(&exec, a, b), unsafe { oracle(name, a, b) }, show_with(|o| _ = o.str(name)));
            }
        }
    }

    for name in ["blaze.x86.sfence", "blaze.x86.lfence", "blaze.x86.mfence"] {
        bstd::test::assert_eq!(run(&of(name, "", 0), 3, 5), 0);
    }
    let mut word = 0u64;
    let at = (&raw mut word) as u64;
    bstd::test::assert_eq!(run(&of("blaze.x86.stmxcsr", "", 1), at, 1), 0);
    assert!(word as u32 & 0x1f80 == 0x1f80, "MXCSR's default masks every float exception: {word:#x}");
    bstd::test::assert_eq!(run(&of("blaze.x86.ldmxcsr", "", 1), at, 1), 0);
    bstd::test::assert_eq!(run(&of("blaze.x86.clflush", "", 1), at, 1), 0);
    let clock = of("blaze.x86.rdtsc", "", 0);
    let (first, second) = (run(&clock, 7, 9), run(&clock, 7, 9));
    assert!(second > first, "the clock runs on: {first} then {second}");
    if std::is_x86_feature_detected!("rdrand") {
        for (name, wide) in [("blaze.x86.rdrandw", 16), ("blaze.x86.rdrandl", 32), ("blaze.x86.rdrandq", 64)] {
            let exec = of(name, "+rdrand", 1);
            let mut seen = [0u64; 16];
            for slot in &mut seen {
                let mut word = 0u64;
                let ok = run(&exec, (&raw mut word) as u64, 1);
                assert!(ok <= 1 && (ok == 1 || word == 0), "{name}: {ok} {word:#x}");
                assert!(wide == 64 || word >> wide == 0, "{name} wrote past its {wide} bits: {word:#x}");
                *slot = word;
            }
            assert!(seen.iter().any(|&word| word != seen[0]), "{name} gives one number: {seen:x?}");
        }
    }
}

/// `ToInt` and the two tests: a vector in, an integer out.
#[test]
fn vector_to_integer_rows_are_their_instructions() {
    #[target_feature(enable = "avx")]
    unsafe fn oracle(name: &str, a: __m128i, b: __m128i) -> u64 {
        let of32 = |x: i32| u64::from(x.cast_unsigned());
        match name {
            "blaze.x86.cvtss2si" => of32(_mm_cvtss_si32(ps(a))),
            "blaze.x86.cvttss2si" => of32(_mm_cvttss_si32(ps(a))),
            "blaze.x86.cvtsd2si" => of32(_mm_cvtsd_si32(pd(a))),
            "blaze.x86.cvttsd2si" => of32(_mm_cvttsd_si32(pd(a))),
            "blaze.x86.cvtss2si64" => _mm_cvtss_si64(ps(a)).cast_unsigned(),
            "blaze.x86.cvttss2si64" => _mm_cvttss_si64(ps(a)).cast_unsigned(),
            "blaze.x86.cvtsd2si64" => _mm_cvtsd_si64(pd(a)).cast_unsigned(),
            "blaze.x86.cvttsd2si64" => _mm_cvttsd_si64(pd(a)).cast_unsigned(),
            "blaze.x86.ptestz" => of32(_mm_testz_si128(a, b)),
            "blaze.x86.ptestc" => of32(_mm_testc_si128(a, b)),
            "blaze.x86.vtestpsz" => of32(_mm_testz_ps(ps(a), ps(b))),
            "blaze.x86.vtestpsc" => of32(_mm_testc_ps(ps(a), ps(b))),
            "blaze.x86.vtestpdz" => of32(_mm_testz_pd(pd(a), pd(b))),
            "blaze.x86.vtestpdc" => of32(_mm_testc_pd(pd(a), pd(b))),
            other => panic!("{other} has no case"),
        }
    }
    assert!(std::is_x86_feature_detected!("avx"));
    let two = Ty::vector(Scalar::I64, 2).expect("<2 x i64>");
    for row in x86_target::ROWS.iter().filter(|row| matches!(row.form, Form::ToInt(_) | Form::TestZero | Form::TestCarry)) {
        let func = function("+avx", VECTOR, true, |b, [x, y, _]| {
            let (params, ret) = row.signature();
            let count = params.iter().take_while(|&&ty| ty != Ty::NONE).count();
            let sig = b.sig(Conv::C, Variadic::No, &params.map(Param::of)[..count], &[Param::of(ret)]);
            let id = b.intrinsic(row.name, sig);
            let made = b.target_intrinsic(id, &[x, y][..count]);
            let wide = if ret == Ty::I64 { made } else { b.convert(Op::Zext, Flags::NONE, Ty::I64, made) };
            b.convert(Op::Splat, Flags::NONE, two, wide)
        });
        let exec = placed_on(&func, X86_64_LINUX);
        for operands in operands().chain([[[0; 16]; 3], [[0xff; 16]; 3], [[0; 16], [0xff; 16], [0; 16]]]) {
            let got = call(&exec, &operands);
            // SAFETY: AVX was found.
            let want = unsafe { oracle(row.name, vector(operands[0]), vector(operands[1])) };
            bstd::test::assert_eq!(u64::from_le_bytes(core::array::from_fn(|i| got[0][i])), want, show_with(|o| _ = o.str(row.name)));
            bstd::test::assert_eq!(&got[1..], &operands[..]);
        }
    }
}

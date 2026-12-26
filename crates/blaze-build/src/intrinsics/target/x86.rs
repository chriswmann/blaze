//! The `llvm.x86.*` functions of the pinned library's stdarch (`core_arch/src/x86`, `x86_64`)
//! blaze builds: one recipe each, over the instructions of LIR's x86-64 table
//! (blaze-lir x86_target.rs) or over plain LIR operations.
//!
//! A `repr(simd)` value is held in memory (intrinsics/simd.rs), so a vector operand is an address
//! and its size. A function of 32 or 64 bytes is built as its 128-bit instruction on each 16
//! bytes, which is what the wider instruction is defined as: every AVX2 and VAES form here works
//! within 128-bit lanes. The wider register is not used, so such a function costs up to twice (or
//! four times) the instructions.
//!
//! A function of stdarch not listed is refused by its name (`super::UnknownTarget`): the
//! AVX-512 ones but VAES, VPCLMULQDQ, `pshufb`, `pternlog` and the 32- and 64-bit permutes, GFNI, the string compares of SSE4.2, and the
//! transactional, state-saving and tile ones.

use core::alloc::Allocator;

use blaze_lir::builder::{MemAttrs, Param, Variadic};
use blaze_lir::func::{Conv, SlotKind};
use blaze_lir::x86_target::{self, Form, Row, VECTOR};
use blaze_lir::{Builder, Flags, FloatCond, Full, IntCond, Op, Scalar, Ty, Value};

/// How a function is built.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Recipe {
    /// The row on each 16 bytes of the operands, an operand of 16 bytes (a shift's count) read by
    /// every one. A trailing scalar is the immediate.
    Parts(&'static str),
    /// `mpsadbw` of 32 bytes: the second half's immediate is bits 3 to 5.
    PartsImmApart(&'static str),
    /// `cmpps` and kin: a predicate past 7 is only the VEX form's (`v` before the mnemonic).
    Compare { sse: &'static str, vex: &'static str },
    /// The row on each 16 bytes of the operand gives 8 bytes, joined.
    Halves(&'static str),
    /// A row of two operands given the function's one twice: a lane of it changed, the rest kept.
    Twice(&'static str),
    /// Whether the flag is set by every 16 bytes: ZF's row, CF's, or neither flag set over all.
    Test { zero: &'static str, carry: &'static str, which: Which },
    /// Lane 0 of the two operands compared, as an `i32`.
    Order(FloatCond, Ty),
    /// The row of a vector to an integer, or of integers.
    Plain(&'static str),
    /// `(u8 carry, uN, uN) -> (u8 carry, uN)`.
    Carry { subtract: bool },
    /// An unaligned load.
    Load,
    /// `permd`, `permps` and the AVX-512 permutes: each lane of `lane` bytes is the one of the
    /// first operand the second's lane there indexes, by its low bits alone.
    Permute { lane: u32 },
    /// `pternlog`: bit by bit, the immediate's bit numbered by the three operands' bits, the first
    /// operand's the highest.
    Ternary,
    /// `gather.<index>.<lane>`: the bytes of an index and of a lane.
    Gather { index: u32, lane: u32 },
    /// `maskmovdqu`: each byte stored where its mask byte's top bit is set.
    MaskedStore,
    /// `() -> (u64, u32)`: `rdtscp`.
    ClockAux,
    /// `() -> (uN, i32)`: `rdrand`, `rdseed`.
    Random(&'static str),
    /// `prefetch*`: any hint, as the one LIR has.
    Prefetch,
    /// Nothing: `vzeroupper` and `vzeroall` clear registers this code never leaves dirty.
    Nothing,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Which {
    Zero,
    Carry,
    Neither,
}

use Recipe::{Carry, Compare, Gather, Halves, Nothing, Order, Parts, PartsImmApart, Permute, Plain, Prefetch, Random, Ternary, Test, Twice};
use Which::{Neither, Zero};

const PTEST: (&str, &str) = ("blaze.x86.ptestz", "blaze.x86.ptestc");
const VTESTPS: (&str, &str) = ("blaze.x86.vtestpsz", "blaze.x86.vtestpsc");
const VTESTPD: (&str, &str) = ("blaze.x86.vtestpdz", "blaze.x86.vtestpdc");

const fn test(rows: (&'static str, &'static str), which: Which) -> Recipe {
    Test { zero: rows.0, carry: rows.1, which }
}

/// Every function, by its link name.
const FNS: &[(&str, Recipe)] = &[
    // SSE.
    ("llvm.x86.sse.rcp.ss", Twice("blaze.x86.rcpss")),
    ("llvm.x86.sse.rcp.ps", Parts("blaze.x86.rcpps")),
    ("llvm.x86.sse.rsqrt.ss", Twice("blaze.x86.rsqrtss")),
    ("llvm.x86.sse.rsqrt.ps", Parts("blaze.x86.rsqrtps")),
    ("llvm.x86.sse.min.ss", Parts("blaze.x86.minss")),
    ("llvm.x86.sse.min.ps", Parts("blaze.x86.minps")),
    ("llvm.x86.sse.max.ss", Parts("blaze.x86.maxss")),
    ("llvm.x86.sse.max.ps", Parts("blaze.x86.maxps")),
    ("llvm.x86.sse.cmp.ps", Compare { sse: "blaze.x86.cmpps", vex: "blaze.x86.vcmpps" }),
    ("llvm.x86.sse.cmp.ss", Compare { sse: "blaze.x86.cmpss", vex: "blaze.x86.vcmpss" }),
    ("llvm.x86.sse.comieq.ss", Order(FloatCond::Oeq, Ty::F32)),
    ("llvm.x86.sse.comilt.ss", Order(FloatCond::Olt, Ty::F32)),
    ("llvm.x86.sse.comile.ss", Order(FloatCond::Ole, Ty::F32)),
    ("llvm.x86.sse.comigt.ss", Order(FloatCond::Ogt, Ty::F32)),
    ("llvm.x86.sse.comige.ss", Order(FloatCond::Oge, Ty::F32)),
    ("llvm.x86.sse.comineq.ss", Order(FloatCond::Une, Ty::F32)),
    ("llvm.x86.sse.ucomieq.ss", Order(FloatCond::Oeq, Ty::F32)),
    ("llvm.x86.sse.ucomilt.ss", Order(FloatCond::Olt, Ty::F32)),
    ("llvm.x86.sse.ucomile.ss", Order(FloatCond::Ole, Ty::F32)),
    ("llvm.x86.sse.ucomigt.ss", Order(FloatCond::Ogt, Ty::F32)),
    ("llvm.x86.sse.ucomige.ss", Order(FloatCond::Oge, Ty::F32)),
    ("llvm.x86.sse.ucomineq.ss", Order(FloatCond::Une, Ty::F32)),
    ("llvm.x86.sse.cvtss2si", Plain("blaze.x86.cvtss2si")),
    ("llvm.x86.sse.cvttss2si", Plain("blaze.x86.cvttss2si")),
    ("llvm.x86.sse.cvtss2si64", Plain("blaze.x86.cvtss2si64")),
    ("llvm.x86.sse.cvttss2si64", Plain("blaze.x86.cvttss2si64")),
    ("llvm.x86.sse.sfence", Plain("blaze.x86.sfence")),
    ("llvm.x86.sse.stmxcsr", Plain("blaze.x86.stmxcsr")),
    ("llvm.x86.sse.ldmxcsr", Plain("blaze.x86.ldmxcsr")),
    ("llvm.prefetch.p0", Prefetch),
    // SSE2.
    ("llvm.x86.sse2.clflush", Plain("blaze.x86.clflush")),
    ("llvm.x86.clflushopt", Plain("blaze.x86.clflushopt")),
    ("llvm.x86.sse2.lfence", Plain("blaze.x86.lfence")),
    ("llvm.x86.sse2.mfence", Plain("blaze.x86.mfence")),
    ("llvm.x86.sse2.pavg.b", Parts("blaze.x86.pavgb")),
    ("llvm.x86.sse2.pavg.w", Parts("blaze.x86.pavgw")),
    ("llvm.x86.sse2.pmadd.wd", Parts("blaze.x86.pmaddwd")),
    ("llvm.x86.sse2.pmulh.w", Parts("blaze.x86.pmulhw")),
    ("llvm.x86.sse2.pmulhu.w", Parts("blaze.x86.pmulhuw")),
    ("llvm.x86.sse2.psad.bw", Parts("blaze.x86.psadbw")),
    ("llvm.x86.sse2.psll.w", Parts("blaze.x86.psllw")),
    ("llvm.x86.sse2.psll.d", Parts("blaze.x86.pslld")),
    ("llvm.x86.sse2.psll.q", Parts("blaze.x86.psllq")),
    ("llvm.x86.sse2.psra.w", Parts("blaze.x86.psraw")),
    ("llvm.x86.sse2.psra.d", Parts("blaze.x86.psrad")),
    ("llvm.x86.sse2.psrl.w", Parts("blaze.x86.psrlw")),
    ("llvm.x86.sse2.psrl.d", Parts("blaze.x86.psrld")),
    ("llvm.x86.sse2.psrl.q", Parts("blaze.x86.psrlq")),
    ("llvm.x86.sse2.cvtps2dq", Parts("blaze.x86.cvtps2dq")),
    ("llvm.x86.sse2.cvttps2dq", Parts("blaze.x86.cvttps2dq")),
    ("llvm.x86.sse2.cvtpd2dq", Parts("blaze.x86.cvtpd2dq")),
    ("llvm.x86.sse2.cvttpd2dq", Parts("blaze.x86.cvttpd2dq")),
    ("llvm.x86.sse2.cvtsd2ss", Parts("blaze.x86.cvtsd2ss")),
    ("llvm.x86.sse2.cvtsd2si", Plain("blaze.x86.cvtsd2si")),
    ("llvm.x86.sse2.cvttsd2si", Plain("blaze.x86.cvttsd2si")),
    ("llvm.x86.sse2.cvtsd2si64", Plain("blaze.x86.cvtsd2si64")),
    ("llvm.x86.sse2.cvttsd2si64", Plain("blaze.x86.cvttsd2si64")),
    ("llvm.x86.sse2.maskmov.dqu", Recipe::MaskedStore),
    ("llvm.x86.sse2.packsswb.128", Parts("blaze.x86.packsswb")),
    ("llvm.x86.sse2.packssdw.128", Parts("blaze.x86.packssdw")),
    ("llvm.x86.sse2.packuswb.128", Parts("blaze.x86.packuswb")),
    ("llvm.x86.sse2.min.sd", Parts("blaze.x86.minsd")),
    ("llvm.x86.sse2.min.pd", Parts("blaze.x86.minpd")),
    ("llvm.x86.sse2.max.sd", Parts("blaze.x86.maxsd")),
    ("llvm.x86.sse2.max.pd", Parts("blaze.x86.maxpd")),
    ("llvm.x86.sse2.cmp.sd", Compare { sse: "blaze.x86.cmpsd", vex: "blaze.x86.vcmpsd" }),
    ("llvm.x86.sse2.cmp.pd", Compare { sse: "blaze.x86.cmppd", vex: "blaze.x86.vcmppd" }),
    ("llvm.x86.sse2.comieq.sd", Order(FloatCond::Oeq, Ty::F64)),
    ("llvm.x86.sse2.comilt.sd", Order(FloatCond::Olt, Ty::F64)),
    ("llvm.x86.sse2.comile.sd", Order(FloatCond::Ole, Ty::F64)),
    ("llvm.x86.sse2.comigt.sd", Order(FloatCond::Ogt, Ty::F64)),
    ("llvm.x86.sse2.comige.sd", Order(FloatCond::Oge, Ty::F64)),
    ("llvm.x86.sse2.comineq.sd", Order(FloatCond::Une, Ty::F64)),
    ("llvm.x86.sse2.ucomieq.sd", Order(FloatCond::Oeq, Ty::F64)),
    ("llvm.x86.sse2.ucomilt.sd", Order(FloatCond::Olt, Ty::F64)),
    ("llvm.x86.sse2.ucomile.sd", Order(FloatCond::Ole, Ty::F64)),
    ("llvm.x86.sse2.ucomigt.sd", Order(FloatCond::Ogt, Ty::F64)),
    ("llvm.x86.sse2.ucomige.sd", Order(FloatCond::Oge, Ty::F64)),
    ("llvm.x86.sse2.ucomineq.sd", Order(FloatCond::Une, Ty::F64)),
    // SSE3, SSSE3, SSE4.1, SSE4.2.
    ("llvm.x86.sse3.ldu.dq", Recipe::Load),
    ("llvm.x86.ssse3.pshuf.b.128", Parts("blaze.x86.pshufb")),
    ("llvm.x86.ssse3.pmadd.ub.sw.128", Parts("blaze.x86.pmaddubsw")),
    ("llvm.x86.ssse3.pmul.hr.sw.128", Parts("blaze.x86.pmulhrsw")),
    ("llvm.x86.ssse3.psign.b.128", Parts("blaze.x86.psignb")),
    ("llvm.x86.ssse3.psign.w.128", Parts("blaze.x86.psignw")),
    ("llvm.x86.ssse3.psign.d.128", Parts("blaze.x86.psignd")),
    ("llvm.x86.sse41.insertps", Parts("blaze.x86.insertps")),
    ("llvm.x86.sse41.packusdw", Parts("blaze.x86.packusdw")),
    ("llvm.x86.sse41.dppd", Parts("blaze.x86.dppd")),
    ("llvm.x86.sse41.dpps", Parts("blaze.x86.dpps")),
    ("llvm.x86.sse41.round.pd", Parts("blaze.x86.roundpd")),
    ("llvm.x86.sse41.round.ps", Parts("blaze.x86.roundps")),
    ("llvm.x86.sse41.round.sd", Parts("blaze.x86.roundsd")),
    ("llvm.x86.sse41.round.ss", Parts("blaze.x86.roundss")),
    ("llvm.x86.sse41.phminposuw", Parts("blaze.x86.phminposuw")),
    ("llvm.x86.sse41.mpsadbw", Parts("blaze.x86.mpsadbw")),
    ("llvm.x86.sse41.ptestnzc", test(PTEST, Neither)),
    ("llvm.x86.sse42.crc32.32.8", Plain("blaze.x86.crc32b")),
    ("llvm.x86.sse42.crc32.32.16", Plain("blaze.x86.crc32w")),
    ("llvm.x86.sse42.crc32.32.32", Plain("blaze.x86.crc32l")),
    ("llvm.x86.sse42.crc32.64.64", Plain("blaze.x86.crc32q")),
    // AES, PCLMULQDQ, SHA and their wide forms.
    ("llvm.x86.aesni.aesimc", Parts("blaze.x86.aesimc")),
    ("llvm.x86.aesni.aesenc", Parts("blaze.x86.aesenc")),
    ("llvm.x86.aesni.aesenclast", Parts("blaze.x86.aesenclast")),
    ("llvm.x86.aesni.aesdec", Parts("blaze.x86.aesdec")),
    ("llvm.x86.aesni.aesdeclast", Parts("blaze.x86.aesdeclast")),
    ("llvm.x86.aesni.aeskeygenassist", Parts("blaze.x86.aeskeygenassist")),
    ("llvm.x86.aesni.aesenc.256", Parts("blaze.x86.aesenc")),
    ("llvm.x86.aesni.aesenclast.256", Parts("blaze.x86.aesenclast")),
    ("llvm.x86.aesni.aesdec.256", Parts("blaze.x86.aesdec")),
    ("llvm.x86.aesni.aesdeclast.256", Parts("blaze.x86.aesdeclast")),
    ("llvm.x86.aesni.aesenc.512", Parts("blaze.x86.aesenc")),
    ("llvm.x86.aesni.aesenclast.512", Parts("blaze.x86.aesenclast")),
    ("llvm.x86.aesni.aesdec.512", Parts("blaze.x86.aesdec")),
    ("llvm.x86.aesni.aesdeclast.512", Parts("blaze.x86.aesdeclast")),
    ("llvm.x86.pclmulqdq", Parts("blaze.x86.pclmulqdq")),
    ("llvm.x86.pclmulqdq.256", Parts("blaze.x86.pclmulqdq")),
    ("llvm.x86.pclmulqdq.512", Parts("blaze.x86.pclmulqdq")),
    ("llvm.x86.sha1msg1", Parts("blaze.x86.sha1msg1")),
    ("llvm.x86.sha1msg2", Parts("blaze.x86.sha1msg2")),
    ("llvm.x86.sha1nexte", Parts("blaze.x86.sha1nexte")),
    ("llvm.x86.sha1rnds4", Parts("blaze.x86.sha1rnds4")),
    ("llvm.x86.sha256msg1", Parts("blaze.x86.sha256msg1")),
    ("llvm.x86.sha256msg2", Parts("blaze.x86.sha256msg2")),
    ("llvm.x86.sha256rnds2", Parts("blaze.x86.sha256rnds2")),
    // AVX and F16C.
    ("llvm.x86.avx.round.pd.256", Parts("blaze.x86.roundpd")),
    ("llvm.x86.avx.round.ps.256", Parts("blaze.x86.roundps")),
    ("llvm.x86.avx.dp.ps.256", Parts("blaze.x86.dpps")),
    ("llvm.x86.avx.cmp.pd.256", Compare { sse: "blaze.x86.cmppd", vex: "blaze.x86.vcmppd" }),
    ("llvm.x86.avx.cmp.ps.256", Compare { sse: "blaze.x86.cmpps", vex: "blaze.x86.vcmpps" }),
    ("llvm.x86.avx.cvt.ps2dq.256", Parts("blaze.x86.cvtps2dq")),
    ("llvm.x86.avx.cvtt.ps2dq.256", Parts("blaze.x86.cvttps2dq")),
    ("llvm.x86.avx.cvt.pd2dq.256", Halves("blaze.x86.cvtpd2dq")),
    ("llvm.x86.avx.cvtt.pd2dq.256", Halves("blaze.x86.cvttpd2dq")),
    ("llvm.x86.avx.vzeroall", Nothing),
    ("llvm.x86.avx.vzeroupper", Nothing),
    ("llvm.x86.avx.vpermilvar.ps", Parts("blaze.x86.vpermilps")),
    ("llvm.x86.avx.vpermilvar.ps.256", Parts("blaze.x86.vpermilps")),
    ("llvm.x86.avx.vpermilvar.pd", Parts("blaze.x86.vpermilpd")),
    ("llvm.x86.avx.vpermilvar.pd.256", Parts("blaze.x86.vpermilpd")),
    ("llvm.x86.avx.ldu.dq.256", Recipe::Load),
    ("llvm.x86.avx.rcp.ps.256", Parts("blaze.x86.rcpps")),
    ("llvm.x86.avx.rsqrt.ps.256", Parts("blaze.x86.rsqrtps")),
    ("llvm.x86.avx.ptestnzc.256", test(PTEST, Neither)),
    ("llvm.x86.avx.vtestz.pd.256", test(VTESTPD, Zero)),
    ("llvm.x86.avx.vtestc.pd.256", test(VTESTPD, Which::Carry)),
    ("llvm.x86.avx.vtestnzc.pd.256", test(VTESTPD, Neither)),
    ("llvm.x86.avx.vtestnzc.pd", test(VTESTPD, Neither)),
    ("llvm.x86.avx.vtestz.ps.256", test(VTESTPS, Zero)),
    ("llvm.x86.avx.vtestc.ps.256", test(VTESTPS, Which::Carry)),
    ("llvm.x86.avx.vtestnzc.ps.256", test(VTESTPS, Neither)),
    ("llvm.x86.avx.vtestnzc.ps", test(VTESTPS, Neither)),
    ("llvm.x86.avx.min.ps.256", Parts("blaze.x86.minps")),
    ("llvm.x86.avx.max.ps.256", Parts("blaze.x86.maxps")),
    ("llvm.x86.avx.min.pd.256", Parts("blaze.x86.minpd")),
    ("llvm.x86.avx.max.pd.256", Parts("blaze.x86.maxpd")),
    ("llvm.x86.vcvtps2ph.128", Parts("blaze.x86.vcvtps2ph")),
    ("llvm.x86.vcvtps2ph.256", Halves("blaze.x86.vcvtps2ph")),
    // AVX2.
    ("llvm.x86.avx2.pavg.b", Parts("blaze.x86.pavgb")),
    ("llvm.x86.avx2.pavg.w", Parts("blaze.x86.pavgw")),
    ("llvm.x86.avx2.pmadd.wd", Parts("blaze.x86.pmaddwd")),
    ("llvm.x86.avx2.pmadd.ub.sw", Parts("blaze.x86.pmaddubsw")),
    ("llvm.x86.avx2.mpsadbw", PartsImmApart("blaze.x86.mpsadbw")),
    ("llvm.x86.avx2.pmulhu.w", Parts("blaze.x86.pmulhuw")),
    ("llvm.x86.avx2.pmulh.w", Parts("blaze.x86.pmulhw")),
    ("llvm.x86.avx2.pmul.hr.sw", Parts("blaze.x86.pmulhrsw")),
    ("llvm.x86.avx2.packsswb", Parts("blaze.x86.packsswb")),
    ("llvm.x86.avx2.packssdw", Parts("blaze.x86.packssdw")),
    ("llvm.x86.avx2.packuswb", Parts("blaze.x86.packuswb")),
    ("llvm.x86.avx2.packusdw", Parts("blaze.x86.packusdw")),
    ("llvm.x86.avx2.psad.bw", Parts("blaze.x86.psadbw")),
    ("llvm.x86.avx2.psign.b", Parts("blaze.x86.psignb")),
    ("llvm.x86.avx2.psign.w", Parts("blaze.x86.psignw")),
    ("llvm.x86.avx2.psign.d", Parts("blaze.x86.psignd")),
    ("llvm.x86.avx2.psll.w", Parts("blaze.x86.psllw")),
    ("llvm.x86.avx2.psll.d", Parts("blaze.x86.pslld")),
    ("llvm.x86.avx2.psll.q", Parts("blaze.x86.psllq")),
    ("llvm.x86.avx2.psra.w", Parts("blaze.x86.psraw")),
    ("llvm.x86.avx2.psra.d", Parts("blaze.x86.psrad")),
    ("llvm.x86.avx2.psrl.w", Parts("blaze.x86.psrlw")),
    ("llvm.x86.avx2.psrl.d", Parts("blaze.x86.psrld")),
    ("llvm.x86.avx2.psrl.q", Parts("blaze.x86.psrlq")),
    ("llvm.x86.avx2.psllv.d", Parts("blaze.x86.vpsllvd")),
    ("llvm.x86.avx2.psllv.d.256", Parts("blaze.x86.vpsllvd")),
    ("llvm.x86.avx2.psllv.q", Parts("blaze.x86.vpsllvq")),
    ("llvm.x86.avx2.psllv.q.256", Parts("blaze.x86.vpsllvq")),
    ("llvm.x86.avx2.psrlv.d", Parts("blaze.x86.vpsrlvd")),
    ("llvm.x86.avx2.psrlv.d.256", Parts("blaze.x86.vpsrlvd")),
    ("llvm.x86.avx2.psrlv.q", Parts("blaze.x86.vpsrlvq")),
    ("llvm.x86.avx2.psrlv.q.256", Parts("blaze.x86.vpsrlvq")),
    ("llvm.x86.avx2.psrav.d", Parts("blaze.x86.vpsravd")),
    ("llvm.x86.avx2.psrav.d.256", Parts("blaze.x86.vpsravd")),
    ("llvm.x86.avx2.pshuf.b", Parts("blaze.x86.pshufb")),
    ("llvm.x86.avx2.permd", Permute { lane: 4 }),
    ("llvm.x86.avx2.permps", Permute { lane: 4 }),
    ("llvm.x86.avx2.gather.d.d", Gather { index: 4, lane: 4 }),
    ("llvm.x86.avx2.gather.d.d.256", Gather { index: 4, lane: 4 }),
    ("llvm.x86.avx2.gather.d.q", Gather { index: 4, lane: 8 }),
    ("llvm.x86.avx2.gather.d.q.256", Gather { index: 4, lane: 8 }),
    ("llvm.x86.avx2.gather.q.d", Gather { index: 8, lane: 4 }),
    ("llvm.x86.avx2.gather.q.d.256", Gather { index: 8, lane: 4 }),
    ("llvm.x86.avx2.gather.q.q", Gather { index: 8, lane: 8 }),
    ("llvm.x86.avx2.gather.q.q.256", Gather { index: 8, lane: 8 }),
    ("llvm.x86.avx2.gather.d.pd", Gather { index: 4, lane: 8 }),
    ("llvm.x86.avx2.gather.d.pd.256", Gather { index: 4, lane: 8 }),
    ("llvm.x86.avx2.gather.q.pd", Gather { index: 8, lane: 8 }),
    ("llvm.x86.avx2.gather.q.pd.256", Gather { index: 8, lane: 8 }),
    ("llvm.x86.avx2.gather.d.ps", Gather { index: 4, lane: 4 }),
    ("llvm.x86.avx2.gather.d.ps.256", Gather { index: 4, lane: 4 }),
    ("llvm.x86.avx2.gather.q.ps", Gather { index: 8, lane: 4 }),
    ("llvm.x86.avx2.gather.q.ps.256", Gather { index: 8, lane: 4 }),
    // AVX-512.
    ("llvm.x86.avx512.pshuf.b.512", Parts("blaze.x86.pshufb")),
    ("llvm.x86.avx512.pternlog.d.128", Ternary),
    ("llvm.x86.avx512.pternlog.d.256", Ternary),
    ("llvm.x86.avx512.pternlog.d.512", Ternary),
    ("llvm.x86.avx512.pternlog.q.128", Ternary),
    ("llvm.x86.avx512.pternlog.q.256", Ternary),
    ("llvm.x86.avx512.pternlog.q.512", Ternary),
    ("llvm.x86.avx512.permvar.si.512", Permute { lane: 4 }),
    ("llvm.x86.avx512.permvar.sf.512", Permute { lane: 4 }),
    ("llvm.x86.avx512.permvar.di.256", Permute { lane: 8 }),
    ("llvm.x86.avx512.permvar.di.512", Permute { lane: 8 }),
    ("llvm.x86.avx512.permvar.df.256", Permute { lane: 8 }),
    ("llvm.x86.avx512.permvar.df.512", Permute { lane: 8 }),
    // ADX, BMI1, BMI2, the clock and the random numbers.
    ("llvm.x86.addcarry.32", Carry { subtract: false }),
    ("llvm.x86.addcarry.64", Carry { subtract: false }),
    ("llvm.x86.subborrow.32", Carry { subtract: true }),
    ("llvm.x86.subborrow.64", Carry { subtract: true }),
    ("llvm.x86.bmi.bextr.32", Plain("blaze.x86.bextrl")),
    ("llvm.x86.bmi.bextr.64", Plain("blaze.x86.bextrq")),
    ("llvm.x86.bmi.bzhi.32", Plain("blaze.x86.bzhil")),
    ("llvm.x86.bmi.bzhi.64", Plain("blaze.x86.bzhiq")),
    ("llvm.x86.bmi.pdep.32", Plain("blaze.x86.pdepl")),
    ("llvm.x86.bmi.pdep.64", Plain("blaze.x86.pdepq")),
    ("llvm.x86.bmi.pext.32", Plain("blaze.x86.pextl")),
    ("llvm.x86.bmi.pext.64", Plain("blaze.x86.pextq")),
    ("llvm.x86.rdtsc", Plain("blaze.x86.rdtsc")),
    ("llvm.x86.rdtscp", Recipe::ClockAux),
    ("llvm.x86.rdrand.16", Random("blaze.x86.rdrandw")),
    ("llvm.x86.rdrand.32", Random("blaze.x86.rdrandl")),
    ("llvm.x86.rdrand.64", Random("blaze.x86.rdrandq")),
    ("llvm.x86.rdseed.16", Random("blaze.x86.rdseedw")),
    ("llvm.x86.rdseed.32", Random("blaze.x86.rdseedl")),
    ("llvm.x86.rdseed.64", Random("blaze.x86.rdseedq")),
];

/// A function of [`FNS`], by its row.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct X86Fn(u16);

/// The function whose link name is exactly `link_name`.
pub fn named(link_name: &str) -> Option<X86Fn> {
    if !link_name.starts_with("llvm.x86.") && link_name != "llvm.prefetch.p0" {
        return None;
    }
    FNS.iter().position(|(name, _)| *name == link_name).map(|at| X86Fn(at as u16))
}

impl X86Fn {
    pub fn link_name(self) -> &'static str {
        FNS[usize::from(self.0)].0
    }

    fn recipe(self) -> Recipe {
        FNS[usize::from(self.0)].1
    }
}

/// The most operands a function takes (a gather).
pub const MOST_ARGS: usize = 5;

/// Whether `f` gives a tuple of two scalars.
pub fn gives_pair(f: X86Fn) -> bool {
    matches!(f.recipe(), Recipe::Carry { .. } | Recipe::ClockAux | Recipe::Random(_))
}

/// Bytes in memory: a vector operand, or the result's place.
#[derive(Clone, Copy, Debug)]
pub struct Memory {
    pub ptr: Value,
    pub offset: i32,
    pub bytes: u32,
}

/// An operand as the walk holds it.
#[derive(Clone, Copy, Debug)]
pub enum Arg {
    Scalar(Value),
    Memory(Memory),
}

/// What the function gives.
#[derive(Clone, Copy, Debug)]
pub enum Out {
    /// `()`.
    None,
    /// A scalar of this type, which [`build`] returns.
    Scalar(Ty),
    /// A vector, written there.
    Memory(Memory),
    /// A tuple of two scalars, written at these addresses, of these types.
    Pair([(Value, i32, Ty); 2]),
}

/// The most conversions looked through for a constant: a const generic's cast to the immediate's
/// type is one or two.
const MOST_CONVERSIONS: usize = 4;

/// The low byte of the constant `value` is, looking through its conversions: a cast of a constant
/// changes no byte but by its width, and an immediate is one byte.
fn constant<A: Allocator + Clone>(b: &Builder<A, Full>, value: Value) -> Option<u8> {
    let view = b.func().view();
    let mut at = value.index();
    for _ in 0..=MOST_CONVERSIONS {
        if at >= view.len() {
            return None;
        }
        match view.op(at) {
            Op::Iconst => return Some(view.operands(at).word().to_le_bytes()[0]),
            Op::Trunc | Op::Zext | Op::Sext => at = view.operands(at).value().index(),
            _ => return None,
        }
    }
    None
}

/// The truth table `table` of three bits (bit `n` the answer where the operands' bits spell `n`) as
/// the products whose exclusive-or it is: bit `n` set where the product of the operands `n` names is
/// one, and bit 0 the product of none, all ones (the Moebius transform over the operands' subsets).
const fn exclusive_terms(table: u8) -> u8 {
    let table = table ^ (table << 1 & 0b1010_1010);
    let table = table ^ (table << 2 & 0b1100_1100);
    table ^ (table << 4)
}

/// The builder with what every recipe reads.
struct Build<'b, 'a, A: Allocator + Clone> {
    b: &'b mut Builder<A, Full>,
    args: &'a [Arg],
}

type Refused = &'static str;

const OPERANDS: Refused = "a call whose operands are not its instruction's";
const RESULT: Refused = "a call whose result is not its instruction's";
const IMMEDIATE: Refused = "an immediate that is not a constant";

impl<A: Allocator + Clone> Build<'_, '_, A> {
    fn memory(&self, k: usize) -> Result<Memory, Refused> {
        match self.args.get(k) {
            Some(&Arg::Memory(memory)) => Ok(memory),
            _ => Err(OPERANDS),
        }
    }

    fn scalar(&self, k: usize) -> Result<Value, Refused> {
        match self.args.get(k) {
            Some(&Arg::Scalar(value)) => Ok(value),
            _ => Err(OPERANDS),
        }
    }

    /// `ty` at byte `at` of `memory`.
    fn load(&mut self, ty: Ty, memory: Memory, at: u32) -> Value {
        self.b.load(ty, Flags::NONE, memory.ptr, memory.offset + at as i32, MemAttrs::aligned(0))
    }

    fn store(&mut self, value: Value, memory: Memory, at: u32) {
        self.b.store(Flags::NONE, value, memory.ptr, memory.offset + at as i32, MemAttrs::aligned(0));
    }

    /// The address of byte `at` of `memory`.
    fn address(&mut self, memory: Memory, at: u32) -> Value {
        let by = self.b.iconst(Ty::I64, (i64::from(memory.offset) + i64::from(at)) as u128);
        self.b.ptr_add(Flags::NONE, memory.ptr, by)
    }

    /// The instruction `name` of the values `given`, each of the type the row takes.
    fn row(&mut self, name: &'static str, given: &[Value]) -> Result<Value, Refused> {
        let row = x86_target::named(name.as_bytes()).ok_or("an instruction LIR's x86-64 table does not have (a build bug)")?;
        let (params, ret) = row.signature();
        if !row.is_signature(given.iter().map(|&value| self.b.ty(value)), ret) {
            return Err(OPERANDS);
        }
        let returned = [Param::of(ret)];
        let returned = if ret == Ty::NONE { &[][..] } else { &returned[..] };
        let sig = self.b.sig(Conv::C, Variadic::No, &params.map(Param::of)[..given.len()], returned);
        let id = self.b.intrinsic(name, sig);
        Ok(self.b.target_intrinsic(id, given))
    }

    /// The row on the 16 bytes numbered `part` of each vector operand, with `imm` its immediate.
    fn part(&mut self, name: &'static str, part: u32, vectors: usize, imm: Option<u8>) -> Result<Value, Refused> {
        let mut given = [Value(0); 3];
        for (k, slot) in given.iter_mut().enumerate().take(vectors) {
            let memory = self.memory(k)?;
            let at = if memory.bytes == 16 { 0 } else { 16 * part };
            if at + 16 > memory.bytes {
                return Err(OPERANDS);
            }
            *slot = self.load(VECTOR, memory, at);
        }
        let mut count = vectors;
        if let Some(imm) = imm {
            *given.get_mut(count).ok_or(OPERANDS)? = self.b.iconst(Ty::I32, u128::from(imm));
            count += 1;
        }
        self.row(name, &given[..count])
    }

    /// The row's vector operands and its immediate, from the call's: every operand but a trailing
    /// immediate is a vector.
    fn split(&self, name: &'static str) -> Result<(usize, Option<u8>), Refused> {
        let takes_imm = x86_target::named(name.as_bytes()).is_some_and(Row::takes_imm);
        let n = self.args.len();
        if !takes_imm {
            return Ok((n, None));
        }
        let at = n.checked_sub(1).ok_or(OPERANDS)?;
        let imm = constant(self.b, self.scalar(at)?).ok_or(IMMEDIATE)?;
        Ok((at, Some(imm)))
    }

    /// [`Recipe::Parts`], each part's immediate `imm_of(part, the call's)`.
    fn parts(&mut self, name: &'static str, to: Memory, imm_of: impl Fn(u32, u8) -> u8) -> Result<(), Refused> {
        let (vectors, imm) = self.split(name)?;
        if to.bytes % 16 != 0 || !matches!(to.bytes, 16 | 32 | 64) || self.memory(0)?.bytes != to.bytes {
            return Err(RESULT);
        }
        let mut made = [Value(0); 4];
        let count = to.bytes / 16;
        for part in 0..count {
            made[part as usize] = self.part(name, part, vectors, imm.map(|imm| imm_of(part, imm)))?;
        }
        for part in 0..count {
            self.store(made[part as usize], to, 16 * part);
        }
        Ok(())
    }

    /// Whether every 16 bytes of the two operands set the flag `name` reads, as an `i1`.
    fn all(&mut self, name: &'static str) -> Result<Value, Refused> {
        let bytes = self.memory(0)?.bytes;
        let mut every = None;
        for part in 0..bytes / 16 {
            let flag = self.part(name, part, 2, None)?;
            every = Some(match every {
                None => flag,
                Some(before) => self.b.binary(Op::And, Flags::NONE, before, flag),
            });
        }
        let every = every.ok_or(OPERANDS)?;
        let zero = self.b.iconst(Ty::I32, 0);
        Ok(self.b.icmp(IntCond::Ne, every, zero))
    }

    /// Lane `k` of the integer lanes of `bytes` at `memory`, sign-extended to an `i64`.
    fn index(&mut self, memory: Memory, k: u32, bytes: u32) -> Value {
        match bytes {
            8 => self.load(Ty::I64, memory, 8 * k),
            _ => {
                let narrow = self.load(Ty::I32, memory, 4 * k);
                self.b.convert(Op::Sext, Flags::NONE, Ty::I64, narrow)
            }
        }
    }

    /// Whether the integer of type `ty` at byte `at` of `memory` is negative.
    fn negative(&mut self, memory: Memory, at: u32, ty: Ty) -> Value {
        let value = self.load(ty, memory, at);
        let zero = self.b.iconst(ty, 0);
        self.b.icmp(IntCond::Slt, value, zero)
    }
}

/// Builds a call of `f` with `args`: writes its result where `out` says, or returns the scalar one.
/// Refused by why: an operand or a result that is not the function's, or an immediate that is not
/// a constant.
pub fn build<A: Allocator + Clone>(b: &mut Builder<A, Full>, f: X86Fn, args: &[Arg], out: Out) -> Result<Option<Value>, Refused> {
    let mut it = Build { b, args };
    let to_memory = |out: Out| match out {
        Out::Memory(memory) => Ok(memory),
        _ => Err(RESULT),
    };
    let returned = match f.recipe() {
        Recipe::Parts(name) => {
            it.parts(name, to_memory(out)?, |_, imm| imm)?;
            None
        }
        Recipe::PartsImmApart(name) => {
            it.parts(name, to_memory(out)?, |part, imm| imm >> (3 * part))?;
            None
        }
        Recipe::Compare { sse, vex } => {
            // The immediate is five bits; the SSE encoding holds three of them.
            let (_, imm) = it.split(sse)?;
            let past = imm.is_some_and(|imm| imm & 0x1f > 7);
            it.parts(if past { vex } else { sse }, to_memory(out)?, |_, imm| imm & 0x1f)?;
            None
        }
        Recipe::Halves(name) => {
            let to = to_memory(out)?;
            let (vectors, imm) = it.split(name)?;
            if to.bytes != 16 || it.memory(0)?.bytes != 32 {
                return Err(RESULT);
            }
            let two = Ty::vector(Scalar::I64, 2).ok_or(RESULT)?;
            let mut made = [Value(0); 2];
            for part in 0..2 {
                let whole = it.part(name, part, vectors, imm)?;
                let words = it.b.convert(Op::Bitcast, Flags::NONE, two, whole);
                made[part as usize] = it.b.extract(words, 0);
            }
            it.store(made[0], to, 0);
            it.store(made[1], to, 8);
            None
        }
        Recipe::Twice(name) => {
            let (to, from) = (to_memory(out)?, it.memory(0)?);
            if to.bytes != 16 || from.bytes != 16 || args.len() != 1 {
                return Err(OPERANDS);
            }
            let given = it.load(VECTOR, from, 0);
            let made = it.row(name, &[given, given])?;
            it.store(made, to, 0);
            None
        }
        Recipe::Test { zero, carry, which } => {
            if it.memory(0)?.bytes != it.memory(1)?.bytes || args.len() != 2 {
                return Err(OPERANDS);
            }
            let set = match which {
                Which::Zero => it.all(zero)?,
                Which::Carry => it.all(carry)?,
                Which::Neither => {
                    let (z, c) = (it.all(zero)?, it.all(carry)?);
                    let either = it.b.binary(Op::Or, Flags::NONE, z, c);
                    let no = it.b.iconst(Ty::I1, 0);
                    it.b.icmp(IntCond::Eq, either, no)
                }
            };
            Some(it.b.convert(Op::Zext, Flags::NONE, Ty::I32, set))
        }
        Recipe::Order(cond, lane) => {
            let (x, y) = (it.memory(0)?, it.memory(1)?);
            let (x, y) = (it.load(lane, x, 0), it.load(lane, y, 0));
            let holds = it.b.fcmp(cond, x, y);
            Some(it.b.convert(Op::Zext, Flags::NONE, Ty::I32, holds))
        }
        Recipe::Plain(name) => {
            let mut given = [Value(0); 3];
            for (k, arg) in args.iter().enumerate() {
                *given.get_mut(k).ok_or(OPERANDS)? = match *arg {
                    Arg::Scalar(value) => value,
                    Arg::Memory(memory) if memory.bytes == 16 => it.load(VECTOR, memory, 0),
                    Arg::Memory(_) => return Err(OPERANDS),
                };
            }
            let made = it.row(name, &given[..args.len()])?;
            (!matches!(out, Out::None)).then_some(made)
        }
        Recipe::Carry { subtract } => {
            let Out::Pair([(carry_at, carry_off, _), (word_at, word_off, _)]) = out else { return Err(RESULT) };
            let (given, x, y) = (it.scalar(0)?, it.scalar(1)?, it.scalar(2)?);
            let (narrow, ty) = (it.b.ty(given), it.b.ty(x));
            // The carry in is one, whatever its byte, where that is not 0.
            let zero = it.b.iconst(narrow, 0);
            let set = it.b.icmp(IntCond::Ne, given, zero);
            let one = it.b.convert(Op::Zext, Flags::NONE, ty, set);
            let (word, first, second) = match subtract {
                false => {
                    let sum = it.b.binary(Op::Add, Flags::NONE, x, y);
                    let first = it.b.icmp(IntCond::Ult, sum, x);
                    let word = it.b.binary(Op::Add, Flags::NONE, sum, one);
                    (word, first, it.b.icmp(IntCond::Ult, word, sum))
                }
                true => {
                    let difference = it.b.binary(Op::Sub, Flags::NONE, x, y);
                    let first = it.b.icmp(IntCond::Ult, x, y);
                    let word = it.b.binary(Op::Sub, Flags::NONE, difference, one);
                    (word, first, it.b.icmp(IntCond::Ult, difference, one))
                }
            };
            let either = it.b.binary(Op::Or, Flags::NONE, first, second);
            let carry = it.b.convert(Op::Zext, Flags::NONE, Ty::I8, either);
            it.b.store(Flags::NONE, carry, carry_at, carry_off, MemAttrs::aligned(0));
            it.b.store(Flags::NONE, word, word_at, word_off, MemAttrs::aligned(0));
            None
        }
        Recipe::Load => {
            let (to, from) = (to_memory(out)?, it.scalar(0)?);
            for part in 0..to.bytes / 16 {
                let whole = it.load(VECTOR, Memory { ptr: from, offset: 0, bytes: to.bytes }, 16 * part);
                it.store(whole, to, 16 * part);
            }
            None
        }
        Recipe::Permute { lane } => {
            let (to, from, index) = (to_memory(out)?, it.memory(0)?, it.memory(1)?);
            if !matches!(to.bytes, 32 | 64) || [from.bytes, index.bytes] != [to.bytes; 2] {
                return Err(OPERANDS);
            }
            let ty = if lane == 8 { Ty::I64 } else { Ty::I32 };
            let lanes = to.bytes / lane;
            let base = it.address(from, 0);
            let mut made = [Value(0); 16];
            for (k, slot) in made.iter_mut().enumerate().take(lanes as usize) {
                let which = it.index(index, k as u32, lane);
                let (low, size) = (it.b.iconst(Ty::I64, u128::from(lanes - 1)), it.b.iconst(Ty::I64, u128::from(lane)));
                let which = it.b.binary(Op::And, Flags::NONE, which, low);
                let by = it.b.binary(Op::Mul, Flags::NONE, which, size);
                let at = it.b.ptr_add(Flags::NONE, base, by);
                *slot = it.b.load(ty, Flags::NONE, at, 0, MemAttrs::aligned(0));
            }
            for (k, value) in made.into_iter().enumerate().take(lanes as usize) {
                it.store(value, to, lane * k as u32);
            }
            None
        }
        Recipe::Ternary => {
            let to = to_memory(out)?;
            let given = [it.memory(0)?, it.memory(1)?, it.memory(2)?];
            if !matches!(to.bytes, 16 | 32 | 64) || given.iter().any(|m| m.bytes != to.bytes) {
                return Err(OPERANDS);
            }
            let terms = exclusive_terms(constant(it.b, it.scalar(3)?).ok_or(IMMEDIATE)?);
            let mut made = [Value(0); 8];
            let words = to.bytes / 8;
            for (k, slot) in made.iter_mut().enumerate().take(words as usize) {
                let bits = given.map(|m| it.load(Ty::I64, m, 8 * k as u32));
                let mut sum = it.b.iconst(Ty::I64, if terms & 1 != 0 { u128::from(u64::MAX) } else { 0 });
                for term in (1u32..8).filter(|term| terms >> term & 1 != 0) {
                    let mut product = None;
                    // The first operand is bit 2 of a term's number.
                    for (_, &operand) in bits.iter().enumerate().filter(|(at, _)| term >> (2 - at) & 1 != 0) {
                        product = Some(match product {
                            None => operand,
                            Some(before) => it.b.binary(Op::And, Flags::NONE, before, operand),
                        });
                    }
                    let product = product.ok_or(IMMEDIATE)?;
                    sum = it.b.binary(Op::Xor, Flags::NONE, sum, product);
                }
                *slot = sum;
            }
            for (k, value) in made.into_iter().enumerate().take(words as usize) {
                it.store(value, to, 8 * k as u32);
            }
            None
        }
        Recipe::Gather { index: each, lane } => {
            let (to, source, base) = (to_memory(out)?, it.memory(0)?, it.scalar(1)?);
            let (index, mask) = (it.memory(2)?, it.memory(3)?);
            let scale = constant(it.b, it.scalar(4)?).ok_or(IMMEDIATE)?;
            let ty = if lane == 8 { Ty::I64 } else { Ty::I32 };
            let lanes = to.bytes / lane;
            if source.bytes != to.bytes || mask.bytes != to.bytes || lanes > 8 {
                return Err(OPERANDS);
            }
            let mut made = [Value(0); 8];
            for k in 0..lanes {
                // A lane past the indices is 0 (Intel SDM, VPGATHERQD: "DEST[127:64] <- 0").
                made[k as usize] = if (k + 1) * each > index.bytes {
                    it.b.iconst(ty, 0)
                } else {
                    // Where the mask's top bit is clear the lane is read from the source operand,
                    // so memory the call does not reach is not read.
                    let which = it.index(index, k, each);
                    let scale = it.b.iconst(Ty::I64, u128::from(scale));
                    let by = it.b.binary(Op::Mul, Flags::NONE, which, scale);
                    let own = it.b.ptr_add(Flags::NONE, base, by);
                    let kept = it.address(source, lane * k);
                    let on = it.negative(mask, lane * k, ty);
                    let at = it.b.select(Flags::NONE, on, own, kept);
                    it.b.load(ty, Flags::NONE, at, 0, MemAttrs::aligned(0))
                };
            }
            for k in 0..lanes {
                it.store(made[k as usize], to, lane * k);
            }
            None
        }
        Recipe::MaskedStore => {
            let (value, mask, to) = (it.memory(0)?, it.memory(1)?, it.scalar(2)?);
            if value.bytes != 16 || mask.bytes != 16 {
                return Err(OPERANDS);
            }
            // A byte that is off is written to a slot nothing reads.
            let slot = it.b.slot(1, 0, SlotKind::Temp);
            let nowhere = it.b.slot_addr(slot);
            for k in 0..16 {
                let byte = it.load(Ty::I8, value, k);
                let on = it.negative(mask, k, Ty::I8);
                let by = it.b.iconst(Ty::I64, u128::from(k));
                let own = it.b.ptr_add(Flags::NONE, to, by);
                let at = it.b.select(Flags::NONE, on, own, nowhere);
                it.b.store(Flags::NONE, byte, at, 0, MemAttrs::aligned(0));
            }
            None
        }
        Recipe::ClockAux => {
            let Out::Pair([(clock_at, clock_off, _), (aux_at, aux_off, _)]) = out else { return Err(RESULT) };
            let aux = it.address(Memory { ptr: aux_at, offset: aux_off, bytes: 4 }, 0);
            let clock = it.row("blaze.x86.rdtscp", &[aux])?;
            it.b.store(Flags::NONE, clock, clock_at, clock_off, MemAttrs::aligned(0));
            None
        }
        Recipe::Random(name) => {
            let Out::Pair([(word_at, word_off, word), (ok_at, ok_off, _)]) = out else { return Err(RESULT) };
            let bits = x86_target::named(name.as_bytes()).map(|row| row.form);
            if !matches!(bits, Some(Form::Random(bits, _)) if u32::from(bits) == word.bits(64)) {
                return Err(RESULT);
            }
            let to = it.address(Memory { ptr: word_at, offset: word_off, bytes: 8 }, 0);
            let ok = it.row(name, &[to])?;
            it.b.store(Flags::NONE, ok, ok_at, ok_off, MemAttrs::aligned(0));
            None
        }
        Recipe::Prefetch => {
            let sig = it.b.sig(Conv::C, Variadic::No, &[Param::of(Ty::PTR)], &[]);
            let id = it.b.intrinsic("blaze.prefetch.r1", sig);
            let at = it.scalar(0)?;
            it.b.target_intrinsic(id, &[at]);
            None
        }
        Recipe::Nothing => None,
    };
    match (out, returned) {
        (Out::Scalar(ty), Some(value)) if it.b.ty(value) == ty => Ok(Some(value)),
        (Out::Scalar(_), _) => Err(RESULT),
        (_, Some(_)) => Err(RESULT),
        (_, None) => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::{FNS, Recipe, named};
    use blaze_lir::x86_target;

    /// The exclusive-or of the products is the truth table, for all 256 tables.
    #[test]
    fn a_truth_table_is_the_sum_of_its_products() {
        for table in 0..=255u8 {
            let terms = super::exclusive_terms(table);
            for n in 0..8u8 {
                let sum = (0..8u8).filter(|term| terms >> term & 1 != 0 && n & term == *term).count() & 1;
                assert_eq!(sum as u8, table >> n & 1, "table {table:#x} at {n}");
            }
        }
    }

    /// Every function is listed once, found by its name, and every instruction it is built of is in
    /// LIR's table.
    #[test]
    fn every_function_is_of_listed_instructions() {
        for (k, (name, recipe)) in FNS.iter().enumerate() {
            assert!(FNS[..k].iter().all(|(before, _)| before != name), "{name} twice");
            assert_eq!(named(name).map(|f| f.link_name()), Some(*name));
            let rows: &[&str] = match recipe {
                Recipe::Parts(row) | Recipe::PartsImmApart(row) | Recipe::Halves(row) | Recipe::Twice(row) | Recipe::Plain(row) | Recipe::Random(row) => &[row],
                Recipe::Compare { sse, vex } => &[sse, vex],
                Recipe::Test { zero, carry, .. } => &[zero, carry],
                _ => &[],
            };
            for row in rows {
                assert!(x86_target::named(row.as_bytes()).is_some(), "{name}: LIR has no {row}");
            }
        }
        assert!(named("llvm.x86.avx512.nothing").is_none() && named("llvm.aarch64.isb").is_none());
    }
}

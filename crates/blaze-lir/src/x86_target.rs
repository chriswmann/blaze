//! The x86-64 instructions LIR reaches by name (`target_intrinsic` of `blaze.x86.<mnemonic>`):
//! one row an instruction, its operands' form and its encoding.
//!
//! The one home of the set: blaze-build names a row for each `llvm.x86.*` function of the
//! library's stdarch (blaze-build intrinsics/target/x86.rs), and the x86-64 selector encodes the
//! row (blaze-emit sota/x86_64.rs). A vector operand or result is `<16 x i8>` whatever lanes
//! the instruction gives it, so a row has one signature. Wider library functions are built as
//! several of these, one for each 16 bytes.
//!
//! Encodings are the Intel SDM's (volume 2, each instruction's "Opcode" table), 128-bit forms.

use crate::{
    Scalar, Ty,
    ty::Form as TyForm,
};

/// What an instruction takes and gives. `v` is `<16 x i8>`, `i` a constant `i32` (the immediate
/// byte), `r` a general register's integer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Form {
    /// `(v) -> v`: `op dst, src`.
    One,
    /// `(v, i) -> v`: `op dst, src, imm8`.
    OneImm,
    /// `(v, i) -> v` with the source in ModRM's `reg` and the destination in its `rm`.
    OneImmStored,
    /// `(v, v) -> v`: `op a, b`, the result in `a`'s place.
    Two,
    /// `(v, v, i) -> v`: `op a, b, imm8`, the result in `a`'s place.
    TwoImm,
    /// `(v, v, v) -> v`: `op a, b, xmm0`, the third operand in `xmm0`.
    TwoXmm0,
    /// `(v, v) -> v`: `op dst, a, b` (VEX).
    TwoApart,
    /// `(v, v, i) -> v`: `op dst, a, b, imm8` (VEX).
    TwoImmApart,
    /// `(v) -> r`: a float lane as an integer of this many bits.
    ToInt(u8),
    /// `(v, v) -> i32`: 1 where the instruction sets ZF.
    TestZero,
    /// `(v, v) -> i32`: 1 where the instruction sets CF.
    TestCarry,
    /// `(r, r) -> r`: `op a, b`, the result in `a`'s place: results and `a` of the first number of
    /// bits, `b` of the second.
    Ints(u8, u8),
    /// `(r, r) -> r` of this many bits: `op dst, a, b` (VEX), `a` in `vvvv`.
    IntsApart(u8),
    /// `(r, r) -> r` of this many bits: `op dst, a, b` (VEX), `b` in `vvvv`.
    IntsApartSwapped(u8),
    /// `()`: nothing taken, nothing given.
    Bare,
    /// `(ptr)`: one memory operand, the digit in ModRM's `reg`.
    At(u8),
    /// `() -> i64`: `edx:eax`.
    Clock,
    /// `(ptr) -> i64`: `edx:eax`, and `ecx` stored at the pointer.
    ClockAux,
    /// `(ptr) -> i32`: a random integer of this many bits stored at the pointer, then CF; the
    /// digit in ModRM's `reg`.
    Random(u8, u8),
}

/// The byte before the opcode's map: none, or one of the three "mandatory" ones.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Prefix {
    None,
    P66,
    F3,
    F2,
}

/// An opcode's map: `0F`, `0F 38`, `0F 3A`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Map {
    M0F,
    M38,
    M3A,
}

/// One instruction.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Row {
    /// `blaze.x86.<mnemonic>`.
    pub name: &'static str,
    pub form: Form,
    pub prefix: Prefix,
    pub map: Map,
    pub opcode: u8,
    /// The 64-bit form (REX.W or VEX.W).
    pub wide: bool,
    /// Encoded with VEX (it needs AVX or BMI): the forms `..Apart`, `..Stored` and some tests.
    pub vex: bool,
}

/// The type of every vector operand and result.
pub const VECTOR: Ty = match Ty::vector(Scalar::I8, 16) {
    Some(ty) => ty,
    None => Ty::NONE,
};

const fn sse(name: &'static str, form: Form, prefix: Prefix, map: Map, opcode: u8) -> Row {
    Row { name, form, prefix, map, opcode, wide: false, vex: false }
}

const fn vex(name: &'static str, form: Form, prefix: Prefix, map: Map, opcode: u8) -> Row {
    Row { name, form, prefix, map, opcode, wide: false, vex: true }
}

const fn w(row: Row) -> Row {
    Row { wide: true, ..row }
}

use Form::{
    At, Bare, Clock, ClockAux, Ints, IntsApart, IntsApartSwapped, One, OneImm, OneImmStored, Random, TestCarry, TestZero,
    ToInt, Two, TwoApart, TwoImm, TwoImmApart, TwoXmm0,
};
use Map::{M0F, M38, M3A};
use Prefix::{F2, F3, None as NP, P66};

/// Every row, by name.
pub const ROWS: &[Row] = &[
    // SSE and SSE2: packed integers.
    sse("blaze.x86.pavgb", Two, P66, M0F, 0xe0),
    sse("blaze.x86.pavgw", Two, P66, M0F, 0xe3),
    sse("blaze.x86.pmaddwd", Two, P66, M0F, 0xf5),
    sse("blaze.x86.pmulhw", Two, P66, M0F, 0xe5),
    sse("blaze.x86.pmulhuw", Two, P66, M0F, 0xe4),
    sse("blaze.x86.psadbw", Two, P66, M0F, 0xf6),
    sse("blaze.x86.psllw", Two, P66, M0F, 0xf1),
    sse("blaze.x86.pslld", Two, P66, M0F, 0xf2),
    sse("blaze.x86.psllq", Two, P66, M0F, 0xf3),
    sse("blaze.x86.psraw", Two, P66, M0F, 0xe1),
    sse("blaze.x86.psrad", Two, P66, M0F, 0xe2),
    sse("blaze.x86.psrlw", Two, P66, M0F, 0xd1),
    sse("blaze.x86.psrld", Two, P66, M0F, 0xd2),
    sse("blaze.x86.psrlq", Two, P66, M0F, 0xd3),
    sse("blaze.x86.packsswb", Two, P66, M0F, 0x63),
    sse("blaze.x86.packssdw", Two, P66, M0F, 0x6b),
    sse("blaze.x86.packuswb", Two, P66, M0F, 0x67),
    // SSE and SSE2: floats.
    sse("blaze.x86.minps", Two, NP, M0F, 0x5d),
    sse("blaze.x86.minpd", Two, P66, M0F, 0x5d),
    sse("blaze.x86.minss", Two, F3, M0F, 0x5d),
    sse("blaze.x86.minsd", Two, F2, M0F, 0x5d),
    sse("blaze.x86.maxps", Two, NP, M0F, 0x5f),
    sse("blaze.x86.maxpd", Two, P66, M0F, 0x5f),
    sse("blaze.x86.maxss", Two, F3, M0F, 0x5f),
    sse("blaze.x86.maxsd", Two, F2, M0F, 0x5f),
    sse("blaze.x86.rcpps", One, NP, M0F, 0x53),
    sse("blaze.x86.rcpss", Two, F3, M0F, 0x53),
    sse("blaze.x86.rsqrtps", One, NP, M0F, 0x52),
    sse("blaze.x86.rsqrtss", Two, F3, M0F, 0x52),
    sse("blaze.x86.cmpps", TwoImm, NP, M0F, 0xc2),
    sse("blaze.x86.cmppd", TwoImm, P66, M0F, 0xc2),
    sse("blaze.x86.cmpss", TwoImm, F3, M0F, 0xc2),
    sse("blaze.x86.cmpsd", TwoImm, F2, M0F, 0xc2),
    sse("blaze.x86.cvtps2dq", One, P66, M0F, 0x5b),
    sse("blaze.x86.cvttps2dq", One, F3, M0F, 0x5b),
    sse("blaze.x86.cvtpd2dq", One, F2, M0F, 0xe6),
    sse("blaze.x86.cvttpd2dq", One, P66, M0F, 0xe6),
    sse("blaze.x86.cvtsd2ss", Two, F2, M0F, 0x5a),
    sse("blaze.x86.cvtss2si", ToInt(32), F3, M0F, 0x2d),
    sse("blaze.x86.cvttss2si", ToInt(32), F3, M0F, 0x2c),
    sse("blaze.x86.cvtsd2si", ToInt(32), F2, M0F, 0x2d),
    sse("blaze.x86.cvttsd2si", ToInt(32), F2, M0F, 0x2c),
    w(sse("blaze.x86.cvtss2si64", ToInt(64), F3, M0F, 0x2d)),
    w(sse("blaze.x86.cvttss2si64", ToInt(64), F3, M0F, 0x2c)),
    w(sse("blaze.x86.cvtsd2si64", ToInt(64), F2, M0F, 0x2d)),
    w(sse("blaze.x86.cvttsd2si64", ToInt(64), F2, M0F, 0x2c)),
    // SSSE3 and SSE4.1.
    sse("blaze.x86.pshufb", Two, P66, M38, 0x00),
    sse("blaze.x86.pmaddubsw", Two, P66, M38, 0x04),
    sse("blaze.x86.psignb", Two, P66, M38, 0x08),
    sse("blaze.x86.psignw", Two, P66, M38, 0x09),
    sse("blaze.x86.psignd", Two, P66, M38, 0x0a),
    sse("blaze.x86.pmulhrsw", Two, P66, M38, 0x0b),
    sse("blaze.x86.packusdw", Two, P66, M38, 0x2b),
    sse("blaze.x86.phminposuw", One, P66, M38, 0x41),
    sse("blaze.x86.ptestz", TestZero, P66, M38, 0x17),
    sse("blaze.x86.ptestc", TestCarry, P66, M38, 0x17),
    sse("blaze.x86.roundps", OneImm, P66, M3A, 0x08),
    sse("blaze.x86.roundpd", OneImm, P66, M3A, 0x09),
    sse("blaze.x86.roundss", TwoImm, P66, M3A, 0x0a),
    sse("blaze.x86.roundsd", TwoImm, P66, M3A, 0x0b),
    sse("blaze.x86.insertps", TwoImm, P66, M3A, 0x21),
    sse("blaze.x86.dpps", TwoImm, P66, M3A, 0x40),
    sse("blaze.x86.dppd", TwoImm, P66, M3A, 0x41),
    sse("blaze.x86.mpsadbw", TwoImm, P66, M3A, 0x42),
    // SSE4.2's CRC-32C.
    sse("blaze.x86.crc32b", Ints(32, 8), F2, M38, 0xf0),
    sse("blaze.x86.crc32w", Ints(32, 16), F2, M38, 0xf1),
    sse("blaze.x86.crc32l", Ints(32, 32), F2, M38, 0xf1),
    w(sse("blaze.x86.crc32q", Ints(64, 64), F2, M38, 0xf1)),
    // AES, carry-less multiply and SHA.
    sse("blaze.x86.aesimc", One, P66, M38, 0xdb),
    sse("blaze.x86.aesenc", Two, P66, M38, 0xdc),
    sse("blaze.x86.aesenclast", Two, P66, M38, 0xdd),
    sse("blaze.x86.aesdec", Two, P66, M38, 0xde),
    sse("blaze.x86.aesdeclast", Two, P66, M38, 0xdf),
    sse("blaze.x86.aeskeygenassist", OneImm, P66, M3A, 0xdf),
    sse("blaze.x86.pclmulqdq", TwoImm, P66, M3A, 0x44),
    sse("blaze.x86.sha1nexte", Two, NP, M38, 0xc8),
    sse("blaze.x86.sha1msg1", Two, NP, M38, 0xc9),
    sse("blaze.x86.sha1msg2", Two, NP, M38, 0xca),
    sse("blaze.x86.sha1rnds4", TwoImm, NP, M3A, 0xcc),
    sse("blaze.x86.sha256rnds2", TwoXmm0, NP, M38, 0xcb),
    sse("blaze.x86.sha256msg1", Two, NP, M38, 0xcc),
    sse("blaze.x86.sha256msg2", Two, NP, M38, 0xcd),
    // AVX, AVX2 and F16C forms with no SSE one.
    vex("blaze.x86.vcmpps", TwoImmApart, NP, M0F, 0xc2),
    vex("blaze.x86.vcmppd", TwoImmApart, P66, M0F, 0xc2),
    vex("blaze.x86.vcmpss", TwoImmApart, F3, M0F, 0xc2),
    vex("blaze.x86.vcmpsd", TwoImmApart, F2, M0F, 0xc2),
    vex("blaze.x86.vpermilps", TwoApart, P66, M38, 0x0c),
    vex("blaze.x86.vpermilpd", TwoApart, P66, M38, 0x0d),
    vex("blaze.x86.vtestpsz", TestZero, P66, M38, 0x0e),
    vex("blaze.x86.vtestpsc", TestCarry, P66, M38, 0x0e),
    vex("blaze.x86.vtestpdz", TestZero, P66, M38, 0x0f),
    vex("blaze.x86.vtestpdc", TestCarry, P66, M38, 0x0f),
    vex("blaze.x86.vpsllvd", TwoApart, P66, M38, 0x47),
    w(vex("blaze.x86.vpsllvq", TwoApart, P66, M38, 0x47)),
    vex("blaze.x86.vpsrlvd", TwoApart, P66, M38, 0x45),
    w(vex("blaze.x86.vpsrlvq", TwoApart, P66, M38, 0x45)),
    vex("blaze.x86.vpsravd", TwoApart, P66, M38, 0x46),
    vex("blaze.x86.vcvtps2ph", OneImmStored, P66, M3A, 0x1d),
    // BMI1 and BMI2.
    vex("blaze.x86.pdepl", IntsApart(32), F2, M38, 0xf5),
    w(vex("blaze.x86.pdepq", IntsApart(64), F2, M38, 0xf5)),
    vex("blaze.x86.pextl", IntsApart(32), F3, M38, 0xf5),
    w(vex("blaze.x86.pextq", IntsApart(64), F3, M38, 0xf5)),
    vex("blaze.x86.bzhil", IntsApartSwapped(32), NP, M38, 0xf5),
    w(vex("blaze.x86.bzhiq", IntsApartSwapped(64), NP, M38, 0xf5)),
    vex("blaze.x86.bextrl", IntsApartSwapped(32), NP, M38, 0xf7),
    w(vex("blaze.x86.bextrq", IntsApartSwapped(64), NP, M38, 0xf7)),
    // Fences, caches, the control register, the clock and the random number generator. A bare
    // one's opcode is `0F AE`'s ModRM byte.
    sse("blaze.x86.sfence", Bare, NP, M0F, 0xf8),
    sse("blaze.x86.lfence", Bare, NP, M0F, 0xe8),
    sse("blaze.x86.mfence", Bare, NP, M0F, 0xf0),
    sse("blaze.x86.clflush", At(7), NP, M0F, 0xae),
    sse("blaze.x86.clflushopt", At(7), P66, M0F, 0xae),
    sse("blaze.x86.ldmxcsr", At(2), NP, M0F, 0xae),
    sse("blaze.x86.stmxcsr", At(3), NP, M0F, 0xae),
    sse("blaze.x86.rdtsc", Clock, NP, M0F, 0x31),
    sse("blaze.x86.rdtscp", ClockAux, NP, M0F, 0x01),
    sse("blaze.x86.rdrandw", Random(16, 6), P66, M0F, 0xc7),
    sse("blaze.x86.rdrandl", Random(32, 6), NP, M0F, 0xc7),
    w(sse("blaze.x86.rdrandq", Random(64, 6), NP, M0F, 0xc7)),
    sse("blaze.x86.rdseedw", Random(16, 7), P66, M0F, 0xc7),
    sse("blaze.x86.rdseedl", Random(32, 7), NP, M0F, 0xc7),
    w(sse("blaze.x86.rdseedq", Random(64, 7), NP, M0F, 0xc7)),
];

/// The row of `name`.
pub fn named(name: &[u8]) -> Option<&'static Row> {
    if !name.starts_with(b"blaze.x86.") {
        return None;
    }
    ROWS.iter().find(|row| row.name.as_bytes() == name)
}

const fn int(bits: u8) -> Ty {
    match bits {
        8 => Ty::I8,
        16 => Ty::I16,
        32 => Ty::I32,
        _ => Ty::I64,
    }
}

impl Row {
    /// The operands' types, the ones past its count [`Ty::NONE`], and the result's
    /// ([`Ty::NONE`] for none).
    pub const fn signature(&self) -> ([Ty; 3], Ty) {
        const N: Ty = Ty::NONE;
        const V: Ty = VECTOR;
        const I: Ty = Ty::I32;
        match self.form {
            One => ([V, N, N], V),
            OneImm | OneImmStored => ([V, I, N], V),
            Two | TwoApart => ([V, V, N], V),
            TwoImm | TwoImmApart => ([V, V, I], V),
            TwoXmm0 => ([V, V, V], V),
            ToInt(bits) => ([V, N, N], int(bits)),
            TestZero | TestCarry => ([V, V, N], I),
            Ints(a, b) => ([int(a), int(b), N], int(a)),
            IntsApart(bits) | IntsApartSwapped(bits) => ([int(bits), int(bits), N], int(bits)),
            Bare => ([N; 3], N),
            At(_) => ([Ty::PTR, N, N], N),
            Clock => ([N; 3], Ty::I64),
            ClockAux => ([Ty::PTR, N, N], Ty::I64),
            Random(..) => ([Ty::PTR, N, N], I),
        }
    }

    /// Whether the last operand is the instruction's immediate byte, so must be a constant.
    pub const fn takes_imm(&self) -> bool {
        matches!(self.form, OneImm | OneImmStored | TwoImm | TwoImmApart)
    }

    /// Whether `args` and `result` are this row's types.
    pub fn is_signature(&self, args: impl ExactSizeIterator<Item = Ty>, result: Ty) -> bool {
        let (params, ret) = self.signature();
        let count = params.iter().take_while(|&&ty| ty != Ty::NONE).count();
        debug_assert!(VECTOR.form() == TyForm::Vector);
        result == ret && args.len() == count && args.zip(params).all(|(arg, param)| arg == param)
    }
}

#[cfg(test)]
mod tests {
    use super::{Form, ROWS, VECTOR, named};
    use crate::Ty;

    /// Every name is found, once, and says what the row is: a `q` or `64` one is wide, a `v` one
    /// VEX.
    #[test]
    fn every_row_is_named_once() {
        for (k, row) in ROWS.iter().enumerate() {
            assert!(named(row.name.as_bytes()) == Some(row), "{}", row.name);
            assert!(ROWS[..k].iter().all(|before| before.name != row.name), "{} twice", row.name);
        }
        assert!(named(b"blaze.x86.nothing").is_none() && named(b"llvm.x86.sse2.pause").is_none());
    }

    #[test]
    fn a_signature_is_its_forms() {
        let shuffle = named(b"blaze.x86.pshufb").expect("a row");
        assert!(shuffle.form == Form::Two && shuffle.is_signature([VECTOR, VECTOR].into_iter(), VECTOR));
        assert!(!shuffle.is_signature([VECTOR].into_iter(), VECTOR), "one operand short");
        assert!(!shuffle.is_signature([VECTOR, Ty::I32].into_iter(), VECTOR), "an integer for a vector");
        let compare = named(b"blaze.x86.cmpps").expect("a row");
        assert!(compare.takes_imm() && compare.is_signature([VECTOR, VECTOR, Ty::I32].into_iter(), VECTOR));
    }
}

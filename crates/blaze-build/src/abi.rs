//! How a value crosses a call, as both builders of a body plan it: the walk over the typeck
//! body (walk.rs) and blaze-body-build over the drop-elaborated body. One plan for both sides
//! of a call, the caller's arguments and results and the callee's parameters and return, so a
//! function built by one builder calls a function built by the other (lib.rs, "Rust ABI" and
//! "The C ABI").

use core::alloc::Allocator;

use blaze_lir::Ty;
use blaze_lir::builder::{Facts, Param};
use blaze_lir::func::{Ext, ParamKind};

use crate::cabi::{CAbi, Class};

/// How one value crosses a call.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pass {
    /// Nothing: a value-less type, or a C zero-sized one.
    Ignore,
    /// One register of `ty`, widened by `ext`. `agg`: the walk holds it as a one-scalar
    /// aggregate, read and written at offset 0.
    Scalar { ty: Ty, ext: Ext, agg: bool },
    /// A wide pointer: the data pointer followed by its length or vtable pointer.
    Wide { metadata: Ty },
    /// Rust: an aggregate by the address of the caller's copy; a result by a hidden pointer
    /// first.
    Ref,
    /// C: a composite past 16 bytes by the address of a copy (`byval`), a result through
    /// `sret`.
    Memory { size: u32, align: u8 },
    /// C: a composite of `size` (1 to 16) bytes in the registers `regs` says, the last read at a
    /// width inside the size.
    Words { size: u32, regs: WordRegs },
}

/// The registers of a [`Pass::Words`]; [`WordRegs::words`] says what each holds.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WordRegs {
    /// AAPCS64: `i64`s.
    Gprs,
    /// System V: an `f64` where `sse` says so and an `i64` otherwise; two of them are both in
    /// registers or both on the stack ([`ParamKind::Lead`]), aligned to `1 << align` there.
    SysV { sse: [bool; 2], align: u8 },
    /// System V: a 16-byte `repr(simd)` vector whole in one SSE register (its two eightbytes are
    /// SSE and SSEUP), or on the stack, 16-aligned.
    Vector,
}

/// One register of a [`Pass::Words`]: its type, and the bytes of the value it holds.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Word {
    pub ty: Ty,
    pub start: u32,
    pub size: u32,
}

/// The LIR type a 16-byte vector crosses a C call as, whatever its lanes: one register's bytes,
/// so a caller and a callee that see two types of lanes agree.
pub const VECTOR: Ty = blaze_lir::x86_target::VECTOR;

impl WordRegs {
    /// The registers of a value of `size` bytes, in order.
    pub fn words(self, size: u32) -> impl Iterator<Item = Word> + Clone {
        let each = match self {
            WordRegs::Vector => 16,
            WordRegs::Gprs | WordRegs::SysV { .. } => 8,
        };
        (0..size.div_ceil(each)).map(move |k| Word { ty: self.ty(k), start: k * each, size: (size - k * each).min(each) })
    }

    /// The type of word `k`.
    fn ty(self, k: u32) -> Ty {
        match self {
            WordRegs::Vector => VECTOR,
            WordRegs::SysV { sse, .. } if sse.get(k as usize) == Some(&true) => Ty::F64,
            WordRegs::Gprs | WordRegs::SysV { .. } => Ty::I64,
        }
    }

    /// Word `k` of `n` as a parameter.
    fn param(self, k: u32, n: u32) -> Param {
        let plain = Param::of(self.ty(k));
        match self {
            WordRegs::SysV { align, .. } if k == 0 && n == 2 => {
                let align = if align > 3 { align } else { 0 };
                Param { kind: ParamKind::Lead, facts: Facts { align, ..plain.facts }, ..plain }
            }
            _ => plain,
        }
    }
}

/// How a C value of `class` crosses a call: the one mapping both builders use. `scalar` is the
/// LIR type of its scalar layout (`None`: it has none), `agg` as [`Pass::Scalar`]'s, `wide` its
/// [`Pass::Wide`] when it is a wide pointer. An `Err` is what blaze does not pass, by name.
pub fn c_pass(abi: CAbi, class: Class, scalar: Option<Ty>, agg: bool, wide: Option<Pass>) -> Result<Pass, &'static str> {
    let memory = |size: u64, align| match u32::try_from(size) {
        Ok(size) => Ok(Pass::Memory { size, align }),
        Err(_) => Err("a composite past 4 GiB"),
    };
    let scalar = scalar.ok_or("a C scalar class of a type with no scalar (a build bug)");
    Ok(match class {
        Class::Ignore => Pass::Ignore,
        Class::Indirect => Pass::Ref,
        // System V: two general registers, or the stack whole, 16-aligned (the emitter's
        // `sysv_places`), and back in rax:rdx.
        Class::Int { size: 16, .. } if abi == CAbi::SysV64 => Pass::Scalar { ty: scalar?, ext: Ext::None, agg },
        Class::Int { size: 16, .. } => return Err("a 128-bit integer (a register pair)"),
        // Apple widens an integer under 32 bits (`cabi::Ext`), and so does clang on x86-64,
        // whose callees read the 32-bit register.
        Class::Int { size, signed } => {
            let ext = match (size < 4, signed) {
                (true, true) => Ext::Sext,
                (true, false) => Ext::Zext,
                (false, _) => Ext::None,
            };
            Pass::Scalar { ty: scalar?, ext, agg }
        }
        // AAPCS64 6.8 C.1 and 6.9: a float takes one SIMD register, which the LIR float scalar
        // of its type stands for at the call. System V: one SSE register.
        Class::Float { .. } => Pass::Scalar { ty: scalar?, ext: Ext::None, agg },
        Class::Hfa { .. } => return Err("a homogeneous float aggregate (the SIMD registers are not built)"),
        Class::Composite { size, align } if size > 16 || abi == CAbi::SysV64 => memory(size, align)?,
        // AAPCS64 C.8 starts it at an even register, which a run of `i64`s cannot say.
        Class::Composite { align: 4.., .. } => return Err("a 16-byte-aligned composite (an even register pair)"),
        Class::Composite { size, .. } => wide.unwrap_or(Pass::Words { size: size as u32, regs: WordRegs::Gprs }),
        Class::Vector => Pass::Words { size: 16, regs: WordRegs::Vector },
        Class::Eightbytes { size, align, sse } => wide.unwrap_or(Pass::Words { size: u32::from(size), regs: WordRegs::SysV { sse, align } }),
    })
}

/// Pushes the lowered signature of passes `inputs` (with optional [`blaze_lir::func::ParamFactsRec`]
/// bitmasks `ptr_facts`, indexed by `inputs`) and `ret`: a result pointer first (Rust's plain
/// pointer, C's `sret`), then each input's registers.
fn fill_sig(
    inputs: &[Pass],
    ptr_facts: &[u8],
    ret: Pass,
    mut push_param: impl FnMut(Param),
    mut push_ret: impl FnMut(Param),
) {
    let memory = |kind, size, align| Param { kind, facts: Facts { size, align, ..Param::of(Ty::PTR).facts }, ..Param::of(Ty::PTR) };
    let ptr_with_facts = |ext, bits| Param { ext, facts: Facts { bits, ..Param::of(Ty::PTR).facts }, ..Param::of(Ty::PTR) };
    match ret {
        Pass::Ignore => {}
        Pass::Ref => push_param(Param::of(Ty::PTR)),
        Pass::Memory { size, align } => push_param(memory(ParamKind::Sret, size, align)),
        Pass::Scalar { ty, ext, .. } => push_ret(Param { ext, ..Param::of(ty) }),
        Pass::Wide { metadata } => {
            push_ret(Param::of(Ty::PTR));
            push_ret(Param::of(metadata));
        }
        Pass::Words { size, regs } => {
            for word in regs.words(size) {
                push_ret(Param::of(word.ty));
            }
        }
    }
    for (i, &p) in inputs.iter().enumerate() {
        let bits = ptr_facts.get(i).copied().unwrap_or(0);
        match p {
            Pass::Ignore => {}
            Pass::Ref => {
                if bits != 0 {
                    push_param(ptr_with_facts(Ext::None, bits));
                } else {
                    push_param(Param::of(Ty::PTR));
                }
            }
            Pass::Memory { size, align } => push_param(memory(ParamKind::Byval, size, align)),
            Pass::Scalar { ty, ext, .. } => {
                if ty == Ty::PTR && bits != 0 {
                    push_param(ptr_with_facts(ext, bits));
                } else {
                    push_param(Param { ext, ..Param::of(ty) });
                }
            }
            Pass::Wide { metadata } => {
                if bits != 0 {
                    push_param(ptr_with_facts(Ext::None, bits));
                } else {
                    push_param(Param::of(Ty::PTR));
                }
                push_param(Param::of(metadata));
            }
            Pass::Words { size, regs } => {
                let n = u32::try_from(regs.words(size).count()).unwrap_or(0);
                for k in 0..n {
                    push_param(regs.param(k, n));
                }
            }
        }
    }
}

/// The lowered signature of passes `inputs` and `ret`: a result pointer first (Rust's plain
/// pointer, C's `sret`), then each input's registers; both lists in `alloc`.
pub fn sig_of_in<A: Allocator + Copy>(inputs: &[Pass], ret: Pass, alloc: A) -> (Vec<Param, A>, Vec<Param, A>) {
    let mut params = Vec::with_capacity_in(inputs.len() + 1, alloc);
    let mut rets = Vec::with_capacity_in(2, alloc);
    fill_sig(inputs, &[], ret, |p| params.push(p), |r| rets.push(r));
    (params, rets)
}

/// Like [`sig_of_in`], attaching optional [`blaze_lir::func::ParamFactsRec`] bitmasks from
/// `ptr_facts` (indexed by `inputs`) to pointer parameters (`Ty::PTR` scalars, wide-pointer data
/// pointers, and by-reference aggregates); both lists in `alloc`.
pub fn sig_of_with_ptr_facts_in<A: Allocator + Copy>(
    inputs: &[Pass],
    ptr_facts: &[u8],
    ret: Pass,
    alloc: A,
) -> (blaze_own::Vec<Param, A>, blaze_own::Vec<Param, A>) {
    let mut params = blaze_own::Vec::with_capacity_in(inputs.len() * 2 + 1, alloc);
    let mut rets = blaze_own::Vec::with_capacity_in(2, alloc);
    fill_sig(inputs, ptr_facts, ret, |p| params.push(p), |r| rets.push(r));
    (params, rets)
}

#[cfg(test)]
mod tests {
    use blaze_lir::Ty;
    use blaze_lir::builder::{Facts, Param};
    use blaze_lir::func::{Ext, ParamFactsRec};

    use super::{Pass, sig_of_in, sig_of_with_ptr_facts_in};

    #[test]
    fn ptr_facts_attach_to_wide_data_and_scalar_ptrs_only() {
        let alloc = blaze_own::testing::heap().alloc();
        let ro_slice = ParamFactsRec::NOALIAS | ParamFactsRec::NONNULL | ParamFactsRec::READONLY;
        let mut_ref = ParamFactsRec::NOALIAS | ParamFactsRec::NONNULL;
        let inputs = [
            Pass::Scalar { ty: Ty::F32, ext: Ext::None, agg: false },
            Pass::Wide { metadata: Ty::I64 },
            Pass::Wide { metadata: Ty::I64 },
            Pass::Scalar { ty: Ty::PTR, ext: Ext::None, agg: false },
            Pass::Scalar { ty: Ty::PTR, ext: Ext::None, agg: false },
        ];
        // Deliberately pass non-zero bits for the f32 scalar (must be ignored) and omit the
        // trailing entry (must default to 0).
        let facts = [mut_ref, ro_slice, mut_ref, mut_ref];
        let (params, rets) = sig_of_with_ptr_facts_in(&inputs, &facts, Pass::Ignore, alloc);
        let ptr_facts = |bits| Param { facts: Facts { bits, ..Param::of(Ty::PTR).facts }, ..Param::of(Ty::PTR) };
        assert_eq!(
            params.as_slice(),
            &[
                Param::of(Ty::F32),
                ptr_facts(ro_slice),
                Param::of(Ty::I64),
                ptr_facts(mut_ref),
                Param::of(Ty::I64),
                ptr_facts(mut_ref),
                Param::of(Ty::PTR),
            ],
        );
        assert!(rets.is_empty());

        // An aggregate `Pass::Ref` return inserts a plain hidden result pointer at index 0 while
        // keeping input pointer facts aligned with their shifted positions.
        let (sret_params, sret_rets) = sig_of_with_ptr_facts_in(
            &[Pass::Wide { metadata: Ty::I64 }],
            &[mut_ref],
            Pass::Ref,
            alloc,
        );
        assert_eq!(
            sret_params.as_slice(),
            &[Param::of(Ty::PTR), ptr_facts(mut_ref), Param::of(Ty::I64)],
        );
        assert!(sret_rets.is_empty());

        // `sig_of_in` agrees with `sig_of_with_ptr_facts_in` given empty facts.
        let (plain_params, plain_rets) = sig_of_in(&inputs, Pass::Ignore, alloc);
        let (empty_params, empty_rets) = sig_of_with_ptr_facts_in(&inputs, &[], Pass::Ignore, alloc);
        assert_eq!(plain_params.as_slice(), empty_params.as_slice());
        assert_eq!(plain_rets.as_slice(), empty_rets.as_slice());
    }
}

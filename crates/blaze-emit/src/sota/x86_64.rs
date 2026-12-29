//! Native System V AMD64 (`x86_64`) Non-LLVM SOTA Optimizing Emitter (`TierName::Sota`).
//!
//! Shares the exact same `blaze-lir` mid-end (`SROA -> aegraph -> reassociation -> strength
//! reduction -> LICM -> bounded x86-64 e-graph superoptimizer`), then lowers directly to
//! native x86-64 machine code with:
//!
//! - **Loop-Weighted, Coalescing Chordal-SSA Register Allocation** over System V AMD64 GPRs
//!   (`rdi, rsi, rdx, rcx, r8, r9, rax, rbx, r12..r15`; `r10`/`r11` scratch) and `xmm0..xmm13`
//! - **Frameless Leaf Functions**: zero `push rbp; mov rbp, rsp` when no calls/spills/slots/callee-saves
//! - **3-Operand `lea` Fusion**: `add(a, shl(b, 1/2/3))` -> `lea [a + b*scale]`, non-destructive
//!   `add(a, b)` -> `lea [a + b]`, `add(a, imm32)` -> `lea [a + imm32]`, `mul(x, 3/5/9)` -> `lea [x + x*{2,4,8}]`
//! - **SIB Scaled Addressing**: `load`/`store(add/ptr_add(base, shl(idx, log2(size))))` -> `[base + idx*size]`
//! - **3-Operand `imul r, r, imm32`**, native 32-bit zero-extending ALU ops, `xor r32, r32` zeroing
//! - **Fused `test`/`cmp` + `jcc`/`cmovcc`**, **Granlund–Montgomery magic-multiply `udiv`** (`mul r64` -> `rdx`),
//!   **bitops** (`bswap`/`popcnt`/`lzcnt`/`tzcnt`/`rol`/`ror`), **atomics** (`lock xadd`/`xchg`/`mfence`)
//! - **Release AOT Export Mode (`CallMode::DirectBl`)**: direct `call rel32` (`RelocKind::Pc32`) +
//!   **Tail-Call Optimization** (`jmp rel32` / `jmp r11`) + cold-block sinking + 16-byte loop alignment!

use crate::Allocator;
use blaze_code::record::{OWN_RELRO, Space};
use blaze_int::Int;
use blaze_lir::{
    AtomicRmw, Block, Flags, FloatCond, IntCond, Op, Ordering, Ty, View, x86_target,
    func::{AsmOperandKind, AsmPieceRec, AsmRec, BlockKind, Conv, IntrinsicId, Ext, ParamKind, RefId, RefKind, SigId},
};
use blaze_own::{Alloc, Vec};
use blaze_tier::{Emitted, Names, Outside, Reloc, RelocKind, TierError, TierName};

use super::CallMode;
use super::enc_x64::{
    self as x64, Cc, R8, R9, R10, R11, R12, R13, R14, R15, RAX, RBP, RBX, RCX, RDI, RDX, RSI, RSP, XReg,
};
use super::isel::{place_data_row, resolve_c_routine, resolve_outside};
use super::layout::compute_block_layout;
use super::regalloc::{self, is_fp_ty, is_vec128_ty, is_vec256_ty, is_vec512_ty, is_vec_mask_ty};
use super::{x64_copy, x64_float};
use super::release_opts::{ArgRegs, MagicUdiv64, compute_magic_udiv64, detect_tail_calls};

const TIER: TierName = TierName::Sota;

/// System V AMD64 integer argument registers (`rdi, rsi, rdx, rcx, r8, r9`).
const SYSV_ARG_GPR: [XReg; 6] = [RDI, RSI, RDX, RCX, R8, R9];
/// System V AMD64 FP argument registers (`xmm0..xmm7`).
const SYSV_ARG_FP: [XReg; 8] = [0, 1, 2, 3, 4, 5, 6, 7];

/// Caller-saved allocatable GPRs (`r10`/`r11` permanently reserved as scratch/cycle-breakers).
const CALLER_SAVED_X64: &[XReg] = &[R8, R9, RDI, RSI, RAX, RDX, RCX];
/// Callee-saved allocatable GPRs (`rbx, r12..r15`).
const CALLEE_SAVED_X64: &[XReg] = &[RBX, R12, R13, R14, R15];
/// Caller-saved allocatable XMMs (`xmm14`/`xmm15` permanently reserved as FP scratch).
const CALLER_SAVED_XMM: &[XReg] = &[8, 9, 10, 11, 12, 13, 0, 1, 2, 3, 4, 5, 6, 7];

const XMM14: XReg = 14;
const XMM15: XReg = 15;
/// Maximum byte length for x86-64 `Sota`'s inline overlap-safe `Op::Memmove`.
const SOTA_X64_MEMMOVE_INLINE_MOST: u64 = 32;

#[inline]
fn to_idx<T>(n: T) -> usize
where
    usize: TryFrom<T>,
{
    usize::try_from(n).unwrap_or(usize::MAX)
}

#[inline]
fn u32_of<T>(n: T) -> u32
where
    u32: TryFrom<T>,
{
    u32::try_from(n).unwrap_or(u32::MAX)
}

#[inline]
fn i32_of<T>(n: T) -> i32
where
    i32: TryFrom<T>,
{
    i32::try_from(n).unwrap_or(i32::MAX)
}

#[inline]
fn u64_of_usize(n: usize) -> u64 {
    n.widen_to::<u64>()
}

#[inline]
fn i64_of<T>(n: T) -> i64
where
    i64: TryFrom<T>,
{
    i64::try_from(n).unwrap_or(i64::MAX)
}

#[inline]
fn u8_of<T>(n: T) -> u8
where
    u8: TryFrom<T>,
{
    u8::try_from(n).unwrap_or(u8::MAX)
}

#[inline]
fn trunc_u32(n: u64) -> u32 {
    let b = n.to_le_bytes();
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

#[inline]
fn rel32_delta(target: usize, disp_at: usize) -> i32 {
    let next_ip = disp_at.saturating_add(4);
    if target >= next_ip {
        i32_of(target - next_ip)
    } else {
        i32_of(next_ip - target).wrapping_neg()
    }
}

#[inline]
fn spill_off(spill_base: i32, s: u32) -> i32 {
    spill_base.wrapping_add(i32_of(s).wrapping_mul(8))
}

#[inline]
fn at_u32(s: &[u32], i: usize) -> u32 {
    s.get(i).copied().unwrap_or(0)
}

#[inline]
fn at_u8(s: &[u8], i: usize) -> u8 {
    s.get(i).copied().unwrap_or(0)
}

#[inline]
fn at_bool(s: &[bool], i: usize) -> bool {
    s.get(i).copied().unwrap_or(false)
}

#[inline]
fn at_usize(s: &[usize], i: usize) -> usize {
    s.get(i).copied().unwrap_or(0)
}

#[inline]
fn at_i32(s: &[i32], i: usize) -> i32 {
    s.get(i).copied().unwrap_or(0)
}

#[inline]
fn at_opt<T: Copy>(s: &[Option<T>], i: usize) -> Option<T> {
    s.get(i).copied().flatten()
}

/// The most members of a compound the selector takes: a call's two results, an overflow
/// operation's or `cmpxchg`'s two, or an `asm!` block's outputs (`cpuid`'s four).
const COMPOUND_MOST: usize = 8;

/// A compound's part values at `inst` (`u32::MAX` for a member no `project` reads), or all
/// `u32::MAX` past the table.
#[inline]
fn parts_at(parts: &[[u32; COMPOUND_MOST]], inst: usize) -> [u32; COMPOUND_MOST] {
    parts.get(inst).copied().unwrap_or([u32::MAX; COMPOUND_MOST])
}

/// `v` read as a signed 64-bit value, when it is also a signed 32-bit one: an `imm32` that a
/// 64-bit instruction sign-extends back to `v`.
#[inline]
fn imm32_of(v: u64) -> Option<i32> {
    let wide = v.cast_signed();
    (i64::from(i32::MIN)..=i64::from(i32::MAX)).contains(&wide).then(|| wide.truncate_to::<i32>())
}

#[inline]
fn at_loc(s: &[X64Loc], i: usize) -> X64Loc {
    s.get(i).copied().unwrap_or(X64Loc::None)
}

#[inline]
fn at_fusion(s: &[X64Fusion], i: usize) -> X64Fusion {
    s.get(i).copied().unwrap_or(X64Fusion::None)
}

#[inline]
fn ty_at(s: &[u16], i: usize) -> Ty {
    Ty(s.get(i).copied().unwrap_or(0))
}

#[inline]
fn set_at<T>(s: &mut [T], i: usize, v: T) {
    if let Some(slot) = s.get_mut(i) {
        *slot = v;
    }
}

#[inline]
fn inc_u32(s: &mut [u32], i: usize) {
    if let Some(slot) = s.get_mut(i) {
        *slot += 1;
    }
}

#[inline]
fn inc_sat_u32(s: &mut [u32], i: usize) {
    if let Some(slot) = s.get_mut(i) {
        *slot = slot.saturating_add(1);
    }
}

#[inline]
/// Calls the C routine `name` (libm's or compiler_builtins') through its GOT slot. The allocator
/// counted the instruction a call (`call_pos`), so no value is in a caller-saved register.
fn call_routine<'a>(code: &mut Vec<u8, Alloc<'a>>, out: &mut Emitted<'a>, name: &str) {
    let target = resolve_c_routine(name, out);
    let disp_at = u32_of(x64::call_rip_got(code));
    out.relocs.push(Reloc { at: disp_at, in_relro: false, kind: RelocKind::GotPc32, target, addend: -4 });
}

pub(super) fn patch_rel32(code: &mut [u8], disp_at: usize, target_off: usize) {
    let rel = rel32_delta(target_off, disp_at);
    if let Some(slot) = code.get_mut(disp_at..disp_at + 4) {
        slot.copy_from_slice(&rel.to_le_bytes());
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum VecW {
    W128,
    W256,
    W512,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum X64Loc {
    None,
    Gpr(XReg),
    Xmm(XReg),
    GprSpill(u32),
    XmmSpill(u32),
    VecSpill(u32),
    Vec256Spill(u32),
    Vec512Spill(u32),
    /// A 128-bit integer, always in two consecutive spill slots: the low word at the first.
    WideSpill(u32),
}

/// What a spill home holds. A home is given again only to a value of its own kind, whole: any two
/// homes are the same or share no byte, so a parallel move sees every overlap as an equal
/// [`X64Loc`], and the general and the vector moves of one edge touch no common byte.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SpillKind {
    Gpr,
    Xmm,
    Wide,
    Vec128,
    Vec256,
    Vec512,
}

impl SpillKind {
    /// The 8-byte slots of one home.
    fn slots(self) -> u32 {
        match self {
            SpillKind::Gpr | SpillKind::Xmm => 1,
            SpillKind::Wide | SpillKind::Vec128 => 2,
            SpillKind::Vec256 => 4,
            SpillKind::Vec512 => 8,
        }
    }
}

/// One spill home: its first slot, and the last position of the value now in it.
struct SpillHome {
    kind: SpillKind,
    slot: u32,
    until: usize,
}

/// A frame's spill homes.
struct SpillHomes<'a> {
    homes: Vec<SpillHome, Alloc<'a>>,
    /// Slots handed out: the frame's spill area.
    slots: u32,
}

impl SpillHomes<'_> {
    /// The first slot of a home of `kind` for a value living from `start` to `end`: one of that
    /// kind whose value ended before `start`, else a new one.
    fn take(&mut self, kind: SpillKind, start: usize, end: usize) -> u32 {
        if let Some(h) = self.homes.iter_mut().find(|h| h.kind == kind && h.until < start) {
            h.until = end;
            return h.slot;
        }
        let slot = self.slots;
        self.slots += kind.slots();
        self.homes.push(SpillHome { kind, slot, until: end });
        slot
    }
}

/// r10's bits reversed: `bswap`, then nibbles, pairs and bits swapped. Clobbers rcx and r11.
fn reverse_r10<A: Allocator>(code: &mut Vec<u8, A>) {
    x64::bswap(code, true, R10);
    for (k, m) in [(4u8, 0x0F0F_0F0F_0F0F_0F0Fu64), (2, 0x3333_3333_3333_3333), (1, 0x5555_5555_5555_5555)] {
        x64::mov_imm64(code, RCX, m);
        x64::mov_rr(code, true, R11, R10);
        x64::shift_ri(code, true, 5, R11, k);
        x64::alu_rr(code, true, 0x21, R11, RCX);
        x64::alu_rr(code, true, 0x21, R10, RCX);
        x64::shift_ri(code, true, 4, R10, k);
        x64::alu_rr(code, true, 0x09, R10, R11);
    }
}

/// Whether `ty` is a 128-bit integer: held in memory ([`X64Loc::WideSpill`]) and only moved and
/// compared ([`check_x64_wide`]).
#[inline]
fn is_wide(ty: Ty) -> bool {
    ty.is_scalar() && ty.is_int() && ty.bits(64) == 128
}

/// The 128-bit integers the x86-64 selector takes, each in its spill home: made by a load, a
/// constant, `uninit` or `freeze`, a block parameter, or a call's or invoke's one result; used by
/// a store (as its value), an `icmp`, a `switch` (`Option<u128>`'s tag), an edge or a `return` (as the one value). Anything else is
/// refused by name.
fn check_x64_wide(view: &View<'_>) -> Result<(), TierError> {
    let refuse = |inst: usize, what| Err(TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what });
    for b in 0..view.blocks() {
        let range = view.block(Block(u32_of(b)));
        for inst in range.start..range.end {
            let op = view.op(inst);
            if is_wide(ty_at(view.tys, inst)) {
                let made = matches!(
                    op,
                    Op::Param
                        | Op::Load
                        | Op::Iconst
                        | Op::IconstWide
                        | Op::Uninit
                        | Op::Call
                        | Op::CallIndirect
                        | Op::Invoke
                        | Op::InvokeIndirect
                        | Op::Zext
                        | Op::Sext
                        | Op::Add
                        | Op::Sub
                        | Op::And
                        | Op::Or
                        | Op::Xor
                        | Op::Shl
                        | Op::Lshr
                        | Op::Ashr
                        | Op::Mul
                        | Op::Udiv
                        | Op::Urem
                        | Op::Sdiv
                        | Op::Srem
                        | Op::Neg
                        | Op::Not
                        | Op::Bswap
                        | Op::Bitrev
                        | Op::Popcnt
                        | Op::Clz
                        | Op::Ctz
                        | Op::UaddSat
                        | Op::UsubSat
                        | Op::SaddSat
                        | Op::SsubSat
                        | Op::Select
                        | Op::Freeze
                        | Op::Rotl
                        | Op::Rotr
                        | Op::Umin
                        | Op::Umax
                        | Op::Smin
                        | Op::Smax
                        // compiler_builtins' conversions, calls.
                        | Op::FptoUi
                        | Op::FptoSi
                        // A 128-bit sum's or difference's value (check_x64_compound).
                        | Op::Project
                );
                if !made {
                    return refuse(inst, "an x86-64 i128 made by an operation the selector holds no form for");
                }
            }
            let mut bad = false;
            let at = to_idx(at_u32(view.data, inst));
            regalloc::for_each_use(view, inst, |v| {
                if !is_wide(ty_at(view.tys, to_idx(v))) {
                    return;
                }
                bad |= match op {
                    Op::Store => at_u32(view.extra, at) != v || at_u32(view.extra, at + 1) == v,
                    Op::Return => at_u32(view.extra, at) != 1,
                    // A call's argument: a register pair (check_x64_sig counts it two).
                    Op::Icmp | Op::Jump | Op::Br | Op::Switch | Op::Trunc | Op::Call | Op::Invoke => false,
                    Op::CallIndirect | Op::InvokeIndirect => at_u32(view.extra, at) == v,
                    Op::Add | Op::Sub | Op::And | Op::Or | Op::Xor | Op::Shl | Op::Lshr | Op::Ashr | Op::Mul => false,
                    Op::Udiv | Op::Urem | Op::Sdiv | Op::Srem | Op::Neg | Op::Not | Op::Bswap | Op::Bitrev => false,
                    Op::Popcnt | Op::Clz | Op::Ctz | Op::UaddSat | Op::UsubSat | Op::SaddSat | Op::SsubSat => false,
                    Op::Freeze | Op::Rotl | Op::Rotr | Op::Umin | Op::Umax | Op::Smin | Op::Smax | Op::UitoFp | Op::SitoFp => false,
                    Op::UaddOverflow | Op::SaddOverflow | Op::UsubOverflow | Op::SsubOverflow | Op::UmulOverflow | Op::SmulOverflow => false,
                    // Its two values, not its condition.
                    Op::Select => at_u32(view.extra, at) == v,
                    _ => true,
                };
            });
            if bad {
                return refuse(inst, "an x86-64 i128 used by an operation the selector holds no form for");
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum X64Fusion {
    None,
    /// `add(a, shl(b, k))` (`k in 1..=3`) -> `lea rd, [a + b*(1<<k)]`.
    LeaAddScale { a: u32, b: u32, scale_log2: u8, imm_inst: u32 },
    /// `load`/`store` on `slot_addr(s)` -> `[rsp + off]`.
    MemRspOff { off: i32 },
    /// `load`/`store` on `add`/`ptr_add(base, imm32)` -> `[base + off]`.
    MemBaseOff { base: u32, off: i32, imm_inst: u32 },
    /// `load`/`store` on `add`/`ptr_add(base, shl(idx, log2(size)))` -> `[base + idx*size]`.
    MemSib { base: u32, idx: u32, scale_log2: u8, shift_imm: u32 },
    /// `br(icmp(cond, a, b))` -> `cmp`/`test` + `jcc`.
    CmpBr { cond: IntCond, a: u32, b: u32, op_ty: Ty },
    /// `br(icmp(eq/ne, and(x, imm32), 0))` -> `test r, imm32` + `jz/jnz`.
    TestImmBr { val: u32, mask_imm: u32, zero_inst: u32, w64: bool, on_nonzero: bool },
    /// `select(icmp(cond, a, b), t, f)` -> `cmp` + `cmovcc`.
    CmpSelect { cond: IntCond, a: u32, b: u32, op_ty: Ty },
    /// Contractible `fadd(acc, fmul(a, b))` -> FMA3 `vfmadd231{sd,ss,pd,ps}` / `vfmadd213`!
    Fma { a: u32, b: u32, acc: u32 },
}

#[derive(Clone, Copy)]
struct ActiveX64 {
    end: usize,
    reg: XReg,
    inst: usize,
    /// Where its interval starts: `inst`, or its compound's definition for a member.
    at: usize,
    weight: u32,
}

#[derive(Clone, Copy)]
struct Rel32Patch {
    disp_at: usize,
    target_block: u32,
}

/// Where System V puts one argument (psABI 3.2.3), the one home of the rule: an integer or
/// pointer in the next of six integer registers, an `f32`/`f64` or a 128-bit vector in the next of
/// eight vector registers, a 128-bit integer in the next two integer registers; past them, on the stack in
/// order, a word each, a 128-bit integer whole and 16-aligned (and the register it did not take
/// still free for a later argument). `Stack` offsets count from the first stacked byte: the
/// caller's `[rsp]` at the call, the callee's `[rbp + 16]`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ArgAt {
    Gpr(XReg),
    Pair(XReg, XReg),
    Xmm(XReg),
    Stack(i32),
    StackPair(i32),
    /// A 128-bit vector with no register left, 16-aligned.
    StackVec(i32),
    /// A `byval` aggregate of `size` bytes, in memory at the offset (AMD64 psABI 3.2.3).
    Memory(i32, u32),
}

/// An argument as the convention places it: its type, and what its signature says of it.
#[derive(Clone, Copy)]
struct SysvArg {
    ty: Ty,
    kind: ParamKind,
    size: u32,
    align: u8,
}

/// Argument `k`, of type `ty`, of signature `sig` (past its parameters: a variadic value).
fn sysv_arg(view: &View<'_>, sig: SigId, k: usize, ty: Ty) -> SysvArg {
    let rec = view.sigs.get(sig.index()).and_then(|_| view.sig(sig).params.get(k));
    let facts = rec.and_then(|p| view.facts(p));
    SysvArg {
        ty,
        kind: rec.and_then(|p| ParamKind::from_byte(p.kind)).unwrap_or(ParamKind::Value),
        size: facts.map_or(0, |f| f.size),
        align: facts.map_or(0, |f| f.align),
    }
}

/// The places of a call's arguments: `argc` of them from `args_at` of `extra`.
fn sysv_call_places<'a>(view: &View<'_>, sig: SigId, args_at: usize, argc: usize, alloc: Alloc<'a>) -> (Vec<ArgAt, Alloc<'a>>, i32) {
    sysv_places((0..argc).map(|k| sysv_arg(view, sig, k, ty_at(view.tys, to_idx(at_u32(view.extra, args_at + k))))), alloc)
}

/// The places of the definition's own parameters.
fn sysv_entry_places<'a>(view: &View<'_>, alloc: Alloc<'a>) -> (Vec<ArgAt, Alloc<'a>>, i32) {
    let params = view.params(Block(0));
    let sig = SigId(view.head.sig);
    sysv_places(params.enumerate().map(|(k, p)| sysv_arg(view, sig, k, ty_at(view.tys, p))), alloc)
}

/// The places of `args` in order, and the stack bytes they take (a multiple of 16, the
/// outgoing area's room).
fn sysv_places<'a>(args: impl Iterator<Item = SysvArg>, alloc: Alloc<'a>) -> (Vec<ArgAt, Alloc<'a>>, i32) {
    let mut places: Vec<ArgAt, Alloc<'a>> = Vec::new_in(alloc);
    let (mut g, mut f, mut off) = (0usize, 0usize, 0i32);
    let align_to = |off: i32, align: u8| {
        let a = 1i32 << align.clamp(3, 12);
        (off + a - 1) & !(a - 1)
    };
    let mut args = args.peekable();
    // The second eightbyte of a `Lead` whose first found no room: on the stack beside it.
    let mut stacked = false;
    while let Some(SysvArg { ty, kind, size, align }) = args.next() {
        if core::mem::take(&mut stacked) {
            off += 8;
            places.push(ArgAt::Stack(off - 8));
            continue;
        }
        match kind {
            ParamKind::Byval => {
                off = align_to(off, align);
                places.push(ArgAt::Memory(off, size));
                off += i32::try_from(size.next_multiple_of(8)).unwrap_or(i32::MAX - off);
                continue;
            }
            ParamKind::Lead => {
                let sse = |ty: Ty| usize::from(is_fp_ty(ty).is_some());
                let fps = sse(ty) + args.peek().map_or(0, |next| sse(next.ty));
                if g + (2 - fps) > SYSV_ARG_GPR.len() || f + fps > SYSV_ARG_FP.len() {
                    off = align_to(off, align) + 8;
                    places.push(ArgAt::Stack(off - 8));
                    stacked = true;
                    continue;
                }
            }
            ParamKind::Value | ParamKind::Sret => {}
        }
        let at = if is_wide(ty) {
            if let Some(&[lo, hi]) = SYSV_ARG_GPR.get(g..g + 2) {
                g += 2;
                ArgAt::Pair(lo, hi)
            } else {
                off = (off + 15) & !15;
                off += 16;
                ArgAt::StackPair(off - 16)
            }
        } else if is_vec128_ty(ty).is_some() {
            match SYSV_ARG_FP.get(f) {
                Some(&r) => {
                    f += 1;
                    ArgAt::Xmm(r)
                }
                None => {
                    off = align_to(off, 4) + 16;
                    ArgAt::StackVec(off - 16)
                }
            }
        } else if is_fp_ty(ty).is_some() {
            match SYSV_ARG_FP.get(f) {
                Some(&r) => {
                    f += 1;
                    ArgAt::Xmm(r)
                }
                None => {
                    off += 8;
                    ArgAt::Stack(off - 8)
                }
            }
        } else {
            match SYSV_ARG_GPR.get(g) {
                Some(&r) => {
                    g += 1;
                    ArgAt::Gpr(r)
                }
                None => {
                    off += 8;
                    ArgAt::Stack(off - 8)
                }
            }
        };
        places.push(at);
    }
    (places, (off + 15) & !15)
}

/// Sign-extends the low `bits` of `r` to 32 when they are 8 or 16.
fn sext_x64<A: Allocator>(buf: &mut Vec<u8, A>, r: XReg, bits: u32) {
    match bits {
        8 => x64::movsx_b(buf, r, r),
        16 => x64::movsx_w(buf, r, r),
        _ => {}
    }
}

/// System V's return registers, taken in order by class: `rax` then `rdx` for an integer or
/// pointer, `xmm0` then `xmm1` for an `f32`/`f64` (a two-eightbyte aggregate's classification).
#[derive(Clone, Copy, Default)]
struct X64RetRegs {
    gprs: usize,
    fps: usize,
}

impl X64RetRegs {
    /// The register of the next result, of type `ty`; check_x64_compound and check_x64_sig
    /// allow at most two results.
    fn next(&mut self, ty: Ty) -> XReg {
        if is_fp_ty(ty).is_some() {
            self.fps += 1;
            if self.fps == 1 { 0 } else { 1 }
        } else {
            self.gprs += 1;
            if self.gprs == 1 { RAX } else { RDX }
        }
    }
}

#[inline]
fn cc_of(c: IntCond) -> Cc {
    match c {
        IntCond::Eq => Cc::E,
        IntCond::Ne => Cc::Ne,
        IntCond::Ult => Cc::B,
        IntCond::Ule => Cc::Be,
        IntCond::Ugt => Cc::A,
        IntCond::Uge => Cc::Ae,
        IntCond::Slt => Cc::L,
        IntCond::Sle => Cc::Le,
        IntCond::Sgt => Cc::G,
        IntCond::Sge => Cc::Ge,
    }
}

#[inline]
fn is_supported_x64_scalar(ty: Ty) -> bool {
    ty == Ty::NONE || ty.is_ptr() || is_fp_ty(ty).is_some() || (ty.is_scalar() && ty.is_int() && ty.bits(64) <= 64)
}

#[inline]
fn mem_bytes_of(ty: Ty) -> Option<(u8, bool)> {
    if let Some(double) = is_fp_ty(ty) {
        return Some((if double { 8 } else { 4 }, true));
    }
    if ty.is_ptr() {
        return Some((8, false));
    }
    if ty.is_scalar() && ty.is_int() {
        let b = match ty.bits(64) {
            8 => 1,
            16 => 2,
            32 => 4,
            64 => 8,
            _ => return None,
        };
        return Some((b, false));
    }
    None
}

#[inline]
fn extract_const_u64(view: &View<'_>, inst: usize) -> Option<u64> {
    let op = view.op(inst);
    let ty = ty_at(view.tys, inst);
    if !(ty.is_scalar() && ty.is_int()) {
        return None;
    }
    let bits = ty.bits(64);
    if bits > 64 {
        return None;
    }
    let mask = if bits == 64 { u64::MAX } else { (1u64 << bits) - 1 };
    match op {
        Op::Iconst => {
            let w = at_u32(view.data, inst);
            let v = if bits <= 32 { u64::from(w) } else { i64::from(w.cast_signed()).cast_unsigned() };
            Some(v & mask)
        }
        Op::IconstWide => {
            let at = to_idx(at_u32(view.data, inst));
            let lo = u64::from(at_u32(view.extra, at));
            let hi = if ty.const_words() >= 2 { u64::from(at_u32(view.extra, at + 1)) } else { 0 };
            Some((lo | (hi << 32)) & mask)
        }
        _ => None,
    }
}

/// Where a signature [`check_x64_sig`] checks is used: a C-variadic one is taken by a call
/// (System V passes `...` as further arguments, `al` the vector registers used) and by a
/// definition, which saves its argument registers ([`VA_SAVE_BYTES`]).
#[derive(Clone, Copy, PartialEq, Eq)]
enum X64SigSite {
    Definition,
    /// A `call` / `call_indirect` of these argument values.
    Call { args_at: usize, argc: usize },
    TailCall,
}

fn check_x64_sig(view: &View<'_>, sig_id: SigId, inst: Option<u32>, site: X64SigSite) -> Result<(), TierError> {
    let Some(rec) = view.sigs.get(sig_id.index()) else {
        return Err(TierError::Refused { tier: TIER, inst, what: "missing signature" });
    };
    if Conv::from_byte(rec.conv) != Some(Conv::C) {
        return Err(TierError::Refused { tier: TIER, inst, what: "a non-C x86-64 calling convention" });
    }
    if rec.bits & blaze_lir::func::SigRec::VARIADIC != 0 {
        let (args_at, argc) = match site {
            X64SigSite::Call { args_at, argc } => (args_at, argc),
            // Its unnamed arguments are read through its `VaList` alone.
            X64SigSite::Definition => (0, 0),
            X64SigSite::TailCall => return Err(TierError::Refused { tier: TIER, inst, what: "a variadic x86-64 tail call" }),
        };
        for k in 0..argc {
            let ty = ty_at(view.tys, to_idx(at_u32(view.extra, args_at + k)));
            if !(is_supported_x64_scalar(ty) || is_wide(ty)) || ty == Ty::NONE {
                return Err(TierError::Refused { tier: TIER, inst, what: "unsupported x86-64 variadic argument type" });
            }
        }
    }
    let sig = view.sig(sig_id);
    let (mut gpr_n, mut fp_n) = (0usize, 0usize);
    for p in sig.params {
        if ParamKind::from_byte(p.kind) == Some(ParamKind::Byval) {
            // A copy on the stack, which a tail call has nowhere to make.
            if site == X64SigSite::TailCall {
                return Err(TierError::Refused { tier: TIER, inst, what: "a `byval` x86-64 tail-call argument" });
            }
            if Ty(p.ty) != Ty::PTR || view.facts(p).is_none_or(|f| f.size == 0 || f.size > 1 << 30) {
                return Err(TierError::Refused { tier: TIER, inst, what: "a `byval` x86-64 parameter of no pointer or size" });
            }
            continue;
        }
        let ty = Ty(p.ty);
        if is_wide(ty) {
            // Two integer registers, or the stack whole (`sysv_places`).
            gpr_n += 2;
            continue;
        }
        if is_vec128_ty(ty).is_some() {
            fp_n += 1;
            continue;
        }
        if !is_supported_x64_scalar(ty) || ty == Ty::NONE {
            return Err(TierError::Refused { tier: TIER, inst, what: "unsupported x86-64 param type" });
        }
        if is_fp_ty(ty).is_some() {
            fp_n += 1;
        } else {
            gpr_n += 1;
        }
    }
    // Past six integer or eight vector registers, arguments are on the stack: a call writes
    // them in its outgoing area, a definition reads them above its return address; a tail call
    // would have to write into its caller's, which it does not own.
    if site == X64SigSite::TailCall && (gpr_n > SYSV_ARG_GPR.len() || fp_n > SYSV_ARG_FP.len()) {
        return Err(TierError::Refused { tier: TIER, inst, what: "an x86-64 tail call of stacked arguments" });
    }
    if sig.rets.len() > 2 {
        return Err(TierError::Refused { tier: TIER, inst, what: "x86-64 return > 2 values" });
    }
    for r in sig.rets {
        let ty = Ty(r.ty);
        // A 128-bit integer is returned alone, in rax:rdx.
        // A 128-bit vector too, in xmm0.
        let alone = (is_wide(ty) || is_vec128_ty(ty).is_some()) && sig.rets.len() == 1;
        if ParamKind::from_byte(r.kind) != Some(ParamKind::Value) || !(is_supported_x64_scalar(ty) || alone) || ty == Ty::NONE {
            return Err(TierError::Refused { tier: TIER, inst, what: "unsupported x86-64 return type" });
        }
    }
    Ok(())
}

#[inline]
fn is_x64_vec_ty(ty: Ty, has_avx2: bool, has_avx512: bool) -> Option<(u32, bool, VecW)> {
    if let Some((vsize, vfp)) = is_vec128_ty(ty) {
        return Some((vsize, vfp, VecW::W128));
    }
    if has_avx2 {
        if let Some((vsize, vfp)) = is_vec256_ty(ty) {
            return Some((vsize, vfp, VecW::W256));
        }
    }
    if has_avx512 {
        if let Some((vsize, vfp)) = is_vec512_ty(ty) {
            return Some((vsize, vfp, VecW::W512));
        }
    }
    None
}

/// The instruction sets past SSE2 a function's code may use: its machine's, and the function's own
/// (`#[target_feature]`), whose caller promised them.
#[derive(Clone, Copy)]
pub(super) struct Sets {
    fma: bool,
    avx2: bool,
    avx512: bool,
    sse41: bool,
    sse42: bool,
}

impl Sets {
    pub(super) fn of(view: &View<'_>, machine: u64) -> Sets {
        let has = |bit: u64| machine & bit != 0;
        let enabled = |names: &[&[u8]]| {
            view.features.split(|&b| b == b',').any(|entry| entry.strip_prefix(b"+").is_some_and(|name| names.contains(&name)))
        };
        // AVX's own names each bring every SSE.
        const AVX: [&[u8]; 6] = [b"avx", b"avx2", b"fma", b"f16c", b"avx512f", b"avx512bw"];
        let avx = has(blaze_tier::Machine::AVX2) || enabled(&AVX);
        let sse42 = avx || enabled(&[b"sse4.2"]);
        Sets {
            fma: has(blaze_tier::Machine::FMA) || enabled(&[b"fma"]),
            avx2: has(blaze_tier::Machine::AVX2),
            avx512: has(blaze_tier::Machine::AVX512),
            sse41: sse42 || enabled(&[b"sse4.1"]),
            sse42,
        }
    }
}

/// Whether the selector holds every vector and vector operation of `view`. Where it does not,
/// the function's vectors are made scalar lanes first ([`blaze_lir::legalize`]), all of them:
/// one decision, from what the function is, before any code is written.
pub(super) fn vectors_held(view: &View<'_>, sets: Sets) -> bool {
    (0..view.len()).all(|inst| vector_refusal(view, inst, sets).is_none())
}

/// Why the selector holds no form for the vectors instruction `inst` makes or reads, if it does
/// not.
fn vector_refusal(view: &View<'_>, inst: usize, sets: Sets) -> Option<&'static str> {
    let Sets { fma: has_fma, avx2: has_avx2, avx512: has_avx512, sse42: has_sse42, .. } = sets;
    let ty = ty_at(view.tys, inst);
    let op = view.op(inst);
    let vec_ty = is_x64_vec_ty(ty, has_avx2, has_avx512);
    let mask_ty = is_vec_mask_ty(ty);
    if ty.is_vector() && vec_ty.is_none() && mask_ty.is_none() {
        return Some("a non-scalar x86-64 type");
    }
    if mask_ty.is_some() {
        let held = op == Op::Icmp && {
            let at = to_idx(at_u32(view.data, inst));
            let compared = is_x64_vec_ty(ty_at(view.tys, to_idx(at_u32(view.extra, at + 1))), has_avx2, has_avx512);
            compared.is_some_and(|(vsize, vfp, vw)| {
                // 64-bit lanes: SSE2 has no compare of its own, but two 32-bit equalities are one;
                // SSE4.2 has the signed order.
                let ordered = match IntCond::from_word(at_u32(view.extra, at)) {
                    Some(IntCond::Eq | IntCond::Ne) => true,
                    Some(IntCond::Sgt | IntCond::Sge | IntCond::Slt | IntCond::Sle) => has_sse42,
                    _ => false,
                };
                !vfp && vw != VecW::W512 && (has_avx2 || vsize < 3 || ordered)
            })
        };
        if !held {
            return Some("unsupported x86-64 vector mask op");
        }
    }
    if let Some((vsize, vfp, vw)) = vec_ty {
        let of = |v: u32| ty_at(view.tys, to_idx(v));
        let narrow = vw == VecW::W128;
        let vok = if vw == VecW::W512 {
            !vfp && vsize >= 2
                && matches!(
                    op,
                    Op::Param | Op::Load | Op::Uninit | Op::Freeze | Op::Add | Op::Sub | Op::And | Op::Or | Op::Xor
                        | Op::Splat
                )
                && (op != Op::Splat || extract_const_u64(view, to_idx(at_u32(view.data, inst))) == Some(0))
        } else {
            match op {
                Op::Param | Op::Load | Op::Splat | Op::Uninit | Op::Freeze => true,
                // A compare's mask widened back to the type it compared: its lanes are all
                // ones or zeros already, so a copy.
                Op::Sext => mask_compared(view, to_idx(at_u32(view.data, inst))) == Some(ty),
                // A vector as another of the same width: the same register.
                Op::Bitcast => is_x64_vec_ty(ty_at(view.tys, to_idx(at_u32(view.data, inst))), has_avx2, has_avx512).is_some_and(|(_, _, w)| w == vw),
                Op::Add | Op::Sub | Op::And | Op::Or | Op::Xor => !vfp,
                // Every integer lane width (the emitter's `Op::Shl | Op::Lshr | Op::Ashr`).
                Op::Shl | Op::Lshr | Op::Ashr => !vfp,
                Op::Mul => !vfp && (vsize == 1 || (vsize == 2 && (has_avx2 || narrow))), // pmullw, vpmulld, pmuludq
                Op::Smin | Op::Smax => !vfp && (has_avx2 && vsize <= 2 || narrow && vsize == 1),
                Op::Umin | Op::Umax => !vfp && (has_avx2 && vsize <= 2 || narrow && vsize == 0),
                Op::UaddSat | Op::UsubSat | Op::SaddSat | Op::SsubSat => !vfp && narrow && vsize <= 1,
                Op::Neg | Op::Not => !vfp && narrow,
                Op::Fdiv | Op::Sqrt | Op::Fneg | Op::Fabs => vfp && narrow,
                Op::Vconst | Op::Insert => narrow,
                // A result in xmm0 (`check_x64_sig`).
                Op::Call | Op::CallIndirect | Op::Invoke | Op::InvokeIndirect => narrow,
                // `cvtdq2ps`: four signed 32-bit integers.
                Op::SitoFp => vfp && vsize == 2 && narrow && is_vec128_ty(of(at_u32(view.data, inst))) == Some((2, false)),
                Op::Fadd | Op::Fsub | Op::Fmul => vfp,
                Op::Fma => vfp && has_fma,
                Op::Fmuladd => vfp,
                // Gathered through the red zone (the emitter's `Op::Shuffle`): 128-bit
                // operands and result only.
                Op::Shuffle => {
                    let at = to_idx(at_u32(view.data, inst));
                    let a_ty = ty_at(view.tys, to_idx(at_u32(view.extra, at)));
                    vw == VecW::W128 && is_vec128_ty(a_ty) == Some((vsize, vfp))
                }
                Op::Select => {
                    let at = to_idx(at_u32(view.data, inst));
                    is_vec_mask_ty(ty_at(view.tys, to_idx(at_u32(view.extra, at)))).is_some()
                }
                Op::TargetIntrinsic if vw == VecW::W128 => {
                    let at = to_idx(at_u32(view.data, inst));
                    let name = view.intrinsic_name(IntrinsicId(at_u32(view.extra, at)));
                    let argc = to_idx(at_u32(view.extra, at + 1));
                    // A row of the x86-64 table is held to its signature below.
                    x86_target::named(name).is_some() || has_avx2 && ((name == b"blaze.neon.tbl16" && argc == 2 && !vfp && vsize == 0)
                        || ((name == b"blaze.neon.sdot" || name == b"blaze.neon.udot")
                            && argc == 3
                            && !vfp
                            && vsize == 2))
                }
                _ => false,
            }
        };
        if !vok {
            return Some("unsupported x86-64 vector op");
        }
    }
    if matches!(op, Op::ReduceAdd | Op::ReduceAnd | Op::ReduceOr | Op::ReduceXor | Op::ReduceUmax | Op::ReduceFadd) {
        let src_v = if op == Op::ReduceFadd {
            to_idx(at_u32(view.extra, to_idx(at_u32(view.data, inst)) + 1))
        } else {
            to_idx(at_u32(view.data, inst))
        };
        let Some((vsize, vfp, vw)) = is_x64_vec_ty(ty_at(view.tys, src_v), has_avx2, has_avx512) else {
            return Some("non-vector x86-64 reduce");
        };
        if (op == Op::ReduceFadd) != vfp || (op == Op::ReduceUmax && vsize != 0) || (vw == VecW::W512 && (vfp || vsize < 2)) {
            return Some("mismatched SSE2 reduce kind");
        }
    }
    if op == Op::Extract {
        let at = to_idx(at_u32(view.data, inst));
        let vec_v = to_idx(at_u32(view.extra, at));
        let lane = at_u32(view.extra, at + 1);
        let Some((vsize, vfp, vw)) = is_x64_vec_ty(ty_at(view.tys, vec_v), has_avx2, has_avx512) else {
            return Some("non-vector x86-64 extract");
        };
        let total_bytes: u32 = match vw {
            VecW::W128 => 16,
            VecW::W256 => 32,
            VecW::W512 => 64,
        };
        if lane >= total_bytes >> vsize || (is_fp_ty(ty).is_some() != vfp) || (vw == VecW::W512 && !has_avx2) {
            return Some("unsupported x86-64 extract lane/type");
        }
    }
    if op == Op::Bitmask {
        // A mask of a 128-bit compare, one bit a lane: 2, 4, 8 or 16 lanes.
        let compared = mask_compared(view, to_idx(at_u32(view.data, inst)));
        let ok = compared.is_some_and(|c| is_vec128_ty(c).is_some() && matches!(c.lanes(), 2 | 4 | 8 | 16));
        if !ok || !(ty.is_scalar() && ty.is_int()) {
            return Some("an x86-64 bitmask not of a 128-bit compare's mask");
        }
    }
    // Every other operation that reads a vector makes one (checked above), passes it on, or has
    // its own check (a call's signature, a `target_intrinsic`'s row).
    let passes = vec_ty.is_some()
        || mask_ty.is_some()
        || matches!(
            op,
            Op::Store
                | Op::Extract
                | Op::Bitmask
                | Op::ReduceAdd
                | Op::ReduceAnd
                | Op::ReduceOr
                | Op::ReduceXor
                | Op::ReduceUmax
                | Op::ReduceFadd
                | Op::TargetIntrinsic
                | Op::Call
                | Op::CallIndirect
                | Op::Invoke
                | Op::InvokeIndirect
                | Op::TailCall
                | Op::TailCallIndirect
                | Op::Return
                | Op::Asm
        )
        || op.is_terminator();
    let mut reads = false;
    regalloc::for_each_use(view, inst, |v| reads |= ty_at(view.tys, to_idx(v)).is_vector());
    (reads && !passes).then_some("an x86-64 operation reading a vector it holds no form for")
}

fn check_x64_subset(view: &View<'_>, feats: Sets) -> Result<(), TierError> {
    let (has_avx2, has_avx512) = (feats.avx2, feats.avx512);
    if view.head.ptr_bits != 64 || view.blocks() == 0 {
        return Err(TierError::Refused { tier: TIER, inst: None, what: "non-64-bit or empty x86-64 func" });
    }
    for b in 0..view.blocks() {
        if view.block_kind(Block(u32_of(b))).is_landing() {
            let params = view.params(Block(u32_of(b)));
            if params.len() != 1 || ty_at(view.tys, params.start) != Ty::PTR {
                return Err(TierError::Refused { tier: TIER, inst: None, what: "an x86-64 landing block not of one pointer parameter" });
            }
        }
    }
    check_x64_sig(view, SigId(view.head.sig), None, X64SigSite::Definition)?;
    for inst in 0..view.len() {
        let ty = ty_at(view.tys, inst);
        let vec_ty = is_x64_vec_ty(ty, has_avx2, has_avx512);
        let mask_ty = is_vec_mask_ty(ty);
        if matches!(ty.form(), blaze_lir::ty::Form::Compound) {
            check_x64_compound(view, inst)?;
        } else if !is_supported_x64_scalar(ty) && !is_wide(ty) && vec_ty.is_none() && mask_ty.is_none() {
            // Which kind it is, named: the selector's gap is by kind (x86-64.md).
            let what = match ty.is_scalar() && ty.is_int() {
                true => "an x86-64 integer past 64 bits",
                false => "a non-scalar x86-64 type",
            };
            return Err(TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what });
        }
        let op = view.op(inst);
        let flags = Flags(at_u8(view.flags, inst));
        let honoured = match op {
            Op::Load | Op::Store => Flags::VOLATILE.0,
            Op::AtomicLoad | Op::AtomicStore | Op::AtomicRmw | Op::Cmpxchg | Op::Fence => 0xff,
            _ => 0,
        };
        if op.info().flags.meanings_only(flags).0 & !honoured != 0 {
            return Err(TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what: "unhonoured x86-64 flag" });
        }
        let ok = matches!(
            op,
            Op::Param
                | Op::Iconst
                | Op::IconstWide
                | Op::Fconst
                | Op::FconstWide
                | Op::Null
                | Op::Uninit
                | Op::Freeze
                | Op::Assume
                | Op::Add
                | Op::Sub
                | Op::Mul
                | Op::Neg
                | Op::And
                | Op::Or
                | Op::Xor
                | Op::Not
                | Op::Shl
                | Op::Lshr
                | Op::Ashr
                | Op::Rotl
                | Op::Rotr
                | Op::Udiv
                | Op::Sdiv
                | Op::Urem
                | Op::Srem
                | Op::Umulhi
                | Op::Smulhi
                | Op::Umin
                | Op::Umax
                | Op::Smin
                | Op::Smax
                | Op::Clz
                | Op::Ctz
                | Op::Popcnt
                | Op::Bswap
                | Op::Icmp
                | Op::Fcmp
                | Op::Select
                | Op::Zext
                | Op::Sext
                | Op::Trunc
                | Op::Fadd
                | Op::Fsub
                | Op::Fmul
                | Op::Fdiv
                | Op::Fma
                | Op::Fmuladd
                | Op::Frem
                | Op::FminNum
                | Op::FmaxNum
                | Op::Fminimum
                | Op::Fmaximum
                | Op::Fcopysign
                | Op::Fabs
                | Op::Sqrt
                | Op::Floor
                | Op::Ceil
                | Op::Ftrunc
                | Op::Nearest
                | Op::Fround
                | Op::Vconst
                | Op::Insert
                | Op::Fpext
                | Op::Fptrunc
                | Op::FptoUi
                | Op::FptoSi
                | Op::Bitcast
                | Op::SlotAddr
                | Op::SlotLive
                | Op::SlotDead
                | Op::PtrAdd
                | Op::PtrAddr
                | Op::Expose
                | Op::FromExposed
                | Op::PtrWithAddr
                | Op::Load
                | Op::Store
                | Op::Memmove
                | Op::Memcpy
                | Op::Memset
                | Op::Memcmp
                | Op::UaddSat
                | Op::UsubSat
                | Op::SaddSat
                | Op::SsubSat
                | Op::UitoFp
                | Op::SitoFp
                | Op::Fneg
                | Op::Bitrev
                | Op::Bitmask
                | Op::AtomicLoad
                | Op::AtomicStore
                | Op::AtomicRmw
                | Op::Cmpxchg
                | Op::UaddOverflow
                | Op::SaddOverflow
                | Op::UsubOverflow
                | Op::SsubOverflow
                | Op::UmulOverflow
                | Op::SmulOverflow
                | Op::Project
                | Op::Fence
                | Op::DataAddr
                | Op::FuncAddr
                | Op::TlsAddr
                | Op::Jump
                | Op::Br
                | Op::Switch
                | Op::Return
                | Op::Trap
                | Op::Unreachable
                | Op::Splat
                | Op::Extract
                | Op::Shuffle
                | Op::ReduceAdd
                | Op::ReduceAnd
                | Op::ReduceOr
                | Op::ReduceXor
                | Op::ReduceUmax
                | Op::ReduceFadd
                | Op::Call
                | Op::CallIndirect
                | Op::Invoke
                | Op::InvokeIndirect
                | Op::Resume
                | Op::TailCall
                | Op::TailCallIndirect
                | Op::TargetIntrinsic
                | Op::Asm
        );
        if !ok {
            return Err(TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what: op.name() });
        }
        if op == Op::Asm {
            check_x64_asm(view, inst)?;
        }
        if let Some(what) = vector_refusal(view, inst, feats) {
            return Err(TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what });
        }
        if op == Op::TargetIntrinsic {
            let at = to_idx(at_u32(view.data, inst));
            let name = view.intrinsic_name(IntrinsicId(at_u32(view.extra, at)));
            let argc = to_idx(at_u32(view.extra, at + 1));
            let tok = if let Some(row) = x86_target::named(name) {
                row.is_signature((0..argc).map(|k| ty_at(view.tys, to_idx(at_u32(view.extra, at + 2 + k)))), ty)
            } else if name == b"blaze.prefetch.r1" && argc == 1 && ty == Ty::NONE {
                let arg_ty = ty_at(view.tys, to_idx(at_u32(view.extra, at + 2)));
                is_supported_x64_scalar(arg_ty) && is_fp_ty(arg_ty).is_none() && arg_ty != Ty::NONE
            } else if name == b"llvm.x86.sse2.pause" {
                argc == 0 && ty == Ty::NONE
            } else if is_va_intrinsic(name) {
                let own = view.sigs.get(SigId(view.head.sig).index());
                argc == 0
                    && ty == if name == b"blaze.va_offsets" { Ty::I64 } else { Ty::PTR }
                    && own.is_some_and(|r| r.bits & blaze_lir::func::SigRec::VARIADIC != 0)
            } else if name == b"llvm.x86.xgetbv" && argc == 1 {
                ty == Ty::I64 && ty_at(view.tys, to_idx(at_u32(view.extra, at + 2))) == Ty::I32
            } else if has_avx2 && name == b"blaze.neon.tbl16" && argc == 2 {
                is_vec128_ty(ty) == Some((0, false))
                    && is_vec128_ty(ty_at(view.tys, to_idx(at_u32(view.extra, at + 2)))) == Some((0, false))
                    && is_vec128_ty(ty_at(view.tys, to_idx(at_u32(view.extra, at + 3)))) == Some((0, false))
            } else if has_avx2 && (name == b"blaze.neon.sdot" || name == b"blaze.neon.udot") && argc == 3 {
                is_vec128_ty(ty) == Some((2, false))
                    && is_vec128_ty(ty_at(view.tys, to_idx(at_u32(view.extra, at + 2)))) == Some((2, false))
                    && is_vec128_ty(ty_at(view.tys, to_idx(at_u32(view.extra, at + 3)))) == Some((0, false))
                    && is_vec128_ty(ty_at(view.tys, to_idx(at_u32(view.extra, at + 4)))) == Some((0, false))
            } else {
                false
            };
            if !tok {
                return Err(TierError::Refused {
                    tier: TIER,
                    inst: Some(u32_of(inst)),
                    what: "unsupported x86-64 target_intrinsic",
                });
            }
        }
        if matches!(op, Op::Memcpy | Op::Memset | Op::Memmove) && flags.contains(Flags::VOLATILE) {
            return Err(TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what: "volatile x86-64 memcpy, memmove or memset" });
        }
        if matches!(op, Op::AtomicRmw) {
            let at = to_idx(at_u32(view.data, inst));
            let kind = AtomicRmw::from_word(at_u32(view.extra, at));
            if !matches!(ty.bits(64), 8 | 16 | 32 | 64) || kind.is_none() {
                return Err(TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what: "unsupported x86-64 atomic_rmw" });
            }
        }
        if matches!(op, Op::Call | Op::CallIndirect | Op::TailCall | Op::TailCallIndirect | Op::Invoke | Op::InvokeIndirect) {
            let at = to_idx(at_u32(view.data, inst));
            let sig_id = SigId(at_u32(view.extra, at + 1));
            let site = match op {
                Op::Call | Op::CallIndirect => X64SigSite::Call { args_at: at + 3, argc: to_idx(at_u32(view.extra, at + 2)) },
                Op::Invoke | Op::InvokeIndirect => X64SigSite::Call { args_at: at + 5, argc: to_idx(at_u32(view.extra, at + 4)) },
                _ => X64SigSite::TailCall,
            };
            check_x64_sig(view, sig_id, Some(u32_of(inst)), site)?;
            if matches!(op, Op::TailCall | Op::TailCallIndirect) {
                let sig = view.sig(sig_id);
                let func_sig = view.sig(SigId(view.head.sig));
                if sig.rets.len() != func_sig.rets.len()
                    || !sig.rets.iter().zip(func_sig.rets.iter()).all(|(a, b)| a.ty == b.ty && a.kind == b.kind && a.ext == b.ext)
                {
                    return Err(TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what: "x64 tail call return mismatch" });
                }
            }
        }
    }
    check_x64_wide(view)?;
    // A compound is never in a register itself: each member is the `project` that reads it,
    // allocated from the compound's definition, so every use is a `project` in its block, or
    // for an invoke's in the block it returns to (its one predecessor, blaze-lir op.rs): a
    // member read in another block would need its register held across the blocks between.
    for b in 0..view.blocks() {
        let range = view.block(Block(u32_of(b)));
        for inst in range.start..range.end {
            let mut whole = false;
            regalloc::for_each_use(view, inst, |v| {
                let vi = to_idx(v);
                if vi < view.len() && matches!(ty_at(view.tys, vi).form(), blaze_lir::ty::Form::Compound) {
                    let home = match view.op(vi) {
                        Op::Invoke | Op::InvokeIndirect => at_u32(view.extra, to_idx(at_u32(view.data, vi)) + 2) == u32_of(b),
                        _ => range.contains(&vi),
                    };
                    whole |= view.op(inst) != Op::Project || !home;
                }
            });
            if whole {
                return Err(TierError::Refused {
                    tier: TIER,
                    inst: Some(u32_of(inst)),
                    what: "an x86-64 compound used whole or in another block than its definition",
                });
            }
        }
    }
    Ok(())
}

/// The vector type a lane mask compared, when `mask` is a vector `icmp` (the selector's one
/// mask: every lane all ones or all zeros at that type's lane width): `None` otherwise.
fn mask_compared(view: &View<'_>, mask: usize) -> Option<Ty> {
    if view.op(mask) != Op::Icmp {
        return None;
    }
    let compared = ty_at(view.tys, to_idx(at_u32(view.extra, to_idx(at_u32(view.data, mask)) + 1)));
    compared.is_vector().then_some(compared)
}

/// The compounds the x86-64 selector takes: a call's two results (System V's two return
/// registers of each class), an overflow operation's `{T, i1}` and `cmpxchg`'s `{T, i1}`, each
/// member an integer of 8, 16, 32 or 64 bits, a pointer, or (a call's) `f32`/`f64`.
fn check_x64_compound(view: &View<'_>, inst: usize) -> Result<(), TierError> {
    let refuse = |what| Err(TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what });
    let ty = ty_at(view.tys, inst);
    let members = view.members(ty);
    let word = |t: Ty| t.is_ptr() || (t.is_scalar() && t.is_int() && matches!(t.bits(64), 8 | 16 | 32 | 64));
    match view.op(inst) {
        Op::Param => refuse("a compound x86-64 parameter"),
        Op::Call | Op::CallIndirect | Op::Invoke | Op::InvokeIndirect => {
            let (mut gprs, mut fps) = (0usize, 0usize);
            for &m in members {
                let m = Ty(m);
                match (is_fp_ty(m).is_some(), word(m)) {
                    (true, _) => fps += 1,
                    (false, true) => gprs += 1,
                    (false, false) => return refuse("a compound x86-64 call result of a member past a word"),
                }
            }
            match gprs <= 2 && fps <= 2 && gprs + fps <= 2 {
                true => Ok(()),
                false => refuse("a compound x86-64 call result of more than two members"),
            }
        }
        // A 128-bit sum, difference or product: in its home, the flag by `adc`/`sbb` or by the
        // product's parts.
        Op::UaddOverflow | Op::SaddOverflow | Op::UsubOverflow | Op::SsubOverflow | Op::UmulOverflow | Op::SmulOverflow
            if members.len() == 2 && is_wide(Ty(members[0])) && Ty(members[1]) == Ty::I1 =>
        {
            Ok(())
        }
        Op::UaddOverflow | Op::SaddOverflow | Op::UsubOverflow | Op::SsubOverflow | Op::UmulOverflow | Op::SmulOverflow
        | Op::Cmpxchg => match members.len() == 2 && word(Ty(members[0])) && Ty(members[1]) == Ty::I1 {
            true => Ok(()),
            false => refuse("a compound x86-64 overflow or cmpxchg result past a word"),
        },
        // An `asm!` block's outputs, each in a general or an xmm register (x64_asm_plan).
        Op::Asm => match members.len() <= COMPOUND_MOST && members.iter().all(|&m| word(Ty(m)) || is_fp_ty(Ty(m)).is_some()) {
            true => Ok(()),
            false => refuse("an x86-64 `asm!` block of more than eight outputs, or an output that is no integer word, `f32` or `f64`"),
        },
        _ => refuse("a compound x86-64 value"),
    }
}

/// The caller-saved general registers a `reg` class operand of `asm!` takes, in order. The
/// block is a call to the allocator (`call_pos`), so no value lives in any of them across it.
const ASM_CLASS_POOL: [XReg; 9] = [RAX, RCX, RDX, RSI, RDI, R8, R9, R10, R11];

/// The most operands of one x86-64 `asm!` block: a register each, but for `sym` ones, and there
/// are nine general and sixteen vector ones to have. Two decimal digits (`render_x64_asm`).
const ASM_OPERANDS_MOST: usize = 32;

/// The `xmm` registers an `xmm_reg` class operand takes, in order: every one is caller-saved.
const ASM_XMM_COUNT: XReg = 16;

/// One register operand of an x86-64 `asm!` block, placed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct AsmPlaced {
    reg: XReg,
    /// An `xmm` register holding an `f64` (`true`) or an `f32`; `None`: a general register.
    fp: Option<bool>,
    /// A class operand: a placeholder may name it (an explicit one may not, as rustc says).
    class: bool,
    /// The value it takes in (`in`, `inout`, `inlateout`).
    input: Option<u32>,
    /// Its member of the result (`out`, `lateout`, `inout`, `inlateout`).
    member: Option<u32>,
    /// A `sym` operand: the row of `refs` it names, and no register (`reg` means nothing).
    sym: Option<u32>,
}

/// The operands of `asm` instruction `inst`, each in its own caller-saved general register:
/// explicit ones as named, then each class operand the first free register of
/// [`ASM_CLASS_POOL`]. One home for the rule the subset check asks (`check_x64_asm`) and the
/// emitter follows. A `sym` operand has no register, only its row of `refs`: all the operands a
/// `naked_asm!` block may have. Refused by name: `options(att_syntax)`, a `label` operand, a class other than `reg`/`reg_abcd`, an explicit register the block cannot own
/// (rsp, rbp, rbx, r12..r15: the stack, the frame, and callee-saved registers this selector
/// saves only for its own values), two operands in one register, and an operand that is not
/// one general register's word.
fn x64_asm_plan(view: &View<'_>, inst: usize) -> Result<([Option<AsmPlaced>; ASM_OPERANDS_MOST], usize), &'static str> {
    let mut o = view.operands(inst);
    let id = o.asm();
    let inputs = o.values();
    let rec = view.asms[id.index()];
    if rec.options & AsmRec::ATT_SYNTAX != 0 {
        return Err("an x86-64 `asm!` in AT&T syntax (`options(att_syntax)`): the assembler reads Intel syntax");
    }
    let operands = view.asm_operands_of(id);
    if operands.len() > ASM_OPERANDS_MOST {
        return Err("an x86-64 `asm!` block of more than 32 operands");
    }
    let word = |t: Ty| t.is_ptr() || (t.is_scalar() && t.is_int() && matches!(t.bits(64), 8 | 16 | 32 | 64));
    let result = ty_at(view.tys, inst);
    let members = view.members(result);
    let compound = matches!(result.form(), blaze_lir::ty::Form::Compound);
    let mut placed = [None; ASM_OPERANDS_MOST];
    let (mut used, mut used_xmm) = (0u16, 0u16);
    let (mut next_input, mut next_member) = (0usize, 0u32);
    for (i, op) in operands.iter().enumerate() {
        let kind = AsmOperandKind::from_byte(op.kind).ok_or("an x86-64 `asm!` operand of no known kind")?;
        if kind == AsmOperandKind::Label {
            return Err("a `label` operand of an x86-64 `asm!` block");
        }
        if kind == AsmOperandKind::Sym {
            let sym = AsmPlaced { reg: u8::MAX, fp: None, class: false, input: None, member: None, sym: Some(op.aux) };
            *placed.get_mut(i).ok_or("an x86-64 `asm!` operand past its table")? = Some(sym);
            continue;
        }
        if rec.options & AsmRec::NAKED != 0 {
            return Err("an operand of an x86-64 `naked_asm!` block other than a `sym` or a `const`");
        }
        let name = view.asm_str(op.reg_first, op.reg_len);
        let xmm = match op.class {
            0 => super::asm_x64::vector_named(name),
            _ => (name == b"xmm_reg").then_some(XReg::MAX),
        };
        // The operand's scalar type, of its input and of its output (which are one type).
        let mut fp = None;
        let mut fits = |t: Ty| match xmm {
            Some(_) => {
                fp = is_fp_ty(t);
                fp.is_some()
            }
            None => word(t),
        };
        let input = match kind.takes() {
            true => {
                let v = inputs.get(next_input);
                next_input += 1;
                if !fits(ty_at(view.tys, v.index())) {
                    return Err("an x86-64 `asm!` input that is not a general register's word or an xmm register's `f32` or `f64`");
                }
                Some(v.0)
            }
            false => None,
        };
        let member = match kind.gives() {
            true => {
                let ty = match compound {
                    true => members.get(next_member as usize).map(|&m| Ty(m)),
                    false => (next_member == 0).then_some(result),
                };
                if !ty.is_some_and(&mut fits) {
                    return Err("an x86-64 `asm!` output that is not a general register's word or an xmm register's `f32` or `f64`");
                }
                next_member += 1;
                Some(next_member - 1)
            }
            false => None,
        };
        // An operand with neither (`out(reg) _`): only its register matters.
        let fp = xmm.map(|_| fp.unwrap_or(true));
        let placed_reg = match op.class {
            0 if let Some(x) = xmm => {
                if used_xmm & (1 << x) != 0 {
                    return Err("two x86-64 `asm!` operands in one explicit register");
                }
                used_xmm |= 1 << x;
                AsmPlaced { reg: x, fp, class: false, input, member, sym: None }
            }
            0 => {
                let r = super::asm_x64::gpr_named(name).ok_or("an x86-64 `asm!` explicit register that is not a general register")?;
                if !ASM_CLASS_POOL.contains(&r.num) {
                    return Err("an x86-64 `asm!` explicit register the block cannot own (rsp, rbp, rbx or r12..r15)");
                }
                if used & (1 << r.num) != 0 {
                    return Err("two x86-64 `asm!` operands in one explicit register");
                }
                used |= 1 << r.num;
                AsmPlaced { reg: r.num, fp, class: false, input, member, sym: None }
            }
            _ => {
                if xmm.is_none() && name != b"reg" && name != b"reg_abcd" {
                    return Err("an x86-64 `asm!` register class other than `reg`, `reg_abcd` and `xmm_reg`");
                }
                // Placed below, once every explicit register is known.
                AsmPlaced { reg: u8::MAX, fp, class: true, input, member, sym: None }
            }
        };
        *placed.get_mut(i).ok_or("an x86-64 `asm!` operand past its table")? = Some(placed_reg);
    }
    for (i, op) in operands.iter().enumerate() {
        let Some(p) = placed.get_mut(i).and_then(|p| p.as_mut()) else { continue };
        if !p.class {
            continue;
        }
        if p.fp.is_some() {
            let x = (0..ASM_XMM_COUNT).find(|&x| used_xmm & (1 << x) == 0).ok_or("an x86-64 `asm!` block of more `xmm_reg` operands than registers")?;
            used_xmm |= 1 << x;
            p.reg = x;
            continue;
        }
        // `reg_abcd`: rax, rbx, rcx, rdx; rbx is not the block's to own.
        let abcd = view.asm_str(op.reg_first, op.reg_len) == b"reg_abcd";
        let free = ASM_CLASS_POOL.iter().copied().find(|&r| used & (1 << r) == 0 && (!abcd || matches!(r, RAX | RCX | RDX)));
        let r = free.ok_or("an x86-64 `asm!` block of more class operands than its class has free registers")?;
        used |= 1 << r;
        p.reg = r;
    }
    if next_input != inputs.len() {
        return Err("an x86-64 `asm!` block whose inputs are not its operands'");
    }
    Ok((placed, operands.len()))
}

/// The subset check's question of `asm` instruction `inst`: its operands can be placed
/// ([`x64_asm_plan`]). The template is read once, by the emitter, whose refusal names the
/// statement's fault the same way.
fn check_x64_asm(view: &View<'_>, inst: usize) -> Result<(), TierError> {
    x64_asm_plan(view, inst).map(|_| ()).map_err(|what| TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what })
}

/// Renders `asm` instruction `inst`'s template with its placed registers and assembles it
/// onto `code` (asm_x64.rs), each displacement to a `sym` operand a relocation of `out`.
#[expect(clippy::too_many_arguments)]
fn assemble_x64_asm<'a, A: Allocator>(
    view: &View<'_>,
    inst: usize,
    placed: &[Option<AsmPlaced>],
    names: &dyn Names,
    call_mode: CallMode,
    out: &mut Emitted<'a>,
    code: &mut Vec<u8, A>,
    alloc: Alloc<'_>,
) -> Result<(), TierError> {
    let refuse = |what| TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what };
    let mut sites: Vec<super::asm_x64::SymSite, Alloc<'_>> = Vec::new_in(alloc);
    let text = render_x64_asm(view, inst, placed, alloc).map_err(refuse)?;
    super::asm_x64::assemble(&text, call_mode == CallMode::GotSlot, &mut sites, code).map_err(refuse)?;
    for site in sites.iter() {
        let row = placed.get(site.operand as usize).copied().flatten().and_then(|p| p.sym);
        let rec = view.reference(RefId(row.ok_or(refuse("an x86-64 `asm!` symbol past its operands"))?));
        let target = match RefKind::from_word(rec.kind) {
            Some(RefKind::Func) => resolve_outside(names, Outside::Func(rec.place), Space::Func, true, out, inst)?,
            Some(RefKind::Static) if site.via == super::asm_x64::SymVia::Got => {
                resolve_outside(names, Outside::Static(rec.place), Space::Static, true, out, inst)?
            }
            _ => return Err(refuse("a `sym` operand of an x86-64 `asm!` block that is no fn, nor a static whose address is taken")),
        };
        let kind = match site.via {
            super::asm_x64::SymVia::Branch => RelocKind::Pc32,
            super::asm_x64::SymVia::Got => RelocKind::GotPc32,
        };
        out.relocs.push(Reloc { at: u32_of(site.at), in_relro: false, kind, target, addend: -4 });
    }
    Ok(())
}

/// `asm` instruction `inst`'s template with each placeholder written as its register's name, or
/// a `sym` operand's mark and number.
fn render_x64_asm<'a>(view: &View<'_>, inst: usize, placed: &[Option<AsmPlaced>], alloc: Alloc<'a>) -> Result<Vec<u8, Alloc<'a>>, &'static str> {
    let mut o = view.operands(inst);
    let id = o.asm();
    let mut text: Vec<u8, Alloc<'a>> = Vec::new_in(alloc);
    for piece in view.asm_pieces_of(id) {
        match piece.kind {
            AsmPieceRec::TEXT => {
                let written = view.asm_str(piece.a, piece.b);
                if written.contains(&super::asm_x64::SYM_MARK) {
                    return Err("a control character in an x86-64 `asm!` template");
                }
                text.extend_from_slice(written);
            }
            AsmPieceRec::OPERAND => {
                let p = placed.get(piece.a as usize).copied().flatten().ok_or("an x86-64 `asm!` placeholder past its operands")?;
                if p.sym.is_some() {
                    if piece.b != 0 {
                        return Err("a modifier on a `sym` operand of an x86-64 `asm!` template");
                    }
                    text.push(super::asm_x64::SYM_MARK);
                    // Two digits: under ASM_OPERANDS_MOST.
                    text.extend_from_slice(&[b'0' + u8_of(to_idx(piece.a) / 10), b'0' + u8_of(to_idx(piece.a) % 10)]);
                    continue;
                }
                if !p.class {
                    return Err("an x86-64 `asm!` placeholder naming an explicit register operand");
                }
                let name = match p.fp {
                    Some(_) => super::asm_x64::render_xmm(p.reg, piece.b)?,
                    None => super::asm_x64::render(p.reg, piece.b)?,
                };
                text.extend_from_slice(name.as_bytes());
            }
            _ => return Err("an x86-64 `asm!` template piece of no known kind"),
        }
        if text.len() > super::asm_x64::TEMPLATE_MOST {
            return Err("an x86-64 `asm!` template of more than 4096 bytes");
        }
    }
    Ok(text)
}

/// A `#[unsafe(naked)]` function: its `naked_asm!` block's instructions and nothing else, no
/// prologue, no unwind row, no trap after them (the Reference, "The `naked` attribute").
fn emit_naked_x64<'a>(view: &View<'_>, names: &dyn Names, call_mode: CallMode, alloc: Alloc<'a>) -> Result<Emitted<'a>, TierError> {
    let mut out = Emitted::new_in(alloc);
    let mut code: Vec<u8, Alloc<'a>> = Vec::new_in(alloc);
    for inst in view.block(Block(0)).skip(view.params(Block(0)).len()) {
        let refuse = |what| TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what };
        match view.op(inst) {
            Op::Asm => {
                let (placed, count) = x64_asm_plan(view, inst).map_err(refuse)?;
                let placed = placed.get(..count).ok_or(refuse("an x86-64 `asm!` plan past its operands"))?;
                assemble_x64_asm(view, inst, placed, names, call_mode, &mut out, &mut code, alloc)?;
            }
            Op::Unreachable => break,
            _ => return Err(refuse("an instruction other than `naked_asm!` in an x86-64 `#[unsafe(naked)]` function")),
        }
    }
    out.code = code;
    Ok(out)
}

/// The register save area of a C-variadic definition (AMD64 psABI 3.5.7, figure 3.33): the six
/// general argument registers, then the eight vector ones, 16 bytes each.
const VA_SAVE_BYTES: u64 = 176;
/// Where its vector registers start.
const VA_SAVE_XMM: i32 = 48;

/// Where a C-variadic definition's unnamed arguments start, after the named ones at `places`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct VaStart {
    /// `gp_offset`: the save area's next general register.
    gp: i32,
    /// `fp_offset`: its next vector register.
    fp: i32,
    /// The first stacked unnamed argument, from the caller's outgoing area.
    stack: i32,
}

/// [`VaStart`] of a definition whose named parameters are at `places`.
fn sysv_va_start(places: &[ArgAt]) -> VaStart {
    let mut at = VaStart { gp: 0, fp: VA_SAVE_XMM, stack: 0 };
    for &place in places {
        match place {
            ArgAt::Gpr(_) => at.gp += 8,
            ArgAt::Pair(..) => at.gp += 16,
            ArgAt::Xmm(_) => at.fp += 16,
            ArgAt::Stack(off) => at.stack = off + 8,
            ArgAt::StackPair(off) | ArgAt::StackVec(off) => at.stack = off + 16,
            ArgAt::Memory(off, size) => at.stack = off + i32::try_from(size.next_multiple_of(8)).unwrap_or(i32::MAX - off),
        }
    }
    at
}

/// The LIR intrinsics a C-variadic definition's `VaList` is made of (blaze-build va_list.rs):
/// the first stacked unnamed argument, the register save area, and `gp_offset | fp_offset << 32`.
fn is_va_intrinsic(name: &[u8]) -> bool {
    matches!(name, b"blaze.va_start" | b"blaze.va_save" | b"blaze.va_offsets")
}


/// Resolves simultaneous parallel GPR copies over registers & stack spill slots using `R10`/`R11`.
fn emit_parallel_x64_gpr<A: Allocator>(
    buf: &mut Vec<u8, A>,
    moves: &mut Vec<(X64Loc, X64Loc), A>,
    spill_base: i32,
) {
    let mut i = 0;
    while let Some(&(dst, src)) = moves.get(i) {
        if dst == src {
            moves.remove_swap(i);
        } else {
            i += 1;
        }
    }
    let emit_one = |buf: &mut Vec<u8, A>, dst: X64Loc, src: X64Loc| match (dst, src) {
        (X64Loc::Gpr(d), X64Loc::Gpr(s)) => {
            if d != s {
                x64::mov_rr(buf, true, d, s);
            }
        }
        (X64Loc::Gpr(d), X64Loc::GprSpill(s)) => {
            x64::load_disp(buf, 8, d, RSP, spill_off(spill_base, s));
        }
        (X64Loc::GprSpill(d), X64Loc::Gpr(s)) => {
            x64::store_disp(buf, 8, s, RSP, spill_off(spill_base, d));
        }
        (X64Loc::GprSpill(d), X64Loc::GprSpill(s)) => {
            x64::load_disp(buf, 8, R11, RSP, spill_off(spill_base, s));
            x64::store_disp(buf, 8, R11, RSP, spill_off(spill_base, d));
        }
        _ => {}
    };
    while !moves.is_empty() {
        let mut ready = None;
        for (idx, &(dst, _)) in moves.iter().enumerate() {
            if !moves.iter().any(|&(_, s)| s == dst) {
                ready = Some(idx);
                break;
            }
        }
        if let Some(idx) = ready {
            let (dst, src) = moves.remove_swap(idx);
            emit_one(buf, dst, src);
        } else {
            let (dst, src) = moves.remove_swap(0);
            match dst {
                X64Loc::Gpr(d) => x64::mov_rr(buf, true, R10, d),
                X64Loc::GprSpill(s) => x64::load_disp(buf, 8, R10, RSP, spill_off(spill_base, s)),
                _ => {}
            }
            for m in moves.iter_mut() {
                if m.1 == dst {
                    m.1 = X64Loc::Gpr(R10);
                }
            }
            emit_one(buf, dst, src);
        }
    }
}

/// Resolves simultaneous parallel XMM/YMM copies using `XMM14`/`XMM15`.
fn emit_parallel_x64_xmm<A: Allocator>(
    buf: &mut Vec<u8, A>,
    moves: &mut Vec<(X64Loc, X64Loc), A>,
    spill_base: i32,
    use_256: bool,
) {
    let mut i = 0;
    while let Some(&(dst, src)) = moves.get(i) {
        if dst == src {
            moves.remove_swap(i);
        } else {
            i += 1;
        }
    }
    let emit_rr = |buf: &mut Vec<u8, A>, d: XReg, s: XReg| {
        if use_256 {
            x64::vmovdqa_rr(buf, true, d, s);
        } else {
            x64::movdqa_rr(buf, d, s);
        }
    };
    let emit_one = |buf: &mut Vec<u8, A>, dst: X64Loc, src: X64Loc| match (dst, src) {
        (X64Loc::Xmm(d), X64Loc::Xmm(s)) => {
            if d != s {
                emit_rr(buf, d, s);
            }
        }
        (X64Loc::Xmm(d), X64Loc::XmmSpill(s)) => {
            x64::load_fp_disp(buf, true, d, RSP, spill_off(spill_base, s));
        }
        (X64Loc::XmmSpill(d), X64Loc::Xmm(s)) => {
            x64::store_fp_disp(buf, true, s, RSP, spill_off(spill_base, d));
        }
        (X64Loc::XmmSpill(d), X64Loc::XmmSpill(s)) => {
            x64::load_fp_disp(buf, true, XMM15, RSP, spill_off(spill_base, s));
            x64::store_fp_disp(buf, true, XMM15, RSP, spill_off(spill_base, d));
        }
        (X64Loc::Xmm(d), X64Loc::VecSpill(s)) => {
            x64::movdqu_load(buf, d, RSP, spill_off(spill_base, s));
        }
        (X64Loc::VecSpill(d), X64Loc::Xmm(s)) => {
            x64::movdqu_store(buf, s, RSP, spill_off(spill_base, d));
        }
        (X64Loc::VecSpill(d), X64Loc::VecSpill(s)) => {
            x64::movdqu_load(buf, XMM15, RSP, spill_off(spill_base, s));
            x64::movdqu_store(buf, XMM15, RSP, spill_off(spill_base, d));
        }
        (X64Loc::Xmm(d), X64Loc::Vec256Spill(s)) => {
            x64::vmovdqu_load(buf, true, d, RSP, spill_off(spill_base, s));
        }
        (X64Loc::Vec256Spill(d), X64Loc::Xmm(s)) => {
            x64::vmovdqu_store(buf, true, s, RSP, spill_off(spill_base, d));
        }
        (X64Loc::Vec256Spill(d), X64Loc::Vec256Spill(s)) => {
            x64::vmovdqu_load(buf, true, XMM15, RSP, spill_off(spill_base, s));
            x64::vmovdqu_store(buf, true, XMM15, RSP, spill_off(spill_base, d));
        }
        (X64Loc::Xmm(d), X64Loc::Vec512Spill(s)) => {
            x64::avx512_vmovdqu64_load(buf, d, RSP, spill_off(spill_base, s));
        }
        (X64Loc::Vec512Spill(d), X64Loc::Xmm(s)) => {
            x64::avx512_vmovdqu64_store(buf, s, RSP, spill_off(spill_base, d));
        }
        (X64Loc::Vec512Spill(d), X64Loc::Vec512Spill(s)) => {
            x64::avx512_vmovdqu64_load(buf, XMM15, RSP, spill_off(spill_base, s));
            x64::avx512_vmovdqu64_store(buf, XMM15, RSP, spill_off(spill_base, d));
        }
        _ => {}
    };
    while !moves.is_empty() {
        let mut ready = None;
        for (idx, &(dst, _)) in moves.iter().enumerate() {
            if !moves.iter().any(|&(_, s)| s == dst) {
                ready = Some(idx);
                break;
            }
        }
        if let Some(idx) = ready {
            let (dst, src) = moves.remove_swap(idx);
            emit_one(buf, dst, src);
        } else {
            let (dst, src) = moves.remove_swap(0);
            match dst {
                X64Loc::Xmm(d) => emit_rr(buf, XMM14, d),
                X64Loc::XmmSpill(s) => x64::load_fp_disp(buf, true, XMM14, RSP, spill_off(spill_base, s)),
                X64Loc::VecSpill(s) => x64::movdqu_load(buf, XMM14, RSP, spill_off(spill_base, s)),
                X64Loc::Vec256Spill(s) => x64::vmovdqu_load(buf, true, XMM14, RSP, spill_off(spill_base, s)),
                X64Loc::Vec512Spill(s) => x64::avx512_vmovdqu64_load(buf, XMM14, RSP, spill_off(spill_base, s)),
                _ => {}
            }
            for m in moves.iter_mut() {
                if m.1 == dst {
                    m.1 = X64Loc::Xmm(XMM14);
                }
            }
            emit_one(buf, dst, src);
        }
    }
}

/// Emits native System V AMD64 machine code for verified, optimized `view`.
pub(crate) fn emit_sota_x64<'a>(
    view: View<'_>,
    names: &dyn Names,
    call_mode: CallMode,
    features: u64,
    alloc: Alloc<'a>,
) -> Result<Emitted<'a>, TierError> {
    if view.head.attrs & blaze_lir::func::FnAttrs::NAKED != 0 {
        return emit_naked_x64(&view, names, call_mode, alloc);
    }
    let has_bmi2 = features & blaze_tier::Machine::BMI2 != 0;
    let sets = Sets::of(&view, features);
    let Sets { fma: has_fma, avx2: has_avx2, avx512: has_avx512, sse41: has_sse41, .. } = sets;
    check_x64_subset(&view, sets)?;

    // Canonicalize into dominator-respecting RPO order before linear-interval register allocation.
    let rpo_owned = blaze_lir::coldsplit::reorder_blocks_rpo(view, alloc).ok().flatten();
    let view = rpo_owned.as_ref().map_or(view, |r| r.func.view());

    let len = view.len();
    let uses_sdot_ymm = has_avx2
        && (0..len).any(|i| {
            if view.op(i) != Op::TargetIntrinsic {
                return false;
            }
            let at = to_idx(at_u32(view.data, i));
            let name = view.intrinsic_name(IntrinsicId(at_u32(view.extra, at)));
            name == b"blaze.neon.sdot" || name == b"blaze.neon.udot"
        });
    let has_ymm = (has_avx2 && (0..len).any(|i| is_vec256_ty(ty_at(view.tys, i)).is_some()))
        || (has_avx512 && (0..len).any(|i| is_vec512_ty(ty_at(view.tys, i)).is_some()))
        || uses_sdot_ymm;
    let blocks = view.blocks();
    let mut tail_calls = detect_tail_calls(&view, call_mode == CallMode::DirectBl, ArgRegs::X86_64SysV, alloc);
    // A C-variadic definition's `VaList` points into its own frame, which no slot's address
    // says: every call it makes returns to it.
    let variadic = view.sigs.get(SigId(view.head.sig).index()).is_some_and(|r| r.bits & blaze_lir::func::SigRec::VARIADIC != 0);
    if variadic {
        tail_calls.iter_mut().for_each(|t| *t = false);
    }
    let block_order = compute_block_layout(&view, alloc).order;

    // 0. The outgoing area at `[rsp + 0..]`, for the most stacked arguments of any call
    // (`sysv_places`; rsp 16-aligned at the call), then local stack slots above it up to
    // `spill_base`.
    let mut out_bytes = 0i32;
    for inst in 0..len {
        let args_at = match view.op(inst) {
            Op::Call | Op::CallIndirect if !at_bool(&tail_calls, inst) => Some(to_idx(at_u32(view.data, inst)) + 3),
            Op::Invoke | Op::InvokeIndirect => Some(to_idx(at_u32(view.data, inst)) + 5),
            _ => None,
        };
        if let Some(args_at) = args_at {
            let argc = to_idx(at_u32(view.extra, args_at - 1));
            let sig = SigId(at_u32(view.extra, to_idx(at_u32(view.data, inst)) + 1));
            let (_, stack) = sysv_call_places(&view, sig, args_at, argc, alloc);
            out_bytes = out_bytes.max(stack);
        }
    }
    // The outgoing area is a sum of non-negative argument sizes, so its magnitude is itself.
    let mut slot_cursor = u64::from(out_bytes.unsigned_abs());
    let mut slot_at: Vec<i32, Alloc<'a>> = Vec::with_capacity_in(view.slots.len(), alloc);
    for slot in view.slots {
        let align = 1u64 << slot.align.min(12);
        slot_cursor = slot_cursor.next_multiple_of(align);
        let Ok(off) = i32::try_from(slot_cursor) else {
            return Err(TierError::Refused { tier: TIER, inst: None, what: "x86-64 frame overflow" });
        };
        slot_at.push(off);
        slot_cursor += u64::from(slot.size);
    }
    // The result pointer of a C function that returns in memory, kept for its return, which
    // gives it back in rax (AMD64 psABI 3.2.3, "Returning of Values").
    let own_sig = view.sig(SigId(view.head.sig));
    let sret_home = match own_sig.params.first().map(|p| ParamKind::from_byte(p.kind)) {
        Some(Some(ParamKind::Sret)) => {
            slot_cursor = slot_cursor.next_multiple_of(8);
            let Ok(at) = i32::try_from(slot_cursor) else {
                return Err(TierError::Refused { tier: TIER, inst: None, what: "x86-64 frame overflow" });
            };
            slot_cursor += 8;
            Some(at)
        }
        _ => None,
    };
    // A C-variadic definition's register save area.
    let va_save = match variadic {
        true => {
            slot_cursor = slot_cursor.next_multiple_of(16);
            let Ok(at) = i32::try_from(slot_cursor) else {
                return Err(TierError::Refused { tier: TIER, inst: None, what: "x86-64 frame overflow" });
            };
            slot_cursor += VA_SAVE_BYTES;
            Some(at)
        }
        false => None,
    };
    let Ok(spill_base) = i32::try_from(slot_cursor.next_multiple_of(8)) else {
        return Err(TierError::Refused { tier: TIER, inst: None, what: "x86-64 frame overflow" });
    };

    // 1. Precompute block ownership, use counts, constants, and loop depths.
    let mut inst_block: Vec<u32, Alloc<'a>> = Vec::with_capacity_in(len, alloc);
    let mut use_count: Vec<u32, Alloc<'a>> = Vec::with_capacity_in(len, alloc);
    let mut const_u64: Vec<Option<u64>, Alloc<'a>> = Vec::with_capacity_in(len, alloc);
    for i in 0..len {
        inst_block.push(0);
        use_count.push(0);
        const_u64.push(extract_const_u64(&view, i));
    }
    let mut block_depth: Vec<u32, Alloc<'a>> = Vec::with_capacity_in(blocks, alloc);
    let mut is_loop_header: Vec<bool, Alloc<'a>> = Vec::with_capacity_in(blocks, alloc);
    for _ in 0..blocks {
        block_depth.push(0);
        is_loop_header.push(false);
    }
    for b in 0..blocks {
        let b_u32 = u32_of(b);
        for inst in view.block(Block(b_u32)) {
            set_at(&mut inst_block, inst, b_u32);
            regalloc::for_each_use(&view, inst, |v| {
                let vi = to_idx(v);
                if vi < len {
                    inc_sat_u32(&mut use_count, vi);
                }
            });
        }
        let term = view.terminator(Block(b_u32));
        regalloc::for_each_edge(&view, term, |tb, _, _| {
            let tbi = to_idx(tb);
            if tbi <= b {
                set_at(&mut is_loop_header, tbi, true);
                for lb in tbi..=b {
                    inc_sat_u32(&mut block_depth, lb);
                }
            }
        });
    }

    // 1b. Compounds: per compound, the `project` of each member (at most two, check_x64_compound);
    // per `project` of a compound, whether it is one. A compound has no location: its members'
    // projects are allocated from the compound's definition, which writes them.
    let mut parts: Vec<[u32; COMPOUND_MOST], Alloc<'a>> = Vec::with_capacity_in(len, alloc);
    let mut is_part: Vec<bool, Alloc<'a>> = Vec::with_capacity_in(len, alloc);
    for _ in 0..len {
        parts.push([u32::MAX; COMPOUND_MOST]);
        is_part.push(false);
    }
    for inst in 0..len {
        if view.op(inst) != Op::Project {
            continue;
        }
        let at = to_idx(at_u32(view.data, inst));
        let (of, k) = (to_idx(at_u32(view.extra, at)), to_idx(at_u32(view.extra, at + 1)));
        if !matches!(ty_at(view.tys, of).form(), blaze_lir::ty::Form::Compound) {
            continue;
        }
        let Some(slot) = parts.get_mut(of).and_then(|p| p.get_mut(k)) else {
            return Err(TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what: "an x86-64 project past its compound's members" });
        };
        if *slot != u32::MAX {
            return Err(TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what: "an x86-64 compound member projected twice" });
        }
        *slot = u32_of(inst);
        set_at(&mut is_part, inst, true);
    }

    // An `icmp` of 128-bit integers, which no fusion takes (its compare is two words).
    let wide_icmp = |cv: usize| is_wide(ty_at(view.tys, to_idx(at_u32(view.extra, to_idx(at_u32(view.data, cv)) + 1))));

    // 2. ISLE-style x86-64 pattern fusion (`lea [a + b*scale]`, SIB `[base + idx*scale]`, `cmp+jcc`, `cmp+cmovcc`).
    let mut fusion: Vec<X64Fusion, Alloc<'a>> = Vec::with_capacity_in(len, alloc);
    let mut skip_emit: Vec<bool, Alloc<'a>> = Vec::with_capacity_in(len, alloc);
    let mut slot_folded: Vec<u32, Alloc<'a>> = Vec::with_capacity_in(len, alloc);
    for _ in 0..len {
        fusion.push(X64Fusion::None);
        skip_emit.push(false);
        slot_folded.push(0);
    }
    for inst in 0..len {
        let op = view.op(inst);
        let ty = ty_at(view.tys, inst);
        let bits = if ty == Ty::NONE
            || is_fp_ty(ty).is_some()
            || is_x64_vec_ty(ty, has_avx2, has_avx512).is_some()
            || is_vec_mask_ty(ty).is_some()
        {
            0
        } else {
            ty.bits(64)
        };
        let b = at_u32(&inst_block, inst);
        match op {
            Op::Add if bits == 64 || bits == 32 => {
                let at = to_idx(at_u32(view.data, inst));
                let (lhs, rhs) = (at_u32(view.extra, at), at_u32(view.extra, at + 1));
                let try_sh = |sh: u32, other: u32| -> Option<(u32, u32, u8, u32)> {
                    let si = to_idx(sh);
                    if at_u32(&use_count, si) == 1 && at_u32(&inst_block, si) == b && view.op(si) == Op::Shl && !at_bool(&skip_emit, si) {
                        let sat = to_idx(at_u32(view.data, si));
                        let sb = at_u32(view.extra, sat);
                        let sk = at_u32(view.extra, sat + 1);
                        if let Some(k) = at_opt(&const_u64, to_idx(sk)).filter(|&k| (1..=3).contains(&k)) {
                            return Some((other, sb, u8_of(k), sk));
                        }
                    }
                    None
                };
                if let Some((a, sb, sc, sk)) = try_sh(rhs, lhs) {
                    set_at(&mut fusion, inst, X64Fusion::LeaAddScale { a, b: sb, scale_log2: sc, imm_inst: sk });
                    set_at(&mut skip_emit, to_idx(rhs), true);
                } else if let Some((a, sb, sc, sk)) = try_sh(lhs, rhs) {
                    set_at(&mut fusion, inst, X64Fusion::LeaAddScale { a, b: sb, scale_log2: sc, imm_inst: sk });
                    set_at(&mut skip_emit, to_idx(lhs), true);
                }
            }
            Op::Load | Op::Store => {
                let at = to_idx(at_u32(view.data, inst));
                let (ptr, off, access_ty) = if op == Op::Load {
                    (at_u32(view.extra, at), at_u32(view.extra, at + 1).cast_signed(), ty)
                } else {
                    let v = at_u32(view.extra, at);
                    (at_u32(view.extra, at + 1), at_u32(view.extra, at + 2).cast_signed(), ty_at(view.tys, to_idx(v)))
                };
                // A 128-bit access is two words through its home: no addressing form is fused.
                if is_wide(access_ty) {
                    continue;
                }
                let bytes = if let Some((_, _, vw)) = is_x64_vec_ty(access_ty, has_avx2, has_avx512) {
                    match vw {
                        VecW::W128 => 16u8,
                        VecW::W256 => 32u8,
                        VecW::W512 => 64u8,
                    }
                } else {
                    mem_bytes_of(access_ty)
                        .ok_or(TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what: "unsupported x86-64 mem type" })?
                        .0
                };
                let pi = to_idx(ptr);
                let pop = view.op(pi);
                if pop == Op::SlotAddr {
                    if let Some(total) = at_i32(&slot_at, to_idx(at_u32(view.data, pi))).checked_add(off) {
                        set_at(&mut fusion, inst, X64Fusion::MemRspOff { off: total });
                        inc_u32(&mut slot_folded, pi);
                        continue;
                    }
                }
                if at_u32(&use_count, pi) == 1 && at_u32(&inst_block, pi) == b && !at_bool(&skip_emit, pi) {
                    if pop == Op::PtrAdd || (pop == Op::Add && ty_at(view.tys, pi).bits(64) == 64) {
                        if let X64Fusion::LeaAddScale { a: base, b: idx, scale_log2, imm_inst } = at_fusion(&fusion, pi) {
                            if off == 0 && (1u8 << scale_log2) == bytes {
                                set_at(&mut fusion, inst, X64Fusion::MemSib { base, idx, scale_log2, shift_imm: imm_inst });
                                set_at(&mut skip_emit, pi, true);
                                continue;
                            }
                        } else if at_fusion(&fusion, pi) == X64Fusion::None {
                            let pat = to_idx(at_u32(view.data, pi));
                            let (l, r) = (at_u32(view.extra, pat), at_u32(view.extra, pat + 1));
                            if let Some(cv) = at_opt(&const_u64, to_idx(r)).and_then(imm32_of) {
                                if let Some(total) = cv.checked_add(off) {
                                    set_at(&mut fusion, inst, X64Fusion::MemBaseOff { base: l, off: total, imm_inst: r });
                                    set_at(&mut skip_emit, pi, true);
                                    continue;
                                }
                            } else if off == 0 && pop == Op::PtrAdd {
                                let ri = to_idx(r);
                                let want_sc = u8_of(bytes.trailing_zeros());
                                // An address scales an index by 8 at most: a vector's 16 and up
                                // stay in the shift.
                                if (1..=3).contains(&want_sc) && at_u32(&use_count, ri) == 1 && at_u32(&inst_block, ri) == b && view.op(ri) == Op::Shl && !at_bool(&skip_emit, ri) {
                                    let sat = to_idx(at_u32(view.data, ri));
                                    let idx = at_u32(view.extra, sat);
                                    let sk = at_u32(view.extra, sat + 1);
                                    if at_opt(&const_u64, to_idx(sk)) == Some(u64::from(want_sc)) {
                                        set_at(&mut fusion, inst, X64Fusion::MemSib { base: l, idx, scale_log2: want_sc, shift_imm: sk });
                                        set_at(&mut skip_emit, pi, true);
                                        set_at(&mut skip_emit, ri, true);
                                        continue;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Op::Br => {
                let at = to_idx(at_u32(view.data, inst));
                let cv = to_idx(at_u32(view.extra, at));
                if at_u32(&use_count, cv) == 1 && at_u32(&inst_block, cv) == b && view.op(cv) == Op::Icmp && !at_bool(&skip_emit, cv) && !wide_icmp(cv) {
                    let cat = to_idx(at_u32(view.data, cv));
                    if let Some(cond) = IntCond::from_word(at_u32(view.extra, cat)) {
                        let (a, bv) = (at_u32(view.extra, cat + 1), at_u32(view.extra, cat + 2));
                        let op_ty = ty_at(view.tys, to_idx(a));
                        let bits = op_ty.bits(64);
                        // Fuse `br(icmp(eq/ne, and(x, imm32), 0))` into `test x, imm32; jz/jnz`!
                        let ai = to_idx(a);
                        if (bits == 64 || bits == 32)
                            && matches!(cond, IntCond::Eq | IntCond::Ne)
                            && at_opt(&const_u64, to_idx(bv)) == Some(0)
                            && at_u32(&use_count, ai) == 1
                            && at_u32(&inst_block, ai) == b
                            && view.op(ai) == Op::And
                            && !at_bool(&skip_emit, ai)
                        {
                            let aat = to_idx(at_u32(view.data, ai));
                            let (al, ar) = (at_u32(view.extra, aat), at_u32(view.extra, aat + 1));
                            let mask_pair = if at_opt(&const_u64, to_idx(ar)).is_some_and(|v| i32::try_from(v.cast_signed()).is_ok()) {
                                Some((al, ar))
                            } else if at_opt(&const_u64, to_idx(al)).is_some_and(|v| i32::try_from(v.cast_signed()).is_ok()) {
                                Some((ar, al))
                            } else {
                                None
                            };
                            if let Some((val, mask_imm)) = mask_pair {
                                set_at(
                                    &mut fusion,
                                    inst,
                                    X64Fusion::TestImmBr {
                                        val,
                                        mask_imm,
                                        zero_inst: bv,
                                        w64: bits == 64,
                                        on_nonzero: cond == IntCond::Ne,
                                    },
                                );
                                set_at(&mut skip_emit, cv, true);
                                set_at(&mut skip_emit, ai, true);
                                continue;
                            }
                        }
                        set_at(&mut fusion, inst, X64Fusion::CmpBr { cond, a, b: bv, op_ty });
                        set_at(&mut skip_emit, cv, true);
                    }
                }
            }
            Op::Fadd if has_fma => {
                let fl = Flags(at_u8(view.flags, inst));
                let is_fp_or_vfp = is_fp_ty(ty).is_some() || is_x64_vec_ty(ty, has_avx2, has_avx512).is_some_and(|(_, vfp, _)| vfp);
                if is_fp_or_vfp && (fl.0 & (Flags::CONTRACT.0 | Flags::REASSOC.0) != 0) {
                    let at = to_idx(at_u32(view.data, inst));
                    let (lhs, rhs) = (at_u32(view.extra, at), at_u32(view.extra, at + 1));
                    let try_mul = |m: u32, acc: u32| -> Option<(u32, u32, u32)> {
                        let mi = to_idx(m);
                        if at_u32(&use_count, mi) == 1 && at_u32(&inst_block, mi) == b && view.op(mi) == Op::Fmul && !at_bool(&skip_emit, mi) {
                            let mat = to_idx(at_u32(view.data, mi));
                            return Some((at_u32(view.extra, mat), at_u32(view.extra, mat + 1), acc));
                        }
                        None
                    };
                    if let Some((a, mb, acc)) = try_mul(rhs, lhs) {
                        set_at(&mut fusion, inst, X64Fusion::Fma { a, b: mb, acc });
                        set_at(&mut skip_emit, to_idx(rhs), true);
                    } else if let Some((a, mb, acc)) = try_mul(lhs, rhs) {
                        set_at(&mut fusion, inst, X64Fusion::Fma { a, b: mb, acc });
                        set_at(&mut skip_emit, to_idx(lhs), true);
                    }
                }
            }
            Op::Select if is_x64_vec_ty(ty, has_avx2, has_avx512).is_none() && !is_wide(ty) => {
                let at = to_idx(at_u32(view.data, inst));
                let cv = to_idx(at_u32(view.extra, at));
                if is_fp_ty(ty).is_none() && at_u32(&use_count, cv) == 1 && at_u32(&inst_block, cv) == b && view.op(cv) == Op::Icmp && !at_bool(&skip_emit, cv) && !wide_icmp(cv) {
                    let cat = to_idx(at_u32(view.data, cv));
                    if let Some(cond) = IntCond::from_word(at_u32(view.extra, cat)) {
                        let (a, bv) = (at_u32(view.extra, cat + 1), at_u32(view.extra, cat + 2));
                        set_at(&mut fusion, inst, X64Fusion::CmpSelect { cond, a, b: bv, op_ty: ty_at(view.tys, to_idx(a)) });
                        set_at(&mut skip_emit, cv, true);
                    }
                }
            }
            _ => {}
        }
    }
    for inst in 0..len {
        if view.op(inst) == Op::SlotAddr && at_u32(&use_count, inst) > 0 && at_u32(&slot_folded, inst) == at_u32(&use_count, inst) {
            set_at(&mut skip_emit, inst, true);
        }
    }

    // Fold constants consumed exclusively in immediate positions.
    let mut imm_uses: Vec<u32, Alloc<'a>> = Vec::with_capacity_in(len, alloc);
    for _ in 0..len {
        imm_uses.push(0);
    }
    let fits_i32 = |v: u64| i32::try_from(v.cast_signed()).is_ok();
    for inst in 0..len {
        if at_bool(&skip_emit, inst) {
            continue;
        }
        match at_fusion(&fusion, inst) {
            X64Fusion::LeaAddScale { imm_inst, .. } | X64Fusion::MemBaseOff { imm_inst, .. } => {
                inc_u32(&mut imm_uses, to_idx(imm_inst));
            }
            X64Fusion::MemSib { shift_imm, .. } => {
                inc_u32(&mut imm_uses, to_idx(shift_imm));
            }
            X64Fusion::TestImmBr { mask_imm, zero_inst, .. } => {
                inc_u32(&mut imm_uses, to_idx(mask_imm));
                inc_u32(&mut imm_uses, to_idx(zero_inst));
            }
            X64Fusion::CmpBr { b: bv, op_ty, .. } | X64Fusion::CmpSelect { b: bv, op_ty, .. } => {
                if (op_ty.bits(64) == 64 || op_ty.bits(64) == 32) && at_opt(&const_u64, to_idx(bv)).is_some_and(fits_i32) {
                    inc_u32(&mut imm_uses, to_idx(bv));
                }
            }
            X64Fusion::MemRspOff { .. } | X64Fusion::Fma { .. } => {}
            X64Fusion::None => {
                let op = view.op(inst);
                let ty = ty_at(view.tys, inst);
                let bits = if ty == Ty::NONE || is_fp_ty(ty).is_some() { 0 } else { ty.bits(64) };
                match op {
                    Op::Add | Op::And | Op::Or | Op::Xor | Op::Mul => {
                        let at = to_idx(at_u32(view.data, inst));
                        let (l, r) = (to_idx(at_u32(view.extra, at)), to_idx(at_u32(view.extra, at + 1)));
                        if at_opt(&const_u64, r).is_some_and(fits_i32) {
                            inc_u32(&mut imm_uses, r);
                        } else if at_opt(&const_u64, l).is_some_and(fits_i32) {
                            inc_u32(&mut imm_uses, l);
                        }
                    }
                    Op::Sub | Op::PtrAdd => {
                        let at = to_idx(at_u32(view.data, inst));
                        let r = to_idx(at_u32(view.extra, at + 1));
                        if at_opt(&const_u64, r).is_some_and(fits_i32) {
                            inc_u32(&mut imm_uses, r);
                        }
                    }
                    Op::Shl | Op::Lshr | Op::Ashr | Op::Rotl | Op::Rotr if bits == 64 || bits == 32 => {
                        let at = to_idx(at_u32(view.data, inst));
                        let r = to_idx(at_u32(view.extra, at + 1));
                        if at_opt(&const_u64, r).is_some() {
                            inc_u32(&mut imm_uses, r);
                        }
                    }
                    Op::Udiv if bits == 64 => {
                        let at = to_idx(at_u32(view.data, inst));
                        let r = to_idx(at_u32(view.extra, at + 1));
                        if at_opt(&const_u64, r).and_then(compute_magic_udiv64).is_some() {
                            inc_u32(&mut imm_uses, r);
                        }
                    }
                    Op::Icmp => {
                        let at = to_idx(at_u32(view.data, inst));
                        let (a, bv) = (to_idx(at_u32(view.extra, at + 1)), to_idx(at_u32(view.extra, at + 2)));
                        let ab = ty_at(view.tys, a).bits(64);
                        if (ab == 64 || ab == 32) && at_opt(&const_u64, bv).is_some_and(fits_i32) {
                            inc_u32(&mut imm_uses, bv);
                        }
                    }
                    Op::Memmove => {
                        let at = to_idx(at_u32(view.data, inst));
                        let len_v = to_idx(at_u32(view.extra, at + 2));
                        if at_opt(&const_u64, len_v).is_some_and(|n| n <= SOTA_X64_MEMMOVE_INLINE_MOST) {
                            inc_u32(&mut imm_uses, len_v);
                        }
                    }
                    Op::Memcpy | Op::Memset => {
                        let at = to_idx(at_u32(view.data, inst));
                        let (second, len_v) = (to_idx(at_u32(view.extra, at + 1)), to_idx(at_u32(view.extra, at + 2)));
                        if at_opt(&const_u64, len_v).is_some_and(|n| n <= x64_copy::INLINE_MOST) {
                            if op == Op::Memcpy {
                                inc_u32(&mut imm_uses, len_v);
                            } else if at_opt(&const_u64, second).is_some() {
                                inc_u32(&mut imm_uses, len_v);
                                inc_u32(&mut imm_uses, second);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    for inst in 0..len {
        if at_opt(&const_u64, inst).is_some() && at_u32(&use_count, inst) > 0 && at_u32(&imm_uses, inst) == at_u32(&use_count, inst) {
            set_at(&mut skip_emit, inst, true);
        }
    }

    // 3. Loop-Weighted, Coalescing Chordal-SSA Register Allocation for System V AMD64!
    let mut last_use: Vec<usize, Alloc<'a>> = Vec::with_capacity_in(len, alloc);
    let mut has_any_use: Vec<bool, Alloc<'a>> = Vec::with_capacity_in(len, alloc);
    let mut use_weight: Vec<u32, Alloc<'a>> = Vec::with_capacity_in(len, alloc);
    let mut call_pos: Vec<usize, Alloc<'a>> = Vec::new_in(alloc);
    for i in 0..len {
        last_use.push(i);
        has_any_use.push(false);
        use_weight.push(0);
    }
    for b in 0..blocks {
        let bw = 1u32 << (at_u32(&block_depth, b).min(4) * 3);
        for inst in view.block(Block(u32_of(b))) {
            let op = view.op(inst);
            // A 128-bit division is a call of compiler_builtins' routine.
            let wide_division = matches!(op, Op::Udiv | Op::Urem | Op::Sdiv | Op::Srem) && is_wide(ty_at(view.tys, inst));
            // So are its conversions from and to a float, libm's remainder, and libm's fused
            // multiply-add where the function has no instruction for it.
            let routine = match op {
                Op::FptoUi | Op::FptoSi => is_wide(ty_at(view.tys, inst)),
                Op::UitoFp | Op::SitoFp => is_wide(ty_at(view.tys, to_idx(at_u32(view.data, inst)))),
                Op::Frem => true,
                Op::Fma => !has_fma,
                _ => false,
            };
            if (matches!(op, Op::Call | Op::CallIndirect) && !at_bool(&tail_calls, inst))
                || matches!(op, Op::Invoke | Op::InvokeIndirect | Op::Resume)
                || wide_division
                || routine
                // An `asm!` block owns every caller-saved register while it runs (its
                // operands' and whatever its template writes, x64_asm_plan).
                || op == Op::Asm
            {
                call_pos.push(inst);
            }
            if let Some(slot) = use_weight.get_mut(inst) {
                *slot = slot.saturating_add(bw);
            }
            regalloc::for_each_use(&view, inst, |v| {
                let vi = to_idx(v);
                if vi < len {
                    set_at(&mut has_any_use, vi, true);
                    if let Some(slot) = use_weight.get_mut(vi) {
                        *slot = slot.saturating_add(bw);
                    }
                    if inst > at_usize(&last_use, vi) {
                        set_at(&mut last_use, vi, inst);
                    }
                }
            });
        }
    }
    for inst in (0..len).rev() {
        if at_bool(&skip_emit, inst) {
            let end = at_usize(&last_use, inst);
            regalloc::for_each_use(&view, inst, |v| {
                let vi = to_idx(v);
                if vi < len && end > at_usize(&last_use, vi) {
                    set_at(&mut last_use, vi, end);
                }
            });
        }
    }
    loop {
        let mut changed = false;
        for b in 0..blocks {
            let term = view.terminator(Block(u32_of(b)));
            regalloc::for_each_edge(&view, term, |tb, _, _| {
                let tstart = view.block(Block(tb)).start;
                if tstart <= term {
                    for v in 0..tstart {
                        let lu = at_usize(&last_use, v);
                        if at_bool(&has_any_use, v) && lu >= tstart && lu < term {
                            set_at(&mut last_use, v, term);
                            changed = true;
                        }
                    }
                }
            });
        }
        if !changed {
            break;
        }
        for inst in (0..len).rev() {
            if at_bool(&skip_emit, inst) {
                let end = at_usize(&last_use, inst);
                regalloc::for_each_use(&view, inst, |v| {
                    let vi = to_idx(v);
                    if vi < len && end > at_usize(&last_use, vi) {
                        set_at(&mut last_use, vi, end);
                    }
                });
            }
        }
    }

    let mut loc_of: Vec<X64Loc, Alloc<'a>> = Vec::with_capacity_in(len, alloc);
    let mut hint: Vec<u8, Alloc<'a>> = Vec::with_capacity_in(len, alloc);
    let mut phi_partner: Vec<u32, Alloc<'a>> = Vec::with_capacity_in(len, alloc);
    for _ in 0..len {
        loc_of.push(X64Loc::None);
        hint.push(u8::MAX);
        phi_partner.push(u32::MAX);
    }

    let entry_params = view.params(Block(0));
    let (entry_places, entry_stack) = sysv_entry_places(&view, alloc);
    for (k, &place) in entry_places.iter().enumerate() {
        if let ArgAt::Gpr(reg) | ArgAt::Xmm(reg) = place {
            set_at(&mut hint, entry_params.start + k, reg);
        }
    }
    for inst in 0..len {
        if matches!(view.op(inst), Op::Call | Op::CallIndirect | Op::Invoke | Op::InvokeIndirect) && parts.get(inst).is_some_and(|&p| p != [u32::MAX; COMPOUND_MOST]) {
            let mut regs = X64RetRegs::default();
            for (k, &m) in view.members(ty_at(view.tys, inst)).iter().enumerate() {
                let reg = regs.next(Ty(m));
                if let Some(&part) = parts_at(&parts, inst).get(k).filter(|&&p| p != u32::MAX) {
                    set_at(&mut hint, to_idx(part), reg);
                }
            }
        }
    }
    for b in 0..blocks {
        let term = view.terminator(Block(u32_of(b)));
        if matches!(view.op(term), Op::Return | Op::TailCall | Op::TailCallIndirect) {
            let at = to_idx(at_u32(view.data, term));
            let retc = to_idx(at_u32(view.extra, at));
            if retc >= 1 {
                let rv0 = to_idx(at_u32(view.extra, at + 1));
                if rv0 < len && at_u8(&hint, rv0) == u8::MAX {
                    set_at(&mut hint, rv0, if is_fp_ty(ty_at(view.tys, rv0)).is_some() || is_vec128_ty(ty_at(view.tys, rv0)).is_some() { 0 } else { RAX });
                }
            }
            if retc == 2 {
                let rv1 = to_idx(at_u32(view.extra, at + 2));
                if rv1 < len && at_u8(&hint, rv1) == u8::MAX {
                    set_at(&mut hint, rv1, if is_fp_ty(ty_at(view.tys, rv1)).is_some() { 1 } else { RDX });
                }
            }
        } else {
            regalloc::for_each_edge(&view, term, |tb, astart, alen| {
                let tp = view.params(Block(tb));
                for k in 0..alen.min(tp.len()) {
                    let p = tp.start + k;
                    let arg = to_idx(at_u32(view.extra, astart + k));
                    if arg < len && arg > p && at_u32(&phi_partner, arg) == u32::MAX {
                        set_at(&mut phi_partner, arg, u32_of(p));
                    }
                }
            });
        }
    }

    let mut active_gpr: Vec<ActiveX64, Alloc<'a>> = Vec::new_in(alloc);
    let mut active_xmm: Vec<ActiveX64, Alloc<'a>> = Vec::new_in(alloc);
    let mut gpr_used = [false; 16];
    let mut xmm_used = [false; 16];
    let mut used_callee = [false; 16];
    let mut spills = SpillHomes { homes: Vec::new_in(alloc), slots: 0 };

    // Each value with the position its interval starts at: its own, or for a compound's member
    // its compound's, which writes it (1b); a compound itself is not allocated.
    let mut alloc_order: Vec<(usize, usize), Alloc<'a>> = Vec::with_capacity_in(len, alloc);
    for inst in 0..len {
        if matches!(ty_at(view.tys, inst).form(), blaze_lir::ty::Form::Compound) {
            for part in parts_at(&parts, inst) {
                if part != u32::MAX {
                    alloc_order.push((to_idx(part), inst));
                }
            }
        } else if !at_bool(&is_part, inst) {
            alloc_order.push((inst, inst));
        }
    }
    for &(inst, at) in alloc_order.iter() {
        let mut w = 0;
        while let Some(&a) = active_gpr.get(w) {
            if a.end < at {
                set_at(&mut gpr_used, to_idx(a.reg), false);
                active_gpr.remove_swap(w);
            } else {
                w += 1;
            }
        }
        let mut w = 0;
        while let Some(&a) = active_xmm.get(w) {
            if a.end < at {
                set_at(&mut xmm_used, to_idx(a.reg), false);
                active_xmm.remove_swap(w);
            } else {
                w += 1;
            }
        }
        let inst_ty = ty_at(view.tys, inst);
        if at_bool(&skip_emit, inst) || inst_ty == Ty::NONE || !at_bool(&has_any_use, inst) {
            continue;
        }
        let pp = at_u32(&phi_partner, inst);
        if at_u8(&hint, inst) == u8::MAX && pp != u32::MAX {
            match at_loc(&loc_of, to_idx(pp)) {
                X64Loc::Gpr(r) | X64Loc::Xmm(r) => set_at(&mut hint, inst, r),
                _ => {}
            }
        }
        let end = at_usize(&last_use, inst);
        let crosses_call = call_pos.iter().any(|&c| c > at && c < end);
        let weight = at_u32(&use_weight, inst);

        if is_wide(inst_ty) {
            let s = spills.take(SpillKind::Wide, at, end);
            set_at(&mut loc_of, inst, X64Loc::WideSpill(s));
            continue;
        }
        let vinfo = is_x64_vec_ty(inst_ty, has_avx2, has_avx512);
        let is_mask = is_vec_mask_ty(inst_ty).is_some();
        let is_vec = vinfo.is_some() || is_mask;
        let vec_w = match vinfo {
            Some((_, _, vw)) => vw,
            None if is_mask && has_ymm && {
                let at = to_idx(at_u32(view.data, inst));
                view.op(inst) == Op::Icmp && is_vec256_ty(ty_at(view.tys, to_idx(at_u32(view.extra, at + 1)))).is_some()
            } => VecW::W256,
            None => VecW::W128,
        };
        if is_fp_ty(inst_ty).is_some() || is_vec {
            let mut spill_loc = || match vec_w {
                _ if !is_vec => X64Loc::XmmSpill(spills.take(SpillKind::Xmm, at, end)),
                VecW::W512 => X64Loc::Vec512Spill(spills.take(SpillKind::Vec512, at, end)),
                VecW::W256 => X64Loc::Vec256Spill(spills.take(SpillKind::Vec256, at, end)),
                VecW::W128 => X64Loc::VecSpill(spills.take(SpillKind::Vec128, at, end)),
            };
            if crosses_call {
                // SysV ABI has no callee-saved XMM/YMM/ZMM registers: spill cleanly across calls.
                set_at(&mut loc_of, inst, spill_loc());
            } else {
                let h = at_u8(&hint, inst);
                let chosen = if h != u8::MAX && !at_bool(&xmm_used, to_idx(h)) && h < 14 {
                    Some(h)
                } else {
                    CALLER_SAVED_XMM.iter().copied().find(|&r| !at_bool(&xmm_used, to_idx(r)))
                };
                if let Some(r) = chosen {
                    set_at(&mut loc_of, inst, X64Loc::Xmm(r));
                    set_at(&mut xmm_used, to_idx(r), true);
                    active_xmm.push(ActiveX64 { end, reg: r, inst, at, weight });
                } else {
                    set_at(&mut loc_of, inst, spill_loc());
                }
            }
        } else {
            let is_cs = |r: XReg| matches!(r, RBX | R12 | R13 | R14 | R15);
            let h = at_u8(&hint, inst);
            let chosen = if crosses_call {
                if h != u8::MAX && is_cs(h) && !at_bool(&gpr_used, to_idx(h)) {
                    Some(h)
                } else {
                    CALLEE_SAVED_X64.iter().copied().find(|&r| !at_bool(&gpr_used, to_idx(r)))
                }
            } else if h != u8::MAX && !at_bool(&gpr_used, to_idx(h)) && h != RSP && h != RBP && h != R10 && h != R11 {
                Some(h)
            } else {
                CALLER_SAVED_X64
                    .iter()
                    .copied()
                    .chain(CALLEE_SAVED_X64.iter().copied())
                    .find(|&r| !at_bool(&gpr_used, to_idx(r)))
            };
            if let Some(r) = chosen {
                set_at(&mut loc_of, inst, X64Loc::Gpr(r));
                set_at(&mut gpr_used, to_idx(r), true);
                if is_cs(r) {
                    set_at(&mut used_callee, to_idx(r), true);
                }
                active_gpr.push(ActiveX64 { end, reg: r, inst, at, weight });
            } else {
                // Loop-weighted Belady eviction: evict a strictly colder active register!
                let mut victim_best: Option<(usize, u32, usize)> = None;
                for (idx, a) in active_gpr.iter().enumerate() {
                    if a.weight >= weight || (crosses_call && !is_cs(a.reg)) {
                        continue;
                    }
                    let better = match victim_best {
                        None => true,
                        Some((_, bw, bend)) => a.weight < bw || (a.weight == bw && a.end > bend),
                    };
                    if better {
                        victim_best = Some((idx, a.weight, a.end));
                    }
                }
                if let Some((vidx, _, _)) = victim_best {
                    let victim = active_gpr.remove_swap(vidx);
                    let s = spills.take(SpillKind::Gpr, victim.at, victim.end);
                    set_at(&mut loc_of, victim.inst, X64Loc::GprSpill(s));
                    set_at(&mut loc_of, inst, X64Loc::Gpr(victim.reg));
                    if is_cs(victim.reg) {
                        set_at(&mut used_callee, to_idx(victim.reg), true);
                    }
                    active_gpr.push(ActiveX64 { end, reg: victim.reg, inst, at, weight });
                } else {
                    let s = spills.take(SpillKind::Gpr, at, end);
                    set_at(&mut loc_of, inst, X64Loc::GprSpill(s));
                }
            }
        }
    }

    // 4. Emit System V AMD64 machine bytes!
    let mut code: Vec<u8, Alloc<'a>> = Vec::with_capacity_in(len * 6 + 32, alloc);
    let mut patches: Vec<Rel32Patch, Alloc<'a>> = Vec::new_in(alloc);
    let mut block_byte_off: Vec<usize, Alloc<'a>> = Vec::with_capacity_in(blocks, alloc);
    for _ in 0..blocks {
        block_byte_off.push(0);
    }
    let mut out = Emitted::new_in(alloc);
    // Cleanup code: blocks reached from a `Cleanup` or `Terminate` landing block by ordinary
    // edges (an invoke's normal edge, not its unwind edge), whose calls get no unwind row. And
    // each call's `(start, length, its landing block if an invoke)`, made rows once every
    // block's offset is known (isel.rs's rule).
    let mut is_cleanup_block: Vec<bool, Alloc<'a>> = Vec::with_capacity_in(blocks, alloc);
    let mut cleanup_todo: Vec<usize, Alloc<'a>> = Vec::new_in(alloc);
    for b in 0..blocks {
        let is_c = matches!(view.block_kind(Block(u32_of(b))), BlockKind::Cleanup | BlockKind::Terminate);
        is_cleanup_block.push(is_c);
        if is_c {
            cleanup_todo.push(b);
        }
    }
    while let Some(cb) = cleanup_todo.pop() {
        let term = view.terminator(Block(u32_of(cb)));
        if matches!(view.op(term), Op::Invoke | Op::InvokeIndirect) {
            let normal = to_idx(at_u32(view.extra, to_idx(at_u32(view.data, term)) + 2));
            if !at_bool(&is_cleanup_block, normal) {
                set_at(&mut is_cleanup_block, normal, true);
                cleanup_todo.push(normal);
            }
        } else {
            regalloc::for_each_edge(&view, term, |target, _, _| {
                let tb = to_idx(target);
                if !at_bool(&is_cleanup_block, tb) {
                    set_at(&mut is_cleanup_block, tb, true);
                    cleanup_todo.push(tb);
                }
            });
        }
    }
    let mut pending_unwind: Vec<(u32, u32, Option<u32>), Alloc<'a>> = Vec::new_in(alloc);
    let mut data_relro_off: Vec<Option<u32>, Alloc<'a>> = Vec::with_capacity_in(view.datas.len(), alloc);
    for _ in 0..view.datas.len() {
        data_relro_off.push(None);
    }

    let mut saved_cs: Vec<XReg, Alloc<'a>> = Vec::with_capacity_in(5, alloc);
    for &r in CALLEE_SAVED_X64 {
        if at_bool(&used_callee, to_idx(r)) {
            saved_cs.push(r);
        }
    }
    let raw_frame = u64::try_from(spill_base).unwrap_or(0) + u64::from(spills.slots) * 8;
    let has_calls = !call_pos.is_empty();
    let stacked_params = entry_stack > 0;
    let needs_frame = has_calls || !saved_cs.is_empty() || raw_frame > 0 || stacked_params;
    // SysV ABI: on entry `rsp % 16 == 8`; `push rbp` makes `rsp % 16 == 0`; ensure total pushes + frame_bytes % 16 == 0!
    let cs_odd = saved_cs.len() % 2 == 1;
    let frame_bytes: i32 = if raw_frame == 0 && !cs_odd {
        0
    } else {
        let mut f = raw_frame.next_multiple_of(16);
        if cs_odd {
            f = (raw_frame + 8).next_multiple_of(16).saturating_sub(8);
            if f < raw_frame {
                f += 16;
            }
        }
        i32::try_from(f).map_err(|_| TierError::Refused { tier: TIER, inst: None, what: "x86-64 frame overflow" })?
    };

    if needs_frame {
        x64::push_r64(&mut code, RBP);
        x64::mov_rr(&mut code, true, RBP, RSP);
        for &r in saved_cs.iter() {
            x64::push_r64(&mut code, r);
        }
        if frame_bytes > 0 {
            x64::alu_ri(&mut code, true, 5, RSP, frame_bytes); // sub rsp, frame_bytes
        }
    }

    let emit_epilogue = |buf: &mut Vec<u8, Alloc<'a>>| {
        if has_ymm {
            x64::vzeroupper(buf);
        }
        if needs_frame {
            if frame_bytes > 0 {
                x64::alu_ri(buf, true, 0, RSP, frame_bytes); // add rsp, frame_bytes
            }
            for &r in saved_cs.iter().rev() {
                x64::pop_r64(buf, r);
            }
            x64::pop_r64(buf, RBP);
        }
    };

    // Helpers for loading/storing allocated values.
    let load_gpr = |buf: &mut Vec<u8, Alloc<'a>>, v: u32, scratch: XReg| -> Result<XReg, TierError> {
        match at_loc(&loc_of, to_idx(v)) {
            X64Loc::Gpr(r) => Ok(r),
            X64Loc::GprSpill(s) => {
                x64::load_disp(buf, 8, scratch, RSP, spill_off(spill_base, s));
                Ok(scratch)
            }
            X64Loc::None => {
                let cval = at_opt(&const_u64, to_idx(v)).ok_or(TierError::Refused {
                    tier: TIER,
                    inst: Some(v),
                    what: "unallocated x64 GPR",
                })?;
                x64::mov_imm64(buf, scratch, cval);
                Ok(scratch)
            }
            _ => Err(TierError::Refused { tier: TIER, inst: Some(v), what: "expected x64 GPR" }),
        }
    };
    let load_xmm = |buf: &mut Vec<u8, Alloc<'a>>, v: u32, double: bool, scratch: XReg| -> Result<XReg, TierError> {
        match at_loc(&loc_of, to_idx(v)) {
            X64Loc::Xmm(r) => Ok(r),
            X64Loc::XmmSpill(s) => {
                x64::load_fp_disp(buf, double, scratch, RSP, spill_off(spill_base, s));
                Ok(scratch)
            }
            _ => Err(TierError::Refused { tier: TIER, inst: Some(v), what: "expected x64 XMM" }),
        }
    };
    let dst_gpr = |inst: usize| -> Result<(XReg, Option<u32>), TierError> {
        match at_loc(&loc_of, inst) {
            X64Loc::Gpr(r) => Ok((r, None)),
            X64Loc::GprSpill(s) => Ok((R10, Some(s))),
            X64Loc::None => Ok((R10, None)),
            _ => Err(TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what: "expected x64 GPR dst" }),
        }
    };
    // Writes `src` into the location of value `v` (a compound's member), if it has one.
    let put_gpr = |buf: &mut Vec<u8, Alloc<'a>>, v: u32, src: XReg| -> Result<(), TierError> {
        match at_loc(&loc_of, to_idx(v)) {
            X64Loc::Gpr(d) if d != src => x64::mov_rr(buf, true, d, src),
            X64Loc::Gpr(_) | X64Loc::None => {}
            X64Loc::GprSpill(s) => x64::store_disp(buf, 8, src, RSP, spill_off(spill_base, s)),
            _ => return Err(TierError::Refused { tier: TIER, inst: Some(v), what: "expected x64 GPR member" }),
        }
        Ok(())
    };
    let dst_xmm = |inst: usize| -> Result<(XReg, Option<u32>), TierError> {
        match at_loc(&loc_of, inst) {
            X64Loc::Xmm(r) => Ok((r, None)),
            X64Loc::XmmSpill(s) => Ok((XMM14, Some(s))),
            X64Loc::None => Ok((XMM14, None)),
            _ => Err(TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what: "expected x64 XMM dst" }),
        }
    };
    let load_vec = |buf: &mut Vec<u8, Alloc<'a>>, v: u32, scratch: XReg| -> Result<XReg, TierError> {
        match at_loc(&loc_of, to_idx(v)) {
            X64Loc::Xmm(r) => Ok(r),
            X64Loc::VecSpill(s) => {
                x64::movdqu_load(buf, scratch, RSP, spill_off(spill_base, s));
                Ok(scratch)
            }
            X64Loc::Vec256Spill(s) => {
                x64::vmovdqu_load(buf, true, scratch, RSP, spill_off(spill_base, s));
                Ok(scratch)
            }
            X64Loc::Vec512Spill(s) => {
                x64::avx512_vmovdqu64_load(buf, scratch, RSP, spill_off(spill_base, s));
                Ok(scratch)
            }
            _ => Err(TierError::Refused { tier: TIER, inst: Some(v), what: "expected x64 Vec" }),
        }
    };
    let dst_vec = |inst: usize| -> Result<(XReg, Option<(u32, VecW)>), TierError> {
        match at_loc(&loc_of, inst) {
            X64Loc::Xmm(r) => Ok((r, None)),
            X64Loc::VecSpill(s) => Ok((XMM14, Some((s, VecW::W128)))),
            X64Loc::Vec256Spill(s) => Ok((XMM14, Some((s, VecW::W256)))),
            X64Loc::Vec512Spill(s) => Ok((XMM14, Some((s, VecW::W512)))),
            X64Loc::None => Ok((XMM14, None)),
            _ => Err(TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what: "expected x64 Vec dst" }),
        }
    };
    let store_vec_spill = |buf: &mut Vec<u8, Alloc<'a>>, r: XReg, sp: Option<(u32, VecW)>| {
        if let Some((s, vw)) = sp {
            match vw {
                VecW::W512 => x64::avx512_vmovdqu64_store(buf, r, RSP, spill_off(spill_base, s)),
                VecW::W256 => x64::vmovdqu_store(buf, true, r, RSP, spill_off(spill_base, s)),
                VecW::W128 => x64::movdqu_store(buf, r, RSP, spill_off(spill_base, s)),
            }
        }
    };
    let narrow_x64 = |buf: &mut Vec<u8, Alloc<'a>>, r: XReg, bits: u32| {
        match bits {
            1 => x64::alu_ri(buf, false, 4, r, 1), // and r32, 1
            8 => x64::movzx_b(buf, r, r),
            16 => x64::movzx_w(buf, r, r),
            32 => x64::mov_rr(buf, false, r, r),
            _ => {}
        }
    };

    if let Some(at) = sret_home {
        x64::store_disp(&mut code, 8, RDI, RSP, at);
    }

    // Every argument register, before a parameter's move writes one: which hold unnamed
    // arguments is the caller's (`al` bounds the vector ones; saving them all needs no branch).
    if let Some(at) = va_save {
        for (k, reg) in (0i32..).zip(SYSV_ARG_GPR) {
            x64::store_disp(&mut code, 8, reg, RSP, at + 8 * k);
        }
        for (k, reg) in (0i32..).zip(SYSV_ARG_FP) {
            x64::movdqu_store(&mut code, reg, RSP, at + VA_SAVE_XMM + 16 * k);
        }
    }

    // Marshal SysV entry arguments into allocated regs/spills.
    let mut gpr_moves: Vec<(X64Loc, X64Loc), Alloc<'a>> = Vec::with_capacity_in(16, alloc);
    let mut xmm_moves: Vec<(X64Loc, X64Loc), Alloc<'a>> = Vec::with_capacity_in(16, alloc);
    let mut const_writes: Vec<(X64Loc, u64), Alloc<'a>> = Vec::with_capacity_in(8, alloc);
    {
        let (places, _) = sysv_entry_places(&view, alloc);
        // Registers first, as one parallel move each class.
        for (k, &place) in places.iter().enumerate() {
            let p = entry_params.start + k;
            let dst = at_loc(&loc_of, p);
            // A narrow parameter's upper bits are the caller's (AMD64 psABI 3.2.3 leaves them
            // unsaid): cut in its argument register where it is kept in the frame, and below
            // where it is kept in a register.
            if let (ArgAt::Gpr(r), X64Loc::GprSpill(_)) = (place, dst) {
                narrow_x64(&mut code, r, ty_at(view.tys, p).bits(64));
            }
            match (place, dst) {
                (_, X64Loc::None) | (ArgAt::Stack(_) | ArgAt::StackPair(_) | ArgAt::StackVec(_) | ArgAt::Memory(..), _) => {}
                (ArgAt::Pair(lo, hi), X64Loc::WideSpill(s)) => {
                    gpr_moves.push((X64Loc::GprSpill(s), X64Loc::Gpr(lo)));
                    gpr_moves.push((X64Loc::GprSpill(s + 1), X64Loc::Gpr(hi)));
                }
                (ArgAt::Xmm(r), _) => xmm_moves.push((dst, X64Loc::Xmm(r))),
                (ArgAt::Gpr(r), _) => gpr_moves.push((dst, X64Loc::Gpr(r))),
                (ArgAt::Pair(..), _) => return Err(TierError::Refused { tier: TIER, inst: Some(u32_of(p)), what: "an x86-64 i128 parameter without its home" }),
            }
        }
        emit_parallel_x64_gpr(&mut code, &mut gpr_moves, spill_base);
        emit_parallel_x64_xmm(&mut code, &mut xmm_moves, spill_base, has_ymm);
        // Stacked parameters, above the return address at `[rbp + 16 + off]` (the frame is kept
        // for them, `needs_frame`). After the register moves, which read the argument registers
        // a stacked parameter's location may be.
        for (k, &place) in places.iter().enumerate() {
            let p = entry_params.start + k;
            let ty = ty_at(view.tys, p);
            let (ArgAt::Stack(off) | ArgAt::StackPair(off) | ArgAt::StackVec(off) | ArgAt::Memory(off, _)) = place else {
                continue;
            };
            let off = 16 + off;
            match (place, is_fp_ty(ty), at_loc(&loc_of, p)) {
                (_, _, X64Loc::None) => {}
                // The parameter is the address of the caller's copy.
                (ArgAt::Memory(..), _, X64Loc::Gpr(r)) => x64::lea_base_disp(&mut code, true, r, RBP, off),
                (ArgAt::Memory(..), _, X64Loc::GprSpill(s)) => {
                    x64::lea_base_disp(&mut code, true, R10, RBP, off);
                    x64::store_disp(&mut code, 8, R10, RSP, spill_off(spill_base, s));
                }
                (ArgAt::StackPair(_), _, X64Loc::WideSpill(s)) => {
                    for w in [0, 8] {
                        x64::load_disp(&mut code, 8, R10, RBP, off + w);
                        x64::store_disp(&mut code, 8, R10, RSP, spill_off(spill_base, s) + w);
                    }
                }
                (ArgAt::StackVec(_), _, X64Loc::Xmm(r)) => x64::movdqu_load(&mut code, r, RBP, off),
                (ArgAt::StackVec(_), _, X64Loc::VecSpill(s)) => {
                    x64::movdqu_load(&mut code, XMM14, RBP, off);
                    x64::movdqu_store(&mut code, XMM14, RSP, spill_off(spill_base, s));
                }
                (_, Some(double), X64Loc::Xmm(r)) => x64::load_fp_disp(&mut code, double, r, RBP, off),
                (_, Some(double), X64Loc::XmmSpill(s)) => {
                    x64::load_fp_disp(&mut code, double, XMM14, RBP, off);
                    x64::store_fp_disp(&mut code, double, XMM14, RSP, spill_off(spill_base, s));
                }
                (_, None, X64Loc::Gpr(r)) => x64::load_disp(&mut code, 8, r, RBP, off),
                (_, None, X64Loc::GprSpill(s)) => {
                    x64::load_disp(&mut code, 8, R10, RBP, off);
                    if ty.bits(64) < 64 {
                        narrow_x64(&mut code, R10, ty.bits(64));
                    }
                    x64::store_disp(&mut code, 8, R10, RSP, spill_off(spill_base, s));
                }
                _ => return Err(TierError::Refused { tier: TIER, inst: Some(u32_of(p)), what: "an x86-64 stacked parameter's location" }),
            }
        }
        for p in entry_params {
            if let X64Loc::Gpr(r) = at_loc(&loc_of, p) {
                let ty = ty_at(view.tys, p);
                if is_fp_ty(ty).is_none() && ty.bits(64) < 64 {
                    narrow_x64(&mut code, r, ty.bits(64));
                }
            }
        }
    }

    let emit_cmp_x64 = |buf: &mut Vec<u8, Alloc<'a>>, cond: IntCond, a: u32, bv: u32, op_ty: Ty| -> Result<(), TierError> {
        let bits = op_ty.bits(64);
        let ra = load_gpr(buf, a, R10)?;
        let signed = matches!(cond, IntCond::Slt | IntCond::Sle | IntCond::Sgt | IntCond::Sge);
        if (bits == 64 || bits == 32) && at_opt(&const_u64, to_idx(bv)) == Some(0) && matches!(cond, IntCond::Eq | IntCond::Ne) {
            x64::test_rr(buf, bits == 64, ra, ra);
        } else if (bits == 64 || bits == 32)
            && let Some(imm) = at_opt(&const_u64, to_idx(bv)).and_then(imm32_of)
        {
            x64::alu_ri(buf, bits == 64, 7, ra, imm); // cmp ra, imm32
        } else if signed && bits < 32 {
            let rb = load_gpr(buf, bv, R11)?;
            match bits {
                8 => {
                    x64::movsx_b(buf, R10, ra);
                    x64::movsx_b(buf, R11, rb);
                }
                16 => {
                    x64::movsx_w(buf, R10, ra);
                    x64::movsx_w(buf, R11, rb);
                }
                _ => {
                    x64::mov_rr(buf, true, R10, ra);
                    x64::mov_rr(buf, true, R11, rb);
                }
            }
            x64::alu_rr(buf, true, 0x39, R10, R11);
        } else {
            let rb = load_gpr(buf, bv, R11)?;
            x64::alu_rr(buf, bits != 32, 0x39, ra, rb);
        }
        Ok(())
    };

    let emit_edge_x64 = |buf: &mut Vec<u8, Alloc<'a>>,
                         gpr_m: &mut Vec<(X64Loc, X64Loc), Alloc<'a>>,
                         xmm_m: &mut Vec<(X64Loc, X64Loc), Alloc<'a>>,
                         cw: &mut Vec<(X64Loc, u64), Alloc<'a>>,
                         tb: u32,
                         astart: usize,
                         alen: usize|
     -> Result<(), TierError> {
        let tp = view.params(Block(tb));
        gpr_m.clear();
        xmm_m.clear();
        cw.clear();
        for k in 0..alen {
            let dst = at_loc(&loc_of, tp.start + k);
            if dst == X64Loc::None {
                continue;
            }
            let sv = at_u32(view.extra, astart + k);
            let src = at_loc(&loc_of, to_idx(sv));
            match dst {
                X64Loc::Gpr(_) | X64Loc::GprSpill(_) => {
                    if src == X64Loc::None {
                        let cval = at_opt(&const_u64, to_idx(sv)).ok_or(TierError::Refused {
                            tier: TIER,
                            inst: Some(sv),
                            what: "missing const edge arg",
                        })?;
                        cw.push((dst, cval));
                    } else {
                        gpr_m.push((dst, src));
                    }
                }
                X64Loc::Xmm(_) | X64Loc::XmmSpill(_) | X64Loc::VecSpill(_) | X64Loc::Vec256Spill(_) | X64Loc::Vec512Spill(_) => {
                    if src == X64Loc::None {
                        return Err(TierError::Refused { tier: TIER, inst: Some(sv), what: "an x86-64 vector-register edge argument without its home" });
                    }
                    xmm_m.push((dst, src));
                }
                // The home's two words, in the one parallel move: a word may be the source of
                // another argument, as any slot may.
                X64Loc::WideSpill(d) => {
                    let X64Loc::WideSpill(s) = src else {
                        return Err(TierError::Refused { tier: TIER, inst: Some(sv), what: "an x86-64 i128 edge argument without its home" });
                    };
                    gpr_m.push((X64Loc::GprSpill(d), X64Loc::GprSpill(s)));
                    gpr_m.push((X64Loc::GprSpill(d + 1), X64Loc::GprSpill(s + 1)));
                }
                X64Loc::None => {}
            }
        }
        emit_parallel_x64_gpr(buf, gpr_m, spill_base);
        emit_parallel_x64_xmm(buf, xmm_m, spill_base, has_ymm);
        for &(dst, val) in cw.iter() {
            match dst {
                X64Loc::Gpr(r) => x64::mov_imm64(buf, r, val),
                X64Loc::GprSpill(s) => {
                    x64::mov_imm64(buf, R10, val);
                    x64::store_disp(buf, 8, R10, RSP, spill_off(spill_base, s));
                }
                _ => {}
            }
        }
        Ok(())
    };

    // Emit blocks in hot-first order (cold/trap blocks sunk; loop headers 16B-aligned with optimal NOPs)!
    for (order_idx, &b) in block_order.iter().enumerate() {
        let next_block = block_order.get(order_idx + 1).copied();
        if b != 0 && at_bool(&is_loop_header, b) {
            let rem = code.len() % 16;
            if rem != 0 {
                x64::emit_nops(&mut code, 16 - rem);
            }
        }
        set_at(&mut block_byte_off, b, code.len());
        let range = view.block(Block(u32_of(b)));
        if view.block_kind(Block(u32_of(b))).is_landing() {
            // The unwinder enters a landing block with the exception in rax (the personality's
            // `__builtin_eh_return_data_regno(0)` on x86-64) and rsp, rbp and the callee-saved
            // registers as they were at the call.
            let exc = view.params(Block(u32_of(b))).start;
            match at_loc(&loc_of, exc) {
                X64Loc::Gpr(r) if r != RAX => x64::mov_rr(&mut code, true, r, RAX),
                X64Loc::Gpr(_) | X64Loc::None => {}
                X64Loc::GprSpill(s) => x64::store_disp(&mut code, 8, RAX, RSP, spill_off(spill_base, s)),
                _ => return Err(TierError::Refused { tier: TIER, inst: Some(u32_of(exc)), what: "an x86-64 landing block's exception location" }),
            }
        }
        let mut inst = range.start;
        while inst < range.end {
            // A compound's member was written by the compound's definition (1b).
            if at_bool(&skip_emit, inst) || at_bool(&is_part, inst) {
                inst += 1;
                continue;
            }
            let op = view.op(inst);
            let ty = ty_at(view.tys, inst);
            let fp_ty = is_fp_ty(ty);
            let parts_held = parts.get(inst).is_some_and(|p| p.iter().any(|&v| v != u32::MAX && at_loc(&loc_of, to_idx(v)) != X64Loc::None));
            let vec_ty = is_x64_vec_ty(ty, has_avx2, has_avx512);
            let mask_ty = is_vec_mask_ty(ty);
            let bits = if ty == Ty::NONE || fp_ty.is_some() || vec_ty.is_some() || mask_ty.is_some() { 0 } else { ty.bits(64) };
            let loc = at_loc(&loc_of, inst);
            let has_side_effect = op.is_terminator()
                || matches!(
                    op,
                    Op::Call
                        | Op::CallIndirect
                        | Op::TargetIntrinsic
                        | Op::Load
                        | Op::Store
                        | Op::Memmove
                        | Op::Memcpy
                        | Op::Memset
                        | Op::AtomicLoad
                        | Op::AtomicStore
                        | Op::AtomicRmw
                        | Op::Cmpxchg
                        | Op::Fence
                        | Op::Trap
                        | Op::Udiv
                        | Op::Sdiv
                        | Op::Urem
                        | Op::Srem
                        | Op::Asm
                )
                || parts_held;
            if !has_side_effect && loc == X64Loc::None {
                inst += 1;
                continue;
            }

            // 128-bit SSE2 & 256-bit AVX2 vector lane-mask comparison (`Icmp` -> `<lanes x i1>`).
            if mask_ty.is_some() && op == Op::Icmp {
                let at = to_idx(at_u32(view.data, inst));
                let cond = IntCond::from_word(at_u32(view.extra, at)).ok_or(TierError::Refused {
                    tier: TIER,
                    inst: Some(u32_of(inst)),
                    what: "invalid x86-64 vec icmp cond",
                })?;
                let a_v = at_u32(view.extra, at + 1);
                let b_v = at_u32(view.extra, at + 2);
                let (vsize, _, vw) = is_x64_vec_ty(ty_at(view.tys, to_idx(a_v)), has_avx2, has_avx512).ok_or(
                    TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what: "non-vector x86-64 mask icmp" },
                )?;
                let l256 = vw == VecW::W256;
                let (vd, sp) = dst_vec(inst)?;
                let mut va = load_vec(&mut code, a_v, XMM14)?;
                let mut vb = load_vec(&mut code, b_v, XMM15)?;
                let unsigned = matches!(cond, IntCond::Ult | IntCond::Ule | IntCond::Ugt | IntCond::Uge);
                if unsigned {
                    // Both operands with each lane's sign bit flipped, so a signed `pcmpgt` gives the
                    // unsigned order: the left one in `xmm14`, the right one in `xmm15`. The
                    // destination is not written, for it is `xmm14` itself where it is spilled.
                    let sign_bit = 1u64 << ((8u32 << vsize) - 1);
                    if has_avx2 {
                        x64::mov_imm64(&mut code, R10, sign_bit);
                        x64::mov_gpr_to_xmm(&mut code, vsize == 3, XMM15, R10);
                        x64::avx2_vpbroadcast(&mut code, l256, vsize, XMM15, XMM15);
                    } else {
                        // `vector_refusal` holds no unsigned order of 64-bit lanes here.
                        let every = match vsize {
                            0 => 0x8080_8080u64,
                            1 => 0x8000_8000u64,
                            _ => 0x8000_0000u64,
                        };
                        x64::mov_imm64(&mut code, R10, every);
                        x64::mov_gpr_to_xmm(&mut code, false, XMM15, R10);
                        x64::pshufd(&mut code, XMM15, XMM15, 0x00);
                    }
                    let flip = |code: &mut Vec<u8, Alloc<'a>>, dst: XReg, by: XReg| match has_avx2 {
                        true => x64::avx_vec_int_bin_w(code, l256, 0xef, dst, dst, by),
                        false => x64::vec_int_bin(code, 0xef, dst, by),
                    };
                    if va != XMM14 {
                        match has_avx2 {
                            true => x64::vmovdqa_rr(&mut code, l256, XMM14, va),
                            false => x64::movdqa_rr(&mut code, XMM14, va),
                        }
                    }
                    flip(&mut code, XMM14, XMM15);
                    if vb == XMM15 {
                        // The right operand is spilled, so it needs a register to be loaded into: the
                        // left one waits in the red zone (the ASSUMPTION of `Op::Shuffle` below).
                        const RED: i32 = -32;
                        match has_avx2 {
                            true => x64::vmovdqu_store(&mut code, l256, XMM14, RSP, RED),
                            false => x64::movdqu_store(&mut code, XMM14, RSP, RED),
                        }
                        let loaded = load_vec(&mut code, b_v, XMM14)?;
                        flip(&mut code, XMM15, loaded);
                        match has_avx2 {
                            true => x64::vmovdqu_load(&mut code, l256, XMM14, RSP, RED),
                            false => x64::movdqu_load(&mut code, XMM14, RSP, RED),
                        }
                    } else {
                        flip(&mut code, XMM15, vb);
                    }
                    va = XMM14;
                    vb = XMM15;
                }
                let (is_eq, swap, invert) = match cond {
                    IntCond::Eq => (true, false, false),
                    IntCond::Ne => (true, false, true),
                    IntCond::Sgt | IntCond::Ugt => (false, false, false),
                    IntCond::Slt | IntCond::Ult => (false, true, false),
                    IntCond::Sle | IntCond::Ule => (false, false, true), // !(a > b)
                    IntCond::Sge | IntCond::Uge => (false, true, true),  // !(b > a)
                };
                let (lhs, rhs) = if swap { (vb, va) } else { (va, vb) };
                if has_avx2 {
                    if vsize == 3 {
                        x64::avx_vec_int_0f38(&mut code, l256, if is_eq { 0x29 } else { 0x37 }, vd, lhs, rhs);
                    } else {
                        let opc = if is_eq {
                            match vsize {
                                0 => 0x74,
                                1 => 0x75,
                                _ => 0x76,
                            }
                        } else {
                            match vsize {
                                0 => 0x64,
                                1 => 0x65,
                                _ => 0x66,
                            }
                        };
                        x64::avx_vec_int_bin_w(&mut code, l256, opc, vd, lhs, rhs);
                    }
                    if invert {
                        x64::avx_vec_int_bin_w(&mut code, l256, 0x76, XMM15, XMM15, XMM15); // all ones
                        x64::avx_vec_int_bin_w(&mut code, l256, 0xef, vd, vd, XMM15);
                    }
                } else {
                    // The left operand is overwritten, in whichever scratch register the right one
                    // is not (a swapped order has `a`, from `xmm14`, on the right).
                    let made = if rhs == XMM14 { XMM15 } else { XMM14 };
                    if lhs != made {
                        x64::movdqa_rr(&mut code, made, lhs);
                    }
                    match (is_eq, vsize) {
                        (true, 0) => x64::vec_int_bin(&mut code, 0x74, made, rhs),
                        (true, 1) => x64::vec_int_bin(&mut code, 0x75, made, rhs),
                        (true, _) => x64::vec_int_bin(&mut code, 0x76, made, rhs),
                        (false, 0) => x64::vec_int_bin(&mut code, 0x64, made, rhs),
                        (false, 1) => x64::vec_int_bin(&mut code, 0x65, made, rhs),
                        (false, 2) => x64::vec_int_bin(&mut code, 0x66, made, rhs),
                        (false, _) => x64::sse_0f38(&mut code, 0x37, made, rhs), // pcmpgtq (SSE4.2)
                    }
                    let other = if made == XMM14 { XMM15 } else { XMM14 };
                    if is_eq && vsize == 3 {
                        // 64-bit lanes are equal where both their halves are.
                        x64::pshufd(&mut code, other, made, 0xb1);
                        x64::vec_int_bin(&mut code, 0xdb, made, other);
                    }
                    if invert {
                        x64::vec_int_bin(&mut code, 0x76, other, other);
                        x64::vec_int_bin(&mut code, 0xef, made, other);
                    }
                    if vd != made {
                        x64::movdqa_rr(&mut code, vd, made);
                    }
                }
                store_vec_spill(&mut code, vd, sp);
                inst += 1;
                continue;
            }

            // An instruction of LIR's x86-64 table (blaze-lir x86_target.rs; check_x64_subset held its
            // operands to the row's signature).
            if op == Op::TargetIntrinsic
                && let Some(row) = x86_target::named(view.intrinsic_name(IntrinsicId(at_u32(view.extra, to_idx(at_u32(view.data, inst))))))
            {
                use x86_target::Form;
                let arg = |k: usize| at_u32(view.extra, to_idx(at_u32(view.data, inst)) + 2 + k);
                let acts = matches!(row.form, Form::Bare | Form::At(_) | Form::Clock | Form::ClockAux | Form::Random(..));
                if !acts && loc == X64Loc::None {
                    inst += 1;
                    continue;
                }
                let imm = |k: usize| -> Result<u8, TierError> {
                    let value = at_opt(&const_u64, to_idx(arg(k)));
                    value.map(|v| v.to_le_bytes()[0]).ok_or(TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what: "an x86-64 instruction's immediate that is not a constant" })
                };
                match row.form {
                    Form::One | Form::OneImm | Form::OneImmStored => {
                        let (vd, sp) = dst_vec(inst)?;
                        let va = load_vec(&mut code, arg(0), XMM15)?;
                        match row.form {
                            Form::OneImmStored => x64::target_rr(&mut code, row, va, 0, vd),
                            _ => x64::target_rr(&mut code, row, vd, 0, va),
                        }
                        if row.takes_imm() {
                            code.push(imm(1)?);
                        }
                        store_vec_spill(&mut code, vd, sp);
                    }
                    Form::Two | Form::TwoImm => {
                        let (vd, sp) = dst_vec(inst)?;
                        let va = load_vec(&mut code, arg(0), XMM14)?;
                        let mut vb = load_vec(&mut code, arg(1), XMM15)?;
                        if vb == vd && va != vd {
                            x64::movdqa_rr(&mut code, XMM15, vb);
                            vb = XMM15;
                        }
                        if va != vd {
                            x64::movdqa_rr(&mut code, vd, va);
                        }
                        x64::target_rr(&mut code, row, vd, 0, vb);
                        if row.takes_imm() {
                            code.push(imm(2)?);
                        }
                        store_vec_spill(&mut code, vd, sp);
                    }
                    Form::TwoXmm0 => {
                        // The third operand is `xmm0` itself: whatever lives there waits in the
                        // red zone (the ASSUMPTION of `Op::Shuffle` below) while it runs.
                        const RED: i32 = -16;
                        let (vd, sp) = dst_vec(inst)?;
                        let va = load_vec(&mut code, arg(0), XMM14)?;
                        if va != XMM14 {
                            x64::movdqa_rr(&mut code, XMM14, va);
                        }
                        let vb = load_vec(&mut code, arg(1), XMM15)?;
                        if vb != XMM15 {
                            x64::movdqa_rr(&mut code, XMM15, vb);
                        }
                        x64::movdqu_store(&mut code, 0, RSP, RED);
                        let vk = load_vec(&mut code, arg(2), 0)?;
                        if vk != 0 {
                            x64::movdqa_rr(&mut code, 0, vk);
                        }
                        x64::target_rr(&mut code, row, XMM14, 0, XMM15);
                        x64::movdqu_load(&mut code, 0, RSP, RED);
                        if vd != XMM14 {
                            x64::movdqa_rr(&mut code, vd, XMM14);
                        }
                        store_vec_spill(&mut code, vd, sp);
                    }
                    Form::TwoApart | Form::TwoImmApart => {
                        let (vd, sp) = dst_vec(inst)?;
                        let va = load_vec(&mut code, arg(0), XMM14)?;
                        let vb = load_vec(&mut code, arg(1), XMM15)?;
                        x64::target_rr(&mut code, row, vd, va, vb);
                        if row.takes_imm() {
                            code.push(imm(2)?);
                        }
                        store_vec_spill(&mut code, vd, sp);
                    }
                    Form::ToInt(_) => {
                        let va = load_vec(&mut code, arg(0), XMM14)?;
                        x64::target_rr(&mut code, row, R10, 0, va);
                        put_gpr(&mut code, u32_of(inst), R10)?;
                    }
                    Form::TestZero | Form::TestCarry => {
                        let va = load_vec(&mut code, arg(0), XMM14)?;
                        let vb = load_vec(&mut code, arg(1), XMM15)?;
                        x64::target_rr(&mut code, row, va, 0, vb);
                        x64::setcc_zext(&mut code, if row.form == Form::TestZero { Cc::E } else { Cc::B }, R10);
                        put_gpr(&mut code, u32_of(inst), R10)?;
                    }
                    Form::Ints(..) => {
                        // Through `r10` and `r11`, so a byte operand is one of a REX register.
                        for (k, r) in [(0, R10), (1, R11)] {
                            let from = load_gpr(&mut code, arg(k), r)?;
                            if from != r {
                                x64::mov_rr(&mut code, true, r, from);
                            }
                        }
                        x64::target_rr(&mut code, row, R10, 0, R11);
                        put_gpr(&mut code, u32_of(inst), R10)?;
                    }
                    Form::IntsApart(_) | Form::IntsApartSwapped(_) => {
                        let ra = load_gpr(&mut code, arg(0), R10)?;
                        let rb = load_gpr(&mut code, arg(1), R11)?;
                        let (apart, rm) = if matches!(row.form, Form::IntsApart(_)) { (ra, rb) } else { (rb, ra) };
                        x64::target_rr(&mut code, row, R10, apart, rm);
                        put_gpr(&mut code, u32_of(inst), R10)?;
                    }
                    Form::Bare => code.extend_from_slice(&[0x0f, 0xae, row.opcode]),
                    Form::At(digit) => {
                        let base = load_gpr(&mut code, arg(0), R11)?;
                        x64::target_mem(&mut code, row, digit, base);
                    }
                    Form::Clock | Form::ClockAux => {
                        // edx:eax, and `rdtscp`'s ecx, each saved around it but the result's own.
                        // The pointer is read before any push moves `rsp`.
                        let aux = row.form == Form::ClockAux;
                        if aux {
                            let to = load_gpr(&mut code, arg(0), R11)?;
                            if to != R11 {
                                x64::mov_rr(&mut code, true, R11, to);
                            }
                        }
                        let saved: &[XReg] = if aux { &[RAX, RDX, RCX] } else { &[RAX, RDX] };
                        for &r in saved {
                            x64::push_r64(&mut code, r);
                        }
                        code.extend_from_slice(if aux { &[0x0f, 0x01, 0xf9] } else { &[0x0f, 0x31] });
                        if aux {
                            x64::store_disp(&mut code, 4, RCX, R11, 0);
                        }
                        x64::shift_ri(&mut code, true, 4, RDX, 32);
                        x64::alu_rr(&mut code, true, 0x09, RDX, RAX);
                        x64::mov_rr(&mut code, true, R10, RDX);
                        for &r in saved.iter().rev() {
                            x64::pop_r64(&mut code, r);
                        }
                        put_gpr(&mut code, u32_of(inst), R10)?;
                    }
                    Form::Random(random_bits, digit) => {
                        // `rdrand r10` / `rdseed r10`: CF says whether it is random, 0 if not.
                        let to = load_gpr(&mut code, arg(0), R11)?;
                        x64::target_rr(&mut code, row, digit, 0, R10);
                        x64::store_disp(&mut code, random_bits / 8, R10, to, 0);
                        x64::setcc_zext(&mut code, Cc::B, R10);
                        put_gpr(&mut code, u32_of(inst), R10)?;
                    }
                }
                inst += 1;
                continue;
            }

            // 128-bit SSE2, 256-bit AVX2 (`ymm`), and 512-bit AVX-512 (`zmm`, 256B/iter!) vector fast path!
            // A call's vector result is placed with the call.
            let is_call = matches!(op, Op::Call | Op::CallIndirect | Op::Invoke | Op::InvokeIndirect);
            if let (Some((vsize, vfp, vw)), false) = (vec_ty, is_call) {
                let l256 = vw == VecW::W256;
                let l512 = vw == VecW::W512;
                match op {
                    Op::Param => {}
                    Op::Sext | Op::Bitcast => {
                        // A compare's mask as the type it compared, or a vector as another of
                        // its width (check_x64_subset): a copy.
                        let (vd, sp) = dst_vec(inst)?;
                        let vs = load_vec(&mut code, at_u32(view.data, inst), XMM15)?;
                        if vs != vd {
                            if has_avx2 {
                                x64::vmovdqa_rr(&mut code, l256, vd, vs);
                            } else {
                                x64::movdqa_rr(&mut code, vd, vs);
                            }
                        }
                        store_vec_spill(&mut code, vd, sp);
                    }
                    Op::Uninit => {
                        let (vd, sp) = dst_vec(inst)?;
                        if l512 {
                            x64::avx512_int_bin(&mut code, false, 0xef, vd, vd, vd);
                        } else if has_avx2 {
                            x64::avx_vec_int_bin_w(&mut code, l256, 0xef, vd, vd, vd);
                        } else {
                            x64::vec_int_bin(&mut code, 0xef, vd, vd);
                        }
                        store_vec_spill(&mut code, vd, sp);
                    }
                    Op::Freeze => {
                        let (vd, sp) = dst_vec(inst)?;
                        let vs = load_vec(&mut code, at_u32(view.data, inst), XMM14)?;
                        if vd != vs {
                            if l512 {
                                x64::avx512_int_bin(&mut code, false, 0xeb, vd, vs, vs);
                            } else if has_avx2 {
                                x64::vmovdqa_rr(&mut code, l256, vd, vs);
                            } else {
                                x64::movdqa_rr(&mut code, vd, vs);
                            }
                        }
                        store_vec_spill(&mut code, vd, sp);
                    }
                    Op::Splat => {
                        let (vd, sp) = dst_vec(inst)?;
                        let src_v = at_u32(view.data, inst);
                        if !vfp && at_opt(&const_u64, to_idx(src_v)) == Some(0) {
                            if l512 {
                                x64::avx512_int_bin(&mut code, false, 0xef, vd, vd, vd);
                            } else if has_avx2 {
                                x64::avx_vec_int_bin_w(&mut code, l256, 0xef, vd, vd, vd);
                            } else {
                                x64::vec_int_bin(&mut code, 0xef, vd, vd);
                            }
                        } else if has_avx2 {
                            if vfp {
                                let vs = load_xmm(&mut code, src_v, vsize == 3, XMM14)?;
                                x64::avx2_vpbroadcast(&mut code, l256, vsize, vd, vs);
                            } else {
                                let rs = load_gpr(&mut code, src_v, R10)?;
                                x64::mov_gpr_to_xmm(&mut code, vsize == 3, vd, rs);
                                x64::avx2_vpbroadcast(&mut code, l256, vsize, vd, vd);
                            }
                        } else if vfp {
                            let vs = load_xmm(&mut code, src_v, vsize == 3, XMM14)?;
                            if vd != vs {
                                x64::movdqa_rr(&mut code, vd, vs);
                            }
                            if vsize == 3 {
                                x64::punpcklqdq(&mut code, vd, vd);
                            } else {
                                x64::pshufd(&mut code, vd, vd, 0x00);
                            }
                        } else {
                            let rs = load_gpr(&mut code, src_v, R10)?;
                            if vsize == 3 {
                                x64::mov_gpr_to_xmm(&mut code, true, vd, rs);
                                x64::punpcklqdq(&mut code, vd, vd);
                            } else if vsize == 2 {
                                x64::mov_gpr_to_xmm(&mut code, false, vd, rs);
                                x64::pshufd(&mut code, vd, vd, 0x00);
                            } else if vsize == 1 {
                                x64::movzx_w(&mut code, R10, rs);
                                x64::mov_rr(&mut code, false, R11, R10);
                                x64::shift_ri(&mut code, false, 4, R11, 16);
                                x64::alu_rr(&mut code, false, 0x09, R10, R11);
                                x64::mov_gpr_to_xmm(&mut code, false, vd, R10);
                                x64::pshufd(&mut code, vd, vd, 0x00);
                            } else {
                                x64::movzx_b(&mut code, R10, rs);
                                x64::imul_rri(&mut code, false, R10, R10, 0x0101_0101i32);
                                x64::mov_gpr_to_xmm(&mut code, false, vd, R10);
                                x64::pshufd(&mut code, vd, vd, 0x00);
                            }
                        }
                        store_vec_spill(&mut code, vd, sp);
                    }
                    Op::Load => {
                        let (vd, sp) = dst_vec(inst)?;
                        let emit_vld = |buf: &mut Vec<u8, Alloc<'a>>, base: XReg, off: i32| {
                            if l512 {
                                x64::avx512_vmovdqu64_load(buf, vd, base, off);
                            } else if has_avx2 {
                                x64::vmovdqu_load(buf, l256, vd, base, off);
                            } else {
                                x64::movdqu_load(buf, vd, base, off);
                            }
                        };
                        match at_fusion(&fusion, inst) {
                            X64Fusion::MemRspOff { off } => emit_vld(&mut code, RSP, off),
                            X64Fusion::MemBaseOff { base, off, .. } => {
                                let rb = load_gpr(&mut code, base, R11)?;
                                emit_vld(&mut code, rb, off);
                            }
                            _ => {
                                let at = to_idx(at_u32(view.data, inst));
                                let rb = load_gpr(&mut code, at_u32(view.extra, at), R11)?;
                                let off = at_u32(view.extra, at + 1).cast_signed();
                                emit_vld(&mut code, rb, off);
                            }
                        }
                        store_vec_spill(&mut code, vd, sp);
                    }
                    Op::UaddSat | Op::UsubSat | Op::SaddSat | Op::SsubSat | Op::Smin | Op::Smax | Op::Umin | Op::Umax | Op::Fdiv
                        if !has_avx2 || !matches!(op, Op::Smin | Op::Smax | Op::Umin | Op::Umax) =>
                    {
                        // One SSE2 instruction over bytes or words (`vector_refusal` holds no other
                        // width), or a float division.
                        let at = to_idx(at_u32(view.data, inst));
                        let (vd, sp) = dst_vec(inst)?;
                        let va = load_vec(&mut code, at_u32(view.extra, at), XMM14)?;
                        let mut vb = load_vec(&mut code, at_u32(view.extra, at + 1), XMM15)?;
                        if vb == vd && va != vd {
                            x64::movdqa_rr(&mut code, XMM15, vb);
                            vb = XMM15;
                        }
                        if va != vd {
                            x64::movdqa_rr(&mut code, vd, va);
                        }
                        let word = vsize == 1;
                        match op {
                            Op::UaddSat => x64::vec_int_bin(&mut code, if word { 0xdd } else { 0xdc }, vd, vb),
                            Op::UsubSat => x64::vec_int_bin(&mut code, if word { 0xd9 } else { 0xd8 }, vd, vb),
                            Op::SaddSat => x64::vec_int_bin(&mut code, if word { 0xed } else { 0xec }, vd, vb),
                            Op::SsubSat => x64::vec_int_bin(&mut code, if word { 0xe9 } else { 0xe8 }, vd, vb),
                            Op::Smin => x64::vec_int_bin(&mut code, 0xea, vd, vb),
                            Op::Smax => x64::vec_int_bin(&mut code, 0xee, vd, vb),
                            Op::Umin => x64::vec_int_bin(&mut code, 0xda, vd, vb),
                            Op::Umax => x64::vec_int_bin(&mut code, 0xde, vd, vb),
                            _ => x64::vec_fp_bin(&mut code, vsize == 3, 0x5e, vd, vb),
                        }
                        store_vec_spill(&mut code, vd, sp);
                    }
                    Op::Mul if vsize == 2 && !has_avx2 => {
                        // SSE2 multiplies the even 32-bit lanes to 64 bits (`pmuludq`), so the even
                        // and the odd ones apart; the low half of each product is the lane. The
                        // even products wait in the red zone (the ASSUMPTION of `Op::Shuffle`).
                        const RED: i32 = -16;
                        let at = to_idx(at_u32(view.data, inst));
                        let (a_v, b_v) = (at_u32(view.extra, at), at_u32(view.extra, at + 1));
                        let (vd, sp) = dst_vec(inst)?;
                        let va = load_vec(&mut code, a_v, XMM14)?;
                        let vb = load_vec(&mut code, b_v, XMM15)?;
                        if va != XMM14 {
                            x64::movdqa_rr(&mut code, XMM14, va);
                        }
                        x64::vec_int_bin(&mut code, 0xf4, XMM14, vb);
                        x64::movdqu_store(&mut code, XMM14, RSP, RED);
                        x64::pshufd(&mut code, XMM15, vb, 0xf5);
                        let va = load_vec(&mut code, a_v, XMM14)?;
                        x64::pshufd(&mut code, XMM14, va, 0xf5);
                        x64::vec_int_bin(&mut code, 0xf4, XMM14, XMM15);
                        x64::movdqu_load(&mut code, XMM15, RSP, RED);
                        x64::pshufd(&mut code, XMM15, XMM15, 0x08);
                        x64::pshufd(&mut code, XMM14, XMM14, 0x08);
                        x64::vec_int_bin(&mut code, 0x62, XMM15, XMM14); // punpckldq
                        x64::movdqa_rr(&mut code, vd, XMM15);
                        store_vec_spill(&mut code, vd, sp);
                    }
                    Op::Neg | Op::Not | Op::Fneg | Op::Fabs | Op::Sqrt | Op::SitoFp => {
                        let (vd, sp) = dst_vec(inst)?;
                        let vs = load_vec(&mut code, at_u32(view.data, inst), XMM14)?;
                        let double = vsize == 3;
                        match op {
                            Op::Sqrt => x64::vec_fp_bin(&mut code, double, 0x51, vd, vs),
                            Op::SitoFp => x64::vec_fp_bin(&mut code, false, 0x5b, vd, vs), // cvtdq2ps
                            Op::Neg => {
                                x64::vec_int_bin(&mut code, 0xef, XMM15, XMM15);
                                x64::vec_int_bin(&mut code, [0xf8, 0xf9, 0xfa, 0xfb].get(to_idx(vsize)).copied().unwrap_or(0xfb), XMM15, vs);
                                x64::movdqa_rr(&mut code, vd, XMM15);
                            }
                            Op::Not => {
                                x64::vec_int_bin(&mut code, 0x76, XMM15, XMM15);
                                x64::vec_int_bin(&mut code, 0xef, XMM15, vs);
                                x64::movdqa_rr(&mut code, vd, XMM15);
                            }
                            _ => {
                                // Each lane's sign bit flipped, or cleared.
                                let sign = if double { 1u64 << 63 } else { 1 << 31 };
                                x64::mov_imm64(&mut code, R10, if op == Op::Fneg { sign } else { sign - 1 });
                                x64::mov_gpr_to_xmm(&mut code, double, XMM15, R10);
                                if double {
                                    x64::punpcklqdq(&mut code, XMM15, XMM15);
                                } else {
                                    x64::pshufd(&mut code, XMM15, XMM15, 0x00);
                                }
                                x64::vec_int_bin(&mut code, if op == Op::Fneg { 0xef } else { 0xdb }, XMM15, vs);
                                x64::movdqa_rr(&mut code, vd, XMM15);
                            }
                        }
                        store_vec_spill(&mut code, vd, sp);
                    }
                    Op::Vconst => {
                        let (vd, sp) = dst_vec(inst)?;
                        let at = to_idx(at_u32(view.data, inst));
                        let half = |k: usize| u64::from(at_u32(view.extra, at + k)) | (u64::from(at_u32(view.extra, at + k + 1)) << 32);
                        for (k, xmm) in [(0, vd), (2, XMM15)] {
                            x64::mov_imm64(&mut code, R10, half(k));
                            x64::mov_gpr_to_xmm(&mut code, true, xmm, R10);
                        }
                        x64::punpcklqdq(&mut code, vd, XMM15);
                        store_vec_spill(&mut code, vd, sp);
                    }
                    Op::Insert => {
                        // Through the red zone (the ASSUMPTION of `Op::Shuffle`).
                        const RED: i32 = -16;
                        let at = to_idx(at_u32(view.data, inst));
                        let (vec_v, value, lane) = (at_u32(view.extra, at), at_u32(view.extra, at + 1), at_u32(view.extra, at + 2));
                        let (vd, sp) = dst_vec(inst)?;
                        let va = load_vec(&mut code, vec_v, XMM14)?;
                        x64::movdqu_store(&mut code, va, RSP, RED);
                        let to = RED + i32_of(lane << vsize);
                        if vfp {
                            let vs = load_xmm(&mut code, value, vsize == 3, XMM15)?;
                            x64::store_fp_disp(&mut code, vsize == 3, vs, RSP, to);
                        } else {
                            let rs = load_gpr(&mut code, value, R10)?;
                            x64::store_disp(&mut code, 1 << vsize, rs, RSP, to);
                        }
                        x64::movdqu_load(&mut code, vd, RSP, RED);
                        store_vec_spill(&mut code, vd, sp);
                    }
                    Op::Add | Op::Sub | Op::Mul | Op::And | Op::Or | Op::Xor => {
                        let at = to_idx(at_u32(view.data, inst));
                        let (vd, sp) = dst_vec(inst)?;
                        let va = load_vec(&mut code, at_u32(view.extra, at), XMM14)?;
                        let vb = load_vec(&mut code, at_u32(view.extra, at + 1), XMM15)?;
                        if op == Op::Mul && vsize == 2 {
                            x64::avx_vec_int_0f38(&mut code, l256, 0x40, vd, va, vb); // vpmulld
                        } else {
                            let opc = match op {
                                Op::Add => match vsize {
                                    0 => 0xfc,
                                    1 => 0xfd,
                                    2 => 0xfe,
                                    _ => 0xd4,
                                },
                                Op::Sub => match vsize {
                                    0 => 0xf8,
                                    1 => 0xf9,
                                    2 => 0xfa,
                                    _ => 0xfb,
                                },
                                Op::Mul => 0xd5, // pmullw
                                Op::And => 0xdb,
                                Op::Or => 0xeb,
                                Op::Xor => 0xef,
                                _ => {
                                    return Err(TierError::Refused {
                                        tier: TIER,
                                        inst: Some(u32_of(inst)),
                                        what: "unsupported x86-64 vector int op",
                                    });
                                }
                            };
                            if l512 {
                                let w64 = matches!(op, Op::Add | Op::Sub) && vsize == 3;
                                x64::avx512_int_bin(&mut code, w64, opc, vd, va, vb);
                            } else if has_avx2 {
                                x64::avx_vec_int_bin_w(&mut code, l256, opc, vd, va, vb);
                            } else if vd == vb && vd != va {
                                x64::movdqa_rr(&mut code, XMM15, vb);
                                x64::movdqa_rr(&mut code, vd, va);
                                x64::vec_int_bin(&mut code, opc, vd, XMM15);
                            } else {
                                if vd != va {
                                    x64::movdqa_rr(&mut code, vd, va);
                                }
                                x64::vec_int_bin(&mut code, opc, vd, vb);
                            }
                        }
                        store_vec_spill(&mut code, vd, sp);
                    }
                    Op::Shl | Op::Lshr | Op::Ashr => {
                        // Each lane of `a` shifted by `n`'s matching lane, the count taken modulo
                        // the lane's width (LIR's `arith::binary`), so every form below masks it.
                        let at = to_idx(at_u32(view.data, inst));
                        let (a_v, n_v) = (at_u32(view.extra, at), at_u32(view.extra, at + 1));
                        let lane_bits = 8u32 << vsize;
                        let count_mask = u64::from(lane_bits - 1);
                        // One count for every lane, known when built: a splat of a constant, or
                        // the `and` of two (portable-simd's `wrap_bitshift` masks its count so).
                        let const_splat = |v: u32| -> Option<u64> {
                            let i = to_idx(v);
                            if view.op(i) == Op::Splat { at_opt(&const_u64, to_idx(at_u32(view.data, i))) } else { None }
                        };
                        let n_i = to_idx(n_v);
                        let splat_count = match view.op(n_i) {
                            Op::Splat => const_splat(n_v),
                            Op::And => {
                                let nat = to_idx(at_u32(view.data, n_i));
                                const_splat(at_u32(view.extra, nat)).zip(const_splat(at_u32(view.extra, nat + 1))).map(|(x, y)| x & y)
                            }
                            _ => None,
                        }
                        .map(|k| k & count_mask);
                        // `shl`/`shr`/`sar`'s `/ext`, which the SSE2 and AVX2 immediate forms share
                        // as `6`/`2`/`4`.
                        let (gpr_ext, vec_ext) = match op {
                            Op::Shl => (4u8, 6u8),
                            Op::Lshr => (5, 2),
                            _ => (7, 4),
                        };
                        let (vd, sp) = dst_vec(inst)?;
                        // `psra` has no 64-bit lanes before AVX-512, and no lane form has bytes.
                        let imm_form = vsize >= 1 && !(op == Op::Ashr && vsize == 3);
                        let var_form = has_avx2 && (vsize == 2 || (vsize == 3 && op != Op::Ashr));
                        if let (Some(k), true) = (splat_count, imm_form) {
                            let opc = 0x70 + u8_of(u64::from(vsize));
                            let va = load_vec(&mut code, a_v, XMM15)?;
                            if has_avx2 {
                                x64::avx_vec_shift_imm(&mut code, l256, opc, vec_ext, vd, va, u8_of(k));
                            } else {
                                if vd != va {
                                    x64::movdqa_rr(&mut code, vd, va);
                                }
                                x64::vec_shift_imm(&mut code, opc, vec_ext, vd, u8_of(k));
                            }
                        } else if var_form {
                            // `vpsllv`/`vpsrlv`/`vpsrav` of the counts masked to the lane's width.
                            x64::mov_imm64(&mut code, R10, count_mask);
                            x64::mov_gpr_to_xmm(&mut code, vsize == 3, XMM15, R10);
                            x64::avx2_vpbroadcast(&mut code, l256, vsize, XMM15, XMM15);
                            let vn = load_vec(&mut code, n_v, XMM14)?;
                            x64::avx_vec_int_bin_w(&mut code, l256, 0xdb, XMM15, vn, XMM15); // vpand
                            let va = load_vec(&mut code, a_v, XMM14)?;
                            let opc = match op {
                                Op::Shl => 0x47,
                                Op::Lshr => 0x45,
                                _ => 0x46,
                            };
                            x64::avx2_shift_var(&mut code, l256, vsize == 3, opc, vd, va, XMM15);
                        } else {
                            // Lane by lane through the red zone: `a` and `n` stored below `rsp`,
                            // `rcx` pushed (the count goes in `cl`), each lane loaded into `r10`
                            // (sign-extended for `sar`), shifted by its count masked to the
                            // lane's width, stored, and the result loaded back.
                            //
                            // ASSUMPTION: the bytes below `rsp` used here (at most 8 + 3 * 32 =
                            // 104) are within the SysV x86-64 red zone (System V AMD64 ABI 3.2.2:
                            // 128 bytes below `rsp` that signal and interrupt handlers leave
                            // alone). The only `rsp` move between the stores and the last load is
                            // the `push rcx`, which writes the 8 bytes directly below the old
                            // `rsp`, above every region used; this function's own frame is all at
                            // or above `rsp` (as for `Op::Shuffle`).
                            let n_bytes: i32 = if l256 { 32 } else { 16 };
                            let lane_bytes = 1u8 << vsize;
                            let lanes = n_bytes / i32::from(lane_bytes);
                            // Offsets from `rsp` before the push.
                            let red_a = -8 - n_bytes;
                            let red_n = red_a - n_bytes;
                            let red_out = red_n - n_bytes;
                            let store_whole = |buf: &mut Vec<u8, Alloc<'a>>, r: XReg, off: i32| {
                                if has_avx2 {
                                    x64::vmovdqu_store(buf, l256, r, RSP, off);
                                } else {
                                    x64::movdqu_store(buf, r, RSP, off);
                                }
                            };
                            let va = load_vec(&mut code, a_v, XMM15)?;
                            store_whole(&mut code, va, red_a);
                            let vn = load_vec(&mut code, n_v, XMM15)?;
                            store_whole(&mut code, vn, red_n);
                            x64::push_r64(&mut code, RCX);
                            for lane in 0..lanes {
                                // `+ 8`: `rsp` is 8 lower after the push.
                                let off = lane * i32::from(lane_bytes) + 8;
                                x64::load_disp(&mut code, lane_bytes, R10, RSP, red_a + off);
                                if op == Op::Ashr {
                                    match vsize {
                                        0 => x64::movsx_b(&mut code, R10, R10),
                                        1 => x64::movsx_w(&mut code, R10, R10),
                                        2 => x64::movsxd(&mut code, R10, R10),
                                        _ => {}
                                    }
                                }
                                x64::load_disp(&mut code, lane_bytes, RCX, RSP, red_n + off);
                                x64::alu_ri(&mut code, false, 4, RCX, i32_of(lane_bits - 1)); // and ecx, bits - 1
                                x64::shift_cl(&mut code, true, gpr_ext, R10);
                                x64::store_disp(&mut code, lane_bytes, R10, RSP, red_out + off);
                            }
                            x64::pop_r64(&mut code, RCX);
                            if has_avx2 {
                                x64::vmovdqu_load(&mut code, l256, vd, RSP, red_out);
                            } else {
                                x64::movdqu_load(&mut code, vd, RSP, red_out);
                            }
                        }
                        store_vec_spill(&mut code, vd, sp);
                    }
                    Op::Smin | Op::Smax | Op::Umin | Op::Umax => {
                        let at = to_idx(at_u32(view.data, inst));
                        let (vd, sp) = dst_vec(inst)?;
                        let va = load_vec(&mut code, at_u32(view.extra, at), XMM14)?;
                        let vb = load_vec(&mut code, at_u32(view.extra, at + 1), XMM15)?;
                        match (op, vsize) {
                            (Op::Smin, 2) => x64::vpminsd(&mut code, l256, vd, va, vb),
                            (Op::Smax, 2) => x64::vpmaxsd(&mut code, l256, vd, va, vb),
                            (Op::Umin, 2) => x64::vpminud(&mut code, l256, vd, va, vb),
                            (Op::Umax, 2) => x64::vpmaxud(&mut code, l256, vd, va, vb),
                            (Op::Smin, 0) => x64::avx_vec_int_0f38(&mut code, l256, 0x38, vd, va, vb),
                            (Op::Smax, 0) => x64::avx_vec_int_0f38(&mut code, l256, 0x3c, vd, va, vb),
                            (Op::Umin, 0) => x64::avx_vec_int_bin_w(&mut code, l256, 0xda, vd, va, vb),
                            (Op::Umax, 0) => x64::avx_vec_int_bin_w(&mut code, l256, 0xde, vd, va, vb),
                            (Op::Smin, 1) => x64::avx_vec_int_bin_w(&mut code, l256, 0xea, vd, va, vb),
                            (Op::Smax, 1) => x64::avx_vec_int_bin_w(&mut code, l256, 0xee, vd, va, vb),
                            (Op::Umin, 1) => x64::avx_vec_int_0f38(&mut code, l256, 0x3a, vd, va, vb),
                            (Op::Umax, 1) => x64::avx_vec_int_0f38(&mut code, l256, 0x3e, vd, va, vb),
                            _ => {
                                return Err(TierError::Refused {
                                    tier: TIER,
                                    inst: Some(u32_of(inst)),
                                    what: "unsupported x86-64 vector min/max width",
                                });
                            }
                        }
                        store_vec_spill(&mut code, vd, sp);
                    }
                    Op::Select => {
                        let at = to_idx(at_u32(view.data, inst));
                        let (cv, tv, fv) = (at_u32(view.extra, at), at_u32(view.extra, at + 1), at_u32(view.extra, at + 2));
                        let (vd, sp) = dst_vec(inst)?;
                        let fvi = to_idx(fv);
                        let is_zero_splat = view.op(fvi) == Op::Splat
                            && at_opt(&const_u64, to_idx(at_u32(view.data, fvi))) == Some(0);
                        if is_zero_splat {
                            let vm = load_vec(&mut code, cv, XMM14)?;
                            let vt = load_vec(&mut code, tv, XMM15)?;
                            if has_avx2 {
                                x64::avx_vec_int_bin_w(&mut code, l256, 0xdb, vd, vt, vm); // vpand
                            } else if vd == vm && vd != vt {
                                x64::vec_int_bin(&mut code, 0xdb, vd, vt);
                            } else {
                                if vd != vt {
                                    x64::movdqa_rr(&mut code, vd, vt);
                                }
                                x64::vec_int_bin(&mut code, 0xdb, vd, vm);
                            }
                        } else if has_avx2 {
                            let vm = load_vec(&mut code, cv, XMM14)?;
                            let vt = load_vec(&mut code, tv, XMM15)?;
                            let vf = match at_loc(&loc_of, fvi) {
                                X64Loc::Xmm(r) => r,
                                _ => {
                                    let dst_f = if vd != vm && vd != vt { vd } else { XMM14 };
                                    load_vec(&mut code, fv, dst_f)?
                                }
                            };
                            x64::avx2_vpblendvb(&mut code, l256, vd, vf, vt, vm);
                        } else {
                            let vm = load_vec(&mut code, cv, XMM14)?;
                            let vt = load_vec(&mut code, tv, XMM15)?;
                            let vf = match at_loc(&loc_of, fvi) {
                                X64Loc::Xmm(r) => r,
                                _ => load_vec(&mut code, fv, vd)?,
                            };
                            x64::movdqa_rr(&mut code, XMM14, vm);
                            x64::vec_int_bin(&mut code, 0xdf, XMM14, vf); // pandn XMM14 = (~mask) & vf
                            x64::movdqa_rr(&mut code, XMM15, vt);
                            x64::vec_int_bin(&mut code, 0xdb, XMM15, vm); // pand XMM15 = vt & mask
                            x64::movdqa_rr(&mut code, vd, XMM15);
                            x64::vec_int_bin(&mut code, 0xeb, vd, XMM14); // por
                        }
                        store_vec_spill(&mut code, vd, sp);
                    }
                    Op::Fadd | Op::Fsub | Op::Fmul | Op::Fma | Op::Fmuladd => {
                        let at = to_idx(at_u32(view.data, inst));
                        let (vd, sp) = dst_vec(inst)?;
                        let double = vsize == 3;
                        let fma_ops = match (op, at_fusion(&fusion, inst)) {
                            (Op::Fma | Op::Fmuladd, _) if has_fma => {
                                Some((at_u32(view.extra, at), at_u32(view.extra, at + 1), at_u32(view.extra, at + 2)))
                            }
                            (Op::Fadd, X64Fusion::Fma { a, b, acc }) => Some((a, b, acc)),
                            _ => None,
                        };
                        if let Some((a_v, b_v, c_v)) = fma_ops {
                            let emit_vfmadd231 = |buf: &mut Vec<u8, Alloc<'a>>, dst: XReg, s1: XReg, s2: XReg| {
                                match (l256, double) {
                                    (false, false) => x64::vfmadd231ps_xmm(buf, dst, s1, s2),
                                    (false, true) => x64::vfmadd231pd_xmm(buf, dst, s1, s2),
                                    (true, false) => x64::vfmadd231ps_ymm(buf, dst, s1, s2),
                                    (true, true) => x64::vfmadd231pd_ymm(buf, dst, s1, s2),
                                }
                            };
                            let loc_a = at_loc(&loc_of, to_idx(a_v));
                            let loc_b = at_loc(&loc_of, to_idx(b_v));
                            let loc_c = at_loc(&loc_of, to_idx(c_v));
                            let b_spill = match loc_b {
                                X64Loc::VecSpill(sb) | X64Loc::Vec256Spill(sb) => Some(sb),
                                _ => None,
                            };
                            if let (Some(sb), true) = (b_spill, sp.is_some() && !matches!(loc_a, X64Loc::Xmm(_)) && !matches!(loc_c, X64Loc::Xmm(_))) {
                                let vc = load_vec(&mut code, c_v, XMM14)?;
                                if vc != vd {
                                    x64::vmovdqa_rr(&mut code, l256, vd, vc);
                                }
                                let va = load_vec(&mut code, a_v, XMM15)?;
                                x64::fma3_vfmadd231_mem_w(&mut code, l256, double, true, vd, va, RSP, spill_off(spill_base, sb));
                            } else {
                                let va = load_vec(&mut code, a_v, XMM14)?;
                                let vb = load_vec(&mut code, b_v, XMM15)?;
                                let vc = match loc_c {
                                    X64Loc::Xmm(r) => r,
                                    _ => {
                                        let dst_c = if vd != va && vd != vb { vd } else if va != XMM14 && vb != XMM14 { XMM14 } else { XMM15 };
                                        load_vec(&mut code, c_v, dst_c)?
                                    }
                                };
                                if vd == vc {
                                    emit_vfmadd231(&mut code, vd, va, vb);
                                } else if vd == va {
                                    x64::fma3_vfmadd213_w(&mut code, l256, double, true, vd, vb, vc);
                                } else if vd == vb {
                                    x64::fma3_vfmadd213_w(&mut code, l256, double, true, vd, va, vc);
                                } else {
                                    if has_avx2 {
                                        x64::vmovdqa_rr(&mut code, l256, vd, vc);
                                    } else {
                                        x64::movdqa_rr(&mut code, vd, vc);
                                    }
                                    emit_vfmadd231(&mut code, vd, va, vb);
                                }
                            }
                        } else if op == Op::Fmuladd {
                            let va = load_vec(&mut code, at_u32(view.extra, at), XMM14)?;
                            let vb = load_vec(&mut code, at_u32(view.extra, at + 1), XMM15)?;
                            let c_v = at_u32(view.extra, at + 2);
                            if has_avx2 {
                                x64::avx_vec_fp_bin_w(&mut code, l256, double, 0x59, XMM14, va, vb);
                                let vc = load_vec(&mut code, c_v, XMM15)?;
                                x64::avx_vec_fp_bin_w(&mut code, l256, double, 0x58, vd, XMM14, vc);
                            } else {
                                if va != XMM14 {
                                    x64::movdqa_rr(&mut code, XMM14, va);
                                }
                                x64::vec_fp_bin(&mut code, double, 0x59, XMM14, vb);
                                let vc = load_vec(&mut code, c_v, XMM15)?;
                                x64::vec_fp_bin(&mut code, double, 0x58, XMM14, vc);
                                if vd != XMM14 {
                                    x64::movdqa_rr(&mut code, vd, XMM14);
                                }
                            }
                        } else {
                            let va = load_vec(&mut code, at_u32(view.extra, at), XMM14)?;
                            let vb = load_vec(&mut code, at_u32(view.extra, at + 1), XMM15)?;
                            let opc = match op {
                                Op::Fadd => 0x58u8,
                                Op::Fmul => 0x59,
                                Op::Fsub => 0x5c,
                                _ => {
                                    return Err(TierError::Refused {
                                        tier: TIER,
                                        inst: Some(u32_of(inst)),
                                        what: "unsupported x86-64 vector fp op",
                                    });
                                }
                            };
                            if has_avx2 {
                                x64::avx_vec_fp_bin_w(&mut code, l256, double, opc, vd, va, vb);
                            } else if vd == vb && vd != va {
                                x64::movdqa_rr(&mut code, XMM15, vb);
                                x64::movdqa_rr(&mut code, vd, va);
                                x64::vec_fp_bin(&mut code, double, opc, vd, XMM15);
                            } else {
                                if vd != va {
                                    x64::movdqa_rr(&mut code, vd, va);
                                }
                                x64::vec_fp_bin(&mut code, double, opc, vd, vb);
                            }
                        }
                        store_vec_spill(&mut code, vd, sp);
                    }
                    Op::TargetIntrinsic => {
                        let at = to_idx(at_u32(view.data, inst));
                        let name = view.intrinsic_name(IntrinsicId(at_u32(view.extra, at)));
                        let (vd, sp) = dst_vec(inst)?;
                        if name == b"blaze.neon.tbl16" {
                            let tbl_v = at_u32(view.extra, at + 2);
                            let idx_v = at_u32(view.extra, at + 3);
                            // NEON `tbl16` zeroes any lane with `idx >= 16`; x86 `vpshufb` zeroes when bit 7 is set
                            // (`idx >= 128`) and masks low 4 bits otherwise. Saturating-adding `0x70` (`112`) maps:
                            // - `0..=15`    -> `0x70..=0x7f` (bit 7 = 0, low nibble unchanged -> `tbl[idx]`)
                            // - `16..=127`  -> `0x80..=0xef` (bit 7 = 1 -> `0`)
                            // - `128..=255` -> `0xf0..=0xff` (bit 7 = 1 -> `0`)
                            x64::mov_imm64(&mut code, R10, 0x70);
                            x64::mov_gpr_to_xmm(&mut code, false, XMM15, R10);
                            x64::avx2_vpbroadcast(&mut code, false, 0, XMM15, XMM15);
                            let vi = load_vec(&mut code, idx_v, XMM14)?;
                            x64::avx_vec_int_bin_w(&mut code, false, 0xdc, XMM15, vi, XMM15); // vpaddusb
                            let vt = load_vec(&mut code, tbl_v, XMM14)?;
                            x64::vpshufb_xmm(&mut code, vd, vt, XMM15);
                        } else if name == b"blaze.neon.sdot" || name == b"blaze.neon.udot" {
                            let acc_v = at_u32(view.extra, at + 2);
                            let a_v = at_u32(view.extra, at + 3);
                            let b_v = at_u32(view.extra, at + 4);
                            let signed = name == b"blaze.neon.sdot";
                            let va = load_vec(&mut code, a_v, XMM14)?;
                            if signed {
                                x64::vpmovsxbw_ymm(&mut code, XMM14, va);
                            } else {
                                x64::vpmovzxbw_ymm(&mut code, XMM14, va);
                            }
                            let vb = load_vec(&mut code, b_v, XMM15)?;
                            if signed {
                                x64::vpmovsxbw_ymm(&mut code, XMM15, vb);
                            } else {
                                x64::vpmovzxbw_ymm(&mut code, XMM15, vb);
                            }
                            // Exact 16-bit -> 32-bit pairwise multiply-add (ZERO 16-bit saturation overflow even
                            // for `(-128)*(-128)` in `sdot` or `255*255` in `udot`!), then horizontal pairwise add.
                            x64::vpmaddwd_ymm(&mut code, XMM14, XMM14, XMM15);
                            x64::avx2_vextracti128(&mut code, XMM15, XMM14, 1);
                            x64::vphaddd_xmm(&mut code, XMM14, XMM14, XMM15);
                            let vc = load_vec(&mut code, acc_v, XMM15)?;
                            x64::avx_vec_int_bin_w(&mut code, false, 0xfe, vd, vc, XMM14); // vpaddd
                        } else {
                            return Err(TierError::Refused {
                                tier: TIER,
                                inst: Some(u32_of(inst)),
                                what: "unsupported x86-64 vector target_intrinsic",
                            });
                        }
                        store_vec_spill(&mut code, vd, sp);
                    }
                    Op::Shuffle => {
                        // A 128-bit shuffle by a constant mask (check_x64_subset: both operands
                        // and the result 128-bit, one lane type). SSE2 has no general byte
                        // permute (`pshufb` is SSSE3), so the lanes are gathered through memory:
                        // `a` then `b` stored at `[rsp - 32]`, each result lane copied through
                        // `r10` to `[rsp - 48]`, the result loaded from there.
                        //
                        // ASSUMPTION: the 48 bytes below `rsp` are the SysV x86-64 red zone
                        // (System V AMD64 ABI 3.2.2: 128 bytes below `rsp` that signal and
                        // interrupt handlers leave alone). Nothing between the stores and the
                        // load calls, pushes or moves `rsp`, and this function's own frame
                        // (spills, saved registers) is all at or above `rsp`.
                        const RED_A: i32 = -32;
                        const RED_OUT: i32 = -48;
                        let at = to_idx(at_u32(view.data, inst));
                        let a_v = at_u32(view.extra, at);
                        let b_v = at_u32(view.extra, at + 1);
                        let lanes = to_idx(at_u32(view.extra, at + 2));
                        let lane_bytes = 1u8 << vsize;
                        let va = load_vec(&mut code, a_v, XMM15)?;
                        x64::movdqu_store(&mut code, va, RSP, RED_A);
                        let vb = load_vec(&mut code, b_v, XMM15)?;
                        x64::movdqu_store(&mut code, vb, RSP, RED_A + 16);
                        for lane in 0..lanes {
                            let from = at_u32(view.extra, at + 3 + lane);
                            let from_off = RED_A + i32_of(from).wrapping_mul(i32::from(lane_bytes));
                            let to_off = RED_OUT + i32_of(lane).wrapping_mul(i32::from(lane_bytes));
                            x64::load_disp(&mut code, lane_bytes, R10, RSP, from_off);
                            x64::store_disp(&mut code, lane_bytes, R10, RSP, to_off);
                        }
                        let (vd, sp) = dst_vec(inst)?;
                        x64::movdqu_load(&mut code, vd, RSP, RED_OUT);
                        store_vec_spill(&mut code, vd, sp);
                    }
                    _ => {
                        return Err(TierError::Refused {
                            tier: TIER,
                            inst: Some(u32_of(inst)),
                            what: "unsupported x86-64 vector op",
                        });
                    }
                }
                inst += 1;
                continue;
            }
            if op == Op::Store {
                let at = to_idx(at_u32(view.data, inst));
                let st_ty = ty_at(view.tys, to_idx(at_u32(view.extra, at)));
                if let Some((_, _, vw)) = is_x64_vec_ty(st_ty, has_avx2, has_avx512) {
                    let vs = load_vec(&mut code, at_u32(view.extra, at), XMM14)?;
                    let emit_vst = |buf: &mut Vec<u8, Alloc<'a>>, base: XReg, off: i32| {
                        match vw {
                            VecW::W512 => x64::avx512_vmovdqu64_store(buf, vs, base, off),
                            VecW::W256 => x64::vmovdqu_store(buf, true, vs, base, off),
                            VecW::W128 => {
                                if has_avx2 {
                                    x64::vmovdqu_store(buf, false, vs, base, off);
                                } else {
                                    x64::movdqu_store(buf, vs, base, off);
                                }
                            }
                        }
                    };
                    match at_fusion(&fusion, inst) {
                        X64Fusion::MemRspOff { off } => emit_vst(&mut code, RSP, off),
                        X64Fusion::MemBaseOff { base, off, .. } => {
                            let rb = load_gpr(&mut code, base, R11)?;
                            emit_vst(&mut code, rb, off);
                        }
                        _ => {
                            let rb = load_gpr(&mut code, at_u32(view.extra, at + 1), R11)?;
                            let off = at_u32(view.extra, at + 2).cast_signed();
                            emit_vst(&mut code, rb, off);
                        }
                    }
                    inst += 1;
                    continue;
                }
            }
            if op == Op::Extract {
                let at = to_idx(at_u32(view.data, inst));
                let vec_v = at_u32(view.extra, at);
                let lane = at_u32(view.extra, at + 1);
                let (vsize, vfp, vw) = is_x64_vec_ty(ty_at(view.tys, to_idx(vec_v)), has_avx2, has_avx512).ok_or(
                    TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what: "non-vector x86-64 extract" },
                )?;
                let lanes_per_128 = 16u32 >> vsize;
                let chunk128 = lane / lanes_per_128;
                let lane128 = lane % lanes_per_128;
                // Load source vector using `XMM15` so `dst_xmm`'s `XMM14` spill scratch never collides.
                let vs = load_vec(&mut code, vec_v, XMM15)?;
                let src128 = match vw {
                    VecW::W128 => vs,
                    VecW::W256 => {
                        if chunk128 == 0 {
                            vs
                        } else {
                            x64::avx2_vextracti128(&mut code, XMM15, vs, 1);
                            XMM15
                        }
                    }
                    VecW::W512 => {
                        let chunk256 = chunk128 / 2;
                        let sub128 = chunk128 % 2;
                        if chunk256 == 1 {
                            x64::avx512_vextracti64x4(&mut code, XMM15, vs, 1);
                            if sub128 == 1 {
                                x64::avx2_vextracti128(&mut code, XMM15, XMM15, 1);
                            }
                            XMM15
                        } else if sub128 == 1 {
                            x64::avx2_vextracti128(&mut code, XMM15, vs, 1);
                            XMM15
                        } else {
                            vs
                        }
                    }
                };
                if vfp {
                    let double = vsize == 3;
                    let (vd, sp) = dst_xmm(inst)?;
                    if double {
                        if lane128 == 0 {
                            if vd != src128 {
                                x64::movdqa_rr(&mut code, vd, src128);
                            }
                        } else {
                            // `0xEE`: duplicate upper 64 bits (dwords 2,3) into lower 64 bits.
                            x64::pshufd(&mut code, vd, src128, 0xee);
                        }
                    } else if lane128 == 0 {
                        if vd != src128 {
                            x64::movdqa_rr(&mut code, vd, src128);
                        }
                    } else {
                        x64::pshufd(&mut code, vd, src128, u8_of(lane128));
                    }
                    if let Some(s) = sp {
                        x64::store_fp_disp(&mut code, double, vd, RSP, spill_off(spill_base, s));
                    }
                } else {
                    let (rd, sp) = dst_gpr(inst)?;
                    match vsize {
                        3 => {
                            let xmm_src = if lane128 == 0 {
                                src128
                            } else {
                                x64::pshufd(&mut code, XMM14, src128, 0xee);
                                XMM14
                            };
                            x64::mov_xmm_to_gpr(&mut code, true, rd, xmm_src);
                        }
                        2 => {
                            let xmm_src = if lane128 == 0 {
                                src128
                            } else {
                                x64::pshufd(&mut code, XMM14, src128, u8_of(lane128));
                                XMM14
                            };
                            x64::mov_xmm_to_gpr(&mut code, false, rd, xmm_src);
                        }
                        1 => {
                            let dword = lane128 / 2;
                            let xmm_src = if dword == 0 {
                                src128
                            } else {
                                x64::pshufd(&mut code, XMM14, src128, u8_of(dword));
                                XMM14
                            };
                            x64::mov_xmm_to_gpr(&mut code, false, rd, xmm_src);
                            if lane128 % 2 == 1 {
                                x64::shift_ri(&mut code, false, 5, rd, 16);
                            } else {
                                x64::movzx_w(&mut code, rd, rd);
                            }
                        }
                        _ => {
                            let dword = lane128 / 4;
                            let byte_in_dword = lane128 % 4;
                            let xmm_src = if dword == 0 {
                                src128
                            } else {
                                x64::pshufd(&mut code, XMM14, src128, u8_of(dword));
                                XMM14
                            };
                            x64::mov_xmm_to_gpr(&mut code, false, rd, xmm_src);
                            if byte_in_dword > 0 {
                                x64::shift_ri(&mut code, false, 5, rd, u8_of(byte_in_dword * 8));
                            }
                            if byte_in_dword < 3 {
                                x64::movzx_b(&mut code, rd, rd);
                            }
                        }
                    }
                    if let Some(s) = sp {
                        x64::store_disp(&mut code, 8, rd, RSP, spill_off(spill_base, s));
                    }
                }
                inst += 1;
                continue;
            }
            if matches!(op, Op::ReduceAdd | Op::ReduceAnd | Op::ReduceOr | Op::ReduceXor | Op::ReduceUmax | Op::ReduceFadd) {
                if op == Op::ReduceFadd {
                    let at = to_idx(at_u32(view.data, inst));
                    let start_v = at_u32(view.extra, at);
                    let vec_v = at_u32(view.extra, at + 1);
                    let (vsize, _, vw) = is_x64_vec_ty(ty_at(view.tys, to_idx(vec_v)), has_avx2, has_avx512).ok_or(
                        TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what: "non-vector x86-64 reduce_fadd" },
                    )?;
                    let l256 = vw == VecW::W256;
                    let double = vsize == 3;
                    let (vd, sp) = dst_xmm(inst)?;
                    let vs = load_vec(&mut code, vec_v, XMM14)?;
                    let vstart = load_xmm(&mut code, start_v, double, XMM15)?;
                    if l256 {
                        x64::avx2_vextracti128(&mut code, XMM15, vs, 1);
                        x64::avx_vec_fp_bin_w(&mut code, false, double, 0x58, XMM14, vs, XMM15);
                    } else {
                        x64::movdqa_rr(&mut code, XMM14, vs);
                    }
                    if double {
                        x64::pshufd(&mut code, XMM15, XMM14, 0x4e); // swap high/low 64b
                        x64::fp_bin(&mut code, true, 0x58, XMM14, XMM15);
                    } else {
                        x64::pshufd(&mut code, XMM15, XMM14, 0x4e);
                        x64::vec_fp_bin(&mut code, false, 0x58, XMM14, XMM15);
                        x64::pshufd(&mut code, XMM15, XMM14, 0xb1);
                        x64::fp_bin(&mut code, false, 0x58, XMM14, XMM15);
                    }
                    if vd != vstart {
                        x64::movfp_rr(&mut code, double, vd, vstart);
                    }
                    x64::fp_bin(&mut code, double, 0x58, vd, XMM14);
                    if let Some(s) = sp {
                        x64::store_fp_disp(&mut code, double, vd, RSP, spill_off(spill_base, s));
                    }
                } else {
                    let vec_v = at_u32(view.data, inst);
                    let (vsize, _, vw) = is_x64_vec_ty(ty_at(view.tys, to_idx(vec_v)), has_avx2, has_avx512).ok_or(
                        TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what: "non-vector x86-64 reduce" },
                    )?;
                    let (rd, sp) = dst_gpr(inst)?;
                    let vs = load_vec(&mut code, vec_v, XMM14)?;
                    let opc = match op {
                        Op::ReduceAdd => match vsize {
                            0 => 0xfc,
                            1 => 0xfd,
                            2 => 0xfe,
                            _ => 0xd4,
                        },
                        Op::ReduceXor => 0xef,
                        Op::ReduceOr => 0xeb,
                        Op::ReduceAnd => 0xdb,
                        Op::ReduceUmax => 0xde,
                        _ => {
                            return Err(TierError::Refused {
                                tier: TIER,
                                inst: Some(u32_of(inst)),
                                what: "unsupported x86-64 reduce op",
                            });
                        }
                    };
                    match vw {
                        VecW::W512 => {
                            // 512b -> 256b -> 128b horizontal AVX-512 reduction!
                            x64::avx512_vextracti64x4(&mut code, XMM15, vs, 1);
                            x64::avx_vec_int_bin_w(&mut code, true, opc, XMM14, vs, XMM15);
                            x64::avx2_vextracti128(&mut code, XMM15, XMM14, 1);
                            x64::avx_vec_int_bin_w(&mut code, false, opc, XMM14, XMM14, XMM15);
                        }
                        VecW::W256 => {
                            x64::avx2_vextracti128(&mut code, XMM15, vs, 1);
                            x64::avx_vec_int_bin_w(&mut code, false, opc, XMM14, vs, XMM15);
                        }
                        VecW::W128 => {
                            x64::movdqa_rr(&mut code, XMM14, vs);
                        }
                    }
                    let elem_bytes = 1u8 << vsize;
                    let mut step = 8u8;
                    while step >= elem_bytes {
                        x64::movdqa_rr(&mut code, XMM15, XMM14);
                        x64::psrldq(&mut code, XMM15, step);
                        x64::vec_int_bin(&mut code, opc, XMM14, XMM15);
                        step >>= 1;
                    }
                    x64::mov_xmm_to_gpr(&mut code, vsize == 3, rd, XMM14);
                    if vsize < 2 {
                        narrow_x64(&mut code, rd, 8 << vsize);
                    }
                    if let Some(s) = sp {
                        x64::store_disp(&mut code, 8, rd, RSP, spill_off(spill_base, s));
                    }
                }
                inst += 1;
                continue;
            }

            // 128-bit integers, each in its spill home (`WideSpill`, check_x64_wide): moved as two
            // words through r10 and r11, compared as a pair.
            let wide_home = |v: u32| match at_loc(&loc_of, to_idx(v)) {
                X64Loc::WideSpill(s) => Ok(spill_off(spill_base, s)),
                _ => Err(TierError::Refused { tier: TIER, inst: Some(v), what: "an x86-64 i128 without its home" }),
            };
            let wide_icmp_here = op == Op::Icmp && wide_icmp(inst);
            let wide_store = op == Op::Store && is_wide(ty_at(view.tys, to_idx(at_u32(view.extra, to_idx(at_u32(view.data, inst))))));
            let wide_trunc = op == Op::Trunc && is_wide(ty_at(view.tys, to_idx(at_u32(view.data, inst))));
            if (is_wide(ty) && !matches!(op, Op::Call | Op::CallIndirect | Op::Invoke | Op::InvokeIndirect)) || wide_icmp_here || wide_store || wide_trunc {
                // A 128-bit value nothing reads has no home, and its load nothing to do.
                if is_wide(ty) && loc == X64Loc::None {
                    inst += 1;
                    continue;
                }
                match op {
                    Op::Param | Op::Uninit => {}
                    Op::Iconst | Op::IconstWide => {
                        let home = wide_home(u32_of(inst))?;
                        let (lo, hi) = match op {
                            // A narrow constant word, sign-extended (blaze-lir builder `iconst`).
                            Op::Iconst => {
                                let w = i64::from(at_u32(view.data, inst).cast_signed());
                                (w.cast_unsigned(), (w >> 63).cast_unsigned())
                            }
                            _ => {
                                let at = to_idx(at_u32(view.data, inst));
                                let word = |k: usize| u64::from(at_u32(view.extra, at + k));
                                (word(0) | (word(1) << 32), word(2) | (word(3) << 32))
                            }
                        };
                        x64::mov_imm64(&mut code, R10, lo);
                        x64::store_disp(&mut code, 8, R10, RSP, home);
                        x64::mov_imm64(&mut code, R10, hi);
                        x64::store_disp(&mut code, 8, R10, RSP, home + 8);
                    }
                    Op::Load => {
                        let at = to_idx(at_u32(view.data, inst));
                        let (ptr, off) = (at_u32(view.extra, at), at_u32(view.extra, at + 1).cast_signed());
                        let home = wide_home(u32_of(inst))?;
                        let rp = load_gpr(&mut code, ptr, R11)?;
                        x64::load_disp(&mut code, 8, R10, rp, off);
                        x64::store_disp(&mut code, 8, R10, RSP, home);
                        x64::load_disp(&mut code, 8, R10, rp, off + 8);
                        x64::store_disp(&mut code, 8, R10, RSP, home + 8);
                    }
                    Op::Store => {
                        let at = to_idx(at_u32(view.data, inst));
                        let (val, ptr, off) = (at_u32(view.extra, at), at_u32(view.extra, at + 1), at_u32(view.extra, at + 2).cast_signed());
                        let home = wide_home(val)?;
                        let rp = load_gpr(&mut code, ptr, R11)?;
                        x64::load_disp(&mut code, 8, R10, RSP, home);
                        x64::store_disp(&mut code, 8, R10, rp, off);
                        x64::load_disp(&mut code, 8, R10, RSP, home + 8);
                        x64::store_disp(&mut code, 8, R10, rp, off + 8);
                    }
                    Op::Icmp => {
                        // eq/ne: (a.lo ^ b.lo) | (a.hi ^ b.hi); an order: cmp of the low words,
                        // sbb of the high words, whose CF (unsigned) and SF != OF (signed) say
                        // `a < b`; `>` and `<=` swap the operands.
                        let at = to_idx(at_u32(view.data, inst));
                        let cond = IntCond::from_word(at_u32(view.extra, at))
                            .ok_or(TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what: "invalid x86-64 icmp cond" })?;
                        let (a, bv) = (at_u32(view.extra, at + 1), at_u32(view.extra, at + 2));
                        let (ha, hb) = (wide_home(a)?, wide_home(bv)?);
                        let (rd, sp) = dst_gpr(inst)?;
                        let (x, y, cc) = match cond {
                            IntCond::Eq => (ha, hb, Cc::E),
                            IntCond::Ne => (ha, hb, Cc::Ne),
                            IntCond::Ult => (ha, hb, Cc::B),
                            IntCond::Uge => (ha, hb, Cc::Ae),
                            IntCond::Ugt => (hb, ha, Cc::B),
                            IntCond::Ule => (hb, ha, Cc::Ae),
                            IntCond::Slt => (ha, hb, Cc::L),
                            IntCond::Sge => (ha, hb, Cc::Ge),
                            IntCond::Sgt => (hb, ha, Cc::L),
                            IntCond::Sle => (hb, ha, Cc::Ge),
                        };
                        x64::load_disp(&mut code, 8, R10, RSP, x);
                        x64::load_disp(&mut code, 8, R11, RSP, x + 8);
                        match cond {
                            IntCond::Eq | IntCond::Ne => {
                                x64::alu_rm(&mut code, 0x33, R10, RSP, y);
                                x64::alu_rm(&mut code, 0x33, R11, RSP, y + 8);
                                x64::alu_rr(&mut code, true, 0x09, R10, R11);
                            }
                            _ => {
                                x64::alu_rm(&mut code, 0x3B, R10, RSP, y);
                                x64::alu_rm(&mut code, 0x1B, R11, RSP, y + 8);
                            }
                        }
                        x64::setcc_zext(&mut code, cc, rd);
                        if let Some(s) = sp {
                            x64::store_disp(&mut code, 8, rd, RSP, spill_off(spill_base, s));
                        }
                    }
                    Op::Zext | Op::Sext => {
                        // A narrow value (held zero-extended) as the low word; the high word 0,
                        // or its sign.
                        let home = wide_home(u32_of(inst))?;
                        let src = at_u32(view.data, inst);
                        let sbits = ty_at(view.tys, to_idx(src)).bits(64);
                        let r = load_gpr(&mut code, src, R10)?;
                        if r != R10 {
                            x64::mov_rr(&mut code, true, R10, r);
                        }
                        if op == Op::Sext {
                            match sbits {
                                1 => x64::neg_r(&mut code, true, R10), // held as 0 or 1
                                8 => x64::movsx_b(&mut code, R10, R10),
                                16 => x64::movsx_w(&mut code, R10, R10),
                                32 => x64::movsxd(&mut code, R10, R10),
                                _ => {}
                            }
                            x64::mov_rr(&mut code, true, R11, R10);
                            x64::shift_ri(&mut code, true, 7, R11, 63);
                        } else {
                            x64::mov_imm64(&mut code, R11, 0);
                        }
                        x64::store_disp(&mut code, 8, R10, RSP, home);
                        x64::store_disp(&mut code, 8, R11, RSP, home + 8);
                    }
                    Op::Trunc => {
                        // The low word, narrowed.
                        let home = wide_home(at_u32(view.data, inst))?;
                        let (rd, sp) = dst_gpr(inst)?;
                        x64::load_disp(&mut code, 8, rd, RSP, home);
                        narrow_x64(&mut code, rd, bits);
                        if let Some(s) = sp {
                            x64::store_disp(&mut code, 8, rd, RSP, spill_off(spill_base, s));
                        }
                    }
                    Op::Add | Op::Sub | Op::And | Op::Or | Op::Xor => {
                        // Word by word; a sum carries and a difference borrows into the high
                        // word (`adc` / `sbb` of the flags the low word's operation left).
                        let at = to_idx(at_u32(view.data, inst));
                        let (ha, hb, home) = (wide_home(at_u32(view.extra, at))?, wide_home(at_u32(view.extra, at + 1))?, wide_home(u32_of(inst))?);
                        let (lo_op, hi_op) = match op {
                            Op::Add => (0x03, 0x13),
                            Op::Sub => (0x2B, 0x1B),
                            Op::And => (0x23, 0x23),
                            Op::Or => (0x0B, 0x0B),
                            _ => (0x33, 0x33),
                        };
                        x64::load_disp(&mut code, 8, R10, RSP, ha);
                        x64::alu_rm(&mut code, lo_op, R10, RSP, hb);
                        x64::load_disp(&mut code, 8, R11, RSP, ha + 8);
                        x64::alu_rm(&mut code, hi_op, R11, RSP, hb + 8);
                        x64::store_disp(&mut code, 8, R10, RSP, home);
                        x64::store_disp(&mut code, 8, R11, RSP, home + 8);
                    }
                    Op::Mul => {
                        // a.lo * b.lo in full (`mul`: rdx:rax), then the cross words added to
                        // the high word; rax and rdx saved across (the homes 16 bytes further).
                        let at = to_idx(at_u32(view.data, inst));
                        let (ha, hb, home) = (wide_home(at_u32(view.extra, at))?, wide_home(at_u32(view.extra, at + 1))?, wide_home(u32_of(inst))?);
                        x64::push_r64(&mut code, RAX);
                        x64::push_r64(&mut code, RDX);
                        let (ha, hb) = (ha + 16, hb + 16);
                        x64::load_disp(&mut code, 8, RAX, RSP, ha);
                        x64::load_disp(&mut code, 8, R11, RSP, hb);
                        x64::mul_r64(&mut code, R11);
                        x64::mov_rr(&mut code, true, R10, RAX);
                        x64::mov_rr(&mut code, true, R11, RDX);
                        for (x, y) in [(ha, hb + 8), (ha + 8, hb)] {
                            x64::load_disp(&mut code, 8, RAX, RSP, x);
                            x64::load_disp(&mut code, 8, RDX, RSP, y);
                            x64::imul_rr(&mut code, true, RAX, RDX);
                            x64::alu_rr(&mut code, true, 0x01, R11, RAX);
                        }
                        x64::pop_r64(&mut code, RDX);
                        x64::pop_r64(&mut code, RAX);
                        x64::store_disp(&mut code, 8, R10, RSP, home);
                        x64::store_disp(&mut code, 8, R11, RSP, home + 8);
                    }
                    Op::Shl | Op::Lshr | Op::Ashr => {
                        // `shld`/`shrd` by cl (mod 64), then a whole word over when bit 6 of the
                        // amount is set; rcx saved across (the homes 8 bytes further).
                        let at = to_idx(at_u32(view.data, inst));
                        let (ha, hn, home) = (wide_home(at_u32(view.extra, at))?, wide_home(at_u32(view.extra, at + 1))?, wide_home(u32_of(inst))?);
                        x64::push_r64(&mut code, RCX);
                        x64::load_disp(&mut code, 8, RCX, RSP, hn + 8);
                        x64::load_disp(&mut code, 8, R10, RSP, ha + 8);
                        x64::load_disp(&mut code, 8, R11, RSP, ha + 16);
                        match op {
                            Op::Shl => {
                                x64::shxd_cl(&mut code, true, R11, R10);
                                x64::shift_cl(&mut code, true, 4, R10);
                            }
                            _ => {
                                x64::shxd_cl(&mut code, false, R10, R11);
                                x64::shift_cl(&mut code, true, if op == Op::Lshr { 5 } else { 7 }, R11);
                            }
                        }
                        x64::test_ri(&mut code, false, RCX, 64);
                        let small = x64::jcc_rel32(&mut code, Cc::E);
                        match op {
                            Op::Shl => {
                                x64::mov_rr(&mut code, true, R11, R10);
                                x64::mov_imm64(&mut code, R10, 0);
                            }
                            Op::Lshr => {
                                x64::mov_rr(&mut code, true, R10, R11);
                                x64::mov_imm64(&mut code, R11, 0);
                            }
                            _ => {
                                x64::mov_rr(&mut code, true, R10, R11);
                                x64::shift_ri(&mut code, true, 7, R11, 63);
                            }
                        }
                        let here = code.len();
                        patch_rel32(&mut code, small, here);
                        x64::pop_r64(&mut code, RCX);
                        x64::store_disp(&mut code, 8, R10, RSP, home);
                        x64::store_disp(&mut code, 8, R11, RSP, home + 8);
                    }
                    Op::Select => {
                        // One home's two words, by the condition (held 0 or 1), into this one.
                        let at = to_idx(at_u32(view.data, inst));
                        let (c, t, f) = (at_u32(view.extra, at), at_u32(view.extra, at + 1), at_u32(view.extra, at + 2));
                        let (ht, hf, home) = (wide_home(t)?, wide_home(f)?, wide_home(u32_of(inst))?);
                        let rc = load_gpr(&mut code, c, R10)?;
                        x64::test_rr(&mut code, false, rc, rc);
                        let other = x64::jcc_rel32(&mut code, Cc::E);
                        x64::load_disp(&mut code, 8, R10, RSP, ht);
                        x64::load_disp(&mut code, 8, R11, RSP, ht + 8);
                        let done = x64::jmp_rel32(&mut code);
                        let here = code.len();
                        patch_rel32(&mut code, other, here);
                        x64::load_disp(&mut code, 8, R10, RSP, hf);
                        x64::load_disp(&mut code, 8, R11, RSP, hf + 8);
                        let here = code.len();
                        patch_rel32(&mut code, done, here);
                        x64::store_disp(&mut code, 8, R10, RSP, home);
                        x64::store_disp(&mut code, 8, R11, RSP, home + 8);
                    }
                    Op::Neg | Op::Not | Op::Bswap => {
                        // neg: the low word negated (CF: it was not zero), the borrow into the
                        // high (`adc 0`, then negated); not: both words; bswap: each word's bytes
                        // reversed and the words swapped.
                        let (ha, home) = (wide_home(at_u32(view.data, inst))?, wide_home(u32_of(inst))?);
                        x64::load_disp(&mut code, 8, R10, RSP, ha);
                        x64::load_disp(&mut code, 8, R11, RSP, ha + 8);
                        match op {
                            Op::Neg => {
                                x64::neg_r(&mut code, true, R10);
                                x64::alu_ri(&mut code, true, 2, R11, 0);
                                x64::neg_r(&mut code, true, R11);
                            }
                            Op::Not => {
                                x64::not_r(&mut code, true, R10);
                                x64::not_r(&mut code, true, R11);
                            }
                            _ => {
                                x64::bswap(&mut code, true, R10);
                                x64::bswap(&mut code, true, R11);
                                x64::store_disp(&mut code, 8, R11, RSP, home);
                                x64::store_disp(&mut code, 8, R10, RSP, home + 8);
                                inst += 1;
                                continue;
                            }
                        }
                        x64::store_disp(&mut code, 8, R10, RSP, home);
                        x64::store_disp(&mut code, 8, R11, RSP, home + 8);
                    }
                    Op::Popcnt | Op::Clz | Op::Ctz => {
                        // The count of both words, in the low word of the home: `popcnt`s added;
                        // `lzcnt`/`tzcnt` of the word looked at first, and where that is zero (CF)
                        // the other's plus 64.
                        let (ha, home) = (wide_home(at_u32(view.data, inst))?, wide_home(u32_of(inst))?);
                        let (first, second) = if op == Op::Clz { (ha + 8, ha) } else { (ha, ha + 8) };
                        x64::load_disp(&mut code, 8, R10, RSP, first);
                        x64::load_disp(&mut code, 8, R11, RSP, second);
                        if op == Op::Popcnt {
                            x64::popcnt(&mut code, true, R10, R10);
                            x64::popcnt(&mut code, true, R11, R11);
                            x64::alu_rr(&mut code, true, 0x01, R10, R11);
                        } else {
                            let count = if op == Op::Clz { x64::lzcnt } else { x64::tzcnt };
                            count(&mut code, true, R11, R11);
                            x64::alu_ri(&mut code, true, 0, R11, 64);
                            count(&mut code, true, R10, R10);
                            let found = x64::jcc_rel32(&mut code, Cc::Ae);
                            x64::mov_rr(&mut code, true, R10, R11);
                            let here = code.len();
                            patch_rel32(&mut code, found, here);
                        }
                        x64::mov_imm64(&mut code, R11, 0);
                        x64::store_disp(&mut code, 8, R10, RSP, home);
                        x64::store_disp(&mut code, 8, R11, RSP, home + 8);
                    }
                    Op::Bitrev => {
                        // Each word's bits reversed and the words swapped; both are read before
                        // either is written (the homes may be one). rcx saved across, and the
                        // first word pushed: the homes 8, then 16 bytes further.
                        let (ha, home) = (wide_home(at_u32(view.data, inst))?, wide_home(u32_of(inst))?);
                        x64::push_r64(&mut code, RCX);
                        x64::load_disp(&mut code, 8, R10, RSP, ha + 8);
                        reverse_r10(&mut code);
                        x64::push_r64(&mut code, R10);
                        x64::load_disp(&mut code, 8, R10, RSP, ha + 8 + 16);
                        reverse_r10(&mut code);
                        x64::mov_rr(&mut code, true, R11, R10);
                        x64::pop_r64(&mut code, R10);
                        x64::pop_r64(&mut code, RCX);
                        x64::store_disp(&mut code, 8, R11, RSP, home);
                        x64::store_disp(&mut code, 8, R10, RSP, home + 8);
                    }
                    Op::UaddSat | Op::UsubSat | Op::SaddSat | Op::SsubSat => {
                        // add/adc or sub/sbb; past the range, unsigned: all ones or all zeros;
                        // signed: the bound away from the wrapped result's sign.
                        let at = to_idx(at_u32(view.data, inst));
                        let (ha, hb, home) = (wide_home(at_u32(view.extra, at))?, wide_home(at_u32(view.extra, at + 1))?, wide_home(u32_of(inst))?);
                        let add = matches!(op, Op::UaddSat | Op::SaddSat);
                        let signed = matches!(op, Op::SaddSat | Op::SsubSat);
                        let (lo_op, hi_op) = if add { (0x03, 0x13) } else { (0x2B, 0x1B) };
                        x64::load_disp(&mut code, 8, R10, RSP, ha);
                        x64::load_disp(&mut code, 8, R11, RSP, ha + 8);
                        x64::alu_rm(&mut code, lo_op, R10, RSP, hb);
                        x64::alu_rm(&mut code, hi_op, R11, RSP, hb + 8);
                        let fits = x64::jcc_rel32(&mut code, if signed { Cc::No } else { Cc::Ae });
                        if signed {
                            x64::shift_ri(&mut code, true, 7, R11, 63);
                            x64::mov_imm64(&mut code, R10, 1 << 63);
                            x64::alu_rr(&mut code, true, 0x31, R10, R11);
                            x64::xchg_rr(&mut code, true, R10, R11);
                        } else {
                            let bound = if add { u64::MAX } else { 0 };
                            x64::mov_imm64(&mut code, R10, bound);
                            x64::mov_imm64(&mut code, R11, bound);
                        }
                        let here = code.len();
                        patch_rel32(&mut code, fits, here);
                        x64::store_disp(&mut code, 8, R10, RSP, home);
                        x64::store_disp(&mut code, 8, R11, RSP, home + 8);
                    }
                    Op::Freeze => {
                        let (from, home) = (wide_home(at_u32(view.data, inst))?, wide_home(u32_of(inst))?);
                        for word in [0, 8] {
                            x64::load_disp(&mut code, 8, R10, RSP, from + word);
                            x64::store_disp(&mut code, 8, R10, RSP, home + word);
                        }
                    }
                    Op::Rotl | Op::Rotr => {
                        // The words swapped when bit 6 of the amount is set, then each shifted
                        // by cl (mod 64) with the other's bits coming in; rcx and rax saved
                        // across (the homes 16 bytes further).
                        let at = to_idx(at_u32(view.data, inst));
                        let (ha, hn, home) = (wide_home(at_u32(view.extra, at))?, wide_home(at_u32(view.extra, at + 1))?, wide_home(u32_of(inst))?);
                        x64::push_r64(&mut code, RCX);
                        x64::push_r64(&mut code, RAX);
                        x64::load_disp(&mut code, 8, RCX, RSP, hn + 16);
                        x64::load_disp(&mut code, 8, R10, RSP, ha + 16);
                        x64::load_disp(&mut code, 8, R11, RSP, ha + 24);
                        x64::test_ri(&mut code, false, RCX, 64);
                        let small = x64::jcc_rel32(&mut code, Cc::E);
                        x64::xchg_rr(&mut code, true, R10, R11);
                        let here = code.len();
                        patch_rel32(&mut code, small, here);
                        let left = op == Op::Rotl;
                        let (first, second) = if left { (R11, R10) } else { (R10, R11) };
                        x64::mov_rr(&mut code, true, RAX, first);
                        x64::shxd_cl(&mut code, left, first, second);
                        x64::shxd_cl(&mut code, left, second, RAX);
                        x64::pop_r64(&mut code, RAX);
                        x64::pop_r64(&mut code, RCX);
                        x64::store_disp(&mut code, 8, R10, RSP, home);
                        x64::store_disp(&mut code, 8, R11, RSP, home + 8);
                    }
                    Op::Umin | Op::Umax | Op::Smin | Op::Smax => {
                        // `a < b` as for `icmp` (cmp, sbb), then the chosen one's words.
                        let at = to_idx(at_u32(view.data, inst));
                        let (ha, hb, home) = (wide_home(at_u32(view.extra, at))?, wide_home(at_u32(view.extra, at + 1))?, wide_home(u32_of(inst))?);
                        let below = if matches!(op, Op::Umin | Op::Umax) { Cc::B } else { Cc::L };
                        let (first, second) = if matches!(op, Op::Umin | Op::Smin) { (ha, hb) } else { (hb, ha) };
                        x64::load_disp(&mut code, 8, R10, RSP, ha);
                        x64::load_disp(&mut code, 8, R11, RSP, ha + 8);
                        x64::alu_rm(&mut code, 0x3B, R10, RSP, hb);
                        x64::alu_rm(&mut code, 0x1B, R11, RSP, hb + 8);
                        let taken = x64::jcc_rel32(&mut code, below);
                        x64::load_disp(&mut code, 8, R10, RSP, second);
                        x64::load_disp(&mut code, 8, R11, RSP, second + 8);
                        let done = x64::jmp_rel32(&mut code);
                        let here = code.len();
                        patch_rel32(&mut code, taken, here);
                        x64::load_disp(&mut code, 8, R10, RSP, first);
                        x64::load_disp(&mut code, 8, R11, RSP, first + 8);
                        let here = code.len();
                        patch_rel32(&mut code, done, here);
                        x64::store_disp(&mut code, 8, R10, RSP, home);
                        x64::store_disp(&mut code, 8, R11, RSP, home + 8);
                    }
                    Op::FptoUi | Op::FptoSi => {
                        // libgcc_s's routine, for a value inside the type only (it does not
                        // saturate): the float in xmm0, the answer in rax:rdx.
                        let src = at_u32(view.data, inst);
                        let home = wide_home(u32_of(inst))?;
                        let double = is_fp_ty(ty_at(view.tys, to_idx(src))).ok_or(TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what: "an x86-64 float-to-int conversion not of f32 or f64" })?;
                        let vs = load_xmm(&mut code, src, double, XMM14)?;
                        if vs != 0 {
                            x64::movfp_rr(&mut code, double, 0, vs);
                        }
                        let name = match (op, double) {
                            (Op::FptoSi, true) => "__fixdfti",
                            (Op::FptoSi, false) => "__fixsfti",
                            (_, true) => "__fixunsdfti",
                            (_, false) => "__fixunssfti",
                        };
                        let decided = x64_float::to_wide_ends(&mut code, double, op == Op::FptoSi, 0);
                        call_routine(&mut code, &mut out, name);
                        let here = code.len();
                        for jump in decided {
                            patch_rel32(&mut code, jump, here);
                        }
                        x64::store_disp(&mut code, 8, RAX, RSP, home);
                        x64::store_disp(&mut code, 8, RDX, RSP, home + 8);
                    }
                    Op::Udiv | Op::Urem | Op::Sdiv | Op::Srem => {
                        // compiler_builtins' routine, a call (the allocator counts it one):
                        // (a.lo, a.hi, b.lo, b.hi) in rdi, rsi, rdx, rcx; the answer in rax:rdx.
                        let at = to_idx(at_u32(view.data, inst));
                        let (ha, hb, home) = (wide_home(at_u32(view.extra, at))?, wide_home(at_u32(view.extra, at + 1))?, wide_home(u32_of(inst))?);
                        for (reg, off) in [(RDI, ha), (RSI, ha + 8), (RDX, hb), (RCX, hb + 8)] {
                            x64::load_disp(&mut code, 8, reg, RSP, off);
                        }
                        let name = match op {
                            Op::Udiv => "__udivti3",
                            Op::Urem => "__umodti3",
                            Op::Sdiv => "__divti3",
                            _ => "__modti3",
                        };
                        call_routine(&mut code, &mut out, name);
                        x64::store_disp(&mut code, 8, RAX, RSP, home);
                        x64::store_disp(&mut code, 8, RDX, RSP, home + 8);
                    }
                    _ => return Err(TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what: "an x86-64 i128 operation" }),
                }
                inst += 1;
                continue;
            }

            match op {
                Op::Param | Op::SlotLive | Op::SlotDead | Op::Assume => {}
                Op::Null | Op::Uninit => {
                    if fp_ty.is_some() {
                        let (vd, sp) = dst_xmm(inst)?;
                        x64::mov_imm64(&mut code, R10, 0);
                        x64::mov_gpr_to_xmm(&mut code, true, vd, R10);
                        if let Some(s) = sp {
                            x64::store_fp_disp(&mut code, true, vd, RSP, spill_off(spill_base, s));
                        }
                    } else {
                        let (rd, sp) = dst_gpr(inst)?;
                        x64::mov_imm64(&mut code, rd, 0);
                        if let Some(s) = sp {
                            x64::store_disp(&mut code, 8, rd, RSP, spill_off(spill_base, s));
                        }
                    }
                }
                Op::Iconst | Op::IconstWide => {
                    let (rd, sp) = dst_gpr(inst)?;
                    x64::mov_imm64(&mut code, rd, at_opt(&const_u64, inst).unwrap_or(0));
                    if let Some(s) = sp {
                        x64::store_disp(&mut code, 8, rd, RSP, spill_off(spill_base, s));
                    }
                }
                Op::Fconst => {
                    let (vd, sp) = dst_xmm(inst)?;
                    x64::mov_imm64(&mut code, R10, u64::from(at_u32(view.data, inst)));
                    x64::mov_gpr_to_xmm(&mut code, false, vd, R10);
                    if let Some(s) = sp {
                        x64::store_fp_disp(&mut code, false, vd, RSP, spill_off(spill_base, s));
                    }
                }
                Op::FconstWide => {
                    let (vd, sp) = dst_xmm(inst)?;
                    let at = to_idx(at_u32(view.data, inst));
                    let fb = u64::from(at_u32(view.extra, at)) | (u64::from(at_u32(view.extra, at + 1)) << 32);
                    x64::mov_imm64(&mut code, R10, fb);
                    x64::mov_gpr_to_xmm(&mut code, true, vd, R10);
                    if let Some(s) = sp {
                        x64::store_fp_disp(&mut code, true, vd, RSP, spill_off(spill_base, s));
                    }
                }
                Op::Freeze | Op::PtrAddr | Op::Expose | Op::FromExposed => {
                    if let Some(double) = fp_ty {
                        let (vd, sp) = dst_xmm(inst)?;
                        let vs = load_xmm(&mut code, at_u32(view.data, inst), double, XMM14)?;
                        if vd != vs {
                            x64::movfp_rr(&mut code, double, vd, vs);
                        }
                        if let Some(s) = sp {
                            x64::store_fp_disp(&mut code, double, vd, RSP, spill_off(spill_base, s));
                        }
                    } else {
                        let (rd, sp) = dst_gpr(inst)?;
                        let rs = load_gpr(&mut code, at_u32(view.data, inst), R10)?;
                        if rd != rs {
                            x64::mov_rr(&mut code, true, rd, rs);
                        }
                        if let Some(s) = sp {
                            x64::store_disp(&mut code, 8, rd, RSP, spill_off(spill_base, s));
                        }
                    }
                }
                Op::PtrWithAddr => {
                    let at = to_idx(at_u32(view.data, inst));
                    let (rd, sp) = dst_gpr(inst)?;
                    let rs = load_gpr(&mut code, at_u32(view.extra, at + 1), R10)?;
                    if rd != rs {
                        x64::mov_rr(&mut code, true, rd, rs);
                    }
                    if let Some(s) = sp {
                        x64::store_disp(&mut code, 8, rd, RSP, spill_off(spill_base, s));
                    }
                }
                Op::SlotAddr => {
                    let (rd, sp) = dst_gpr(inst)?;
                    x64::lea_base_disp(&mut code, true, rd, RSP, at_i32(&slot_at, to_idx(at_u32(view.data, inst))));
                    if let Some(s) = sp {
                        x64::store_disp(&mut code, 8, rd, RSP, spill_off(spill_base, s));
                    }
                }
                Op::PtrAdd => {
                    let at = to_idx(at_u32(view.data, inst));
                    let (ptr, by) = (at_u32(view.extra, at), at_u32(view.extra, at + 1));
                    let (rd, sp) = dst_gpr(inst)?;
                    let rp = load_gpr(&mut code, ptr, R10)?;
                    if let Some(imm) = at_opt(&const_u64, to_idx(by)).and_then(imm32_of) {
                        x64::lea_base_disp(&mut code, true, rd, rp, imm);
                    } else {
                        let rb = load_gpr(&mut code, by, R11)?;
                        x64::lea_sib(&mut code, true, rd, rp, rb, 0, 0);
                    }
                    if let Some(s) = sp {
                        x64::store_disp(&mut code, 8, rd, RSP, spill_off(spill_base, s));
                    }
                }
                Op::Load => {
                    let (bytes, is_fp) = mem_bytes_of(ty).ok_or(TierError::Refused {
                        tier: TIER,
                        inst: Some(u32_of(inst)),
                        what: "unsupported x86-64 load type",
                    })?;
                    let double = bytes == 8;
                    let (dst, sp) = if is_fp { dst_xmm(inst)? } else { dst_gpr(inst)? };
                    match at_fusion(&fusion, inst) {
                        X64Fusion::MemRspOff { off } => {
                            if is_fp {
                                x64::load_fp_disp(&mut code, double, dst, RSP, off);
                            } else {
                                x64::load_disp(&mut code, bytes, dst, RSP, off);
                            }
                        }
                        X64Fusion::MemBaseOff { base, off, .. } => {
                            let rb = load_gpr(&mut code, base, R11)?;
                            if is_fp {
                                x64::load_fp_disp(&mut code, double, dst, rb, off);
                            } else {
                                x64::load_disp(&mut code, bytes, dst, rb, off);
                            }
                        }
                        X64Fusion::MemSib { base, idx, scale_log2, .. } => {
                            let rb = load_gpr(&mut code, base, R10)?;
                            let ri = load_gpr(&mut code, idx, R11)?;
                            if is_fp {
                                x64::lea_sib(&mut code, true, R11, rb, ri, scale_log2, 0);
                                x64::load_fp_disp(&mut code, double, dst, R11, 0);
                            } else {
                                x64::load_sib(&mut code, bytes, dst, rb, ri, scale_log2);
                            }
                        }
                        _ => {
                            let at = to_idx(at_u32(view.data, inst));
                            let rb = load_gpr(&mut code, at_u32(view.extra, at), R11)?;
                            let off = at_u32(view.extra, at + 1).cast_signed();
                            if is_fp {
                                x64::load_fp_disp(&mut code, double, dst, rb, off);
                            } else {
                                x64::load_disp(&mut code, bytes, dst, rb, off);
                            }
                        }
                    }
                    if let Some(s) = sp {
                        if is_fp {
                            x64::store_fp_disp(&mut code, double, dst, RSP, spill_off(spill_base, s));
                        } else {
                            x64::store_disp(&mut code, 8, dst, RSP, spill_off(spill_base, s));
                        }
                    }
                }
                Op::Store => {
                    let at = to_idx(at_u32(view.data, inst));
                    let val = at_u32(view.extra, at);
                    let (bytes, is_fp) = mem_bytes_of(ty_at(view.tys, to_idx(val))).ok_or(TierError::Refused {
                        tier: TIER,
                        inst: Some(u32_of(inst)),
                        what: "unsupported x86-64 store type",
                    })?;
                    let double = bytes == 8;
                    match at_fusion(&fusion, inst) {
                        X64Fusion::MemRspOff { off } => {
                            if is_fp {
                                let rv = load_xmm(&mut code, val, double, XMM14)?;
                                x64::store_fp_disp(&mut code, double, rv, RSP, off);
                            } else {
                                let rv = load_gpr(&mut code, val, R10)?;
                                x64::store_disp(&mut code, bytes, rv, RSP, off);
                            }
                        }
                        X64Fusion::MemBaseOff { base, off, .. } => {
                            let rb = load_gpr(&mut code, base, R11)?;
                            if is_fp {
                                let rv = load_xmm(&mut code, val, double, XMM14)?;
                                x64::store_fp_disp(&mut code, double, rv, rb, off);
                            } else {
                                let rv = load_gpr(&mut code, val, R10)?;
                                x64::store_disp(&mut code, bytes, rv, rb, off);
                            }
                        }
                        X64Fusion::MemSib { base, idx, scale_log2, .. } => {
                            let rb = load_gpr(&mut code, base, R10)?;
                            let ri = load_gpr(&mut code, idx, R11)?;
                            if is_fp {
                                let rv = load_xmm(&mut code, val, double, XMM14)?;
                                x64::lea_sib(&mut code, true, R11, rb, ri, scale_log2, 0);
                                x64::store_fp_disp(&mut code, double, rv, R11, 0);
                            } else if let X64Loc::Gpr(rv) = at_loc(&loc_of, to_idx(val)) {
                                // Single-instruction SIB scaled store: `mov [rb + ri*scale], rv`!
                                x64::store_sib(&mut code, bytes, rv, rb, ri, scale_log2);
                            } else {
                                x64::lea_sib(&mut code, true, R11, rb, ri, scale_log2, 0);
                                let rv = load_gpr(&mut code, val, R10)?;
                                x64::store_disp(&mut code, bytes, rv, R11, 0);
                            }
                        }
                        _ => {
                            let rb = load_gpr(&mut code, at_u32(view.extra, at + 1), R11)?;
                            let off = at_u32(view.extra, at + 2).cast_signed();
                            if is_fp {
                                let rv = load_xmm(&mut code, val, double, XMM14)?;
                                x64::store_fp_disp(&mut code, double, rv, rb, off);
                            } else {
                                let rv = load_gpr(&mut code, val, R10)?;
                                x64::store_disp(&mut code, bytes, rv, rb, off);
                            }
                        }
                    }
                }
                Op::Memset => {
                    let at = to_idx(at_u32(view.data, inst));
                    let (dst_v, byte_v, len_v) = (at_u32(view.extra, at), at_u32(view.extra, at + 1), at_u32(view.extra, at + 2));
                    let constant = at_opt(&const_u64, to_idx(len_v)).filter(|&n| n <= x64_copy::INLINE_MOST).zip(at_opt(&const_u64, to_idx(byte_v)));
                    if let Some((len, byte)) = constant {
                        let rdst = load_gpr(&mut code, dst_v, R10)?;
                        // The byte is the value's low eight bits.
                        x64_copy::fill_const(&mut code, rdst, byte.to_le_bytes()[0], i32_of(len));
                    } else {
                        // Operands first, while `rsp` still addresses the spill slots: the length
                        // into `xmm15`. Then `rcx` is saved below `rsp` (free: a function with
                        // spills has a frame, a frameless leaf has no spills).
                        let rlen = load_gpr(&mut code, len_v, R11)?;
                        x64::mov_gpr_to_xmm(&mut code, true, XMM15, rlen);
                        let rbyte = load_gpr(&mut code, byte_v, R11)?;
                        if rbyte != R11 {
                            x64::mov_rr(&mut code, true, R11, rbyte);
                        }
                        let rdst = load_gpr(&mut code, dst_v, R10)?;
                        if rdst != R10 {
                            x64::mov_rr(&mut code, true, R10, rdst);
                        }
                        x64::push_r64(&mut code, RCX);
                        x64_copy::fill(&mut code, |code| x64::mov_xmm_to_gpr(code, true, RCX, XMM15));
                        x64::pop_r64(&mut code, RCX);
                    }
                }
                Op::UaddSat | Op::UsubSat => {
                    // The operation, then `sbb r11, r11` turns its carry into a mask: all ones
                    // saturate a sum (`or`), clear a difference (`and` of its complement). At 8
                    // and 16 bits a sum is done in 64 bits and carried past `w` iff bits past
                    // `w` are set (`neg` sets CF iff its operand is not zero).
                    let at = to_idx(at_u32(view.data, inst));
                    let (a, b) = (at_u32(view.extra, at), at_u32(view.extra, at + 1));
                    let ra = load_gpr(&mut code, a, R10)?;
                    if ra != R10 {
                        x64::mov_rr(&mut code, true, R10, ra);
                    }
                    let rb = load_gpr(&mut code, b, R11)?;
                    let wide = bits >= 32;
                    if op == Op::UaddSat {
                        x64::alu_rr(&mut code, bits == 64, 0x01, R10, rb);
                        if !wide {
                            x64::mov_rr(&mut code, true, R11, R10);
                            x64::shift_ri(&mut code, true, 5, R11, u8_of(bits));
                            x64::neg_r(&mut code, true, R11);
                        }
                        x64::sbb_rr(&mut code, R11, R11);
                        x64::alu_rr(&mut code, true, 0x09, R10, R11);
                    } else {
                        // Zero-extended narrow operands borrow in 64 bits exactly when they do at `w`.
                        x64::alu_rr(&mut code, bits != 32, 0x29, R10, rb);
                        x64::sbb_rr(&mut code, R11, R11);
                        x64::not_r(&mut code, true, R11);
                        x64::alu_rr(&mut code, true, 0x21, R10, R11);
                    }
                    narrow_x64(&mut code, R10, bits);
                    put_gpr(&mut code, u32_of(inst), R10)?;
                }
                Op::Bitmask => {
                    // One bit a lane of a 128-bit compare's mask (check_x64_subset): the lanes'
                    // signs, word lanes first packed to bytes (the high half then repeats the
                    // low, so the low 8 bits are the answer).
                    let mask_v = at_u32(view.data, inst);
                    let compared = mask_compared(&view, to_idx(mask_v))
                        .ok_or(TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what: "an x86-64 bitmask not of a compare's mask" })?;
                    let lane_bytes = u8_of(16 / compared.lanes());
                    let vs = load_vec(&mut code, mask_v, XMM15)?;
                    let (rd, sp) = dst_gpr(inst)?;
                    if lane_bytes == 2 {
                        x64::movdqa_rr(&mut code, XMM15, vs);
                        x64::packsswb(&mut code, XMM15, XMM15);
                        x64::movmsk(&mut code, 1, rd, XMM15);
                        x64::alu_ri(&mut code, false, 4, rd, 0xff);
                    } else {
                        x64::movmsk(&mut code, lane_bytes, rd, vs);
                    }
                    if bits < 32 {
                        narrow_x64(&mut code, rd, bits);
                    }
                    if let Some(s) = sp {
                        x64::store_disp(&mut code, 8, rd, RSP, spill_off(spill_base, s));
                    }
                }
                Op::SaddSat | Op::SsubSat => {
                    // Below 64 bits: sign-extended operands done in 64 bits (exact), clamped to
                    // the width's bounds. At 64 bits: the saturated value made from `a`'s sign
                    // first (`!((a >> 63) ^ (1 << 63))`: MAX for a >= 0, MIN below), taken when
                    // the operation overflows (OF: only same-signed sums overflow, toward a's sign).
                    let at = to_idx(at_u32(view.data, inst));
                    let (a, b) = (at_u32(view.extra, at), at_u32(view.extra, at + 1));
                    let alu = if op == Op::SaddSat { 0x01 } else { 0x29 };
                    let ra = load_gpr(&mut code, a, R10)?;
                    if ra != R10 {
                        x64::mov_rr(&mut code, true, R10, ra);
                    }
                    if bits == 64 {
                        x64::mov_rr(&mut code, true, R11, R10);
                        x64::shift_ri(&mut code, true, 7, R11, 63);
                        x64::btc_ri(&mut code, R11, 63);
                        x64::not_r(&mut code, true, R11);
                        // A difference overflows toward a's sign too (a - b, b of the other sign).
                        match at_loc(&loc_of, to_idx(b)) {
                            X64Loc::Gpr(r) => x64::alu_rr(&mut code, true, alu, R10, r),
                            X64Loc::GprSpill(s) => x64::alu_rm(&mut code, if op == Op::SaddSat { 0x03 } else { 0x2B }, R10, RSP, spill_off(spill_base, s)),
                            _ => {
                                let imm = at_opt(&const_u64, to_idx(b)).and_then(imm32_of).ok_or(TierError::Refused {
                                    tier: TIER,
                                    inst: Some(u32_of(inst)),
                                    what: "an x86-64 64-bit saturating op of a constant past 32 bits",
                                })?;
                                x64::alu_ri(&mut code, true, if op == Op::SaddSat { 0 } else { 5 }, R10, imm);
                            }
                        }
                        x64::cmovcc(&mut code, true, Cc::O, R10, R11);
                    } else {
                        let rb = load_gpr(&mut code, b, R11)?;
                        let sext = |out: &mut Vec<u8, Alloc<'a>>, d: XReg, s: XReg| match bits {
                            8 => x64::movsx_b(out, d, s),
                            16 => x64::movsx_w(out, d, s),
                            _ => x64::movsxd(out, d, s),
                        };
                        sext(&mut code, R10, R10);
                        sext(&mut code, R11, rb);
                        x64::alu_rr(&mut code, true, alu, R10, R11);
                        let (max, min) = ((1i64 << (bits - 1)) - 1, -(1i64 << (bits - 1)));
                        x64::mov_imm64(&mut code, R11, max.cast_unsigned());
                        x64::alu_rr(&mut code, true, 0x39, R10, R11);
                        x64::cmovcc(&mut code, true, Cc::G, R10, R11);
                        x64::mov_imm64(&mut code, R11, min.cast_unsigned());
                        x64::alu_rr(&mut code, true, 0x39, R10, R11);
                        x64::cmovcc(&mut code, true, Cc::L, R10, R11);
                        narrow_x64(&mut code, R10, bits);
                    }
                    put_gpr(&mut code, u32_of(inst), R10)?;
                }
                Op::UitoFp | Op::SitoFp => {
                    // `cvtsi2sd`/`ss` of the integer as a signed 64-bit one: a narrow source
                    // sign-extended (signed) or as held, zero-extended (unsigned, exact). An
                    // unsigned 64-bit one with its top bit set is halved keeping its low bit
                    // (round to odd, so the one rounding stays correct), converted and doubled.
                    let src = at_u32(view.data, inst);
                    let sbits = ty_at(view.tys, to_idx(src)).bits(64);
                    let double = fp_ty.ok_or(TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what: "an x86-64 int-to-float conversion not to f32 or f64" })?;
                    let (vd, sp) = dst_xmm(inst)?;
                    if sbits == 128 {
                        // compiler_builtins' routine: the integer in rdi, rsi, the answer in xmm0.
                        let from = wide_home(src)?;
                        x64::load_disp(&mut code, 8, RDI, RSP, from);
                        x64::load_disp(&mut code, 8, RSI, RSP, from + 8);
                        let name = match (op, double) {
                            (Op::SitoFp, true) => "__floattidf",
                            (Op::SitoFp, false) => "__floattisf",
                            (_, true) => "__floatuntidf",
                            (_, false) => "__floatuntisf",
                        };
                        call_routine(&mut code, &mut out, name);
                        if vd != 0 {
                            x64::movfp_rr(&mut code, double, vd, 0);
                        }
                        if let Some(s) = sp {
                            x64::store_fp_disp(&mut code, double, vd, RSP, spill_off(spill_base, s));
                        }
                        inst += 1;
                        continue;
                    }
                    let rs = load_gpr(&mut code, src, R10)?;
                    if rs != R10 {
                        x64::mov_rr(&mut code, true, R10, rs);
                    }
                    if op == Op::SitoFp {
                        match sbits {
                            1 => x64::neg_r(&mut code, true, R10), // held as 0 or 1
                            8 => x64::movsx_b(&mut code, R10, R10),
                            16 => x64::movsx_w(&mut code, R10, R10),
                            32 => x64::movsxd(&mut code, R10, R10),
                            _ => {}
                        }
                        x64::cvtsi2s(&mut code, double, vd, R10);
                    } else if sbits < 64 {
                        x64::cvtsi2s(&mut code, double, vd, R10);
                    } else {
                        x64::test_rr(&mut code, true, R10, R10);
                        let big = x64::jcc_rel32(&mut code, Cc::L);
                        x64::cvtsi2s(&mut code, double, vd, R10);
                        let done = x64::jmp_rel32(&mut code);
                        let here = code.len();
                        patch_rel32(&mut code, big, here);
                        x64::mov_rr(&mut code, true, R11, R10);
                        x64::shift_ri(&mut code, true, 5, R11, 1);
                        x64::alu_ri(&mut code, true, 4, R10, 1);
                        x64::alu_rr(&mut code, true, 0x09, R11, R10);
                        x64::cvtsi2s(&mut code, double, vd, R11);
                        x64::fp_bin(&mut code, double, 0x58, vd, vd);
                        let here = code.len();
                        patch_rel32(&mut code, done, here);
                    }
                    if let Some(s) = sp {
                        x64::store_fp_disp(&mut code, double, vd, RSP, spill_off(spill_base, s));
                    }
                }
                Op::Fabs | Op::Sqrt | Op::Floor | Op::Ceil | Op::Ftrunc | Op::Nearest | Op::Fround | Op::Fpext | Op::Fptrunc => {
                    let src = at_u32(view.data, inst);
                    let (Some(double), Some(from)) = (fp_ty, is_fp_ty(ty_at(view.tys, to_idx(src)))) else {
                        return Err(TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what: "an x86-64 float operation not of f32 or f64" });
                    };
                    let (vd, sp) = dst_xmm(inst)?;
                    let vs = load_xmm(&mut code, src, from, XMM14)?;
                    let made = match op {
                        Op::Sqrt => {
                            x64::fp_bin(&mut code, double, 0x51, vd, vs);
                            vd
                        }
                        // `cvtss2sd` / `cvtsd2ss`: one opcode, the prefix the source's.
                        Op::Fpext | Op::Fptrunc => {
                            x64::fp_bin(&mut code, from, 0x5a, vd, vs);
                            vd
                        }
                        Op::Fabs => {
                            x64_float::abs(&mut code, double, vs);
                            XMM14
                        }
                        _ => {
                            x64_float::round(&mut code, op, double, has_sse41, vs);
                            XMM14
                        }
                    };
                    if made != vd {
                        x64::movfp_rr(&mut code, double, vd, made);
                    }
                    if let Some(s) = sp {
                        x64::store_fp_disp(&mut code, double, vd, RSP, spill_off(spill_base, s));
                    }
                }
                Op::FminNum | Op::FmaxNum | Op::Fminimum | Op::Fmaximum | Op::Fcopysign => {
                    let double = fp_ty.ok_or(TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what: "an x86-64 float operation not of f32 or f64" })?;
                    let at = to_idx(at_u32(view.data, inst));
                    let (vd, sp) = dst_xmm(inst)?;
                    let va = load_xmm(&mut code, at_u32(view.extra, at), double, XMM14)?;
                    let vb = load_xmm(&mut code, at_u32(view.extra, at + 1), double, XMM15)?;
                    match op {
                        Op::Fcopysign => x64_float::copysign(&mut code, double, va, vb),
                        _ => x64_float::min_max(&mut code, op, double, va, vb),
                    }
                    if vd != XMM14 {
                        x64::movfp_rr(&mut code, double, vd, XMM14);
                    }
                    if let Some(s) = sp {
                        x64::store_fp_disp(&mut code, double, vd, RSP, spill_off(spill_base, s));
                    }
                }
                Op::FptoUi | Op::FptoSi => {
                    let src = at_u32(view.data, inst);
                    let double = is_fp_ty(ty_at(view.tys, to_idx(src))).ok_or(TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what: "an x86-64 float-to-int conversion not of f32 or f64" })?;
                    let vs = load_xmm(&mut code, src, double, XMM14)?;
                    x64_float::to_int(&mut code, double, op == Op::FptoSi, bits, vs);
                    narrow_x64(&mut code, R10, bits);
                    put_gpr(&mut code, u32_of(inst), R10)?;
                }
                Op::Frem | Op::Fma if op == Op::Frem || !has_fma => {
                    // libm's `fmod` or `fma`: the operands in xmm0 to xmm2, the answer in xmm0.
                    let double = fp_ty.ok_or(TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what: "an x86-64 float operation not of f32 or f64" })?;
                    let at = to_idx(at_u32(view.data, inst));
                    let (vd, sp) = dst_xmm(inst)?;
                    let (name, operands) = match (op, double) {
                        (Op::Frem, true) => ("fmod", 2u8),
                        (Op::Frem, false) => ("fmodf", 2),
                        (_, true) => ("fma", 3),
                        (_, false) => ("fmaf", 3),
                    };
                    xmm_moves.clear();
                    for k in 0..operands {
                        xmm_moves.push((X64Loc::Xmm(k), at_loc(&loc_of, to_idx(at_u32(view.extra, at + usize::from(k))))));
                    }
                    emit_parallel_x64_xmm(&mut code, &mut xmm_moves, spill_base, false);
                    call_routine(&mut code, &mut out, name);
                    if vd != 0 {
                        x64::movfp_rr(&mut code, double, vd, 0);
                    }
                    if let Some(s) = sp {
                        x64::store_fp_disp(&mut code, double, vd, RSP, spill_off(spill_base, s));
                    }
                }
                Op::Fneg => {
                    // The sign bit flipped: `xorps`/`xorpd` with it.
                    let double = fp_ty.ok_or(TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what: "an x86-64 fneg not of f32 or f64" })?;
                    let (vd, sp) = dst_xmm(inst)?;
                    let vs = load_xmm(&mut code, at_u32(view.data, inst), double, XMM14)?;
                    if vs != vd {
                        x64::movfp_rr(&mut code, double, vd, vs);
                    }
                    x64::mov_imm64(&mut code, R10, if double { 1 << 63 } else { 1 << 31 });
                    x64::mov_gpr_to_xmm(&mut code, double, XMM15, R10);
                    x64::vec_fp_bin(&mut code, double, 0x57, vd, XMM15);
                    if let Some(s) = sp {
                        x64::store_fp_disp(&mut code, double, vd, RSP, spill_off(spill_base, s));
                    }
                }
                Op::Bitrev => {
                    // The word reversed (rcx saved across, the operand read first), then shifted
                    // down to the width.
                    let ra = load_gpr(&mut code, at_u32(view.data, inst), R10)?;
                    if ra != R10 {
                        x64::mov_rr(&mut code, true, R10, ra);
                    }
                    x64::push_r64(&mut code, RCX);
                    reverse_r10(&mut code);
                    x64::pop_r64(&mut code, RCX);
                    if bits < 64 {
                        x64::shift_ri(&mut code, true, 5, R10, u8_of(64 - bits));
                    }
                    put_gpr(&mut code, u32_of(inst), R10)?;
                }
                Op::Memcmp => {
                    // `repe cmpsb` over `len` bytes of `a` (rsi) and `b` (rdi), saved like
                    // `memcpy`'s (operands read first); a mismatch is the difference of the
                    // first unequal bytes as unsigned, zero if none (C's `memcmp` sign).
                    let at = to_idx(at_u32(view.data, inst));
                    let (a_v, b_v, len_v) = (at_u32(view.extra, at), at_u32(view.extra, at + 1), at_u32(view.extra, at + 2));
                    let rlen = load_gpr(&mut code, len_v, R11)?;
                    x64::mov_gpr_to_xmm(&mut code, true, XMM14, rlen);
                    let ra = load_gpr(&mut code, a_v, R11)?;
                    if ra != R11 {
                        x64::mov_rr(&mut code, true, R11, ra);
                    }
                    let rb = load_gpr(&mut code, b_v, R10)?;
                    if rb != R10 {
                        x64::mov_rr(&mut code, true, R10, rb);
                    }
                    x64::push_r64(&mut code, RDI);
                    x64::push_r64(&mut code, RSI);
                    x64::push_r64(&mut code, RCX);
                    x64::mov_rr(&mut code, true, RSI, R11);
                    x64::mov_rr(&mut code, true, RDI, R10);
                    x64::mov_xmm_to_gpr(&mut code, true, RCX, XMM14);
                    // `xor` sets ZF, which a zero-length `repe cmpsb` leaves as it is: equal.
                    x64::alu_rr(&mut code, false, 0x31, R10, R10);
                    x64::repe_cmpsb(&mut code);
                    let equal = x64::jcc_rel32(&mut code, Cc::E);
                    x64::load_disp(&mut code, 1, R10, RSI, -1);
                    x64::load_disp(&mut code, 1, R11, RDI, -1);
                    x64::alu_rr(&mut code, false, 0x29, R10, R11);
                    let here = code.len();
                    patch_rel32(&mut code, equal, here);
                    x64::pop_r64(&mut code, RCX);
                    x64::pop_r64(&mut code, RSI);
                    x64::pop_r64(&mut code, RDI);
                    put_gpr(&mut code, u32_of(inst), R10)?;
                }
                Op::Memcpy | Op::Memmove
                    if !at_opt(&const_u64, to_idx(at_u32(view.extra, to_idx(at_u32(view.data, inst)) + 2)))
                        .is_some_and(|n| n <= SOTA_X64_MEMMOVE_INLINE_MOST) =>
                {
                    let at = to_idx(at_u32(view.data, inst));
                    let (dst_v, src_v, len_v) = (at_u32(view.extra, at), at_u32(view.extra, at + 1), at_u32(view.extra, at + 2));
                    let constant = at_opt(&const_u64, to_idx(len_v)).filter(|&n| op == Op::Memcpy && n <= x64_copy::INLINE_MOST);
                    if let Some(len) = constant {
                        let rdst = load_gpr(&mut code, dst_v, R10)?;
                        let rsrc = load_gpr(&mut code, src_v, R11)?;
                        x64_copy::copy_const(&mut code, rdst, rsrc, i32_of(len));
                    } else {
                        // Operands first, while `rsp` still addresses the spill slots; then `rcx`
                        // is saved below `rsp`, as for `memset`.
                        let rlen = load_gpr(&mut code, len_v, R11)?;
                        x64::mov_gpr_to_xmm(&mut code, true, XMM14, rlen);
                        let rsrc = load_gpr(&mut code, src_v, R11)?;
                        if rsrc != R11 {
                            x64::mov_rr(&mut code, true, R11, rsrc);
                        }
                        let rdst = load_gpr(&mut code, dst_v, R10)?;
                        if rdst != R10 {
                            x64::mov_rr(&mut code, true, R10, rdst);
                        }
                        x64::push_r64(&mut code, RCX);
                        x64::mov_xmm_to_gpr(&mut code, true, RCX, XMM14);
                        x64_copy::copy(&mut code, op == Op::Memmove);
                        x64::pop_r64(&mut code, RCX);
                    }
                }
                Op::Memcpy | Op::Memmove => {
                    // Overlap-safe inline `memmove` (and `memcpy`) for constant `len <= 32 B`: load ALL source bytes
                    // first (into `XMM14`/`XMM15` or `R11`), then store ALL bytes to `dst` second!
                    let at = to_idx(at_u32(view.data, inst));
                    let dst_v = at_u32(view.extra, at);
                    let src_v = at_u32(view.extra, at + 1);
                    let len_v = at_u32(view.extra, at + 2);
                    let orig_len = to_idx(
                        at_opt(&const_u64, to_idx(len_v))
                            .filter(|&n| n <= SOTA_X64_MEMMOVE_INLINE_MOST)
                            .ok_or(TierError::Refused {
                                tier: TIER,
                                inst: Some(u32_of(inst)),
                                what: "non-inline x86-64 memmove",
                            })?,
                    );
                    match orig_len {
                        0 => {}
                        1 | 2 => {
                            let bytes = u8_of(orig_len);
                            let rsrc = load_gpr(&mut code, src_v, R11)?;
                            x64::load_disp(&mut code, bytes, R11, rsrc, 0);
                            let rdst = load_gpr(&mut code, dst_v, R10)?;
                            x64::store_disp(&mut code, bytes, R11, rdst, 0);
                        }
                        3 => {
                            let rsrc = load_gpr(&mut code, src_v, R11)?;
                            x64::load_disp(&mut code, 2, R10, rsrc, 0);
                            x64::load_disp(&mut code, 1, R11, rsrc, 2);
                            x64::mov_gpr_to_xmm(&mut code, false, XMM14, R10);
                            x64::mov_gpr_to_xmm(&mut code, false, XMM15, R11);
                            let rdst = load_gpr(&mut code, dst_v, R10)?;
                            x64::mov_xmm_to_gpr(&mut code, false, R11, XMM14);
                            x64::store_disp(&mut code, 2, R11, rdst, 0);
                            x64::mov_xmm_to_gpr(&mut code, false, R11, XMM15);
                            x64::store_disp(&mut code, 1, R11, rdst, 2);
                        }
                        4 => {
                            let rdst = load_gpr(&mut code, dst_v, R10)?;
                            let rsrc = load_gpr(&mut code, src_v, R11)?;
                            x64::load_fp_disp(&mut code, false, XMM14, rsrc, 0);
                            x64::store_fp_disp(&mut code, false, XMM14, rdst, 0);
                        }
                        5..=7 => {
                            let tail = i32_of(orig_len - 4);
                            let rdst = load_gpr(&mut code, dst_v, R10)?;
                            let rsrc = load_gpr(&mut code, src_v, R11)?;
                            x64::load_fp_disp(&mut code, false, XMM14, rsrc, 0);
                            x64::load_fp_disp(&mut code, false, XMM15, rsrc, tail);
                            x64::store_fp_disp(&mut code, false, XMM14, rdst, 0);
                            x64::store_fp_disp(&mut code, false, XMM15, rdst, tail);
                        }
                        8 => {
                            let rdst = load_gpr(&mut code, dst_v, R10)?;
                            let rsrc = load_gpr(&mut code, src_v, R11)?;
                            x64::load_fp_disp(&mut code, true, XMM14, rsrc, 0);
                            x64::store_fp_disp(&mut code, true, XMM14, rdst, 0);
                        }
                        9..=15 => {
                            let tail = i32_of(orig_len - 8);
                            let rdst = load_gpr(&mut code, dst_v, R10)?;
                            let rsrc = load_gpr(&mut code, src_v, R11)?;
                            x64::load_fp_disp(&mut code, true, XMM14, rsrc, 0);
                            x64::load_fp_disp(&mut code, true, XMM15, rsrc, tail);
                            x64::store_fp_disp(&mut code, true, XMM14, rdst, 0);
                            x64::store_fp_disp(&mut code, true, XMM15, rdst, tail);
                        }
                        16 => {
                            let rdst = load_gpr(&mut code, dst_v, R10)?;
                            let rsrc = load_gpr(&mut code, src_v, R11)?;
                            x64::movdqu_load(&mut code, XMM14, rsrc, 0);
                            x64::movdqu_store(&mut code, XMM14, rdst, 0);
                        }
                        17..=23 | 25..=31 => {
                            let tail = i32_of(orig_len - 16);
                            let rdst = load_gpr(&mut code, dst_v, R10)?;
                            let rsrc = load_gpr(&mut code, src_v, R11)?;
                            x64::movdqu_load(&mut code, XMM14, rsrc, 0);
                            x64::movdqu_load(&mut code, XMM15, rsrc, tail);
                            x64::movdqu_store(&mut code, XMM14, rdst, 0);
                            x64::movdqu_store(&mut code, XMM15, rdst, tail);
                        }
                        24 => {
                            let rdst = load_gpr(&mut code, dst_v, R10)?;
                            let rsrc = load_gpr(&mut code, src_v, R11)?;
                            x64::movdqu_load(&mut code, XMM14, rsrc, 0);
                            x64::load_fp_disp(&mut code, true, XMM15, rsrc, 16);
                            x64::movdqu_store(&mut code, XMM14, rdst, 0);
                            x64::store_fp_disp(&mut code, true, XMM15, rdst, 16);
                        }
                        32 => {
                            let rdst = load_gpr(&mut code, dst_v, R10)?;
                            let rsrc = load_gpr(&mut code, src_v, R11)?;
                            x64::movdqu_load(&mut code, XMM14, rsrc, 0);
                            x64::movdqu_load(&mut code, XMM15, rsrc, 16);
                            x64::movdqu_store(&mut code, XMM14, rdst, 0);
                            x64::movdqu_store(&mut code, XMM15, rdst, 16);
                        }
                        _ => {}
                    }
                }
                Op::AtomicLoad => {
                    let (bytes, _) = mem_bytes_of(ty).ok_or(TierError::Refused {
                        tier: TIER,
                        inst: Some(u32_of(inst)),
                        what: "unsupported x86-64 atomic load type",
                    })?;
                    let (rd, sp) = dst_gpr(inst)?;
                    let rp = load_gpr(&mut code, at_u32(view.data, inst), R11)?;
                    // x86-64 TSO: aligned loads are acquire/seq_cst automatically!
                    x64::load_disp(&mut code, bytes, rd, rp, 0);
                    if let Some(s) = sp {
                        x64::store_disp(&mut code, 8, rd, RSP, spill_off(spill_base, s));
                    }
                }
                Op::AtomicStore => {
                    let at = to_idx(at_u32(view.data, inst));
                    let val = at_u32(view.extra, at);
                    let ptr = at_u32(view.extra, at + 1);
                    let (bytes, _) = mem_bytes_of(ty_at(view.tys, to_idx(val))).ok_or(TierError::Refused {
                        tier: TIER,
                        inst: Some(u32_of(inst)),
                        what: "unsupported x86-64 atomic store type",
                    })?;
                    let rv = load_gpr(&mut code, val, R10)?;
                    let rp = load_gpr(&mut code, ptr, R11)?;
                    x64::store_disp(&mut code, bytes, rv, rp, 0);
                    if Flags(at_u8(view.flags, inst)).ordering() == Some(Ordering::SeqCst) {
                        x64::mfence(&mut code);
                    }
                }
                Op::AtomicRmw => {
                    let at = to_idx(at_u32(view.data, inst));
                    let kind = AtomicRmw::from_word(at_u32(view.extra, at)).ok_or(TierError::Refused {
                        tier: TIER,
                        inst: Some(u32_of(inst)),
                        what: "invalid x86-64 atomic_rmw kind",
                    })?;
                    // Every operation at its own width (x86-64's locked forms are sequentially
                    // consistent, so any ordering is met); the old value zero-extended into r10,
                    // then written to the result.
                    let w = ty.bits(64);
                    let bytes = u8_of(w / 8);
                    let rp = load_gpr(&mut code, at_u32(view.extra, at + 1), R11)?;
                    if rp != R11 {
                        x64::mov_rr(&mut code, true, R11, rp);
                    }
                    let rv = load_gpr(&mut code, at_u32(view.extra, at + 2), R10)?;
                    if rv != R10 {
                        x64::mov_rr(&mut code, true, R10, rv);
                    }
                    match kind {
                        AtomicRmw::Xchg => x64::xchg_mem(&mut code, bytes, R11, R10),
                        AtomicRmw::Add => x64::lock_xadd(&mut code, bytes, R11, R10),
                        AtomicRmw::Sub => {
                            x64::neg_r(&mut code, true, R10);
                            x64::lock_xadd(&mut code, bytes, R11, R10);
                        }
                        AtomicRmw::And | AtomicRmw::Nand | AtomicRmw::Or | AtomicRmw::Xor | AtomicRmw::Max | AtomicRmw::Min | AtomicRmw::Umax | AtomicRmw::Umin => {
                            // A `lock cmpxchg` loop: rax the value seen, rcx the operand, r10 the
                            // value to store; both saved across it (operands loaded first: the
                            // pushes move rsp).
                            x64::push_r64(&mut code, RAX);
                            x64::push_r64(&mut code, RCX);
                            x64::mov_rr(&mut code, true, RCX, R10);
                            let signed = matches!(kind, AtomicRmw::Max | AtomicRmw::Min);
                            // A narrow signed bound compares sign-extended (held zero-extended).
                            let sext = |out: &mut Vec<u8, Alloc<'a>>, d: XReg, s: XReg| match w {
                                8 => x64::movsx_b(out, d, s),
                                16 => x64::movsx_w(out, d, s),
                                _ => x64::mov_rr(out, true, d, s),
                            };
                            if signed && w < 32 {
                                sext(&mut code, RCX, RCX);
                            }
                            x64::load_disp(&mut code, bytes, RAX, R11, 0);
                            let top = code.len();
                            match (signed && w < 32, kind) {
                                (true, _) => sext(&mut code, R10, RAX),
                                _ => x64::mov_rr(&mut code, true, R10, RAX),
                            }
                            let cmp_w64 = w != 32;
                            match kind {
                                AtomicRmw::And => x64::alu_rr(&mut code, true, 0x21, R10, RCX),
                                AtomicRmw::Nand => {
                                    x64::alu_rr(&mut code, true, 0x21, R10, RCX);
                                    x64::not_r(&mut code, true, R10);
                                }
                                AtomicRmw::Or => x64::alu_rr(&mut code, true, 0x09, R10, RCX),
                                AtomicRmw::Xor => x64::alu_rr(&mut code, true, 0x31, R10, RCX),
                                // `new = old OP v ? old : v`: cmp old, v, then take v unless kept.
                                _ => {
                                    x64::alu_rr(&mut code, cmp_w64, 0x39, R10, RCX);
                                    let take_v = match kind {
                                        AtomicRmw::Max => Cc::L,
                                        AtomicRmw::Min => Cc::G,
                                        AtomicRmw::Umax => Cc::B,
                                        _ => Cc::A,
                                    };
                                    x64::cmovcc(&mut code, true, take_v, R10, RCX);
                                }
                            }
                            x64::lock_cmpxchg(&mut code, bytes, R11, R10);
                            let back = x64::jcc_rel32(&mut code, Cc::Ne);
                            patch_rel32(&mut code, back, top);
                            x64::mov_rr(&mut code, true, R10, RAX);
                            x64::pop_r64(&mut code, RCX);
                            x64::pop_r64(&mut code, RAX);
                        }
                    }
                    narrow_x64(&mut code, R10, w);
                    put_gpr(&mut code, u32_of(inst), R10)?;
                }
                Op::UaddOverflow | Op::SaddOverflow | Op::UsubOverflow | Op::SsubOverflow | Op::UmulOverflow | Op::SmulOverflow => {
                    // The result in r10 (zero-extended, as every narrow value is held), the flag
                    // in r11; then each written to its member (1b).
                    let at = to_idx(at_u32(view.data, inst));
                    let (a, b) = (at_u32(view.extra, at), at_u32(view.extra, at + 1));
                    let w = ty_at(view.tys, to_idx(a)).bits(64);
                    if w == 128 && matches!(op, Op::UmulOverflow | Op::SmulOverflow) {
                        // (ah:al) * (bh:bl) mod 2^128 = al*bl + ((ah*bl + al*bh) << 64). It
                        // overflowed iff both high words are not zero, or either cross product
                        // has a high word, or the cross sum or the final high word carries.
                        // rax and rdx (`mul`) and rcx (the flag) saved across: the homes 24
                        // bytes further.
                        //
                        // Signed: the same over the operands' magnitudes, pushed first (32 bytes
                        // more), then the product negated where the signs differ. It overflowed
                        // also where that is not zero and has the other sign.
                        let signed = op == Op::SmulOverflow;
                        let homes = (wide_home(a)?, wide_home(b)?);
                        let pushed = if signed { 32 } else { 0 };
                        if signed {
                            for (from, gone) in [(homes.1, 0), (homes.0, 16)] {
                                x64::load_disp(&mut code, 8, R10, RSP, from + gone);
                                x64::load_disp(&mut code, 8, R11, RSP, from + gone + 8);
                                x64::test_rr(&mut code, true, R11, R11);
                                let positive = x64::jcc_rel32(&mut code, Cc::Ge);
                                x64::neg_r(&mut code, true, R10);
                                x64::alu_ri(&mut code, true, 2, R11, 0);
                                x64::neg_r(&mut code, true, R11);
                                let here = code.len();
                                patch_rel32(&mut code, positive, here);
                                x64::push_r64(&mut code, R11);
                                x64::push_r64(&mut code, R10);
                            }
                        }
                        let (ha, hb) = if signed { (24, 24 + 16) } else { (homes.0 + 24, homes.1 + 24) };
                        let [p0, p1, ..] = parts_at(&parts, inst);
                        x64::push_r64(&mut code, RAX);
                        x64::push_r64(&mut code, RDX);
                        x64::push_r64(&mut code, RCX);
                        x64::mov_imm64(&mut code, RCX, 0);
                        let mut fixes: Vec<usize, Alloc<'a>> = Vec::new_in(alloc);
                        // Sets rcx where the jump just before it is not taken.
                        let flag_unless = |out: &mut Vec<u8, Alloc<'a>>, fixes: &mut Vec<usize, Alloc<'a>>, cc: Cc| {
                            let skip = x64::jcc_rel32(out, cc);
                            x64::mov_imm64(out, RCX, 1);
                            fixes.push(skip);
                        };
                        let land = |out: &mut Vec<u8, Alloc<'a>>, fixes: &mut Vec<usize, Alloc<'a>>| {
                            let here = out.len();
                            for &f in fixes.iter() {
                                patch_rel32(out, f, here);
                            }
                            fixes.clear();
                        };
                        x64::load_disp(&mut code, 8, R10, RSP, ha + 8);
                        x64::load_disp(&mut code, 8, R11, RSP, hb + 8);
                        x64::test_rr(&mut code, true, R10, R10);
                        let a_small = x64::jcc_rel32(&mut code, Cc::E);
                        x64::test_rr(&mut code, true, R11, R11);
                        flag_unless(&mut code, &mut fixes, Cc::E);
                        fixes.push(a_small);
                        land(&mut code, &mut fixes);
                        // ah * bl, then al * bh: each high word must be zero; their sum must
                        // not carry.
                        x64::load_disp(&mut code, 8, RAX, RSP, ha + 8);
                        x64::load_disp(&mut code, 8, R10, RSP, hb);
                        x64::mul_r64(&mut code, R10);
                        x64::test_rr(&mut code, true, RDX, RDX);
                        flag_unless(&mut code, &mut fixes, Cc::E);
                        land(&mut code, &mut fixes);
                        x64::mov_rr(&mut code, true, R11, RAX);
                        x64::load_disp(&mut code, 8, RAX, RSP, ha);
                        x64::load_disp(&mut code, 8, R10, RSP, hb + 8);
                        x64::mul_r64(&mut code, R10);
                        x64::test_rr(&mut code, true, RDX, RDX);
                        flag_unless(&mut code, &mut fixes, Cc::E);
                        land(&mut code, &mut fixes);
                        x64::alu_rr(&mut code, true, 0x01, R11, RAX);
                        flag_unless(&mut code, &mut fixes, Cc::Ae);
                        land(&mut code, &mut fixes);
                        // al * bl, its high word plus the cross sum.
                        x64::load_disp(&mut code, 8, RAX, RSP, ha);
                        x64::load_disp(&mut code, 8, R10, RSP, hb);
                        x64::mul_r64(&mut code, R10);
                        x64::alu_rr(&mut code, true, 0x01, RDX, R11);
                        flag_unless(&mut code, &mut fixes, Cc::Ae);
                        land(&mut code, &mut fixes);
                        if signed {
                            // r10: all ones where the signs differ, so `(p ^ r10) - r10` negates.
                            x64::load_disp(&mut code, 8, R10, RSP, homes.0 + 24 + pushed + 8);
                            x64::alu_rm(&mut code, 0x33, R10, RSP, homes.1 + 24 + pushed + 8);
                            x64::shift_ri(&mut code, true, 7, R10, 63);
                            x64::alu_rr(&mut code, true, 0x31, RAX, R10);
                            x64::alu_rr(&mut code, true, 0x31, RDX, R10);
                            x64::alu_rr(&mut code, true, 0x29, RAX, R10);
                            x64::alu_rr(&mut code, true, 0x19, RDX, R10);
                            x64::alu_rr(&mut code, true, 0x31, R10, RDX);
                            x64::test_rr(&mut code, true, R10, R10);
                            let same = x64::jcc_rel32(&mut code, Cc::Ge);
                            x64::mov_rr(&mut code, true, R10, RAX);
                            x64::alu_rr(&mut code, true, 0x09, R10, RDX);
                            flag_unless(&mut code, &mut fixes, Cc::E);
                            fixes.push(same);
                            land(&mut code, &mut fixes);
                        }
                        if let X64Loc::WideSpill(s) = at_loc(&loc_of, to_idx(p0)) {
                            x64::store_disp(&mut code, 8, RAX, RSP, spill_off(spill_base, s) + 24 + pushed);
                            x64::store_disp(&mut code, 8, RDX, RSP, spill_off(spill_base, s) + 32 + pushed);
                        }
                        x64::mov_rr(&mut code, true, R10, RCX);
                        x64::pop_r64(&mut code, RCX);
                        x64::pop_r64(&mut code, RDX);
                        x64::pop_r64(&mut code, RAX);
                        if signed {
                            x64::alu_ri(&mut code, true, 0, RSP, pushed);
                        }
                        put_gpr(&mut code, p1, R10)?;
                        inst += 1;
                        continue;
                    }
                    if w == 128 {
                        // In the homes: add/adc or sub/sbb word by word, the value stored before
                        // the flag is read (a store changes no flag): CF unsigned, OF signed.
                        let (ha, hb) = (wide_home(a)?, wide_home(b)?);
                        let (lo_op, hi_op) = match op {
                            Op::UaddOverflow | Op::SaddOverflow => (0x03, 0x13),
                            _ => (0x2B, 0x1B),
                        };
                        x64::load_disp(&mut code, 8, R10, RSP, ha);
                        x64::alu_rm(&mut code, lo_op, R10, RSP, hb);
                        x64::load_disp(&mut code, 8, R11, RSP, ha + 8);
                        x64::alu_rm(&mut code, hi_op, R11, RSP, hb + 8);
                        let [p0, p1, ..] = parts_at(&parts, inst);
                        if let X64Loc::WideSpill(s) = at_loc(&loc_of, to_idx(p0)) {
                            x64::store_disp(&mut code, 8, R10, RSP, spill_off(spill_base, s));
                            x64::store_disp(&mut code, 8, R11, RSP, spill_off(spill_base, s) + 8);
                        }
                        let signed = matches!(op, Op::SaddOverflow | Op::SsubOverflow);
                        x64::setcc_zext(&mut code, if signed { Cc::O } else { Cc::B }, R10);
                        put_gpr(&mut code, p1, R10)?;
                        inst += 1;
                        continue;
                    }
                    let ra = load_gpr(&mut code, a, R10)?;
                    if ra != R10 {
                        x64::mov_rr(&mut code, true, R10, ra);
                    }
                    let rb = load_gpr(&mut code, b, R11)?;
                    let signed = matches!(op, Op::SaddOverflow | Op::SsubOverflow | Op::SmulOverflow);
                    let alu = |out: &mut Vec<u8, Alloc<'a>>, w64: bool, src: XReg| match op {
                        Op::UaddOverflow | Op::SaddOverflow => x64::alu_rr(out, w64, 0x01, R10, src),
                        Op::UsubOverflow | Op::SsubOverflow => x64::alu_rr(out, w64, 0x29, R10, src),
                        _ => x64::imul_rr(out, w64, R10, src),
                    };
                    match (w, signed, op) {
                        (64, false, Op::UmulOverflow) => {
                            // `mul` is rdx:rax = rax * src, CF = OF = (rdx != 0); both saved
                            // across it (operands already loaded: the pushes move rsp).
                            if rb != R11 {
                                x64::mov_rr(&mut code, true, R11, rb);
                            }
                            x64::push_r64(&mut code, RAX);
                            x64::push_r64(&mut code, RDX);
                            x64::mov_rr(&mut code, true, RAX, R10);
                            x64::mul_r64(&mut code, R11);
                            x64::mov_rr(&mut code, true, R10, RAX);
                            x64::setcc_zext(&mut code, Cc::O, R11);
                            x64::pop_r64(&mut code, RDX);
                            x64::pop_r64(&mut code, RAX);
                        }
                        (32 | 64, _, Op::UmulOverflow) => {
                            // Zero-extended 32-bit operands: the 64-bit product is exact, and
                            // overflowed iff it has bits past 32.
                            alu(&mut code, true, rb);
                            x64::mov_rr(&mut code, true, R11, R10);
                            x64::shift_ri(&mut code, true, 5, R11, 32);
                            x64::test_rr(&mut code, true, R11, R11);
                            x64::setcc_zext(&mut code, Cc::Ne, R11);
                            x64::mov_rr(&mut code, false, R10, R10);
                        }
                        (32 | 64, _, _) => {
                            // The flags of the operation at the width itself: CF unsigned, OF signed.
                            alu(&mut code, w == 64, rb);
                            x64::setcc_zext(&mut code, if signed { Cc::O } else { Cc::B }, R11);
                        }
                        (8 | 16, false, _) => {
                            // Zero-extended operands, done in 64 bits: exact, and out of range
                            // (a carry, or a borrow's ones) iff bits past `w` are set.
                            alu(&mut code, true, rb);
                            x64::mov_rr(&mut code, true, R11, R10);
                            x64::shift_ri(&mut code, true, 5, R11, u8_of(w));
                            x64::test_rr(&mut code, true, R11, R11);
                            x64::setcc_zext(&mut code, Cc::Ne, R11);
                            narrow_x64(&mut code, R10, w);
                        }
                        (8 | 16, true, _) => {
                            // Sign-extended operands, done in 64 bits: exact, and out of range iff
                            // the result differs from its own low `w` bits sign-extended.
                            let ext = |out: &mut Vec<u8, Alloc<'a>>, d: XReg, s: XReg| match w {
                                8 => x64::movsx_b(out, d, s),
                                _ => x64::movsx_w(out, d, s),
                            };
                            ext(&mut code, R10, R10);
                            ext(&mut code, R11, rb);
                            alu(&mut code, true, R11);
                            ext(&mut code, R11, R10);
                            x64::alu_rr(&mut code, true, 0x39, R11, R10);
                            x64::setcc_zext(&mut code, Cc::Ne, R11);
                            narrow_x64(&mut code, R10, w);
                        }
                        _ => return Err(TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what: "an x86-64 overflow operation of this width" }),
                    }
                    let [p0, p1, ..] = parts_at(&parts, inst);
                    put_gpr(&mut code, p0, R10)?;
                    put_gpr(&mut code, p1, R11)?;
                }
                Op::Cmpxchg => {
                    // `lock cmpxchg [r11], r10` with the expected value in rax (saved across it):
                    // rax is the old value either way, ZF whether it was swapped.
                    let at = to_idx(at_u32(view.data, inst));
                    let (p, e, n) = (at_u32(view.extra, at), at_u32(view.extra, at + 1), at_u32(view.extra, at + 2));
                    let w = ty_at(view.tys, to_idx(e)).bits(64);
                    let rp = load_gpr(&mut code, p, R11)?;
                    if rp != R11 {
                        x64::mov_rr(&mut code, true, R11, rp);
                    }
                    let rn = load_gpr(&mut code, n, R10)?;
                    if rn != R10 {
                        x64::mov_rr(&mut code, true, R10, rn);
                    }
                    x64::push_r64(&mut code, RAX);
                    match at_loc(&loc_of, to_idx(e)) {
                        X64Loc::Gpr(r) if r != RAX => x64::mov_rr(&mut code, true, RAX, r),
                        X64Loc::Gpr(_) => {}
                        // The push moved rsp down a word.
                        X64Loc::GprSpill(s) => x64::load_disp(&mut code, 8, RAX, RSP, spill_off(spill_base, s) + 8),
                        X64Loc::None => {
                            let cval = at_opt(&const_u64, to_idx(e)).ok_or(TierError::Refused {
                                tier: TIER,
                                inst: Some(e),
                                what: "unallocated x64 GPR",
                            })?;
                            x64::mov_imm64(&mut code, RAX, cval);
                        }
                        _ => return Err(TierError::Refused { tier: TIER, inst: Some(e), what: "expected x64 GPR" }),
                    }
                    x64::lock_cmpxchg(&mut code, u8_of(w / 8), R11, R10);
                    x64::setcc_zext(&mut code, Cc::E, R10);
                    x64::mov_rr(&mut code, true, R11, RAX);
                    narrow_x64(&mut code, R11, w);
                    x64::pop_r64(&mut code, RAX);
                    let [p0, p1, ..] = parts_at(&parts, inst);
                    put_gpr(&mut code, p0, R11)?;
                    put_gpr(&mut code, p1, R10)?;
                }
                Op::Fence => {
                    if !Flags(at_u8(view.flags, inst)).contains(Flags::SINGLE_THREAD)
                        && Flags(at_u8(view.flags, inst)).ordering() == Some(Ordering::SeqCst)
                    {
                        x64::mfence(&mut code);
                    }
                }
                Op::DataAddr => {
                    let (rd, sp) = dst_gpr(inst)?;
                    let rec = view.reference(RefId(at_u32(view.data, inst)));
                    match RefKind::from_word(rec.kind) {
                        Some(RefKind::Static) => {
                            let target = resolve_outside(names, Outside::Static(rec.place), Space::Static, true, &mut out, inst)?;
                            let disp_at = u32_of(x64::mov_rip_got(&mut code, rd));
                            out.relocs.push(Reloc { at: disp_at, in_relro: false, kind: RelocKind::GotPc32, target, addend: -4 });
                        }
                        Some(RefKind::Vtable) => {
                            let target = resolve_outside(names, Outside::Vtable(rec.place), Space::Vtable, false, &mut out, inst)?;
                            let disp_at = u32_of(x64::mov_rip_got(&mut code, rd));
                            out.relocs.push(Reloc { at: disp_at, in_relro: false, kind: RelocKind::GotPc32, target, addend: -4 });
                        }
                        Some(RefKind::Data) => {
                            // The row, the rows it points at, its pointers' words and its
                            // positions, once per function (isel.rs, shared).
                            let off = i64::from(place_data_row(rec.place, &view, names, &mut data_relro_off, &mut out, inst, alloc)?);
                            let disp_at = u32_of(x64::lea_rip_rel(&mut code, rd));
                            out.relocs.push(Reloc { at: disp_at, in_relro: false, kind: RelocKind::Pc32, target: OWN_RELRO, addend: off - 4 });
                        }
                        _ => return Err(TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what: "unsupported x64 data_addr" }),
                    }
                    if let Some(s) = sp {
                        x64::store_disp(&mut code, 8, rd, RSP, spill_off(spill_base, s));
                    }
                }
                Op::TlsAddr => {
                    // A thread-local's address by index (blaze-code tls.rs; isel's AArch64 form is
                    // the model): `root_at = %fs:0 + root_offset(DESC.root)`, the thread's table
                    // `*root_at`; its slot `index` when the table is there, long enough and the
                    // slot set, else the getter `(desc, index, root_at)`. rdi, rsi, rdx hold desc,
                    // index and root_at (saved and restored); the answer is built in r11.
                    let (rd, sp) = dst_gpr(inst)?;
                    let rec = view.reference(RefId(at_u32(view.data, inst)));
                    let desc_t = resolve_outside(names, Outside::TlsDesc, Space::Static, false, &mut out, inst)?;
                    let idx_t = resolve_outside(names, Outside::Tls(rec.place), Space::Tls, false, &mut out, inst)?;
                    let getter_t = resolve_outside(names, Outside::TlsGetter, Space::Func, false, &mut out, inst)?;
                    x64::push_r64(&mut code, RDI);
                    x64::push_r64(&mut code, RSI);
                    x64::push_r64(&mut code, RDX);
                    let d = u32_of(x64::mov_rip_got(&mut code, RDI));
                    out.relocs.push(Reloc { at: d, in_relro: false, kind: RelocKind::GotPc32, target: desc_t, addend: -4 });
                    x64::load_disp(&mut code, 8, RDX, RDI, blaze_code::tls::DESC_ROOT);
                    // root_offset: the low 63 bits, sign-extended from bit 62.
                    x64::shift_ri(&mut code, true, 4, RDX, 1);
                    x64::shift_ri(&mut code, true, 7, RDX, 1);
                    x64::mov_fs0(&mut code, R10);
                    x64::alu_rr(&mut code, true, 0x01, RDX, R10);
                    let d = u32_of(x64::mov_rip_got(&mut code, RSI));
                    out.relocs.push(Reloc { at: d, in_relro: false, kind: RelocKind::GotPc32, target: idx_t, addend: -4 });
                    x64::load_disp(&mut code, 8, R10, RDX, 0);
                    x64::test_rr(&mut code, true, R10, R10);
                    let no_table = x64::jcc_rel32(&mut code, Cc::E);
                    x64::load_disp(&mut code, 8, R11, R10, blaze_code::tls::TABLE_LEN);
                    x64::alu_rr(&mut code, true, 0x39, RSI, R11);
                    let too_short = x64::jcc_rel32(&mut code, Cc::Ae);
                    x64::lea_sib(&mut code, true, R11, R10, RSI, 3, blaze_code::tls::TABLE_SLOTS);
                    x64::load_disp(&mut code, 8, R11, R11, 0);
                    x64::test_rr(&mut code, true, R11, R11);
                    let found = x64::jcc_rel32(&mut code, Cc::Ne);
                    let slow = code.len();
                    patch_rel32(&mut code, no_table, slow);
                    patch_rel32(&mut code, too_short, slow);
                    // The getter is a call the allocator does not see: every other caller-saved
                    // register is kept across it (rax, rcx, r8, r9, every vector register), and
                    // rsp is 16-aligned for the call whatever it was (a frameless leaf's is not).
                    for r in [RAX, RCX, R8, R9] {
                        x64::push_r64(&mut code, r);
                    }
                    x64::mov_rr(&mut code, true, R10, RSP);
                    x64::alu_ri(&mut code, true, 4, RSP, -16);
                    let lane = if has_ymm { 32 } else { 16 };
                    x64::alu_ri(&mut code, true, 5, RSP, 16 * lane);
                    for v in 0..16u8 {
                        let at = i32::from(v) * lane;
                        if has_ymm { x64::vmovdqu_store(&mut code, true, v, RSP, at) } else { x64::movdqu_store(&mut code, v, RSP, at) }
                    }
                    x64::push_r64(&mut code, R10);
                    x64::alu_ri(&mut code, true, 5, RSP, 8);
                    let g = u32_of(x64::call_rip_got(&mut code));
                    out.relocs.push(Reloc { at: g, in_relro: false, kind: RelocKind::GotPc32, target: getter_t, addend: -4 });
                    x64::mov_rr(&mut code, true, R11, RAX);
                    x64::alu_ri(&mut code, true, 0, RSP, 8);
                    x64::pop_r64(&mut code, R10);
                    for v in 0..16u8 {
                        let at = i32::from(v) * lane;
                        if has_ymm { x64::vmovdqu_load(&mut code, true, v, RSP, at) } else { x64::movdqu_load(&mut code, v, RSP, at) }
                    }
                    x64::mov_rr(&mut code, true, RSP, R10);
                    for r in [R9, R8, RCX, RAX] {
                        x64::pop_r64(&mut code, r);
                    }
                    let here = code.len();
                    patch_rel32(&mut code, found, here);
                    x64::pop_r64(&mut code, RDX);
                    x64::pop_r64(&mut code, RSI);
                    x64::pop_r64(&mut code, RDI);
                    x64::mov_rr(&mut code, true, rd, R11);
                    if let Some(s) = sp {
                        x64::store_disp(&mut code, 8, rd, RSP, spill_off(spill_base, s));
                    }
                }
                Op::FuncAddr => {
                    let (rd, sp) = dst_gpr(inst)?;
                    let rec = view.reference(RefId(at_u32(view.data, inst)));
                    let target = resolve_outside(names, Outside::Func(rec.place), Space::Func, true, &mut out, inst)?;
                    let disp_at = u32_of(x64::mov_rip_got(&mut code, rd));
                    out.relocs.push(Reloc { at: disp_at, in_relro: false, kind: RelocKind::GotPc32, target, addend: -4 });
                    if let Some(s) = sp {
                        x64::store_disp(&mut code, 8, rd, RSP, spill_off(spill_base, s));
                    }
                }
                Op::Neg | Op::Not => {
                    let (rd, sp) = dst_gpr(inst)?;
                    let rs = load_gpr(&mut code, at_u32(view.data, inst), R10)?;
                    let w64 = bits != 32;
                    if rd != rs {
                        x64::mov_rr(&mut code, w64, rd, rs);
                    }
                    if op == Op::Neg {
                        x64::neg_r(&mut code, w64, rd);
                    } else {
                        x64::not_r(&mut code, w64, rd);
                    }
                    if bits < 32 {
                        narrow_x64(&mut code, rd, bits);
                    }
                    if let Some(s) = sp {
                        x64::store_disp(&mut code, 8, rd, RSP, spill_off(spill_base, s));
                    }
                }
                Op::Add => {
                    let (rd, sp) = dst_gpr(inst)?;
                    let w64 = bits != 32;
                    if let X64Fusion::LeaAddScale { a, b: sb, scale_log2, .. } = at_fusion(&fusion, inst) {
                        let ra = load_gpr(&mut code, a, R10)?;
                        let rb = load_gpr(&mut code, sb, R11)?;
                        x64::lea_sib(&mut code, w64, rd, ra, rb, scale_log2, 0);
                    } else {
                        let at = to_idx(at_u32(view.data, inst));
                        let (lhs, rhs) = (at_u32(view.extra, at), at_u32(view.extra, at + 1));
                        if let Some(imm) = at_opt(&const_u64, to_idx(rhs)).and_then(imm32_of) {
                            let rl = load_gpr(&mut code, lhs, R10)?;
                            if rd == rl {
                                x64::alu_ri(&mut code, w64, 0, rd, imm);
                            } else {
                                x64::lea_base_disp(&mut code, w64, rd, rl, imm);
                            }
                        } else if let Some(imm) = at_opt(&const_u64, to_idx(lhs)).and_then(imm32_of) {
                            let rr = load_gpr(&mut code, rhs, R10)?;
                            if rd == rr {
                                x64::alu_ri(&mut code, w64, 0, rd, imm);
                            } else {
                                x64::lea_base_disp(&mut code, w64, rd, rr, imm);
                            }
                        } else {
                            let rl = load_gpr(&mut code, lhs, R10)?;
                            let rr = load_gpr(&mut code, rhs, R11)?;
                            if rd != rl && rd != rr {
                                // 3-operand non-destructive `lea rd, [rl + rr]`!
                                x64::lea_sib(&mut code, w64, rd, rl, rr, 0, 0);
                            } else if rd == rl {
                                x64::alu_rr(&mut code, w64, 0x01, rd, rr);
                            } else {
                                x64::alu_rr(&mut code, w64, 0x01, rd, rl);
                            }
                        }
                        if bits < 32 {
                            narrow_x64(&mut code, rd, bits);
                        }
                    }
                    if let Some(s) = sp {
                        x64::store_disp(&mut code, 8, rd, RSP, spill_off(spill_base, s));
                    }
                }
                Op::Sub => {
                    let at = to_idx(at_u32(view.data, inst));
                    let (lhs, rhs) = (at_u32(view.extra, at), at_u32(view.extra, at + 1));
                    let (rd, sp) = dst_gpr(inst)?;
                    let w64 = bits != 32;
                    if let Some(imm) = at_opt(&const_u64, to_idx(rhs)).and_then(imm32_of) {
                        let rl = load_gpr(&mut code, lhs, R10)?;
                        if rd == rl {
                            x64::alu_ri(&mut code, w64, 5, rd, imm);
                        } else if let Some(neg_imm) = imm.checked_neg() {
                            x64::lea_base_disp(&mut code, w64, rd, rl, neg_imm);
                        } else {
                            x64::mov_rr(&mut code, w64, rd, rl);
                            x64::alu_ri(&mut code, w64, 5, rd, imm);
                        }
                    } else {
                        let rl = load_gpr(&mut code, lhs, R10)?;
                        let rr = load_gpr(&mut code, rhs, R11)?;
                        if rd == rr && rd != rl {
                            x64::mov_rr(&mut code, w64, R11, rr);
                            x64::mov_rr(&mut code, w64, rd, rl);
                            x64::alu_rr(&mut code, w64, 0x29, rd, R11);
                        } else {
                            if rd != rl {
                                x64::mov_rr(&mut code, w64, rd, rl);
                            }
                            x64::alu_rr(&mut code, w64, 0x29, rd, rr);
                        }
                    }
                    if bits < 32 {
                        narrow_x64(&mut code, rd, bits);
                    }
                    if let Some(s) = sp {
                        x64::store_disp(&mut code, 8, rd, RSP, spill_off(spill_base, s));
                    }
                }
                Op::Mul => {
                    let at = to_idx(at_u32(view.data, inst));
                    let (lhs, rhs) = (at_u32(view.extra, at), at_u32(view.extra, at + 1));
                    let (rd, sp) = dst_gpr(inst)?;
                    let w64 = bits != 32;
                    let imm_pair = if let Some(c) = at_opt(&const_u64, to_idx(rhs)).and_then(imm32_of) {
                        Some((lhs, c))
                    } else if let Some(c) = at_opt(&const_u64, to_idx(lhs)).and_then(imm32_of) {
                        Some((rhs, c))
                    } else {
                        None
                    };
                    if let Some((x, c)) = imm_pair {
                        let rx = load_gpr(&mut code, x, R10)?;
                        // 1-cycle `lea` for `*3`, `*5`, `*9`!
                        match c {
                            3 => x64::lea_sib(&mut code, w64, rd, rx, rx, 1, 0),
                            5 => x64::lea_sib(&mut code, w64, rd, rx, rx, 2, 0),
                            9 => x64::lea_sib(&mut code, w64, rd, rx, rx, 3, 0),
                            _ => x64::imul_rri(&mut code, w64, rd, rx, c),
                        }
                    } else {
                        let rl = load_gpr(&mut code, lhs, R10)?;
                        let rr = load_gpr(&mut code, rhs, R11)?;
                        if rd == rr && rd != rl {
                            x64::imul_rr(&mut code, w64, rd, rl);
                        } else {
                            if rd != rl {
                                x64::mov_rr(&mut code, w64, rd, rl);
                            }
                            x64::imul_rr(&mut code, w64, rd, rr);
                        }
                    }
                    if bits < 32 {
                        narrow_x64(&mut code, rd, bits);
                    }
                    if let Some(s) = sp {
                        x64::store_disp(&mut code, 8, rd, RSP, spill_off(spill_base, s));
                    }
                }
                Op::And | Op::Or | Op::Xor => {
                    let at = to_idx(at_u32(view.data, inst));
                    let (lhs, rhs) = (at_u32(view.extra, at), at_u32(view.extra, at + 1));
                    let (rd, sp) = dst_gpr(inst)?;
                    let w64 = bits != 32;
                    let (rr_op, ri_ext) = match op {
                        Op::And => (0x21u8, 4u8),
                        Op::Or => (0x09, 1),
                        _ => (0x31, 6),
                    };
                    let imm_pair = if let Some(c) = at_opt(&const_u64, to_idx(rhs)).and_then(imm32_of) {
                        Some((lhs, c))
                    } else if let Some(c) = at_opt(&const_u64, to_idx(lhs)).and_then(imm32_of) {
                        Some((rhs, c))
                    } else {
                        None
                    };
                    if let Some((x, c)) = imm_pair {
                        let rx = load_gpr(&mut code, x, R10)?;
                        if rd != rx {
                            x64::mov_rr(&mut code, w64, rd, rx);
                        }
                        x64::alu_ri(&mut code, w64, ri_ext, rd, c);
                    } else {
                        let rl = load_gpr(&mut code, lhs, R10)?;
                        let rr = load_gpr(&mut code, rhs, R11)?;
                        if rd == rr && rd != rl {
                            x64::alu_rr(&mut code, w64, rr_op, rd, rl);
                        } else {
                            if rd != rl {
                                x64::mov_rr(&mut code, w64, rd, rl);
                            }
                            x64::alu_rr(&mut code, w64, rr_op, rd, rr);
                        }
                    }
                    if let Some(s) = sp {
                        x64::store_disp(&mut code, 8, rd, RSP, spill_off(spill_base, s));
                    }
                }
                Op::Shl | Op::Lshr | Op::Ashr | Op::Rotl | Op::Rotr => {
                    let at = to_idx(at_u32(view.data, inst));
                    let (lhs, rhs) = (at_u32(view.extra, at), at_u32(view.extra, at + 1));
                    let (rd, sp) = dst_gpr(inst)?;
                    let w64 = bits != 32;
                    let ext = match op {
                        Op::Rotl => 0u8,
                        Op::Rotr => 1,
                        Op::Shl => 4,
                        Op::Lshr => 5,
                        _ => 7,
                    };
                    // An 8- or 16-bit value is shifted or rotated at its own width (its register's
                    // bits above it are zero, so a wider `sar` would fill with zeros and a wider
                    // rotate would carry bits out of it), by a count taken modulo that width.
                    let narrow = bits == 8 || bits == 16;
                    let rl = load_gpr(&mut code, lhs, R10)?;
                    if let Some(k) = at_opt(&const_u64, to_idx(rhs)) {
                        let sh = u8_of(k & u64::from(bits - 1));
                        if rd != rl {
                            x64::mov_rr(&mut code, w64, rd, rl);
                        }
                        if sh > 0 && narrow {
                            x64::shift_ri_narrow(&mut code, bits, ext, rd, sh);
                        } else if sh > 0 {
                            x64::shift_ri(&mut code, w64, ext, rd, sh);
                        }
                    } else if narrow {
                        // By `cl`, which the hardware takes modulo 32 at these widths: a shift's
                        // count is masked to the width first (a rotate's is the same either way).
                        // The count goes to `r11` before `rd` is written, as `rd` may be its
                        // register; `rcx` is pushed unless it is `rd`.
                        let rr = load_gpr(&mut code, rhs, R11)?;
                        if rr != R11 {
                            x64::mov_rr(&mut code, true, R11, rr);
                        }
                        let save_rcx = rd != RCX;
                        if save_rcx {
                            x64::push_r64(&mut code, RCX);
                        }
                        let target = if rd == RCX { R10 } else { rd };
                        if target != rl {
                            x64::mov_rr(&mut code, true, target, rl);
                        }
                        x64::mov_rr(&mut code, true, RCX, R11);
                        if !matches!(op, Op::Rotl | Op::Rotr) {
                            x64::alu_ri(&mut code, false, 4, RCX, i32_of(bits - 1)); // and ecx, bits - 1
                        }
                        x64::shift_cl_narrow(&mut code, bits, ext, target);
                        if rd == RCX {
                            x64::mov_rr(&mut code, true, RCX, R10);
                        }
                        if save_rcx {
                            x64::pop_r64(&mut code, RCX);
                        }
                    } else if has_bmi2 && matches!(op, Op::Shl | Op::Lshr | Op::Ashr) && (bits == 64 || bits == 32) {
                        // BMI2 3-operand variable shift (`shlx`/`shrx`/`sarx`) — ZERO `rcx` clobber!
                        let rr = load_gpr(&mut code, rhs, R11)?;
                        let pp = match op {
                            Op::Shl => 1u8,
                            Op::Ashr => 2,
                            _ => 3, // Op::Lshr
                        };
                        x64::bmi2_shiftx(&mut code, w64, pp, rd, rl, rr);
                    } else {
                        // By `cl` (taken modulo 32 or 64 by the hardware, as LIR takes it). The
                        // count goes to `r11` before `rd` is written, as `rd` may be its register;
                        // `rcx` is pushed unless it is `rd` or already holds the count.
                        let rr = load_gpr(&mut code, rhs, R11)?;
                        if rr != R11 {
                            x64::mov_rr(&mut code, true, R11, rr);
                        }
                        let save_rcx = rr != RCX && rd != RCX;
                        if save_rcx {
                            x64::push_r64(&mut code, RCX);
                        }
                        let target = if rd == RCX { R10 } else { rd };
                        if target != rl {
                            x64::mov_rr(&mut code, w64, target, rl);
                        }
                        if rr != RCX {
                            x64::mov_rr(&mut code, true, RCX, R11);
                        }
                        x64::shift_cl(&mut code, w64, ext, target);
                        if rd == RCX {
                            x64::mov_rr(&mut code, true, RCX, R10);
                        }
                        if save_rcx {
                            x64::pop_r64(&mut code, RCX);
                        }
                    }
                    if bits < 32 {
                        narrow_x64(&mut code, rd, bits);
                    }
                    if let Some(s) = sp {
                        x64::store_disp(&mut code, 8, rd, RSP, spill_off(spill_base, s));
                    }
                }
                Op::Udiv | Op::Urem | Op::Sdiv | Op::Srem | Op::Umulhi | Op::Smulhi => {
                    let at = to_idx(at_u32(view.data, inst));
                    let ra_v = at_u32(view.extra, at);
                    let rb_v = at_u32(view.extra, at + 1);
                    let (rd, sp) = dst_gpr(inst)?;
                    // BMI2 `mulx` fast path for `Umulhi` and Granlund–Montgomery magic `udiv`:
                    // saves ZERO `RAX` and touches ZERO `RFLAGS`!
                    if has_bmi2
                        && bits == 64
                        && (op == Op::Umulhi
                            || (op == Op::Udiv && at_opt(&const_u64, to_idx(rb_v)).and_then(compute_magic_udiv64).is_some()))
                    {
                        let save_rdx = rd != RDX;
                        if save_rdx {
                            x64::push_r64(&mut code, RDX);
                        }
                        let sp_adj = if save_rdx { 8i32 } else { 0i32 };
                        let load_adj_bmi2 = |buf: &mut Vec<u8, Alloc<'a>>, v: u32, scratch: XReg| -> Result<XReg, TierError> {
                            match at_loc(&loc_of, to_idx(v)) {
                                X64Loc::Gpr(r) => Ok(r),
                                X64Loc::GprSpill(s) => {
                                    x64::load_disp(buf, 8, scratch, RSP, spill_off(spill_base.wrapping_add(sp_adj), s));
                                    Ok(scratch)
                                }
                                X64Loc::None => {
                                    x64::mov_imm64(buf, scratch, at_opt(&const_u64, to_idx(v)).unwrap_or(0));
                                    Ok(scratch)
                                }
                                _ => Err(TierError::Refused { tier: TIER, inst: Some(v), what: "expected x64 GPR" }),
                            }
                        };
                        let mut ra = load_adj_bmi2(&mut code, ra_v, R10)?;
                        if op == Op::Umulhi {
                            let rb = load_adj_bmi2(&mut code, rb_v, R11)?;
                            if ra == RDX {
                                x64::bmi2_mulx(&mut code, R10, R11, rb);
                            } else if rb == RDX {
                                x64::bmi2_mulx(&mut code, R10, R11, ra);
                            } else {
                                x64::mov_rr(&mut code, true, RDX, ra);
                                x64::bmi2_mulx(&mut code, R10, R11, rb);
                            }
                        } else {
                            let plan = at_opt(&const_u64, to_idx(rb_v))
                                .and_then(compute_magic_udiv64)
                                .ok_or(TierError::Refused {
                                    tier: TIER,
                                    inst: Some(u32_of(inst)),
                                    what: "missing magic udiv64 plan",
                                })?;
                            if ra == RDX {
                                x64::mov_rr(&mut code, true, R10, RDX);
                                ra = R10;
                            }
                            match plan {
                                MagicUdiv64::CompareGe(d) => {
                                    x64::mov_imm64(&mut code, R11, d);
                                    x64::alu_rr(&mut code, true, 0x39, ra, R11);
                                    x64::setcc_zext(&mut code, Cc::Ae, R10);
                                }
                                MagicUdiv64::MulShift { magic, shift } => {
                                    x64::mov_imm64(&mut code, RDX, magic);
                                    x64::bmi2_mulx(&mut code, R10, R11, ra); // R10 = umulh(magic, ra)
                                    if shift > 0 {
                                        x64::shift_ri(&mut code, true, 5, R10, u8_of(shift));
                                    }
                                }
                                MagicUdiv64::MulAddShift { magic, post_shift } => {
                                    if ra != R10 {
                                        x64::mov_rr(&mut code, true, R10, ra);
                                    }
                                    x64::mov_imm64(&mut code, RDX, magic);
                                    x64::bmi2_mulx(&mut code, RDX, R11, R10); // RDX = q
                                    x64::alu_rr(&mut code, true, 0x29, R10, RDX); // R10 = ra - q
                                    x64::shift_ri(&mut code, true, 5, R10, 1); // >> 1
                                    x64::alu_rr(&mut code, true, 0x01, R10, RDX); // + q
                                    if post_shift > 0 {
                                        x64::shift_ri(&mut code, true, 5, R10, u8_of(post_shift));
                                    }
                                }
                            }
                        }
                        if save_rdx {
                            x64::pop_r64(&mut code, RDX);
                        }
                        if rd != R10 {
                            x64::mov_rr(&mut code, true, rd, R10);
                        }
                        if let Some(s) = sp {
                            x64::store_disp(&mut code, 8, rd, RSP, spill_off(spill_base, s));
                        }
                        inst += 1;
                        continue;
                    }
                    // Preserve `RAX` / `RDX` across fixed-register `mul`/`div`/`idiv` instructions!
                    let save_rax = rd != RAX;
                    let save_rdx = rd != RDX;
                    if save_rax {
                        x64::push_r64(&mut code, RAX);
                    }
                    if save_rdx {
                        x64::push_r64(&mut code, RDX);
                    }
                    // Note: stack pointer shifted by `(save_rax + save_rdx) * 8`!
                    let sp_adj = (if save_rax { 8i32 } else { 0i32 }) + (if save_rdx { 8i32 } else { 0i32 });
                    let load_adj = |buf: &mut Vec<u8, Alloc<'a>>, v: u32, scratch: XReg| -> Result<XReg, TierError> {
                        match at_loc(&loc_of, to_idx(v)) {
                            X64Loc::Gpr(r) => Ok(r),
                            X64Loc::GprSpill(s) => {
                                x64::load_disp(buf, 8, scratch, RSP, spill_off(spill_base.wrapping_add(sp_adj), s));
                                Ok(scratch)
                            }
                            X64Loc::None => {
                                x64::mov_imm64(buf, scratch, at_opt(&const_u64, to_idx(v)).unwrap_or(0));
                                Ok(scratch)
                            }
                            _ => Err(TierError::Refused { tier: TIER, inst: Some(v), what: "expected x64 GPR" }),
                        }
                    };
                    let ra = load_adj(&mut code, ra_v, R10)?;
                    if op == Op::Udiv && bits == 64 {
                        if let Some(plan) = at_opt(&const_u64, to_idx(rb_v)).and_then(compute_magic_udiv64) {
                            match plan {
                                MagicUdiv64::CompareGe(d) => {
                                    x64::mov_imm64(&mut code, R11, d);
                                    x64::alu_rr(&mut code, true, 0x39, ra, R11);
                                    x64::setcc_zext(&mut code, Cc::Ae, R10);
                                }
                                MagicUdiv64::MulShift { magic, shift } => {
                                    x64::mov_rr(&mut code, true, RAX, ra);
                                    x64::mov_imm64(&mut code, R11, magic);
                                    x64::mul_r64(&mut code, R11); // RDX = umulh(ra, magic)
                                    if shift > 0 {
                                        x64::shift_ri(&mut code, true, 5, RDX, u8_of(shift));
                                    }
                                    x64::mov_rr(&mut code, true, R10, RDX);
                                }
                                MagicUdiv64::MulAddShift { magic, post_shift } => {
                                    x64::mov_rr(&mut code, true, R10, ra);
                                    x64::mov_rr(&mut code, true, RAX, ra);
                                    x64::mov_imm64(&mut code, R11, magic);
                                    x64::mul_r64(&mut code, R11); // RDX = q
                                    x64::alu_rr(&mut code, true, 0x29, R10, RDX); // R10 = ra - q
                                    x64::shift_ri(&mut code, true, 5, R10, 1); // >> 1
                                    x64::alu_rr(&mut code, true, 0x01, R10, RDX); // + q
                                    if post_shift > 0 {
                                        x64::shift_ri(&mut code, true, 5, R10, u8_of(post_shift));
                                    }
                                }
                            }
                            if save_rdx {
                                x64::pop_r64(&mut code, RDX);
                            }
                            if save_rax {
                                x64::pop_r64(&mut code, RAX);
                            }
                            if rd != R10 {
                                x64::mov_rr(&mut code, true, rd, R10);
                            }
                            if let Some(s) = sp {
                                x64::store_disp(&mut code, 8, rd, RSP, spill_off(spill_base, s));
                            }
                            inst += 1;
                            continue;
                        }
                    }
                    let rb = load_adj(&mut code, rb_v, R11)?;
                    x64::mov_rr(&mut code, true, R11, rb);
                    x64::mov_rr(&mut code, true, RAX, ra);
                    if bits < 64 && matches!(op, Op::Sdiv | Op::Srem | Op::Smulhi) {
                        // A narrow value is held zero-extended: a signed operation reads its sign.
                        for operand in [RAX, R11] {
                            match bits {
                                8 => x64::movsx_b(&mut code, operand, operand),
                                16 => x64::movsx_w(&mut code, operand, operand),
                                32 => x64::movsxd(&mut code, operand, operand),
                                _ => {}
                            }
                        }
                    }
                    match op {
                        // The high half at the type's own width: a product of two narrow values fits
                        // the register, and its bits from `bits` up are the answer (narrowed below).
                        // The one-operand multiply's RDX is the half above bit 64, which is no part of it.
                        Op::Umulhi | Op::Smulhi if bits < 64 => {
                            x64::imul_rr(&mut code, true, RAX, R11);
                            x64::shift_ri(&mut code, true, 5, RAX, u8_of(bits));
                            x64::mov_rr(&mut code, true, R10, RAX);
                        }
                        Op::Umulhi => {
                            x64::mul_r64(&mut code, R11);
                            x64::mov_rr(&mut code, true, R10, RDX);
                        }
                        Op::Smulhi => {
                            x64::imul_1op_r64(&mut code, R11);
                            x64::mov_rr(&mut code, true, R10, RDX);
                        }
                        Op::Udiv | Op::Urem => {
                            x64::mov_imm64(&mut code, RDX, 0);
                            x64::div_r64(&mut code, R11);
                            x64::mov_rr(&mut code, true, R10, if op == Op::Udiv { RAX } else { RDX });
                        }
                        Op::Sdiv | Op::Srem => {
                            x64::cqo(&mut code);
                            x64::idiv_r64(&mut code, R11);
                            x64::mov_rr(&mut code, true, R10, if op == Op::Sdiv { RAX } else { RDX });
                        }
                        _ => {
                            return Err(TierError::Refused {
                                tier: TIER,
                                inst: Some(u32_of(inst)),
                                what: "unsupported x64 div/mulhi op",
                            });
                        }
                    }
                    if save_rdx {
                        x64::pop_r64(&mut code, RDX);
                    }
                    if save_rax {
                        x64::pop_r64(&mut code, RAX);
                    }
                    if rd != R10 {
                        x64::mov_rr(&mut code, true, rd, R10);
                    }
                    if bits < 64 {
                        narrow_x64(&mut code, rd, bits);
                    }
                    if let Some(s) = sp {
                        x64::store_disp(&mut code, 8, rd, RSP, spill_off(spill_base, s));
                    }
                }
                Op::Umin | Op::Umax | Op::Smin | Op::Smax => {
                    let at = to_idx(at_u32(view.data, inst));
                    let (rd, sp) = dst_gpr(inst)?;
                    let rl = load_gpr(&mut code, at_u32(view.extra, at), R10)?;
                    let rr = load_gpr(&mut code, at_u32(view.extra, at + 1), R11)?;
                    let cc = match op {
                        Op::Umin => Cc::A,
                        Op::Umax => Cc::B,
                        Op::Smin => Cc::G,
                        _ => Cc::L,
                    };
                    let w64 = bits != 32;
                    if matches!(op, Op::Smin | Op::Smax) && bits < 32 {
                        // A narrow value is held zero-extended, so its sign is not the register's:
                        // both are sign-extended to be compared, and the chosen one narrowed again.
                        let extend = if bits == 8 { x64::movsx_b } else { x64::movsx_w };
                        extend(&mut code, R10, rl);
                        extend(&mut code, R11, rr);
                        x64::alu_rr(&mut code, true, 0x39, R10, R11);
                        x64::cmovcc(&mut code, true, cc, R10, R11);
                        narrow_x64(&mut code, R10, bits);
                        x64::mov_rr(&mut code, true, rd, R10);
                    } else {
                        x64::alu_rr(&mut code, w64, 0x39, rl, rr);
                        if rd != rl {
                            x64::mov_rr(&mut code, w64, rd, rl);
                        }
                        x64::cmovcc(&mut code, w64, cc, rd, rr);
                    }
                    if let Some(s) = sp {
                        x64::store_disp(&mut code, 8, rd, RSP, spill_off(spill_base, s));
                    }
                }
                Op::Clz | Op::Ctz | Op::Popcnt | Op::Bswap => {
                    let (rd, sp) = dst_gpr(inst)?;
                    let rs = load_gpr(&mut code, at_u32(view.data, inst), R10)?;
                    let w64 = bits != 32;
                    match op {
                        Op::Clz => {
                            x64::lzcnt(&mut code, w64, rd, rs);
                            if bits < 32 {
                                x64::alu_ri(&mut code, true, 5, rd, i32_of(64 - bits));
                            }
                        }
                        Op::Ctz if bits < 32 => {
                            // A stop bit just above the value, so a zero counts `bits`, not 32.
                            if rd != rs {
                                x64::mov_rr(&mut code, false, rd, rs);
                            }
                            x64::alu_ri(&mut code, false, 1, rd, 1i32 << bits); // or
                            x64::tzcnt(&mut code, false, rd, rd);
                        }
                        Op::Ctz => x64::tzcnt(&mut code, w64, rd, rs),
                        Op::Popcnt => x64::popcnt(&mut code, w64, rd, rs),
                        Op::Bswap => {
                            if rd != rs {
                                x64::mov_rr(&mut code, w64, rd, rs);
                            }
                            if bits == 64 || bits == 32 {
                                x64::bswap(&mut code, bits == 64, rd);
                            } else if bits == 16 {
                                // The two bytes swapped into the top half, then shifted down.
                                x64::bswap(&mut code, false, rd);
                                x64::shift_ri(&mut code, false, 5, rd, 16);
                            }
                        }
                        _ => {
                            return Err(TierError::Refused {
                                tier: TIER,
                                inst: Some(u32_of(inst)),
                                what: "unsupported x64 bitop",
                            });
                        }
                    }
                    if let Some(s) = sp {
                        x64::store_disp(&mut code, 8, rd, RSP, spill_off(spill_base, s));
                    }
                }
                Op::Icmp => {
                    let at = to_idx(at_u32(view.data, inst));
                    let cond = IntCond::from_word(at_u32(view.extra, at)).ok_or(TierError::Refused {
                        tier: TIER,
                        inst: Some(u32_of(inst)),
                        what: "invalid x86-64 icmp cond",
                    })?;
                    let (a, bv) = (at_u32(view.extra, at + 1), at_u32(view.extra, at + 2));
                    let (rd, sp) = dst_gpr(inst)?;
                    emit_cmp_x64(&mut code, cond, a, bv, ty_at(view.tys, to_idx(a)))?;
                    x64::setcc_zext(&mut code, cc_of(cond), rd);
                    if let Some(s) = sp {
                        x64::store_disp(&mut code, 8, rd, RSP, spill_off(spill_base, s));
                    }
                }
                Op::Fcmp => {
                    let at = to_idx(at_u32(view.data, inst));
                    let cond = FloatCond::from_word(at_u32(view.extra, at)).ok_or(TierError::Refused {
                        tier: TIER,
                        inst: Some(u32_of(inst)),
                        what: "invalid x86-64 fcmp cond",
                    })?;
                    let (a, bv) = (at_u32(view.extra, at + 1), at_u32(view.extra, at + 2));
                    let double = is_fp_ty(ty_at(view.tys, to_idx(a))).ok_or(TierError::Refused {
                        tier: TIER,
                        inst: Some(u32_of(inst)),
                        what: "non-fp x86-64 fcmp",
                    })?;
                    let (rd, sp) = dst_gpr(inst)?;
                    match cond {
                        FloatCond::False => x64::mov_imm64(&mut code, rd, 0),
                        FloatCond::True => x64::mov_imm64(&mut code, rd, 1),
                        _ => {
                            let va = load_xmm(&mut code, a, double, XMM14)?;
                            let vb = load_xmm(&mut code, bv, double, XMM15)?;
                            // `ucomisd`/`ucomiss` sets ZF=PF=CF=1 on NaN; swap operands for `<`/`<=`
                            // so `A` (`CF=0 && ZF=0`) and `Ae` (`CF=0`) automatically reject NaN!
                            match cond {
                                FloatCond::Ogt => {
                                    x64::ucomis(&mut code, double, va, vb);
                                    x64::setcc_zext(&mut code, Cc::A, rd);
                                }
                                FloatCond::Oge => {
                                    x64::ucomis(&mut code, double, va, vb);
                                    x64::setcc_zext(&mut code, Cc::Ae, rd);
                                }
                                FloatCond::Olt => {
                                    x64::ucomis(&mut code, double, vb, va);
                                    x64::setcc_zext(&mut code, Cc::A, rd);
                                }
                                FloatCond::Ole => {
                                    x64::ucomis(&mut code, double, vb, va);
                                    x64::setcc_zext(&mut code, Cc::Ae, rd);
                                }
                                FloatCond::Oeq => {
                                    x64::ucomis(&mut code, double, va, vb);
                                    x64::setcc_zext(&mut code, Cc::E, rd);
                                    x64::setcc_zext(&mut code, Cc::Np, R11);
                                    x64::alu_rr(&mut code, false, 0x21, rd, R11);
                                }
                                FloatCond::One => {
                                    x64::ucomis(&mut code, double, va, vb);
                                    x64::setcc_zext(&mut code, Cc::Ne, rd);
                                    x64::setcc_zext(&mut code, Cc::Np, R11);
                                    x64::alu_rr(&mut code, false, 0x21, rd, R11);
                                }
                                FloatCond::Ord => {
                                    x64::ucomis(&mut code, double, va, vb);
                                    x64::setcc_zext(&mut code, Cc::Np, rd);
                                }
                                FloatCond::Uno => {
                                    x64::ucomis(&mut code, double, va, vb);
                                    x64::setcc_zext(&mut code, Cc::P, rd);
                                }
                                FloatCond::Ueq => {
                                    x64::ucomis(&mut code, double, va, vb);
                                    x64::setcc_zext(&mut code, Cc::E, rd);
                                }
                                FloatCond::Une => {
                                    x64::ucomis(&mut code, double, va, vb);
                                    x64::setcc_zext(&mut code, Cc::Ne, rd);
                                    x64::setcc_zext(&mut code, Cc::P, R11);
                                    x64::alu_rr(&mut code, false, 0x09, rd, R11);
                                }
                                FloatCond::Ult => {
                                    x64::ucomis(&mut code, double, va, vb);
                                    x64::setcc_zext(&mut code, Cc::B, rd);
                                }
                                FloatCond::Ule => {
                                    x64::ucomis(&mut code, double, va, vb);
                                    x64::setcc_zext(&mut code, Cc::Be, rd);
                                }
                                FloatCond::Ugt => {
                                    x64::ucomis(&mut code, double, vb, va);
                                    x64::setcc_zext(&mut code, Cc::B, rd);
                                }
                                FloatCond::Uge => {
                                    x64::ucomis(&mut code, double, vb, va);
                                    x64::setcc_zext(&mut code, Cc::Be, rd);
                                }
                                FloatCond::False | FloatCond::True => {}
                            }
                        }
                    }
                    if let Some(s) = sp {
                        x64::store_disp(&mut code, 8, rd, RSP, spill_off(spill_base, s));
                    }
                }
                Op::Select if fp_ty.is_some() => {
                    // A float: the condition (held 0 or 1; never fused for a float) tested, then
                    // one move into the result each way.
                    let double = fp_ty == Some(true);
                    let at = to_idx(at_u32(view.data, inst));
                    let (c, t, f) = (at_u32(view.extra, at), at_u32(view.extra, at + 1), at_u32(view.extra, at + 2));
                    let (vd, sp) = dst_xmm(inst)?;
                    let rc = load_gpr(&mut code, c, R10)?;
                    x64::test_rr(&mut code, false, rc, rc);
                    let other = x64::jcc_rel32(&mut code, Cc::E);
                    let vt = load_xmm(&mut code, t, double, XMM14)?;
                    if vt != vd {
                        x64::movfp_rr(&mut code, double, vd, vt);
                    }
                    let done = x64::jmp_rel32(&mut code);
                    let here = code.len();
                    patch_rel32(&mut code, other, here);
                    let vf = load_xmm(&mut code, f, double, XMM15)?;
                    if vf != vd {
                        x64::movfp_rr(&mut code, double, vd, vf);
                    }
                    let here = code.len();
                    patch_rel32(&mut code, done, here);
                    if let Some(s) = sp {
                        x64::store_fp_disp(&mut code, double, vd, RSP, spill_off(spill_base, s));
                    }
                }
                Op::Select => {
                    let at = to_idx(at_u32(view.data, inst));
                    let (t, f) = (at_u32(view.extra, at + 1), at_u32(view.extra, at + 2));
                    let (rd, sp) = dst_gpr(inst)?;
                    let cc = match at_fusion(&fusion, inst) {
                        X64Fusion::CmpSelect { cond, a, b: bv, op_ty } => {
                            emit_cmp_x64(&mut code, cond, a, bv, op_ty)?;
                            cc_of(cond)
                        }
                        _ => {
                            let rc = load_gpr(&mut code, at_u32(view.extra, at), R10)?;
                            x64::test_rr(&mut code, false, rc, rc);
                            Cc::Ne
                        }
                    };
                    let rt = load_gpr(&mut code, t, R10)?;
                    let rf = load_gpr(&mut code, f, R11)?;
                    // `rd = if cc { rt } else { rf }` -> `mov rd, rf; cmovcc rd, rt`!
                    if rd == rt && rd != rf {
                        x64::cmovcc(&mut code, true, cc.invert(), rd, rf);
                    } else {
                        if rd != rf {
                            x64::mov_rr(&mut code, true, rd, rf);
                        }
                        x64::cmovcc(&mut code, true, cc, rd, rt);
                    }
                    if let Some(s) = sp {
                        x64::store_disp(&mut code, 8, rd, RSP, spill_off(spill_base, s));
                    }
                }
                Op::Zext | Op::Trunc => {
                    let (rd, sp) = dst_gpr(inst)?;
                    let rs = load_gpr(&mut code, at_u32(view.data, inst), R10)?;
                    if rd != rs {
                        x64::mov_rr(&mut code, true, rd, rs);
                    }
                    narrow_x64(&mut code, rd, bits);
                    if let Some(s) = sp {
                        x64::store_disp(&mut code, 8, rd, RSP, spill_off(spill_base, s));
                    }
                }
                Op::Sext => {
                    let src_v = at_u32(view.data, inst);
                    let src_bits = ty_at(view.tys, to_idx(src_v)).bits(64);
                    let (rd, sp) = dst_gpr(inst)?;
                    let rs = load_gpr(&mut code, src_v, R10)?;
                    match src_bits {
                        // An `i1` is held as 0 or 1: its sign extension is 0 or -1.
                        1 => {
                            if rd != rs {
                                x64::mov_rr(&mut code, true, rd, rs);
                            }
                            x64::neg_r(&mut code, true, rd);
                        }
                        8 => x64::movsx_b(&mut code, rd, rs),
                        16 => x64::movsx_w(&mut code, rd, rs),
                        32 => x64::movsxd(&mut code, rd, rs),
                        _ => {
                            if rd != rs {
                                x64::mov_rr(&mut code, true, rd, rs);
                            }
                        }
                    }
                    if bits < 64 {
                        narrow_x64(&mut code, rd, bits);
                    }
                    if let Some(s) = sp {
                        x64::store_disp(&mut code, 8, rd, RSP, spill_off(spill_base, s));
                    }
                }
                Op::Fadd | Op::Fsub | Op::Fmul | Op::Fdiv | Op::Fma | Op::Fmuladd => {
                    let double = fp_ty.ok_or(TierError::Refused {
                        tier: TIER,
                        inst: Some(u32_of(inst)),
                        what: "non-fp x86-64 fp op",
                    })?;
                    let (vd, sp) = dst_xmm(inst)?;
                    let at = to_idx(at_u32(view.data, inst));
                    let fma_ops = match (op, at_fusion(&fusion, inst)) {
                        (Op::Fma | Op::Fmuladd, _) if has_fma => {
                            Some((at_u32(view.extra, at), at_u32(view.extra, at + 1), at_u32(view.extra, at + 2)))
                        }
                        (Op::Fadd, X64Fusion::Fma { a, b, acc }) => Some((a, b, acc)),
                        _ => None,
                    };
                    if let Some((a_v, b_v, c_v)) = fma_ops {
                        let loc_a = at_loc(&loc_of, to_idx(a_v));
                        let loc_b = at_loc(&loc_of, to_idx(b_v));
                        let loc_c = at_loc(&loc_of, to_idx(c_v));
                        if let (X64Loc::XmmSpill(sb), true) = (loc_b, sp.is_some() && !matches!(loc_a, X64Loc::Xmm(_)) && !matches!(loc_c, X64Loc::Xmm(_))) {
                            let vc = load_xmm(&mut code, c_v, double, XMM14)?;
                            if vc != vd {
                                x64::movfp_rr(&mut code, double, vd, vc);
                            }
                            let va = load_xmm(&mut code, a_v, double, XMM15)?;
                            x64::fma3_vfmadd231_mem(&mut code, double, false, vd, va, RSP, spill_off(spill_base, sb));
                        } else {
                            let va = load_xmm(&mut code, a_v, double, XMM14)?;
                            let vb = load_xmm(&mut code, b_v, double, XMM15)?;
                            let vc = match loc_c {
                                X64Loc::Xmm(r) => r,
                                _ => {
                                    let dst_c = if vd != va && vd != vb { vd } else if va != XMM14 && vb != XMM14 { XMM14 } else { XMM15 };
                                    load_xmm(&mut code, c_v, double, dst_c)?
                                }
                            };
                            if vd == vc {
                                x64::fma3_vfmadd231(&mut code, double, false, vd, va, vb);
                            } else if vd == va {
                                x64::fma3_vfmadd213(&mut code, double, false, vd, vb, vc);
                            } else if vd == vb {
                                x64::fma3_vfmadd213(&mut code, double, false, vd, va, vc);
                            } else {
                                x64::movfp_rr(&mut code, double, vd, vc);
                                x64::fma3_vfmadd231(&mut code, double, false, vd, va, vb);
                            }
                        }
                    } else if op == Op::Fmuladd {
                        let va = load_xmm(&mut code, at_u32(view.extra, at), double, XMM14)?;
                        let vb = load_xmm(&mut code, at_u32(view.extra, at + 1), double, XMM15)?;
                        if va != XMM14 {
                            x64::movfp_rr(&mut code, double, XMM14, va);
                        }
                        x64::fp_bin(&mut code, double, 0x59, XMM14, vb);
                        let vc = load_xmm(&mut code, at_u32(view.extra, at + 2), double, XMM15)?;
                        x64::fp_bin(&mut code, double, 0x58, XMM14, vc);
                        if vd != XMM14 {
                            x64::movfp_rr(&mut code, double, vd, XMM14);
                        }
                    } else {
                        let va = load_xmm(&mut code, at_u32(view.extra, at), double, XMM14)?;
                        let vb = load_xmm(&mut code, at_u32(view.extra, at + 1), double, XMM15)?;
                        let opc = match op {
                            Op::Fadd => 0x58u8,
                            Op::Fmul => 0x59,
                            Op::Fsub => 0x5c,
                            _ => 0x5e,
                        };
                        if vd == vb && vd != va {
                            x64::movfp_rr(&mut code, double, XMM15, vb);
                            x64::movfp_rr(&mut code, double, vd, va);
                            x64::fp_bin(&mut code, double, opc, vd, XMM15);
                        } else {
                            if vd != va {
                                x64::movfp_rr(&mut code, double, vd, va);
                            }
                            x64::fp_bin(&mut code, double, opc, vd, vb);
                        }
                    }
                    if let Some(s) = sp {
                        x64::store_fp_disp(&mut code, double, vd, RSP, spill_off(spill_base, s));
                    }
                }
                Op::Bitcast => {
                    let src_v = at_u32(view.data, inst);
                    let src_fp = is_fp_ty(ty_at(view.tys, to_idx(src_v)));
                    match (src_fp, fp_ty) {
                        (Some(d), None) => {
                            let (rd, sp) = dst_gpr(inst)?;
                            let vs = load_xmm(&mut code, src_v, d, XMM14)?;
                            x64::mov_xmm_to_gpr(&mut code, d, rd, vs);
                            if let Some(s) = sp {
                                x64::store_disp(&mut code, 8, rd, RSP, spill_off(spill_base, s));
                            }
                        }
                        (None, Some(d)) => {
                            let (vd, sp) = dst_xmm(inst)?;
                            let rs = load_gpr(&mut code, src_v, R10)?;
                            x64::mov_gpr_to_xmm(&mut code, d, vd, rs);
                            if let Some(s) = sp {
                                x64::store_fp_disp(&mut code, d, vd, RSP, spill_off(spill_base, s));
                            }
                        }
                        _ => {
                            let (rd, sp) = dst_gpr(inst)?;
                            let rs = load_gpr(&mut code, src_v, R10)?;
                            if rd != rs {
                                x64::mov_rr(&mut code, true, rd, rs);
                            }
                            if let Some(s) = sp {
                                x64::store_disp(&mut code, 8, rd, RSP, spill_off(spill_base, s));
                            }
                        }
                    }
                }
                Op::Call | Op::CallIndirect | Op::TailCall | Op::TailCallIndirect | Op::Invoke | Op::InvokeIndirect => {
                    let at = to_idx(at_u32(view.data, inst));
                    let sig_id = SigId(at_u32(view.extra, at + 1));
                    // An invoke's operands: the callee, the signature, where it returns to, where
                    // it unwinds to, then the arguments (blaze-lir op.rs).
                    let (args_at, invoke_blocks) = match op {
                        Op::Invoke | Op::InvokeIndirect => (at + 5, Some((at_u32(view.extra, at + 2), at_u32(view.extra, at + 3)))),
                        _ => (at + 3, None),
                    };
                    let argc = to_idx(at_u32(view.extra, args_at - 1));
                    let is_direct = matches!(op, Op::Call | Op::TailCall | Op::Invoke);
                    let is_explicit_tail = matches!(op, Op::TailCall | Op::TailCallIndirect);
                    let is_tail = is_explicit_tail || at_bool(&tail_calls, inst);
                    let direct_target = if is_direct {
                        let rec = view.reference(RefId(at_u32(view.extra, at)));
                        Some(resolve_outside(names, Outside::Func(rec.place), Space::Func, true, &mut out, inst)?)
                    } else {
                        None
                    };
                    gpr_moves.clear();
                    xmm_moves.clear();
                    const_writes.clear();
                    if !is_direct {
                        let cv = at_u32(view.extra, at);
                        gpr_moves.push((X64Loc::Gpr(R11), at_loc(&loc_of, to_idx(cv))));
                    }
                    let (places, _) = sysv_call_places(&view, sig_id, args_at, argc, alloc);
                    let fk = places.iter().filter(|p| matches!(p, ArgAt::Xmm(_))).count();
                    // Stacked arguments are written first, through r10 / xmm14, into the
                    // outgoing area (0.): the register moves after them may use either.
                    for (k, &place) in places.iter().enumerate() {
                        let av = at_u32(view.extra, args_at + k);
                        let avi = to_idx(av);
                        let (ArgAt::Stack(off) | ArgAt::StackPair(off) | ArgAt::StackVec(off) | ArgAt::Memory(off, _)) = place else {
                            continue;
                        };
                        if is_tail {
                            return Err(TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what: "an x86-64 tail call of stacked arguments" });
                        }
                        match (place, is_fp_ty(ty_at(view.tys, avi)), at_loc(&loc_of, avi)) {
                            (ArgAt::StackPair(_), _, X64Loc::WideSpill(s)) => {
                                for w in [0, 8] {
                                    x64::load_disp(&mut code, 8, R10, RSP, spill_off(spill_base, s) + w);
                                    x64::store_disp(&mut code, 8, R10, RSP, off + w);
                                }
                            }
                            (ArgAt::StackPair(_), _, _) => {
                                return Err(TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what: "an x86-64 i128 argument without its home" });
                            }
                            (ArgAt::StackVec(_), _, X64Loc::Xmm(r)) => x64::movdqu_store(&mut code, r, RSP, off),
                            (ArgAt::StackVec(_), _, X64Loc::VecSpill(s)) => {
                                x64::movdqu_load(&mut code, XMM14, RSP, spill_off(spill_base, s));
                                x64::movdqu_store(&mut code, XMM14, RSP, off);
                            }
                            (ArgAt::StackVec(_), _, _) => {
                                return Err(TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what: "an x86-64 vector argument without its home" });
                            }
                            // A `byval` aggregate: its bytes, by falling powers of two, through
                            // xmm14 and r11 (an indirect callee is moved there after).
                            (ArgAt::Memory(_, size), _, _) => {
                                let from = load_gpr(&mut code, av, R10)?;
                                let size = size.cast_signed();
                                let mut at = 0i32;
                                while size - at >= 16 {
                                    x64::movdqu_load(&mut code, XMM14, from, at);
                                    x64::movdqu_store(&mut code, XMM14, RSP, off + at);
                                    at += 16;
                                }
                                for bytes in [8u8, 4, 2, 1] {
                                    if (size - at) & i32::from(bytes) != 0 {
                                        x64::load_disp(&mut code, bytes, R11, from, at);
                                        x64::store_disp(&mut code, bytes, R11, RSP, off + at);
                                        at += i32::from(bytes);
                                    }
                                }
                            }
                            (_, Some(double), _) => {
                                let r = load_xmm(&mut code, av, double, XMM14)?;
                                x64::store_fp_disp(&mut code, double, r, RSP, off);
                            }
                            (_, None, _) => {
                                let r = load_gpr(&mut code, av, R10)?;
                                x64::store_disp(&mut code, 8, r, RSP, off);
                            }
                        }
                    }
                    for (k, &place) in places.iter().enumerate() {
                        let av = at_u32(view.extra, args_at + k);
                        let avi = to_idx(av);
                        let src = at_loc(&loc_of, avi);
                        match place {
                            ArgAt::Stack(_) | ArgAt::StackPair(_) | ArgAt::StackVec(_) | ArgAt::Memory(..) => {}
                            // A 128-bit argument: its home's two words, in the one parallel move.
                            ArgAt::Pair(lo, hi) => {
                                let X64Loc::WideSpill(s) = src else {
                                    return Err(TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what: "an x86-64 i128 argument without its home" });
                                };
                                gpr_moves.push((X64Loc::Gpr(lo), X64Loc::GprSpill(s)));
                                gpr_moves.push((X64Loc::Gpr(hi), X64Loc::GprSpill(s + 1)));
                            }
                            ArgAt::Xmm(_) if src == X64Loc::None => {
                                return Err(TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what: "an x86-64 vector-register argument without its home" });
                            }
                            ArgAt::Xmm(reg) => xmm_moves.push((X64Loc::Xmm(reg), src)),
                            ArgAt::Gpr(reg) => {
                                let dst = X64Loc::Gpr(reg);
                                if src == X64Loc::None {
                                    const_writes.push((dst, at_opt(&const_u64, avi).unwrap_or(0)));
                                } else {
                                    gpr_moves.push((dst, src));
                                }
                            }
                        }
                    }
                    emit_parallel_x64_gpr(&mut code, &mut gpr_moves, spill_base);
                    emit_parallel_x64_xmm(&mut code, &mut xmm_moves, spill_base, has_ymm);
                    for &(dst, val) in const_writes.iter() {
                        if let X64Loc::Gpr(r) = dst {
                            x64::mov_imm64(&mut code, r, val);
                        }
                    }
                    // A signed integer under 32 bits is widened to 32: clang's callees read `edi`
                    // (blaze's own narrow every parameter as they read it).
                    let params = view.sig(sig_id).params;
                    for (p, &place) in params.iter().zip(places.iter()) {
                        if let (ArgAt::Gpr(r), Some(Ext::Sext)) = (place, Ext::from_byte(p.ext)) {
                            sext_x64(&mut code, r, Ty(p.ty).bits(64));
                        }
                    }
                    // A C-variadic callee reads in `al` how many vector registers hold
                    // arguments (System V 3.5.7); rax holds no argument.
                    if view.sigs.get(sig_id.index()).is_some_and(|r| r.bits & blaze_lir::func::SigRec::VARIADIC != 0) {
                        x64::mov_imm64(&mut code, RAX, u64::from(u8_of(fk)));
                    }
                    if is_tail {
                        emit_epilogue(&mut code);
                        if let Some(target) = direct_target {
                            match call_mode {
                                CallMode::DirectBl => {
                                    let disp_at = u32_of(x64::jmp_rel32(&mut code));
                                    out.relocs.push(Reloc { at: disp_at, in_relro: false, kind: RelocKind::Pc32, target, addend: -4 });
                                }
                                CallMode::GotSlot => {
                                    let disp_at = u32_of(x64::jmp_rip_got(&mut code));
                                    out.relocs.push(Reloc { at: disp_at, in_relro: false, kind: RelocKind::GotPc32, target, addend: -4 });
                                }
                            }
                        } else {
                            x64::jmp_r64(&mut code, R11);
                        }
                        inst += if is_explicit_tail { 1 } else { 2 };
                        continue;
                    }
                    let call_start = code.len();
                    if let Some(target) = direct_target {
                        match call_mode {
                            CallMode::DirectBl => {
                                let disp_at = u32_of(x64::call_rel32(&mut code));
                                out.relocs.push(Reloc { at: disp_at, in_relro: false, kind: RelocKind::Pc32, target, addend: -4 });
                            }
                            CallMode::GotSlot => {
                                let disp_at = u32_of(x64::call_rip_got(&mut code));
                                out.relocs.push(Reloc { at: disp_at, in_relro: false, kind: RelocKind::GotPc32, target, addend: -4 });
                            }
                        }
                    } else {
                        x64::call_r64(&mut code, R11);
                    }
                    // Its unwind row: an invoke's lands in its landing block; a plain call's goes
                    // on unwinding, except inside cleanup code, where a call has no row (an
                    // unwind out of a drop ends the program, as Rust asks).
                    let call_row = (u32_of(call_start), u32_of(code.len() - call_start));
                    match invoke_blocks {
                        Some((_, unwind_b)) => pending_unwind.push((call_row.0, call_row.1, Some(unwind_b))),
                        None if !at_bool(&is_cleanup_block, b) => pending_unwind.push((call_row.0, call_row.1, None)),
                        None => {}
                    }
                    if loc != X64Loc::None && ty != Ty::NONE {
                        if let Some(double) = fp_ty {
                            match loc {
                                X64Loc::Xmm(d) if d != 0 => x64::movfp_rr(&mut code, double, d, 0),
                                X64Loc::XmmSpill(s) => x64::store_fp_disp(&mut code, double, 0, RSP, spill_off(spill_base, s)),
                                _ => {}
                            }
                        } else if is_vec128_ty(ty).is_some() {
                            match loc {
                                X64Loc::Xmm(0) => {}
                                X64Loc::Xmm(d) => x64::movdqa_rr(&mut code, d, 0),
                                X64Loc::VecSpill(s) => x64::movdqu_store(&mut code, 0, RSP, spill_off(spill_base, s)),
                                _ => return Err(TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what: "an x86-64 vector result without its home" }),
                            }
                        } else {
                            match loc {
                                X64Loc::Gpr(d) => {
                                    if d != RAX {
                                        x64::mov_rr(&mut code, true, d, RAX);
                                    }
                                    if bits < 64 {
                                        narrow_x64(&mut code, d, bits);
                                    }
                                }
                                X64Loc::GprSpill(s) => {
                                    if bits < 64 {
                                        narrow_x64(&mut code, RAX, bits);
                                    }
                                    x64::store_disp(&mut code, 8, RAX, RSP, spill_off(spill_base, s));
                                }
                                // A 128-bit result: rax:rdx into its home.
                                X64Loc::WideSpill(s) => {
                                    x64::store_disp(&mut code, 8, RAX, RSP, spill_off(spill_base, s));
                                    x64::store_disp(&mut code, 8, RDX, RSP, spill_off(spill_base, s) + 8);
                                }
                                _ => {}
                            }
                        }
                    }
                    if parts_held {
                        // Two results: each from its System V return register into its member
                        // (1b), as one parallel move (a member may be held in the other's register).
                        gpr_moves.clear();
                        xmm_moves.clear();
                        let mut regs = X64RetRegs::default();
                        for (k, &m) in view.members(ty).iter().enumerate() {
                            let m = Ty(m);
                            let reg = regs.next(m);
                            let part = parts_at(&parts, inst).get(k).copied().unwrap_or(u32::MAX);
                            let dst = at_loc(&loc_of, to_idx(part));
                            if dst == X64Loc::None {
                                continue;
                            }
                            if is_fp_ty(m).is_some() {
                                xmm_moves.push((dst, X64Loc::Xmm(reg)));
                            } else {
                                if m.bits(64) < 64 {
                                    narrow_x64(&mut code, reg, m.bits(64));
                                }
                                gpr_moves.push((dst, X64Loc::Gpr(reg)));
                            }
                        }
                        emit_parallel_x64_gpr(&mut code, &mut gpr_moves, spill_base);
                        emit_parallel_x64_xmm(&mut code, &mut xmm_moves, spill_base, has_ymm);
                    }
                    // An invoke returns to its normal block (its one predecessor: no arguments).
                    if let Some((normal_b, _)) = invoke_blocks {
                        if next_block != Some(to_idx(normal_b)) {
                            let j = x64::jmp_rel32(&mut code);
                            patches.push(Rel32Patch { disp_at: j, target_block: normal_b });
                        }
                    }
                    let _ = sig_id;
                }
                Op::Resume => {
                    // `_Unwind_Resume(exception)`, which does not return; its row goes on
                    // unwinding, inside cleanup code too (the unwinder's phase 2 reads it).
                    let exc = at_u32(view.data, inst);
                    let r = load_gpr(&mut code, exc, R10)?;
                    if r != RDI {
                        x64::mov_rr(&mut code, true, RDI, r);
                    }
                    let target = resolve_c_routine("_Unwind_Resume", &mut out);
                    let call_start = code.len();
                    let disp_at = u32_of(x64::call_rip_got(&mut code));
                    out.relocs.push(Reloc { at: disp_at, in_relro: false, kind: RelocKind::GotPc32, target, addend: -4 });
                    pending_unwind.push((u32_of(call_start), u32_of(code.len() - call_start), None));
                    x64::ud2(&mut code);
                }
                Op::Jump => {
                    let at = to_idx(at_u32(view.data, inst));
                    let tb = at_u32(view.extra, at);
                    let argc = to_idx(at_u32(view.extra, at + 1));
                    emit_edge_x64(&mut code, &mut gpr_moves, &mut xmm_moves, &mut const_writes, tb, at + 2, argc)?;
                    if next_block != Some(to_idx(tb)) {
                        let disp_at = x64::jmp_rel32(&mut code);
                        patches.push(Rel32Patch { disp_at, target_block: tb });
                    }
                }
                Op::Br => {
                    let at = to_idx(at_u32(view.data, inst));
                    let cv = at_u32(view.extra, at);
                    let then_b = at_u32(view.extra, at + 1);
                    let then_argc = to_idx(at_u32(view.extra, at + 2));
                    let else_at = at + 3 + then_argc;
                    let else_b = at_u32(view.extra, else_at);
                    let else_argc = to_idx(at_u32(view.extra, else_at + 1));
                    let cc = match at_fusion(&fusion, inst) {
                        X64Fusion::CmpBr { cond, a, b: bv, op_ty } => {
                            emit_cmp_x64(&mut code, cond, a, bv, op_ty)?;
                            cc_of(cond)
                        }
                        X64Fusion::TestImmBr { val, mask_imm, w64, on_nonzero, .. } => {
                            let rv = load_gpr(&mut code, val, R10)?;
                            let imm = trunc_u32(at_opt(&const_u64, to_idx(mask_imm)).ok_or(TierError::Refused {
                                tier: TIER,
                                inst: Some(u32_of(inst)),
                                what: "missing test imm32 mask",
                            })?);
                            x64::test_ri(&mut code, w64, rv, imm);
                            if on_nonzero { Cc::Ne } else { Cc::E }
                        }
                        _ => {
                            let rc = load_gpr(&mut code, cv, R10)?;
                            x64::test_rr(&mut code, false, rc, rc);
                            Cc::Ne
                        }
                    };
                    if then_argc == 0 && else_argc == 0 {
                        if next_block == Some(to_idx(else_b)) {
                            let d = x64::jcc_rel32(&mut code, cc);
                            patches.push(Rel32Patch { disp_at: d, target_block: then_b });
                        } else if next_block == Some(to_idx(then_b)) {
                            let d = x64::jcc_rel32(&mut code, cc.invert());
                            patches.push(Rel32Patch { disp_at: d, target_block: else_b });
                        } else {
                            let d1 = x64::jcc_rel32(&mut code, cc);
                            patches.push(Rel32Patch { disp_at: d1, target_block: then_b });
                            let d2 = x64::jmp_rel32(&mut code);
                            patches.push(Rel32Patch { disp_at: d2, target_block: else_b });
                        }
                    } else {
                        let skip_then = x64::jcc_rel32(&mut code, cc.invert());
                        emit_edge_x64(&mut code, &mut gpr_moves, &mut xmm_moves, &mut const_writes, then_b, at + 3, then_argc)?;
                        let jmp_t = x64::jmp_rel32(&mut code);
                        patches.push(Rel32Patch { disp_at: jmp_t, target_block: then_b });
                        let else_off = code.len();
                        patch_rel32(&mut code, skip_then, else_off);
                        emit_edge_x64(&mut code, &mut gpr_moves, &mut xmm_moves, &mut const_writes, else_b, else_at + 2, else_argc)?;
                        if next_block != Some(to_idx(else_b)) {
                            let jmp_e = x64::jmp_rel32(&mut code);
                            patches.push(Rel32Patch { disp_at: jmp_e, target_block: else_b });
                        }
                    }
                }
                Op::Switch => {
                    // `switch` as a chain of compares (MIR's `SwitchInt`). The scrutinee in `r10`,
                    // zero-extended from its width (bits above it are not the value's); each case
                    // value masked to that width (its words low first, builder.rs `words_of`).
                    // A case without block arguments is one `je`; one with them skips over its
                    // edge's moves on `jne`, so `r10` still holds the scrutinee for the next case.
                    let at = to_idx(at_u32(view.data, inst));
                    let sv = at_u32(view.extra, at);
                    let sty = ty_at(view.tys, to_idx(sv));
                    let bits = sty.bits(64);
                    // A 128-bit scrutinee stays in its home: each case compares the low word, then
                    // the high, through `r10` and `r11`.
                    let wide = match at_loc(&loc_of, to_idx(sv)) {
                        X64Loc::WideSpill(s) => Some(spill_off(spill_base, s)),
                        _ => None,
                    };
                    if bits == 0 || (bits > 64) != wide.is_some() {
                        return Err(TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what: "x86-64 switch on a scrutinee held in no form it reads" });
                    }
                    let words = to_idx(sty.const_words());
                    if wide.is_none() {
                        let rs = load_gpr(&mut code, sv, R10)?;
                        if rs != R10 {
                            x64::mov_rr(&mut code, true, R10, rs);
                        }
                    }
                    match bits {
                        8 => x64::alu_ri(&mut code, false, 4, R10, 0xFF),
                        16 => x64::alu_ri(&mut code, false, 4, R10, 0xFFFF),
                        // A 32-bit op zero-extends into the full register.
                        32 => x64::mov_rr(&mut code, false, R10, R10),
                        _ => {}
                    }
                    let width_mask = if bits >= 64 { u64::MAX } else { (1u64 << bits) - 1 };
                    let default_b = at_u32(view.extra, at + 1);
                    let default_argc = to_idx(at_u32(view.extra, at + 2));
                    let mut k = at + 3 + default_argc;
                    let cases = to_idx(at_u32(view.extra, k));
                    k += 1;
                    for _ in 0..cases {
                        let mut value = 0u64;
                        for w in 0..words.min(2) {
                            value |= u64::from(at_u32(view.extra, k + w)) << (32 * w);
                        }
                        let mut high = 0u64;
                        for w in 2..words.min(4) {
                            high |= u64::from(at_u32(view.extra, k + w)) << (32 * (w - 2));
                        }
                        k += words;
                        let target_b = at_u32(view.extra, k);
                        let argc = to_idx(at_u32(view.extra, k + 1));
                        let args_at = k + 2;
                        k += 2 + argc;
                        let value = value & width_mask;
                        if let Some(home) = wide {
                            let mut skips = [0usize; 2];
                            for ((skip, word), disp) in skips.iter_mut().zip([value, high]).zip([home, home + 8]) {
                                x64::load_disp(&mut code, 8, R10, RSP, disp);
                                x64::mov_imm64(&mut code, R11, word);
                                x64::alu_rr(&mut code, true, 0x39, R10, R11);
                                *skip = x64::jcc_rel32(&mut code, Cc::Ne);
                            }
                            emit_edge_x64(&mut code, &mut gpr_moves, &mut xmm_moves, &mut const_writes, target_b, args_at, argc)?;
                            let j = x64::jmp_rel32(&mut code);
                            patches.push(Rel32Patch { disp_at: j, target_block: target_b });
                            let here = code.len();
                            for skip in skips {
                                patch_rel32(&mut code, skip, here);
                            }
                            continue;
                        }
                        match imm32_of(value) {
                            // A 64-bit compare sign-extends its imm32: exact for this value.
                            Some(imm) => x64::alu_ri(&mut code, true, 7, R10, imm),
                            None => {
                                x64::mov_imm64(&mut code, R11, value);
                                x64::alu_rr(&mut code, true, 0x39, R10, R11);
                            }
                        }
                        if argc == 0 {
                            let d = x64::jcc_rel32(&mut code, Cc::E);
                            patches.push(Rel32Patch { disp_at: d, target_block: target_b });
                        } else {
                            let skip = x64::jcc_rel32(&mut code, Cc::Ne);
                            emit_edge_x64(&mut code, &mut gpr_moves, &mut xmm_moves, &mut const_writes, target_b, args_at, argc)?;
                            let j = x64::jmp_rel32(&mut code);
                            patches.push(Rel32Patch { disp_at: j, target_block: target_b });
                            let here = code.len();
                            patch_rel32(&mut code, skip, here);
                        }
                    }
                    if default_argc > 0 {
                        emit_edge_x64(&mut code, &mut gpr_moves, &mut xmm_moves, &mut const_writes, default_b, at + 3, default_argc)?;
                    }
                    if default_argc > 0 || next_block != Some(to_idx(default_b)) {
                        let j = x64::jmp_rel32(&mut code);
                        patches.push(Rel32Patch { disp_at: j, target_block: default_b });
                    }
                }
                Op::Return => {
                    let at = to_idx(at_u32(view.data, inst));
                    let retc = to_idx(at_u32(view.extra, at));
                    if retc == 2 {
                        gpr_moves.clear();
                        xmm_moves.clear();
                        const_writes.clear();
                        let mut regs = X64RetRegs::default();
                        for ridx in 0..2usize {
                            let rv = at_u32(view.extra, at + 1 + ridx);
                            let rvi = to_idx(rv);
                            let rty = ty_at(view.tys, rvi);
                            let reg = regs.next(rty);
                            let src = at_loc(&loc_of, rvi);
                            if is_fp_ty(rty).is_some() {
                                xmm_moves.push((X64Loc::Xmm(reg), src));
                                continue;
                            }
                            let dst = X64Loc::Gpr(reg);
                            if src == X64Loc::None {
                                const_writes.push((dst, at_opt(&const_u64, rvi).unwrap_or(0)));
                            } else {
                                gpr_moves.push((dst, src));
                            }
                        }
                        emit_parallel_x64_gpr(&mut code, &mut gpr_moves, spill_base);
                        emit_parallel_x64_xmm(&mut code, &mut xmm_moves, spill_base, has_ymm);
                        for &(dst, val) in const_writes.iter() {
                            if let X64Loc::Gpr(r) = dst {
                                x64::mov_imm64(&mut code, r, val);
                            }
                        }
                    } else if retc == 1 {
                        let rv = at_u32(view.extra, at + 1);
                        let rvi = to_idx(rv);
                        if let Some(double) = is_fp_ty(ty_at(view.tys, rvi)) {
                            match at_loc(&loc_of, rvi) {
                                X64Loc::Xmm(s) if s != 0 => x64::movfp_rr(&mut code, double, 0, s),
                                X64Loc::XmmSpill(s) => x64::load_fp_disp(&mut code, double, 0, RSP, spill_off(spill_base, s)),
                                _ => {}
                            }
                        } else if is_vec128_ty(ty_at(view.tys, rvi)).is_some() {
                            match at_loc(&loc_of, rvi) {
                                X64Loc::Xmm(0) => {}
                                X64Loc::Xmm(s) => x64::movdqa_rr(&mut code, 0, s),
                                X64Loc::VecSpill(s) => x64::movdqu_load(&mut code, 0, RSP, spill_off(spill_base, s)),
                                _ => return Err(TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what: "an x86-64 vector result without its home" }),
                            }
                        } else {
                            match at_loc(&loc_of, rvi) {
                                X64Loc::Gpr(s) if s != RAX => x64::mov_rr(&mut code, true, RAX, s),
                                X64Loc::GprSpill(s) => x64::load_disp(&mut code, 8, RAX, RSP, spill_off(spill_base, s)),
                                X64Loc::None => x64::mov_imm64(&mut code, RAX, at_opt(&const_u64, rvi).unwrap_or(0)),
                                X64Loc::WideSpill(s) => {
                                    x64::load_disp(&mut code, 8, RAX, RSP, spill_off(spill_base, s));
                                    x64::load_disp(&mut code, 8, RDX, RSP, spill_off(spill_base, s) + 8);
                                }
                                _ => {}
                            }
                        }
                    }
                    if retc == 1
                        && let Some(r) = own_sig.rets.first()
                        && Ext::from_byte(r.ext) == Some(Ext::Sext)
                    {
                        sext_x64(&mut code, RAX, Ty(r.ty).bits(64));
                    }
                    if let Some(at) = sret_home {
                        x64::load_disp(&mut code, 8, RAX, RSP, at);
                    }
                    emit_epilogue(&mut code);
                    x64::ret(&mut code);
                }
                Op::Asm => {
                    // The block is a call to the allocator, so every caller-saved register is
                    // free here but for the inputs' own homes. Inputs go in through the stack
                    // (each pushed from its home, then popped into its operand's register), so
                    // no operand's register is overwritten before its value is read; outputs
                    // come out the same way, each zero-extended to its width.
                    let refuse = |what| TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what };
                    let (placed, count) = x64_asm_plan(&view, inst).map_err(refuse)?;
                    let placed = placed.get(..count).ok_or(refuse("an x86-64 `asm!` plan past its operands"))?;
                    let mut pushed = 0i32;
                    for p in placed.iter().flatten() {
                        let Some(v) = p.input else { continue };
                        let src = match at_loc(&loc_of, to_idx(v)) {
                            X64Loc::Gpr(r) => r,
                            X64Loc::GprSpill(s) | X64Loc::XmmSpill(s) => {
                                x64::load_disp(&mut code, 8, R11, RSP, spill_off(spill_base, s) + 8 * pushed);
                                R11
                            }
                            X64Loc::Xmm(r) => {
                                x64::mov_xmm_to_gpr(&mut code, true, R11, r);
                                R11
                            }
                            X64Loc::None => {
                                let c = at_opt(&const_u64, to_idx(v)).ok_or(refuse("an x86-64 `asm!` input with no home and no constant"))?;
                                x64::mov_imm64(&mut code, R11, c);
                                R11
                            }
                            _ => return Err(refuse("an x86-64 `asm!` input not in a scalar's register")),
                        };
                        x64::push_r64(&mut code, src);
                        pushed += 1;
                    }
                    for p in placed.iter().rev().flatten() {
                        match (p.input, p.fp) {
                            (None, _) => {}
                            (Some(_), None) => x64::pop_r64(&mut code, p.reg),
                            (Some(_), Some(double)) => {
                                x64::load_fp_disp(&mut code, double, p.reg, RSP, 0);
                                x64::lea_base_disp(&mut code, true, RSP, RSP, 8);
                            }
                        }
                    }
                    assemble_x64_asm(&view, inst, placed, names, call_mode, &mut out, &mut code, alloc)?;
                    // Outputs: (the operand, destination value, width).
                    let result = ty_at(view.tys, inst);
                    let compound = matches!(result.form(), blaze_lir::ty::Form::Compound);
                    let members = view.members(result);
                    let parts_here = parts_at(&parts, inst);
                    let mut outs: Vec<(AsmPlaced, u32, u32), Alloc<'a>> = Vec::with_capacity_in(placed.len(), alloc);
                    for p in placed.iter().flatten() {
                        let Some(m) = p.member else { continue };
                        let (dest, ty) = match compound {
                            true => (parts_here.get(m as usize).copied().unwrap_or(u32::MAX), members.get(m as usize).map_or(Ty::NONE, |&t| Ty(t))),
                            false => (u32_of(inst), result),
                        };
                        if dest == u32::MAX || at_loc(&loc_of, to_idx(dest)) == X64Loc::None {
                            continue;
                        }
                        outs.push((*p, dest, ty.bits(64)));
                    }
                    for (p, _, _) in outs.iter() {
                        match p.fp {
                            None => x64::push_r64(&mut code, p.reg),
                            // R11 may hold another output still.
                            Some(double) => {
                                x64::lea_base_disp(&mut code, true, RSP, RSP, -8);
                                x64::store_fp_disp(&mut code, double, p.reg, RSP, 0);
                            }
                        }
                    }
                    for (k, &(p, dest, bits)) in outs.iter().enumerate().rev() {
                        x64::pop_r64(&mut code, R11);
                        if let Some(double) = p.fp {
                            match at_loc(&loc_of, to_idx(dest)) {
                                X64Loc::Xmm(d) => x64::mov_gpr_to_xmm(&mut code, double, d, R11),
                                X64Loc::XmmSpill(s) => x64::store_disp(&mut code, 8, R11, RSP, spill_off(spill_base, s) + 8 * i32_of(k)),
                                _ => return Err(refuse("an x86-64 `asm!` output not homed in an xmm register")),
                            }
                            continue;
                        }
                        narrow_x64(&mut code, R11, bits);
                        match at_loc(&loc_of, to_idx(dest)) {
                            X64Loc::Gpr(d) => x64::mov_rr(&mut code, true, d, R11),
                            X64Loc::GprSpill(s) => x64::store_disp(&mut code, 8, R11, RSP, spill_off(spill_base, s) + 8 * i32_of(k)),
                            _ => return Err(refuse("an x86-64 `asm!` output not homed in a general register")),
                        }
                    }
                }
                Op::TargetIntrinsic => {
                    let at = to_idx(at_u32(view.data, inst));
                    let name = view.intrinsic_name(IntrinsicId(at_u32(view.extra, at)));
                    if name == b"blaze.prefetch.r1" {
                        let ptr_v = at_u32(view.extra, at + 2);
                        let rptr = load_gpr(&mut code, ptr_v, R10)?;
                        x64::prefetcht0(&mut code, rptr, 0);
                    } else if is_va_intrinsic(name) {
                        let (rd, sp) = dst_gpr(inst)?;
                        let start = sysv_va_start(&entry_places);
                        let save = va_save.ok_or(TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what: "a `VaList` made outside a C-variadic x86-64 definition" })?;
                        match name {
                            // Above the saved `rbp` and the return address.
                            b"blaze.va_start" => x64::lea_base_disp(&mut code, true, rd, RBP, 16 + start.stack),
                            b"blaze.va_save" => x64::lea_base_disp(&mut code, true, rd, RSP, save),
                            _ => x64::mov_imm64(&mut code, rd, u64::from(start.gp.cast_unsigned()) | u64::from(start.fp.cast_unsigned()) << 32),
                        }
                        if let Some(s) = sp {
                            x64::store_disp(&mut code, 8, rd, RSP, spill_off(spill_base, s));
                        }
                    } else if name == b"llvm.x86.sse2.pause" {
                        x64::pause(&mut code);
                    } else if name == b"llvm.x86.xgetbv" {
                        // `xgetbv` reads XCR[ecx] into edx:eax. The operand is loaded before
                        // any push (its spill offset is from the unmoved `rsp`); every fixed
                        // register the instruction uses but the result's own is saved around it,
                        // so no allocated value is clobbered. The i64 result is `rdx << 32 | eax`.
                        let xcr = load_gpr(&mut code, at_u32(view.extra, at + 2), R10)?;
                        x64::mov_rr(&mut code, false, R11, xcr);
                        let (rd, sp) = dst_gpr(inst)?;
                        let saved: [XReg; 3] = [RAX, RCX, RDX];
                        for &r in saved.iter().filter(|&&r| r != rd) {
                            x64::push_r64(&mut code, r);
                        }
                        x64::mov_rr(&mut code, false, RCX, R11);
                        x64::xgetbv(&mut code);
                        x64::mov_rr(&mut code, true, R11, RDX);
                        x64::shift_ri(&mut code, true, 4, R11, 32);
                        x64::alu_rr(&mut code, true, 0x09, R11, RAX);
                        for &r in saved.iter().rev().filter(|&&r| r != rd) {
                            x64::pop_r64(&mut code, r);
                        }
                        x64::mov_rr(&mut code, true, rd, R11);
                        if let Some(s) = sp {
                            x64::store_disp(&mut code, 8, rd, RSP, spill_off(spill_base, s));
                        }
                    } else {
                        return Err(TierError::Refused {
                            tier: TIER,
                            inst: Some(u32_of(inst)),
                            what: "unsupported x86-64 target_intrinsic",
                        });
                    }
                }
                Op::Trap | Op::Unreachable => x64::ud2(&mut code),
                _ => return Err(TierError::Refused { tier: TIER, inst: Some(u32_of(inst)), what: op.name() }),
            }
            inst += 1;
        }
    }

    // 5. Patch all intra-function rel32 jump displacements.
    for p in &patches {
        let target_off = at_usize(&block_byte_off, to_idx(p.target_block));
        patch_rel32(&mut code, p.disp_at, target_off);
    }

    // 5b. The frame description and the unwind rows (blaze-code unwind.rs): a function with a
    // frame is described (`push rbp; mov rbp, rsp` and its pushes), its calls' rows sorted by
    // offset, each invoke's landing at its block's offset.
    if needs_frame {
        let mut saved = 0u8;
        for (k, r) in CALLEE_SAVED_X64.iter().enumerate() {
            if saved_cs.contains(r) {
                saved |= 1 << k;
            }
        }
        let frame = blaze_code::unwind::Frame::X86_64 { saved };
        out.frame = frame.word().map_err(|_| TierError::Refused { tier: TIER, inst: None, what: "an x86-64 frame word" })?;
        out.unwind_frame = Some(frame);
        pending_unwind.sort_unstable_by_key(|&(start, _, _)| start);
        for &(start, len, landing) in pending_unwind.iter() {
            let row = match landing {
                None => blaze_code::unwind::Row { start, len, landing: 0, action: blaze_code::unwind::Action::Continue },
                Some(lb) => {
                    let action = match view.block_kind(Block(lb)) {
                        BlockKind::Cleanup => blaze_code::unwind::Action::Cleanup,
                        BlockKind::Catch => blaze_code::unwind::Action::Catch,
                        BlockKind::Terminate => blaze_code::unwind::Action::Terminate,
                        BlockKind::Normal | BlockKind::Cold => {
                            return Err(TierError::Refused { tier: TIER, inst: None, what: "an x86-64 invoke unwinding to a block that does not land" });
                        }
                    };
                    blaze_code::unwind::Row { start, len, landing: u32_of(at_usize(&block_byte_off, to_idx(lb))), action }
                }
            };
            out.unwind.push(row);
            out.pads.push(row.pad());
        }
    } else if !pending_unwind.is_empty() {
        return Err(TierError::Refused { tier: TIER, inst: None, what: "x86-64 calls without a frame" });
    }

    out.code = code;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use blaze_lir::{
        Flags, Op, Scalar, Ty,
        builder::{Builder, Full, MemAttrs, Param, Variadic},
        func::{BlockKind, Conv},
    };
    use blaze_own::Alloc;
    use blaze_tier::{Machine, Named, Names, Outside, RoutinePlaces};

    use super::{CallMode, emit_sota_x64};

    struct NoNames;

    impl Names for NoNames {
        fn name(&self, _of: Outside) -> Option<Named<'_>> {
            None
        }

        fn routines(&self) -> RoutinePlaces {
            RoutinePlaces::NONE
        }
    }

    fn test_alloc() -> Alloc<'static> {
        blaze_own::testing::heap().alloc()
    }

    fn has_vex3(code: &[u8], map: u8, w: bool, l256: bool, opc: u8) -> bool {
        code.windows(5).any(|win| {
            win[0] == 0xc4
                && (win[1] & 0x1f) == map
                && ((win[2] >> 7) != 0) == w
                && (((win[2] >> 2) & 1) != 0) == l256
                && win[3] == opc
        })
    }

    #[test]
    fn emits_fma3_for_vector_fma_and_mul_add_for_fmuladd_without_fma() {
        let alloc = test_alloc();
        for (elem, lanes, double, l256) in [
            (Scalar::F32, 4u32, false, false),
            (Scalar::F64, 2, true, false),
            (Scalar::F32, 8, false, true),
            (Scalar::F64, 4, true, true),
        ] {
            let vty = Ty::vector(elem, lanes).expect("valid vector fp type");
            let mut b = Builder::<Alloc<'static>, Full>::new_in(64, alloc);
            let sig = b.sig(
                Conv::C,
                Variadic::No,
                &[Param::of(Ty::PTR), Param::of(Ty::PTR), Param::of(Ty::PTR), Param::of(Ty::PTR)],
                &[],
            );
            b.set_signature(sig);
            let entry = b.create_block(BlockKind::Normal);
            b.begin(entry);
            let pa = b.param(Ty::PTR);
            let pb = b.param(Ty::PTR);
            let pc = b.param(Ty::PTR);
            let pout = b.param(Ty::PTR);
            let a = b.load(vty, Flags::NONE, pa, 0, MemAttrs::aligned(4));
            let bv = b.load(vty, Flags::NONE, pb, 0, MemAttrs::aligned(4));
            let c = b.load(vty, Flags::NONE, pc, 0, MemAttrs::aligned(4));
            let res = b.ternary(Op::Fma, Flags::NONE, a, bv, c);
            b.store(Flags::NONE, res, pout, 0, MemAttrs::aligned(4));
            b.ret(&[]);
            let func = b.finish_checked().expect("vector Fma LIR builds");

            let emitted = emit_sota_x64(
                func.view(),
                &NoNames,
                CallMode::DirectBl,
                Machine::AVX2 | Machine::FMA,
                alloc,
            )
            .expect("x86-64 FMA3 emits");
            assert!(
                has_vex3(&emitted.code, 2, double, l256, 0xb8),
                "expected VEX 0F38 0xB8 (vfmadd231) for elem={elem:?} lanes={lanes}, got {:02x?}",
                emitted.code.as_slice()
            );

            // Strict `Op::Fma` without `Machine::FMA` must refuse (single-rounding semantics).
            assert!(
                emit_sota_x64(func.view(), &NoNames, CallMode::DirectBl, Machine::AVX2, alloc).is_err(),
                "Op::Fma without Machine::FMA must be refused"
            );
        }

        // `Op::Fmuladd` without `Machine::FMA` lowers to `vmulps` (0x59) + `vaddps` (0x58).
        let v4f32 = Ty::vector(Scalar::F32, 4).expect("v4f32");
        let mut b = Builder::<Alloc<'static>, Full>::new_in(64, alloc);
        let sig = b.sig(
            Conv::C,
            Variadic::No,
            &[Param::of(Ty::PTR), Param::of(Ty::PTR), Param::of(Ty::PTR), Param::of(Ty::PTR)],
            &[],
        );
        b.set_signature(sig);
        let entry = b.create_block(BlockKind::Normal);
        b.begin(entry);
        let pa = b.param(Ty::PTR);
        let pb = b.param(Ty::PTR);
        let pc = b.param(Ty::PTR);
        let pout = b.param(Ty::PTR);
        let a = b.load(v4f32, Flags::NONE, pa, 0, MemAttrs::aligned(4));
        let bv = b.load(v4f32, Flags::NONE, pb, 0, MemAttrs::aligned(4));
        let c = b.load(v4f32, Flags::NONE, pc, 0, MemAttrs::aligned(4));
        let res = b.ternary(Op::Fmuladd, Flags::NONE, a, bv, c);
        b.store(Flags::NONE, res, pout, 0, MemAttrs::aligned(4));
        b.ret(&[]);
        let func = b.finish_checked().expect("vector Fmuladd LIR builds");

        let emitted = emit_sota_x64(func.view(), &NoNames, CallMode::DirectBl, Machine::AVX2, alloc)
            .expect("Op::Fmuladd without Machine::FMA lowers to vmulps + vaddps");
        assert!(has_vex3(&emitted.code, 1, false, false, 0x59), "expected vmulps");
        assert!(has_vex3(&emitted.code, 1, false, false, 0x58), "expected vaddps");
        assert!(!has_vex3(&emitted.code, 2, false, false, 0xb8), "must not emit FMA3 without Machine::FMA");
    }

    #[test]
    fn emits_vpmin_and_vpmax_for_i32_vectors_128_and_256() {
        let alloc = test_alloc();
        for (lanes, l256) in [(4u32, false), (8, true)] {
            let vty = Ty::vector(Scalar::I32, lanes).expect("vNi32");
            for (op, expected_opc) in [
                (Op::Smin, 0x39u8),
                (Op::Smax, 0x3d),
                (Op::Umin, 0x3b),
                (Op::Umax, 0x3f),
            ] {
                let mut b = Builder::<Alloc<'static>, Full>::new_in(64, alloc);
                let sig = b.sig(
                    Conv::C,
                    Variadic::No,
                    &[Param::of(Ty::PTR), Param::of(Ty::PTR), Param::of(Ty::PTR)],
                    &[],
                );
                b.set_signature(sig);
                let entry = b.create_block(BlockKind::Normal);
                b.begin(entry);
                let pa = b.param(Ty::PTR);
                let pb = b.param(Ty::PTR);
                let pout = b.param(Ty::PTR);
                let a = b.load(vty, Flags::NONE, pa, 0, MemAttrs::aligned(4));
                let bv = b.load(vty, Flags::NONE, pb, 0, MemAttrs::aligned(4));
                let r = b.binary(op, Flags::NONE, a, bv);
                b.store(Flags::NONE, r, pout, 0, MemAttrs::aligned(4));
                b.ret(&[]);
                let func = b.finish_checked().expect("vector min/max LIR builds");

                let emitted = emit_sota_x64(func.view(), &NoNames, CallMode::DirectBl, Machine::AVX2, alloc)
                    .expect("vector min/max emits");
                assert!(
                    has_vex3(&emitted.code, 2, false, l256, expected_opc),
                    "expected 0F38 {expected_opc:#04x} for {op:?} lanes={lanes}, got {:02x?}",
                    emitted.code.as_slice()
                );
            }
        }
    }

    #[test]
    fn emits_prefetcht0_for_blaze_prefetch_r1() {
        let alloc = test_alloc();
        let mut b = Builder::<Alloc<'static>, Full>::new_in(64, alloc);
        let sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::PTR)], &[]);
        b.set_signature(sig);
        let entry = b.create_block(BlockKind::Normal);
        b.begin(entry);
        let p = b.param(Ty::PTR);
        let pf_sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::PTR)], &[]);
        let pf_id = b.intrinsic("blaze.prefetch.r1", pf_sig);
        b.target_intrinsic(pf_id, &[p]);
        b.ret(&[]);
        let func = b.finish_checked().expect("prefetch LIR builds");

        let emitted = emit_sota_x64(func.view(), &NoNames, CallMode::DirectBl, 0, alloc)
            .expect("blaze.prefetch.r1 emits on baseline x86-64");
        assert!(
            emitted.code.windows(2).any(|w| w == [0x0f, 0x18]),
            "expected PREFETCHT0 (0F 18), got {:02x?}",
            emitted.code.as_slice()
        );
        assert_eq!(emitted.code.as_slice(), &[0x0f, 0x18, 0x0f, 0xc3]);
    }

    #[test]
    fn emits_vpshufb_for_blaze_neon_tbl16() {
        let alloc = test_alloc();
        let v16i8 = Ty::vector(Scalar::I8, 16).expect("v16i8");
        let mut b = Builder::<Alloc<'static>, Full>::new_in(64, alloc);
        let sig = b.sig(
            Conv::C,
            Variadic::No,
            &[Param::of(Ty::PTR), Param::of(Ty::PTR), Param::of(Ty::PTR)],
            &[],
        );
        b.set_signature(sig);
        let entry = b.create_block(BlockKind::Normal);
        b.begin(entry);
        let ptbl = b.param(Ty::PTR);
        let pidx = b.param(Ty::PTR);
        let pout = b.param(Ty::PTR);
        let tbl = b.load(v16i8, Flags::NONE, ptbl, 0, MemAttrs::aligned(4));
        let idx = b.load(v16i8, Flags::NONE, pidx, 0, MemAttrs::aligned(4));
        let tbl_sig = b.sig(
            Conv::C,
            Variadic::No,
            &[Param::of(v16i8), Param::of(v16i8)],
            &[Param::of(v16i8)],
        );
        let tbl_id = b.intrinsic("blaze.neon.tbl16", tbl_sig);
        let res = b.target_intrinsic(tbl_id, &[tbl, idx]);
        b.store(Flags::NONE, res, pout, 0, MemAttrs::aligned(4));
        b.ret(&[]);
        let func = b.finish_checked().expect("tbl16 LIR builds");

        let emitted = emit_sota_x64(func.view(), &NoNames, CallMode::DirectBl, Machine::AVX2, alloc)
            .expect("blaze.neon.tbl16 emits with AVX2");
        assert!(
            has_vex3(&emitted.code, 1, false, false, 0xdc),
            "expected vpaddusb index clamp for NEON tbl16 parity"
        );
        assert!(
            has_vex3(&emitted.code, 2, false, false, 0x00),
            "expected vpshufb (0F38 00), got {:02x?}",
            emitted.code.as_slice()
        );
    }

    #[test]
    fn emits_exact_widening_dotprod_for_blaze_neon_sdot_and_udot() {
        let alloc = test_alloc();
        let v16i8 = Ty::vector(Scalar::I8, 16).expect("v16i8");
        let v4i32 = Ty::vector(Scalar::I32, 4).expect("v4i32");
        for (name, ext_opc) in [("blaze.neon.sdot", 0x20u8), ("blaze.neon.udot", 0x30u8)] {
            let mut b = Builder::<Alloc<'static>, Full>::new_in(64, alloc);
            let sig = b.sig(
                Conv::C,
                Variadic::No,
                &[Param::of(Ty::PTR), Param::of(Ty::PTR), Param::of(Ty::PTR), Param::of(Ty::PTR)],
                &[],
            );
            b.set_signature(sig);
            let entry = b.create_block(BlockKind::Normal);
            b.begin(entry);
            let pacc = b.param(Ty::PTR);
            let pa = b.param(Ty::PTR);
            let pb = b.param(Ty::PTR);
            let pout = b.param(Ty::PTR);
            let acc = b.load(v4i32, Flags::NONE, pacc, 0, MemAttrs::aligned(4));
            let a = b.load(v16i8, Flags::NONE, pa, 0, MemAttrs::aligned(4));
            let bv = b.load(v16i8, Flags::NONE, pb, 0, MemAttrs::aligned(4));
            let dot_sig = b.sig(
                Conv::C,
                Variadic::No,
                &[Param::of(v4i32), Param::of(v16i8), Param::of(v16i8)],
                &[Param::of(v4i32)],
            );
            let dot_id = b.intrinsic(name, dot_sig);
            let res = b.target_intrinsic(dot_id, &[acc, a, bv]);
            b.store(Flags::NONE, res, pout, 0, MemAttrs::aligned(4));
            b.ret(&[]);
            let func = b.finish_checked().expect("sdot/udot LIR builds");

            let emitted = emit_sota_x64(func.view(), &NoNames, CallMode::DirectBl, Machine::AVX2, alloc)
                .expect("blaze.neon.sdot/udot emits with AVX2");
            assert!(has_vex3(&emitted.code, 2, false, true, ext_opc), "expected vpmov[sz]xbw ymm for {name}");
            assert!(has_vex3(&emitted.code, 1, false, true, 0xf5), "expected vpmaddwd ymm for {name}");
            assert!(has_vex3(&emitted.code, 3, false, true, 0x39), "expected vextracti128 for {name}");
            assert!(has_vex3(&emitted.code, 2, false, false, 0x02), "expected vphaddd for {name}");
            assert!(has_vex3(&emitted.code, 1, false, false, 0xfe), "expected vpaddd for {name}");
            assert!(
                emitted.code.windows(3).any(|w| w == [0xc5, 0xf8, 0x77]),
                "expected vzeroupper in epilogue for {name}"
            );
        }
    }

    #[test]
    fn emits_sse2_extract_for_float_and_int_vectors() {
        let alloc = test_alloc();

        // Baseline SSE2 (`features = 0`): `<4 x f32>`, `<2 x f64>`, `<4 x i32>`, `<2 x i64>`,
        // `<8 x i16>`, and `<16 x i8>` must all compile cleanly without SSE4.1 or AVX2!
        let cases: &[(Scalar, u32, Ty, &[u32], bool)] = &[
            (Scalar::F32, 4, Ty::F32, &[0, 1, 2, 3], true),
            (Scalar::F64, 2, Ty::F64, &[0, 1], true),
            (Scalar::I32, 4, Ty::I32, &[0, 1, 2, 3], false),
            (Scalar::I64, 2, Ty::I64, &[0, 1], false),
            (Scalar::I16, 8, Ty::I16, &[0, 1, 5, 7], false),
            (Scalar::I8, 16, Ty::I8, &[0, 1, 3, 7, 15], false),
        ];

        for &(scalar, lanes, ret_ty, test_lanes, is_fp) in cases {
            let vty = Ty::vector(scalar, lanes).expect("vector ty");
            for &lane in test_lanes {
                let mut b = Builder::<Alloc<'static>, Full>::new_in(64, alloc);
                let sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::PTR)], &[Param::of(ret_ty)]);
                b.set_signature(sig);
                let entry = b.create_block(BlockKind::Normal);
                b.begin(entry);
                let p = b.param(Ty::PTR);
                let v = b.load(vty, Flags::NONE, p, 0, MemAttrs::aligned(0));
                let elem = b.extract(v, lane);
                b.ret(&[elem]);
                let func = b.finish_checked().expect("extract LIR builds");

                let emitted = emit_sota_x64(func.view(), &NoNames, CallMode::DirectBl, 0, alloc)
                    .expect("baseline SSE2 Op::Extract must emit cleanly");
                assert!(emitted.relocs.is_empty(), "extract must emit zero relocs");
                assert_eq!(emitted.code.last().copied(), Some(0xc3), "extract fn must end in ret");
                if !is_fp {
                    assert!(
                        emitted.code.windows(2).any(|w| w == [0x0f, 0x7e]),
                        "int extract ({scalar:?}x{lanes} lane={lane}) expected movd/movq (0F 7E), got {:02x?}",
                        emitted.code.as_slice()
                    );
                }
                let needs_pshufd = match (scalar, lane) {
                    (Scalar::F32 | Scalar::I32, l) => l > 0,
                    (Scalar::F64 | Scalar::I64, l) => l > 0,
                    (Scalar::I16, l) => l / 2 > 0,
                    (Scalar::I8, l) => l / 4 > 0,
                    _ => false,
                };
                if needs_pshufd {
                    assert!(
                        emitted.code.windows(2).any(|w| w == [0x0f, 0x70]),
                        "extract ({scalar:?}x{lanes} lane={lane}) expected pshufd (0F 70), got {:02x?}",
                        emitted.code.as_slice()
                    );
                }
            }
        }

        // AVX2 256-bit upper-half extract (`<8 x f32>` lane 5, `<4 x f64>` lane 3) uses `vextracti128` + `pshufd`.
        for (scalar, lanes, ret_ty, lane) in [
            (Scalar::F32, 8u32, Ty::F32, 5u32),
            (Scalar::F64, 4, Ty::F64, 3),
        ] {
            let vty = Ty::vector(scalar, lanes).expect("avx2 vec ty");
            let mut b = Builder::<Alloc<'static>, Full>::new_in(64, alloc);
            let sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::PTR)], &[Param::of(ret_ty)]);
            b.set_signature(sig);
            let entry = b.create_block(BlockKind::Normal);
            b.begin(entry);
            let p = b.param(Ty::PTR);
            let v = b.load(vty, Flags::NONE, p, 0, MemAttrs::aligned(0));
            let elem = b.extract(v, lane);
            b.ret(&[elem]);
            let func = b.finish_checked().expect("avx2 extract LIR builds");

            let emitted = emit_sota_x64(func.view(), &NoNames, CallMode::DirectBl, Machine::AVX2, alloc)
                .expect("AVX2 256-bit Op::Extract must emit cleanly");
            assert!(
                has_vex3(&emitted.code, 3, false, true, 0x39),
                "expected vextracti128 for upper-half AVX2 extract ({scalar:?}x{lanes} lane={lane})"
            );
            assert!(
                emitted.code.windows(3).any(|w| w == [0xc5, 0xf8, 0x77]),
                "expected vzeroupper in epilogue for AVX2 extract"
            );
        }
    }

    #[test]
    fn emits_inline_small_const_memmove_on_x86_64() {
        let alloc = test_alloc();
        for &n in &[0usize, 1, 2, 3, 4, 7, 8, 13, 16, 24, 31, 32] {
            let mut b = Builder::<Alloc<'static>, Full>::new_in(64, alloc);
            let sig = b.sig(Conv::C, Variadic::No, &[Param::of(Ty::PTR), Param::of(Ty::PTR)], &[]);
            b.set_signature(sig);
            let entry = b.create_block(BlockKind::Normal);
            b.begin(entry);
            let dst = b.param(Ty::PTR);
            let src = b.param(Ty::PTR);
            let len_c = b.iconst(Ty::I64, n as u128);
            b.bulk(Op::Memmove, Flags::NONE, dst, src, len_c, MemAttrs::aligned(0));
            b.ret(&[]);
            let func = b.finish_checked().expect("x64 small memmove LIR builds");

            let emitted = emit_sota_x64(func.view(), &NoNames, CallMode::DirectBl, 0, alloc)
                .expect("x64 small const memmove must emit cleanly");
            assert!(emitted.relocs.is_empty(), "n={n}: inline x64 memmove must have zero relocs");
            assert_eq!(emitted.code.last().copied(), Some(0xc3), "n={n}: inline x64 memmove must end in ret");
        }

    }

    /// AMD64 psABI 3.2.3, "Passing": the eightbytes of one aggregate are all in registers or all
    /// on the stack, and an argument after a stacked one still takes the registers left.
    #[test]
    fn an_aggregate_of_two_eightbytes_never_straddles_registers_and_stack() {
        use super::{ArgAt, R9, SysvArg, sysv_places};
        use blaze_lir::func::ParamKind;
        let of = |ty, kind| SysvArg { ty, kind, size: 0, align: 0 };
        let int = of(Ty::I64, ParamKind::Value);
        let sse = of(Ty::F64, ParamKind::Value);
        let lead = of(Ty::I64, ParamKind::Lead);
        let alloc = test_alloc();
        // Five integers, then two integer eightbytes: one register is not enough, and the
        // integer after them takes it.
        let (at, bytes) = sysv_places([int, int, int, int, int, lead, int, int].into_iter(), alloc);
        assert_eq!(&at[5..], &[ArgAt::Stack(0), ArgAt::Stack(8), ArgAt::Gpr(R9)]);
        assert_eq!(bytes, 16);
        // An integer and an SSE eightbyte with no integer register left: the SSE one is stacked
        // too, and the double after it is still in xmm0.
        let (at, _) = sysv_places([int, int, int, int, int, int, lead, sse, sse].into_iter(), alloc);
        assert_eq!(&at[6..], &[ArgAt::Stack(0), ArgAt::Stack(8), ArgAt::Xmm(0)]);
        // With room for both, each is in its own class's next register.
        let (at, bytes) = sysv_places([lead, sse].into_iter(), alloc);
        assert_eq!(at.as_slice(), &[ArgAt::Gpr(super::RDI), ArgAt::Xmm(0)]);
        assert_eq!(bytes, 0);
        // A 20-byte aggregate in memory takes 24 bytes and no register; a 16-aligned pair starts
        // at a multiple of 16.
        let byval = SysvArg { ty: Ty::PTR, kind: ParamKind::Byval, size: 20, align: 2 };
        let aligned = SysvArg { align: 4, ..lead };
        let (at, bytes) = sysv_places([byval, int, int, int, int, int, aligned, int].into_iter(), alloc);
        assert_eq!(at[0], ArgAt::Memory(0, 20));
        assert_eq!(at[1], ArgAt::Gpr(super::RDI));
        assert_eq!(&at[6..], &[ArgAt::Stack(32), ArgAt::Stack(40)]);
        assert_eq!(bytes, 48);
        // Eight 128-bit vectors in registers; the ninth on the stack, a double's word after it,
        // and the tenth at the next multiple of 16.
        let vector = SysvArg { ty: blaze_lir::Ty::vector(blaze_lir::ty::Scalar::F32, 4).unwrap(), ..int };
        let (at, bytes) = sysv_places([vector; 9].into_iter().chain([sse, vector, int]), alloc);
        assert_eq!(&at[7..], &[ArgAt::Xmm(7), ArgAt::StackVec(0), ArgAt::Stack(16), ArgAt::StackVec(32), ArgAt::Gpr(super::RDI)]);
        assert_eq!(bytes, 48);
    }
}

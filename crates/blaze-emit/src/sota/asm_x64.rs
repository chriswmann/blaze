//! The `asm!` template reader of the x86-64 selector (x86_64.rs `Op::Asm` feeds it): the
//! template's text, its placeholders already rendered as register names ([`render`]), read in
//! the syntax rustc's x86 `asm!` uses by default, Intel's with no `%` prefix (the Reference,
//! "Inline assembly", "Syntax": "On x86, the `.intel_syntax noprefix` mode of GAS is used by
//! default"), each statement encoded by enc_x64.rs.
//!
//! What LLVM's assembler takes as a comment on x86 ELF (llvm/lib/MC/MCParser/AsmLexer.cpp,
//! X86MCAsmInfo.cpp: the comment string `#`): `/* .. */` anywhere (an unterminated one is
//! refused, as LLVM refuses it), `//` and `#` to the end of the line. Statements end at a
//! newline (several template strings are joined with `\n`) or at `;`, the separator. A
//! statement left blank once its comments are gone assembles to nothing.
//!
//! The instructions read are those of the forms blaze-sys and std_detect write (`syscall`,
//! `cpuid` with `rbx` kept by `mov`/`xchg`) and their near kin: no operand (`syscall`,
//! `cpuid`, `nop`, `pause`, `ud2`, `int3`, `rdtsc`, `rdtscp`, `lfence`, `mfence`, `sfence`,
//! `xgetbv`), and over 32- or 64-bit general registers `mov`, `xchg`, `add`, `or`, `adc`,
//! `sbb`, `and`, `sub`, `xor`, `cmp`, `test`, `shl`, `shr`, `sar`, `not`, `neg`, `bswap`,
//! one-operand `mul`, `imul`, `div`, `idiv`, `push`, `pop` (64-bit), with a register or an immediate where the instruction has one.
//! `mov`, the `add` family, `not` and `neg` take a memory operand too, `[reg]` of a 64-bit
//! register, sized by `dword ptr`/`qword ptr` or by the other operand, and all of them but
//! `mov` and `cmp` a `lock` prefix when it is the destination. Over `xmm` registers: the scalar
//! `sqrt`, `add`, `mul`, `sub`, `min`, `div` and `max` (`ss`, `sd`), and libm's fused
//! multiply-adds `vfmadd213` and `vfmadd` (FMA4), `ss` and `sd`.
//! Everything else is refused by name: AT&T syntax (`options(att_syntax)`), a directive, a
//! label, another prefix, an address past one register, an 8- or 16-bit operand, an unknown
//! mnemonic.

use core::alloc::Allocator;

use blaze_own::Vec;

use super::enc_x64::{self as x64, XReg};

/// The most bytes a template holds once its placeholders are rendered.
pub(crate) const TEMPLATE_MOST: usize = 4096;

/// A general register as a template or an explicit operand names it: its number and width.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Gpr {
    pub(crate) num: XReg,
    pub(crate) bits: u32,
}

/// The 64-bit names, by register number.
const NAMES_64: [&str; 16] = ["rax", "rcx", "rdx", "rbx", "rsp", "rbp", "rsi", "rdi", "r8", "r9", "r10", "r11", "r12", "r13", "r14", "r15"];
/// The 32-bit names.
const NAMES_32: [&str; 16] =
    ["eax", "ecx", "edx", "ebx", "esp", "ebp", "esi", "edi", "r8d", "r9d", "r10d", "r11d", "r12d", "r13d", "r14d", "r15d"];
/// The 16-bit names.
const NAMES_16: [&str; 16] = ["ax", "cx", "dx", "bx", "sp", "bp", "si", "di", "r8w", "r9w", "r10w", "r11w", "r12w", "r13w", "r14w", "r15w"];
/// The low 8-bit names.
const NAMES_8: [&str; 16] =
    ["al", "cl", "dl", "bl", "spl", "bpl", "sil", "dil", "r8b", "r9b", "r10b", "r11b", "r12b", "r13b", "r14b", "r15b"];
/// The high 8-bit names of the first four registers.
const NAMES_8H: [&str; 4] = ["ah", "ch", "dh", "bh"];

/// The general register `name` names (any case), at its width; `None` for any other word.
/// A high byte register (`ah`..`bh`) is width 8 too: [`Gpr::num`] is its whole register's,
/// so a caller that encodes it must refuse it (this reader does).
pub(crate) fn gpr_named(name: &[u8]) -> Option<Gpr> {
    let find = |names: &[&str], bits| names.iter().position(|n| n.as_bytes().eq_ignore_ascii_case(name)).map(|i| Gpr { num: i as XReg, bits });
    find(&NAMES_64, 64).or_else(|| find(&NAMES_32, 32)).or_else(|| find(&NAMES_16, 16)).or_else(|| find(&NAMES_8, 8))
}

/// Whether `name` is a high byte register (`ah`, `ch`, `dh`, `bh`).
fn is_high_byte(name: &[u8]) -> bool {
    NAMES_8H.iter().any(|n| n.as_bytes().eq_ignore_ascii_case(name))
}

/// Register `num`'s name under template modifier `modifier` (0 for none) of the `reg` class
/// (the Reference, "Template modifiers": x86 `reg` none `rax`, `l` `al`, `x` `ax`, `e` `eax`,
/// `r` `rax`; `h` is `reg_abcd`'s only, refused here).
pub(crate) fn render(num: XReg, modifier: u32) -> Result<&'static str, &'static str> {
    let names: &[&str; 16] = match char::from_u32(modifier) {
        Some('\0' | 'r') => &NAMES_64,
        Some('e') => &NAMES_32,
        Some('x') => &NAMES_16,
        Some('l') => &NAMES_8,
        _ => return Err("a template modifier the x86-64 `reg` class has not here (`r`, `e`, `x`, `l`)"),
    };
    names.get(usize::from(num)).copied().ok_or("a general register past r15")
}

/// The `xmm` names, by register number.
const NAMES_XMM: [&str; 16] =
    ["xmm0", "xmm1", "xmm2", "xmm3", "xmm4", "xmm5", "xmm6", "xmm7", "xmm8", "xmm9", "xmm10", "xmm11", "xmm12", "xmm13", "xmm14", "xmm15"];

/// The `xmm` register `name` names (any case).
pub(crate) fn xmm_named(name: &[u8]) -> Option<XReg> {
    NAMES_XMM.iter().position(|n| n.as_bytes().eq_ignore_ascii_case(name)).map(|i| i as XReg)
}

/// Register `num`'s name under `modifier` of the `xmm_reg` class (the Reference, "Template
/// modifiers": none and `x` are `xmm0`; `y` and `z`, the wider names, are refused here).
pub(crate) fn render_xmm(num: XReg, modifier: u32) -> Result<&'static str, &'static str> {
    match char::from_u32(modifier) {
        Some('\0' | 'x') => NAMES_XMM.get(usize::from(num)).copied().ok_or("an xmm register past xmm15"),
        _ => Err("a template modifier the x86-64 `xmm_reg` class has not here (`x`)"),
    }
}

/// One operand of a statement.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Arg {
    Reg(Gpr),
    Imm(i64),
    Xmm(XReg),
    /// `[base]`, with the width in bits its `ptr` gives, if written.
    Mem { base: XReg, bits: Option<u32> },
}

/// Assembles `text` (rendered, Intel syntax) onto `code`. `Err` names what is refused.
pub(crate) fn assemble<A: Allocator>(text: &[u8], code: &mut Vec<u8, A>) -> Result<(), &'static str> {
    let mut i = 0usize;
    // Statement bytes with comments removed, ended at `\n` or `;`.
    let mut stmt = [0u8; 256];
    let mut len = 0usize;
    while i <= text.len() {
        let c = text.get(i).copied();
        match c {
            None | Some(b'\n' | b';') => {
                statement(stmt.get(..len).ok_or("an `asm!` statement past its buffer")?, code)?;
                len = 0;
                i += 1;
                continue;
            }
            Some(b'#') => {
                i = skip_to_line_end(text, i);
                continue;
            }
            Some(b'/') if text.get(i + 1) == Some(&b'/') => {
                i = skip_to_line_end(text, i);
                continue;
            }
            Some(b'/') if text.get(i + 1) == Some(&b'*') => {
                let rest = text.get(i + 2..).unwrap_or(&[]);
                let end = rest.windows(2).position(|w| w == b"*/").ok_or("an unterminated `/*` comment in an `asm!` template")?;
                // A block comment is a space.
                i += 2 + end + 2;
                *stmt.get_mut(len).ok_or("an `asm!` statement of more than 256 bytes")? = b' ';
                len += 1;
                continue;
            }
            Some(b) => {
                *stmt.get_mut(len).ok_or("an `asm!` statement of more than 256 bytes")? = b;
                len += 1;
                i += 1;
            }
        }
    }
    Ok(())
}

/// The index of the newline ending the line `i` is in (or the text's end).
fn skip_to_line_end(text: &[u8], i: usize) -> usize {
    text.get(i..).and_then(|rest| rest.iter().position(|&b| b == b'\n')).map_or(text.len(), |p| i + p)
}

/// Assembles one statement (no comment, no separator).
fn statement<A: Allocator>(stmt: &[u8], code: &mut Vec<u8, A>) -> Result<(), &'static str> {
    let stmt = stmt.trim_ascii();
    if stmt.is_empty() {
        return Ok(());
    }
    if stmt.first() == Some(&b'.') {
        return Err("an assembler directive in an x86-64 `asm!` template");
    }
    if stmt.last() == Some(&b':') {
        return Err("a label in an x86-64 `asm!` template");
    }
    let word_end = |s: &[u8]| s.iter().position(|b| b.is_ascii_whitespace()).unwrap_or(s.len());
    let (mut mnemonic, mut rest) = stmt.split_at(word_end(stmt));
    let locked = mnemonic.eq_ignore_ascii_case(b"lock");
    if locked {
        let after = rest.trim_ascii();
        (mnemonic, rest) = after.split_at(word_end(after));
    }
    let mut args = [Arg::Imm(0); 4];
    let mut argc = 0usize;
    let rest = rest.trim_ascii();
    if !rest.is_empty() {
        for part in rest.split(|&b| b == b',') {
            let slot = args.get_mut(argc).ok_or("an x86-64 `asm!` instruction of more than four operands")?;
            *slot = operand(part.trim_ascii())?;
            argc += 1;
        }
    }
    let args = args.get(..argc).ok_or("an x86-64 `asm!` operand list past its buffer")?;
    let is = |m: &str| mnemonic.eq_ignore_ascii_case(m.as_bytes());

    if locked {
        // The prefix is defined for a read-modify-write of memory alone; elsewhere it faults.
        const LOCKED: [&str; 9] = ["add", "or", "adc", "sbb", "and", "sub", "xor", "not", "neg"];
        if !LOCKED.iter().any(|m| is(m)) || !matches!(args.first(), Some(Arg::Mem { .. })) {
            return Err("a `lock` prefix in an x86-64 `asm!` template on other than arithmetic whose destination is memory");
        }
        code.push(0xf0);
    }

    // No operand.
    let bare: Option<&[u8]> = [
        ("syscall", &[0x0f, 0x05][..]),
        ("cpuid", &[0x0f, 0xa2][..]),
        ("nop", &[0x90][..]),
        ("pause", &[0xf3, 0x90][..]),
        ("ud2", &[0x0f, 0x0b][..]),
        ("int3", &[0xcc][..]),
        ("rdtsc", &[0x0f, 0x31][..]),
        ("rdtscp", &[0x0f, 0x01, 0xf9][..]),
        ("lfence", &[0x0f, 0xae, 0xe8][..]),
        ("mfence", &[0x0f, 0xae, 0xf0][..]),
        ("sfence", &[0x0f, 0xae, 0xf8][..]),
        ("xgetbv", &[0x0f, 0x01, 0xd0][..]),
    ]
    .iter()
    .find(|(m, _)| is(m))
    .map(|&(_, bytes)| bytes);
    if let Some(bytes) = bare {
        if !args.is_empty() {
            return Err("an operand on an x86-64 `asm!` instruction that takes none");
        }
        code.extend_from_slice(bytes);
        return Ok(());
    }

    // `add`-family: (mnemonic, `r/m, r` opcode, `/n` of the immediate form).
    const ALU: [(&str, u8, u8); 8] =
        [("add", 0x01, 0), ("or", 0x09, 1), ("adc", 0x11, 2), ("sbb", 0x19, 3), ("and", 0x21, 4), ("sub", 0x29, 5), ("xor", 0x31, 6), ("cmp", 0x39, 7)];
    if let Some(&(_, op, ext)) = ALU.iter().find(|(m, _, _)| is(m)) {
        return match *args {
            [Arg::Reg(d), Arg::Reg(s)] => {
                let w = same_width(d, s)?;
                x64::alu_rr(code, w, op, d.num, s.num);
                Ok(())
            }
            [Arg::Reg(d), Arg::Imm(v)] => {
                let w = word(d)?;
                x64::alu_ri(code, w, ext, d.num, imm32(v, w)?);
                Ok(())
            }
            [Arg::Mem { base, bits }, Arg::Reg(s)] => {
                x64::reg_mem(code, mem_width(bits, Some(s))?, op, s.num, base);
                Ok(())
            }
            // `r, r/m` is the `r/m, r` opcode and two.
            [Arg::Reg(d), Arg::Mem { base, bits }] => {
                x64::reg_mem(code, mem_width(bits, Some(d))?, op + 2, d.num, base);
                Ok(())
            }
            [Arg::Mem { base, bits }, Arg::Imm(v)] => {
                let w = mem_width(bits, None)?;
                x64::alu_mem_imm(code, w, ext, base, imm32(v, w)?);
                Ok(())
            }
            _ => Err("an x86-64 `asm!` arithmetic instruction of operands this assembler has no form for"),
        };
    }
    if is("mov") {
        return match *args {
            [Arg::Reg(d), Arg::Reg(s)] => {
                let w = same_width(d, s)?;
                x64::mov_rr(code, w, d.num, s.num);
                Ok(())
            }
            [Arg::Reg(d), Arg::Imm(v)] => {
                let w = word(d)?;
                if !w && !(i64::from(i32::MIN)..=i64::from(u32::MAX)).contains(&v) {
                    return Err("an x86-64 `asm!` `mov` immediate wider than its 32-bit register");
                }
                x64::mov_ri_exact(code, w, d.num, v as u64);
                Ok(())
            }
            [Arg::Mem { base, bits }, Arg::Reg(s)] => {
                x64::reg_mem(code, mem_width(bits, Some(s))?, 0x89, s.num, base);
                Ok(())
            }
            [Arg::Reg(d), Arg::Mem { base, bits }] => {
                x64::reg_mem(code, mem_width(bits, Some(d))?, 0x8b, d.num, base);
                Ok(())
            }
            _ => Err("an x86-64 `asm!` `mov` of other than a register and a register, an immediate or `[reg]`"),
        };
    }
    if is("xchg") {
        let [Arg::Reg(d), Arg::Reg(s)] = *args else { return Err("an x86-64 `asm!` `xchg` of other than two registers") };
        let w = same_width(d, s)?;
        x64::xchg_rr(code, w, d.num, s.num);
        return Ok(());
    }
    if is("test") {
        return match *args {
            [Arg::Reg(a), Arg::Reg(b)] => {
                let w = same_width(a, b)?;
                x64::test_rr(code, w, a.num, b.num);
                Ok(())
            }
            _ => Err("an x86-64 `asm!` `test` of other than two registers"),
        };
    }
    const SHIFT: [(&str, u8); 3] = [("shl", 4), ("shr", 5), ("sar", 7)];
    if let Some(&(_, ext)) = SHIFT.iter().find(|(m, _)| is(m)) {
        let [Arg::Reg(d), Arg::Imm(v)] = *args else { return Err("an x86-64 `asm!` shift of other than `reg, imm`") };
        let w = word(d)?;
        let n = u8::try_from(v).ok().filter(|&n| n < if w { 64 } else { 32 }).ok_or("an x86-64 `asm!` shift count past its register's width")?;
        x64::shift_ri(code, w, ext, d.num, n);
        return Ok(());
    }
    let one = |args: &[Arg]| match *args {
        [Arg::Reg(r)] => Ok(r),
        _ => Err("an x86-64 `asm!` one-operand instruction of other than one register"),
    };
    if let ([Arg::Mem { base, bits }], true) = (args, is("not") || is("neg")) {
        x64::unary_mem(code, mem_width(*bits, None)?, 0xf7, if is("not") { 2 } else { 3 }, *base);
        return Ok(());
    }
    if is("not") {
        let r = one(args)?;
        x64::not_r(code, word(r)?, r.num);
        return Ok(());
    }
    if is("neg") {
        let r = one(args)?;
        x64::neg_r(code, word(r)?, r.num);
        return Ok(());
    }
    // Over `rdx:rax` (`edx:eax`), which the block names as its own operands.
    const ACC: [(&str, u8); 4] = [("mul", 4), ("imul", 5), ("div", 6), ("idiv", 7)];
    if let Some(&(_, ext)) = ACC.iter().find(|(m, _)| is(m)) {
        let r = one(args)?;
        x64::acc_r(code, word(r)?, ext, r.num);
        return Ok(());
    }
    if is("bswap") {
        let r = one(args)?;
        x64::bswap(code, word(r)?, r.num);
        return Ok(());
    }
    if is("push") || is("pop") {
        let r = one(args)?;
        if r.bits != 64 {
            return Err("an x86-64 `asm!` `push`/`pop` of other than a 64-bit register");
        }
        match is("push") {
            true => x64::push_r64(code, r.num),
            false => x64::pop_r64(code, r.num),
        }
        return Ok(());
    }
    // To an address the block holds: wasmtime's `resume_to_exception_handler`.
    if is("jmp") {
        let [Arg::Reg(Gpr { num, bits: 64 })] = *args else { return Err("an x86-64 `asm!` `jmp` to other than a 64-bit register") };
        x64::jmp_r64(code, num);
        return Ok(());
    }
    const SCALAR: [(&str, &str, u8); 7] = [
        ("sqrtss", "sqrtsd", 0x51),
        ("addss", "addsd", 0x58),
        ("mulss", "mulsd", 0x59),
        ("subss", "subsd", 0x5c),
        ("minss", "minsd", 0x5d),
        ("divss", "divsd", 0x5e),
        ("maxss", "maxsd", 0x5f),
    ];
    if let Some(&(_, double, op)) = SCALAR.iter().find(|(s, d, _)| is(s) || is(d)) {
        let [Arg::Xmm(d), Arg::Xmm(s)] = *args else { return Err("a scalar x86-64 `asm!` instruction of other than two xmm registers") };
        x64::fp_bin(code, is(double), op, d, s);
        return Ok(());
    }
    if is("vfmadd213ss") || is("vfmadd213sd") {
        let [Arg::Xmm(d), Arg::Xmm(a), Arg::Xmm(b)] = *args else { return Err("an x86-64 `asm!` `vfmadd213` of other than three xmm registers") };
        x64::fma3_vfmadd213(code, is("vfmadd213sd"), false, d, a, b);
        return Ok(());
    }
    if is("vfmaddss") || is("vfmaddsd") {
        let [Arg::Xmm(d), Arg::Xmm(a), Arg::Xmm(b), Arg::Xmm(c)] = *args else {
            return Err("an x86-64 `asm!` `vfmadd` of other than four xmm registers");
        };
        x64::fma4_vfmadd(code, is("vfmaddsd"), d, a, b, c);
        return Ok(());
    }
    if [b"rep".as_slice(), b"repe", b"repz", b"repne", b"repnz"].iter().any(|p| mnemonic.eq_ignore_ascii_case(p)) {
        return Err("an instruction prefix in an x86-64 `asm!` template");
    }
    Err("an x86-64 `asm!` mnemonic this assembler has not")
}

/// One operand's text.
fn operand(text: &[u8]) -> Result<Arg, &'static str> {
    if text.is_empty() {
        return Err("an empty operand in an x86-64 `asm!` statement");
    }
    if text.contains(&b':') {
        return Err("a memory operand of a segment in an x86-64 `asm!` template");
    }
    if let Some(open) = text.iter().position(|&b| b == b'[') {
        return memory(text.get(..open).unwrap_or(&[]), text.get(open + 1..).unwrap_or(&[]));
    }
    if is_high_byte(text) {
        return Err("a high byte register (`ah`..`bh`) in an x86-64 `asm!` template");
    }
    if let Some(r) = gpr_named(text) {
        return Ok(Arg::Reg(r));
    }
    if let Some(x) = xmm_named(text) {
        return Ok(Arg::Xmm(x));
    }
    let (negative, digits) = match text.split_first() {
        Some((b'-', rest)) => (true, rest.trim_ascii_start()),
        _ => (false, text),
    };
    let magnitude = match digits.get(..2) {
        Some(p) if p.eq_ignore_ascii_case(b"0x") => parse(digits.get(2..).unwrap_or(&[]), 16),
        _ => parse(digits, 10),
    }
    .ok_or("an x86-64 `asm!` operand that is no register and no integer")?;
    let value = match negative {
        true => i64::try_from(magnitude).map(|m| -m).or_else(|_| (magnitude == 1u64 << 63).then_some(i64::MIN).ok_or(())),
        false => Ok(magnitude.cast_signed()),
    };
    value.map(Arg::Imm).map_err(|_| "an x86-64 `asm!` immediate past 64 bits")
}

/// A memory operand: `size` is what is before its `[`, `rest` what is after.
fn memory(size: &[u8], rest: &[u8]) -> Result<Arg, &'static str> {
    let mut words = size.split(|b| b.is_ascii_whitespace()).filter(|w| !w.is_empty());
    let bits = match (words.next(), words.next(), words.next()) {
        (None, ..) => None,
        (Some(w), Some(p), None) if p.eq_ignore_ascii_case(b"ptr") => match w {
            w if w.eq_ignore_ascii_case(b"dword") => Some(32),
            w if w.eq_ignore_ascii_case(b"qword") => Some(64),
            _ => return Err("a memory operand of other than `dword ptr` or `qword ptr` in an x86-64 `asm!` template"),
        },
        _ => return Err("a memory operand's size in an x86-64 `asm!` template that is not `<size> ptr`"),
    };
    let base = rest.strip_suffix(b"]").map(<[u8]>::trim_ascii).and_then(gpr_named);
    match base {
        Some(Gpr { num, bits: 64 }) => Ok(Arg::Mem { base: num, bits }),
        _ => Err("a memory operand of other than one 64-bit register in an x86-64 `asm!` template"),
    }
}

/// Whether an instruction on memory is 64 bits wide (`true`) or 32: what its `ptr` says and
/// what its register is, which must agree.
fn mem_width(bits: Option<u32>, reg: Option<Gpr>) -> Result<bool, &'static str> {
    match (bits, reg) {
        (None, None) => Err("an x86-64 `asm!` memory operand whose width nothing gives"),
        (Some(m), Some(r)) if m != r.bits => Err("a memory operand and a register of different widths in one x86-64 `asm!` instruction"),
        (_, Some(r)) => word(r),
        (Some(m), None) => Ok(m == 64),
    }
}

/// `digits` in `radix`, at most 64 bits.
fn parse(digits: &[u8], radix: u32) -> Option<u64> {
    if digits.is_empty() {
        return None;
    }
    digits.iter().try_fold(0u64, |acc, &d| {
        let v = char::from(d).to_digit(radix)?;
        acc.checked_mul(u64::from(radix))?.checked_add(u64::from(v))
    })
}

/// Whether `r` is 64 bits (`true`) or 32 (`false`); a narrower register is refused.
fn word(r: Gpr) -> Result<bool, &'static str> {
    match r.bits {
        64 => Ok(true),
        32 => Ok(false),
        _ => Err("an 8- or 16-bit register in an x86-64 `asm!` instruction (this assembler reads 32- and 64-bit ones)"),
    }
}

/// [`word`] of two registers that must be one width.
fn same_width(a: Gpr, b: Gpr) -> Result<bool, &'static str> {
    if a.bits != b.bits {
        return Err("two registers of different widths in one x86-64 `asm!` instruction");
    }
    word(a)
}

#[cfg(test)]
mod tests {
    use super::assemble;
    use blaze_own::Vec;

    fn bytes(text: &str) -> Result<std::vec::Vec<u8>, &'static str> {
        let mut code: Vec<u8, blaze_own::Alloc<'static>> = Vec::new_in(blaze_own::testing::heap().alloc());
        assemble(text.as_bytes(), &mut code)?;
        Ok(code.iter().copied().collect())
    }

    /// The forms blaze-sys and std_detect write encode as the Intel SDM gives them (each
    /// checked against GNU as's `objdump -d`): `syscall` `0F 05`; `cpuid` `0F A2`;
    /// `mov r11, rbx` `49 89 DB`; `xchg r11, rbx` `49 87 DB`; `mov eax, 60` `B8 3C 00 00 00`;
    /// `mov rax, -1` `48 C7 C0 FF FF FF FF` (never `xor`, which writes the flags). Comments and
    /// separators assemble to nothing.
    ///
    /// Expected: `test sota::asm_x64::tests::templates_encode_as_the_manual_gives ... ok`
    #[test]
    fn templates_encode_as_the_manual_gives() {
        assert_eq!(bytes("syscall"), Ok(vec![0x0f, 0x05]));
        assert_eq!(bytes("mov r11, rbx\ncpuid\nxchg r11, rbx"), Ok(vec![0x49, 0x89, 0xdb, 0x0f, 0xa2, 0x49, 0x87, 0xdb]));
        assert_eq!(bytes("mov eax, 60 # exit\n  ; /* nothing */ // more"), Ok(vec![0xb8, 0x3c, 0, 0, 0]));
        assert_eq!(bytes("mov rax, -1"), Ok(vec![0x48, 0xc7, 0xc0, 0xff, 0xff, 0xff, 0xff]));
        assert_eq!(bytes("mov rax, 0"), Ok(vec![0x48, 0xc7, 0xc0, 0, 0, 0, 0]));
        assert_eq!(bytes("XOR EBP, EBP"), Ok(vec![0x31, 0xed]));
        assert_eq!(bytes("mov r10, rcx"), Ok(vec![0x49, 0x89, 0xca]));
        // compiler-builtins' 128-by-64 division, and its siblings.
        assert_eq!(bytes("div rcx"), Ok(vec![0x48, 0xf7, 0xf1]));
        assert_eq!(bytes("div r9d"), Ok(vec![0x41, 0xf7, 0xf1]));
        assert_eq!(bytes("mul r8"), Ok(vec![0x49, 0xf7, 0xe0]));
        assert_eq!(bytes("imul ebx"), Ok(vec![0xf7, 0xeb]));
        assert_eq!(bytes("idiv rsi"), Ok(vec![0x48, 0xf7, 0xfe]));
        assert_eq!(bytes("mov rsp, rcx\njmp rdi"), Ok(vec![0x48, 0x89, 0xcc, 0xff, 0xe7]));
        assert_eq!(bytes("jmp r11"), Ok(vec![0x41, 0xff, 0xe3]));
        assert_eq!(bytes("jmp edi"), Err("an x86-64 `asm!` `jmp` to other than a 64-bit register"));
    }

    /// Memory operands, `lock` and `xmm` registers, each row's bytes GNU as's: event-listener's
    /// fence (`lock not qword ptr [{0}]`), the bases that need a SIB byte (rsp, r12) or a
    /// displacement (rbp, r13), and libm's `sqrt` and fused multiply-adds.
    #[test]
    fn memory_and_xmm_forms_encode_as_gnu_as_does() {
        let rows: [(&str, &[u8]); 14] = [
            ("lock not qword ptr [rax]", &[0xf0, 0x48, 0xf7, 0x10]),
            ("lock or dword ptr [rsp], 0", &[0xf0, 0x83, 0x0c, 0x24, 0x00]),
            ("lock add qword ptr [r13], r9", &[0xf0, 0x4d, 0x01, 0x4d, 0x00]),
            ("neg dword ptr [r12]", &[0x41, 0xf7, 0x1c, 0x24]),
            ("sub rdx, [rbp]", &[0x48, 0x2b, 0x55, 0x00]),
            ("cmp qword ptr [r8], 300", &[0x49, 0x81, 0x38, 0x2c, 0x01, 0x00, 0x00]),
            ("mov [rdi], r10d", &[0x44, 0x89, 0x17]),
            ("mov r11, qword ptr [rsi]", &[0x4c, 0x8b, 0x1e]),
            ("sqrtsd xmm9, xmm1", &[0xf2, 0x44, 0x0f, 0x51, 0xc9]),
            ("sqrtss xmm0, xmm0", &[0xf3, 0x0f, 0x51, 0xc0]),
            ("vfmadd213sd xmm1, xmm10, xmm3", &[0xc4, 0xe2, 0xa9, 0xa9, 0xcb]),
            ("vfmadd213ss xmm9, xmm2, xmm11", &[0xc4, 0x42, 0x69, 0xa9, 0xcb]),
            ("vfmaddsd xmm1, xmm1, xmm10, xmm3", &[0xc4, 0xe3, 0xf1, 0x6b, 0xcb, 0xa0]),
            ("vfmaddss xmm9, xmm2, xmm11, xmm12", &[0xc4, 0x43, 0xe9, 0x6a, 0xcc, 0xb0]),
        ];
        for (text, want) in rows {
            assert_eq!(bytes(text).as_deref(), Ok(want), "{text}");
        }
    }

    /// What the reader does not read is refused by name, never guessed.
    #[test]
    fn unread_forms_are_refused() {
        assert_eq!(bytes("mov rax, qword ptr fs:[0]"), Err("a memory operand of a segment in an x86-64 `asm!` template"));
        assert_eq!(bytes("mov rax, [rcx + 8]"), Err("a memory operand of other than one 64-bit register in an x86-64 `asm!` template"));
        assert_eq!(bytes("not [rcx]"), Err("an x86-64 `asm!` memory operand whose width nothing gives"));
        assert_eq!(bytes("mov eax, qword ptr [rcx]"), Err("a memory operand and a register of different widths in one x86-64 `asm!` instruction"));
        let lock = Err("a `lock` prefix in an x86-64 `asm!` template on other than arithmetic whose destination is memory");
        assert_eq!(bytes("lock not rcx"), lock);
        assert_eq!(bytes("lock add rcx, [rdx]"), lock);
        assert_eq!(bytes("lock mov [rdx], rcx"), lock);
        assert_eq!(bytes("2:"), Err("a label in an x86-64 `asm!` template"));
        assert_eq!(bytes(".byte 0x90"), Err("an assembler directive in an x86-64 `asm!` template"));
        assert_eq!(bytes("mov eax, rbx"), Err("two registers of different widths in one x86-64 `asm!` instruction"));
        assert_eq!(bytes("vzeroupper"), Err("an x86-64 `asm!` mnemonic this assembler has not"));
        assert_eq!(bytes("/* open"), Err("an unterminated `/*` comment in an `asm!` template"));
    }
}

/// An immediate as the 32-bit field of `w`'s instruction holds it (sign-extended at 64 bits).
fn imm32(v: i64, w64: bool) -> Result<i32, &'static str> {
    match w64 {
        true => i32::try_from(v).map_err(|_| "an x86-64 `asm!` immediate past the 32 bits a 64-bit instruction sign-extends"),
        false => i32::try_from(v).or_else(|_| u32::try_from(v).map(|u| u as i32)).map_err(|_| "an x86-64 `asm!` immediate past 32 bits"),
    }
}

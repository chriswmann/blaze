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
//! `sbb`, `and`, `sub`, `xor`, `cmp`, `test`, `shl`, `shr`, `sar`, `not`, `neg`, `inc`, `dec`,
//! `bswap`, one-operand `mul`, `imul`, `div`, `idiv`, `push`, `pop` (64-bit), `lea`, `xadd` and
//! `cmpxchg`, with a register or an immediate where the instruction has one. `mov`, the `add`
//! family, `not`, `neg`, `inc`, `dec`, `xchg`, `xadd`, `cmpxchg`, `push` and `pop` take a memory
//! operand too, sized by `dword ptr`/`qword ptr` or by the other operand, and the ones that read
//! and write it a `lock` prefix. Control: `ret`; `call` and `jmp` to a 64-bit register, a memory
//! word or a `sym` operand; `jmp` and the conditional jumps to a numeric local label (`2:`,
//! reached as `2f` or `2b`), always by a 32-bit displacement. Control words: `ldmxcsr`,
//! `stmxcsr`, `fldcw`, `fnstcw`. Over `xmm` registers: the 128-bit moves (`movups`, `movaps`,
//! `movupd`, `movapd`, `movdqu`, `movdqa`) between registers and with memory, `movq` and `movd`
//! with a general register, the scalar `sqrt`, `add`, `mul`, `sub`, `min`, `div` and `max`
//! (`ss`, `sd`), and libm's fused multiply-adds `vfmadd213` and `vfmadd` (FMA4), `ss` and `sd`.
//!
//! A memory operand is `[base + index*scale + disp]` of 64-bit registers in any order, each part
//! absent or present, with an `fs:` or `gs:` segment before it.
//!
//! Everything else is refused by name: AT&T syntax (`options(att_syntax)`), a directive, a named
//! label, another prefix, an 8- or 16-bit operand, an unknown mnemonic.

use core::alloc::Allocator;

use blaze_own::Vec;

use super::enc_x64::{self as x64, Mem, RSP, XReg};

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

/// The vector register an explicit operand names, by its `xmm` or its `ymm` name.
pub(crate) fn vector_named(name: &[u8]) -> Option<XReg> {
    match name {
        [b'y' | b'Y', rest @ ..] => NAMES_XMM.iter().position(|n| n.as_bytes().get(1..).is_some_and(|n| n.eq_ignore_ascii_case(rest))).map(|i| i as XReg),
        _ => xmm_named(name),
    }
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
    /// A memory operand, with the width in bits its `ptr` gives, if written.
    Mem { at: Mem, bits: Option<u32> },
    /// A `sym` operand of the block, by its place among the block's operands.
    Sym(u32),
    /// `[rip + sym]`: the address of a `sym` operand, which `lea` alone takes.
    RipSym(u32),
    /// Local label `number`, the nearest after (`2f`) or before (`2b`) this statement.
    Label { number: u32, forward: bool },
}

/// The byte that stands before a `sym` operand's number in a rendered template: no template
/// text holds it (a control character no assembler reads).
pub(crate) const SYM_MARK: u8 = 1;

/// How an instruction reaches a `sym` operand.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum SymVia {
    /// The displacement of a `call` or `jmp` to the symbol itself.
    Branch,
    /// The displacement of a read of the symbol's GOT word.
    Got,
}

/// A 32-bit displacement in the code that a relocation against a `sym` operand fills.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct SymSite {
    pub(crate) at: usize,
    /// The operand's place among the block's operands.
    pub(crate) operand: u32,
    pub(crate) via: SymVia,
}

/// The most labels, and the most forward jumps not yet reached, a block holds at once.
const LABELS_MOST: usize = 32;

/// What one template's statements share: its labels, and its `sym` sites.
struct Block<'s, S: Allocator> {
    /// Whether a `call` or `jmp` to a symbol goes through its GOT word.
    got: bool,
    sites: &'s mut Vec<SymSite, S>,
    /// The labels met so far, by number and offset; the last of a number is `<number>b`.
    met: [Option<(u32, usize)>; LABELS_MOST],
    /// Jumps to a label ahead: its number and the displacement to fill.
    ahead: [Option<(u32, usize)>; LABELS_MOST],
}

impl<S: Allocator> Block<'_, S> {
    /// Label `number` here: every jump waiting for it is filled.
    fn label<A: Allocator>(&mut self, number: u32, code: &mut Vec<u8, A>) -> Result<(), &'static str> {
        let here = code.len();
        for slot in &mut self.ahead {
            if let Some((n, disp_at)) = *slot
                && n == number
            {
                fill_rel32(code, disp_at, here)?;
                *slot = None;
            }
        }
        // A number met again replaces its earlier place: only the nearest is reachable.
        let slot = match self.met.iter().position(|m| m.is_some_and(|(n, _)| n == number)) {
            Some(i) => self.met.get_mut(i),
            None => self.met.iter_mut().find(|m| m.is_none()),
        };
        *slot.ok_or("an x86-64 `asm!` template of more than 32 labels")? = Some((number, here));
        Ok(())
    }

    /// The displacement just written at `disp_at`, of a jump to label `number`.
    fn jump<A: Allocator>(&mut self, number: u32, forward: bool, disp_at: usize, code: &mut Vec<u8, A>) -> Result<(), &'static str> {
        if forward {
            let slot = self.ahead.iter_mut().find(|m| m.is_none());
            *slot.ok_or("an x86-64 `asm!` template of more than 32 jumps ahead at once")? = Some((number, disp_at));
            return Ok(());
        }
        let met = self.met.iter().flatten().find(|(n, _)| *n == number);
        let &(_, to) = met.ok_or("a jump back to a label an x86-64 `asm!` template has not before it")?;
        fill_rel32(code, disp_at, to)
    }
}

/// Fills the 32-bit displacement at `disp_at` to reach `to`, counted from its own end.
fn fill_rel32<A: Allocator>(code: &mut Vec<u8, A>, disp_at: usize, to: usize) -> Result<(), &'static str> {
    const FAR: &str = "an x86-64 `asm!` jump past 32 bits";
    let from = disp_at.checked_add(4).ok_or(FAR)?;
    let (to, from) = (i64::try_from(to).map_err(|_| FAR)?, i64::try_from(from).map_err(|_| FAR)?);
    let disp = i32::try_from(to - from).map_err(|_| FAR)?;
    code.get_mut(disp_at..).and_then(|c| c.get_mut(..4)).ok_or(FAR)?.copy_from_slice(&disp.to_le_bytes());
    Ok(())
}

/// Assembles `text` (rendered, Intel syntax) onto `code`, naming in `sites` each displacement a
/// relocation against a `sym` operand fills; a call of a symbol goes through its GOT word where
/// `got` says so. `Err` names what is refused.
pub(crate) fn assemble<A: Allocator, S: Allocator>(text: &[u8], got: bool, sites: &mut Vec<SymSite, S>, code: &mut Vec<u8, A>) -> Result<(), &'static str> {
    let mut block = Block { got, sites, met: [None; LABELS_MOST], ahead: [None; LABELS_MOST] };
    let mut i = 0usize;
    // Statement bytes with comments removed, ended at `\n` or `;`.
    let mut stmt = [0u8; 256];
    let mut len = 0usize;
    while i <= text.len() {
        let c = text.get(i).copied();
        match c {
            None | Some(b'\n' | b';') => {
                statement(stmt.get(..len).ok_or("an `asm!` statement past its buffer")?, &mut block, code)?;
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
    match block.ahead.iter().any(Option::is_some) {
        true => Err("a jump ahead to a label an x86-64 `asm!` template has not after it"),
        false => Ok(()),
    }
}

/// The index of the newline ending the line `i` is in (or the text's end).
fn skip_to_line_end(text: &[u8], i: usize) -> usize {
    text.get(i..).and_then(|rest| rest.iter().position(|&b| b == b'\n')).map_or(text.len(), |p| i + p)
}

/// Assembles one statement (no comment, no separator).
fn statement<A: Allocator, S: Allocator>(stmt: &[u8], block: &mut Block<'_, S>, code: &mut Vec<u8, A>) -> Result<(), &'static str> {
    let mut stmt = stmt.trim_ascii();
    // Labels, each before the next or before an instruction (`2: ret`).
    while let Some(digits) = stmt.iter().position(|b| !b.is_ascii_digit()).filter(|&n| n > 0 && stmt.get(n) == Some(&b':')) {
        let number = stmt.get(..digits).and_then(|d| parse(d, 10)).and_then(|n| u32::try_from(n).ok());
        block.label(number.ok_or("a label's number past 32 bits in an x86-64 `asm!` template")?, code)?;
        stmt = stmt.get(digits + 1..).unwrap_or(&[]).trim_ascii_start();
    }
    if stmt.is_empty() {
        return Ok(());
    }
    if stmt.first() == Some(&b'.') {
        return Err("an assembler directive in an x86-64 `asm!` template");
    }
    if stmt.last() == Some(&b':') {
        return Err("a named label in an x86-64 `asm!` template");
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
        const LOCKED: [&str; 14] =
            ["add", "or", "adc", "sbb", "and", "sub", "xor", "not", "neg", "inc", "dec", "xchg", "xadd", "cmpxchg"];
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
        ("ret", &[0xc3][..]),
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
            [Arg::Mem { at, bits }, Arg::Reg(s)] => {
                x64::op_mem(code, None, mem_width(bits, Some(s))?, &[op], s.num, at);
                Ok(())
            }
            // `r, r/m` is the `r/m, r` opcode and two.
            [Arg::Reg(d), Arg::Mem { at, bits }] => {
                x64::op_mem(code, None, mem_width(bits, Some(d))?, &[op + 2], d.num, at);
                Ok(())
            }
            [Arg::Mem { at, bits }, Arg::Imm(v)] => {
                let w = mem_width(bits, None)?;
                let v = imm32(v, w)?;
                match i8::try_from(v) {
                    Ok(short) => {
                        x64::op_mem(code, None, w, &[0x83], ext, at);
                        code.push(short.cast_unsigned());
                    }
                    Err(_) => {
                        x64::op_mem(code, None, w, &[0x81], ext, at);
                        code.extend_from_slice(&v.to_le_bytes());
                    }
                }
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
            [Arg::Mem { at, bits }, Arg::Reg(s)] => {
                x64::op_mem(code, None, mem_width(bits, Some(s))?, &[0x89], s.num, at);
                Ok(())
            }
            [Arg::Reg(d), Arg::Mem { at, bits }] => {
                x64::op_mem(code, None, mem_width(bits, Some(d))?, &[0x8b], d.num, at);
                Ok(())
            }
            [Arg::Mem { at, bits }, Arg::Imm(v)] => {
                let w = mem_width(bits, None)?;
                x64::op_mem(code, None, w, &[0xc7], 0, at);
                code.extend_from_slice(&imm32(v, w)?.to_le_bytes());
                Ok(())
            }
            _ => Err("an x86-64 `asm!` `mov` of operands this assembler has no form for"),
        };
    }
    if is("lea") {
        return match *args {
            // The address is 64 bits whatever its `ptr` says, which an assembler ignores here.
            [Arg::Reg(d), Arg::Mem { at, .. }] => {
                if at.seg.is_some() {
                    return Err("an x86-64 `asm!` `lea` of a segment's address, which it does not add");
                }
                x64::op_mem(code, None, word(d)?, &[0x8d], d.num, at);
                Ok(())
            }
            // A symbol's address: its GOT word read, one instruction of the same length and the
            // same result wherever the symbol is defined.
            [Arg::Reg(Gpr { num, bits: 64 }), Arg::RipSym(operand)] => {
                let at = x64::mov_rip_got(code, num);
                block.sites.push(SymSite { at, operand, via: SymVia::Got });
                Ok(())
            }
            _ => Err("an x86-64 `asm!` `lea` of other than a register and a memory operand"),
        };
    }
    // The other word of memory goes both ways: the register's side is the same encoding's.
    const EXCHANGE: [(&str, &[u8]); 3] = [("xchg", &[0x87]), ("xadd", &[0x0f, 0xc1]), ("cmpxchg", &[0x0f, 0xb1])];
    if let Some(&(name, op)) = EXCHANGE.iter().find(|(m, _)| is(m)) {
        match *args {
            [Arg::Mem { at, bits }, Arg::Reg(s)] => {
                x64::op_mem(code, None, mem_width(bits, Some(s))?, op, s.num, at);
                return Ok(());
            }
            [Arg::Reg(s), Arg::Mem { at, bits }] if name == "xchg" => {
                x64::op_mem(code, None, mem_width(bits, Some(s))?, op, s.num, at);
                return Ok(());
            }
            [Arg::Reg(d), Arg::Reg(s)] if name != "xchg" => {
                x64::op_reg(code, None, same_width(d, s)?, op, s.num, d.num);
                return Ok(());
            }
            _ => {}
        }
    }
    if is("xchg") || is("xadd") || is("cmpxchg") {
        let [Arg::Reg(d), Arg::Reg(s)] = *args else { return Err("an x86-64 `asm!` exchange of operands this assembler has no form for") };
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
            [Arg::Reg(a), Arg::Imm(v)] => {
                let w = word(a)?;
                x64::op_reg(code, None, w, &[0xf7], 0, a.num);
                code.extend_from_slice(&imm32(v, w)?.to_le_bytes());
                Ok(())
            }
            _ => Err("an x86-64 `asm!` `test` of other than two registers or a register and an immediate"),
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
    const UNARY: [(&str, u8, u8); 4] = [("not", 0xf7, 2), ("neg", 0xf7, 3), ("inc", 0xff, 0), ("dec", 0xff, 1)];
    if let Some(&(_, op, ext)) = UNARY.iter().find(|(m, _, _)| is(m))
        && let [Arg::Mem { at, bits }] = *args
    {
        x64::op_mem(code, None, mem_width(bits, None)?, &[op], ext, at);
        return Ok(());
    }
    if is("inc") || is("dec") {
        let r = one(args)?;
        x64::op_reg(code, None, word(r)?, &[0xff], u8::from(is("dec")), r.num);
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
        if let [Arg::Mem { at, bits }] = *args {
            if bits != Some(64) {
                return Err("an x86-64 `asm!` `push`/`pop` of memory not said to be `qword ptr`");
            }
            let (op, ext) = if is("push") { (0xff, 6) } else { (0x8f, 0) };
            x64::op_mem(code, None, false, &[op], ext, at);
            return Ok(());
        }
        if let ([Arg::Imm(v)], true) = (args, is("push")) {
            code.push(0x68);
            code.extend_from_slice(&imm32(*v, true)?.to_le_bytes());
            return Ok(());
        }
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
    if is("jmp") || is("call") {
        // `FF /4` jumps and `FF /2` calls, by a register or the word at an address.
        let ext = if is("jmp") { 4 } else { 2 };
        return match *args {
            // To an address the block holds: wasmtime's `resume_to_exception_handler`.
            [Arg::Reg(Gpr { num, bits: 64 })] => {
                x64::op_reg(code, None, false, &[0xff], ext, num);
                Ok(())
            }
            [Arg::Mem { at, bits: None | Some(64) }] => {
                x64::op_mem(code, None, false, &[0xff], ext, at);
                Ok(())
            }
            [Arg::Sym(operand)] => {
                let (at, via) = match (block.got, is("jmp")) {
                    (false, true) => (x64::jmp_rel32(code), SymVia::Branch),
                    (false, false) => (x64::call_rel32(code), SymVia::Branch),
                    (true, true) => (x64::jmp_rip_got(code), SymVia::Got),
                    (true, false) => (x64::call_rip_got(code), SymVia::Got),
                };
                block.sites.push(SymSite { at, operand, via });
                Ok(())
            }
            [Arg::Label { number, forward }] => {
                let at = if is("jmp") { x64::jmp_rel32(code) } else { x64::call_rel32(code) };
                block.jump(number, forward, at, code)
            }
            _ => Err("an x86-64 `asm!` `jmp` or `call` to other than a 64-bit register, a word of memory, a `sym` or a numeric label"),
        };
    }
    // `Jcc rel32` is `0F 80+cc`, by each name the condition goes by.
    const CONDITIONS: [&[&str]; 16] = [
        &["jo"],
        &["jno"],
        &["jb", "jc", "jnae"],
        &["jae", "jnb", "jnc"],
        &["je", "jz"],
        &["jne", "jnz"],
        &["jbe", "jna"],
        &["ja", "jnbe"],
        &["js"],
        &["jns"],
        &["jp", "jpe"],
        &["jnp", "jpo"],
        &["jl", "jnge"],
        &["jge", "jnl"],
        &["jle", "jng"],
        &["jg", "jnle"],
    ];
    if let Some(cc) = (0u8..).zip(CONDITIONS).find_map(|(cc, names)| names.iter().any(|m| is(m)).then_some(cc)) {
        let [Arg::Label { number, forward }] = *args else { return Err("an x86-64 `asm!` conditional jump to other than a numeric label") };
        code.extend_from_slice(&[0x0f, 0x80 | cc]);
        let at = code.len();
        code.extend_from_slice(&[0; 4]);
        return block.jump(number, forward, at, code);
    }
    // The control words, each a 32- or 16-bit word of memory.
    const CONTROL: [(&str, &[u8], u8, u32); 4] =
        [("ldmxcsr", &[0x0f, 0xae], 2, 32), ("stmxcsr", &[0x0f, 0xae], 3, 32), ("fldcw", &[0xd9], 5, 16), ("fnstcw", &[0xd9], 7, 16)];
    if let Some(&(_, op, ext, width)) = CONTROL.iter().find(|(m, ..)| is(m)) {
        return match *args {
            [Arg::Mem { at, bits }] if bits.is_none_or(|b| b == width) => {
                x64::op_mem(code, None, false, op, ext, at);
                Ok(())
            }
            _ => Err("an x86-64 `asm!` control word's instruction of other than its own word of memory"),
        };
    }
    // The 128-bit moves: (mnemonic, prefix, the opcode that loads, the one that stores).
    const MOVES: [(&str, Option<u8>, u8, u8); 6] = [
        ("movups", None, 0x10, 0x11),
        ("movaps", None, 0x28, 0x29),
        ("movupd", Some(0x66), 0x10, 0x11),
        ("movapd", Some(0x66), 0x28, 0x29),
        ("movdqu", Some(0xf3), 0x6f, 0x7f),
        ("movdqa", Some(0x66), 0x6f, 0x7f),
    ];
    if let Some(&(_, prefix, load, store)) = MOVES.iter().find(|(m, ..)| is(m)) {
        let whole = |bits: Option<u32>| bits.is_none_or(|b| b == 128);
        return match *args {
            [Arg::Xmm(d), Arg::Xmm(s)] => {
                x64::op_reg(code, prefix, false, &[0x0f, load], d, s);
                Ok(())
            }
            [Arg::Xmm(d), Arg::Mem { at, bits }] if whole(bits) => {
                x64::op_mem(code, prefix, false, &[0x0f, load], d, at);
                Ok(())
            }
            [Arg::Mem { at, bits }, Arg::Xmm(s)] if whole(bits) => {
                x64::op_mem(code, prefix, false, &[0x0f, store], s, at);
                Ok(())
            }
            _ => Err("a 128-bit x86-64 `asm!` move of other than an xmm register and an xmm register or 128 bits of memory"),
        };
    }
    if is("movq") || is("movd") {
        let (w, wide) = (is("movq"), if is("movq") { 64 } else { 32 });
        return match *args {
            [Arg::Xmm(d), Arg::Reg(s)] if s.bits == wide => {
                x64::op_reg(code, Some(0x66), w, &[0x0f, 0x6e], d, s.num);
                Ok(())
            }
            [Arg::Reg(d), Arg::Xmm(s)] if d.bits == wide => {
                x64::op_reg(code, Some(0x66), w, &[0x0f, 0x7e], s, d.num);
                Ok(())
            }
            _ => Err("an x86-64 `asm!` `movq`/`movd` of other than an xmm register and a general register of its width"),
        };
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

/// A rendered `sym` operand's place among the block's operands ([`SYM_MARK`], then its digits).
fn sym(text: &[u8]) -> Option<u32> {
    let digits = text.strip_prefix(&[SYM_MARK])?;
    u32::try_from(parse(digits, 10)?).ok()
}

/// An unsigned integer: decimal, or hexadecimal after `0x`.
fn unsigned(digits: &[u8]) -> Option<u64> {
    match digits.get(..2) {
        Some(p) if p.eq_ignore_ascii_case(b"0x") => parse(digits.get(2..).unwrap_or(&[]), 16),
        _ => parse(digits, 10),
    }
}

/// One operand's text.
fn operand(text: &[u8]) -> Result<Arg, &'static str> {
    if text.is_empty() {
        return Err("an empty operand in an x86-64 `asm!` statement");
    }
    if let Some(open) = text.iter().position(|&b| b == b'[') {
        return memory(text.get(..open).unwrap_or(&[]), text.get(open + 1..).unwrap_or(&[]));
    }
    if text.contains(&b':') {
        return Err("a segment without a `[..]` address in an x86-64 `asm!` template");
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
    if let Some(operand) = sym(text) {
        return Ok(Arg::Sym(operand));
    }
    if let Some((&(way @ (b'f' | b'b')), digits)) = text.split_last()
        && let Some(number) = parse(digits, 10)
    {
        let number = u32::try_from(number).map_err(|_| "a label's number past 32 bits in an x86-64 `asm!` template")?;
        return Ok(Arg::Label { number, forward: way == b'f' });
    }
    let (negative, digits) = match text.split_first() {
        Some((b'-', rest)) => (true, rest.trim_ascii_start()),
        _ => (false, text),
    };
    let magnitude = unsigned(digits).ok_or("an x86-64 `asm!` operand that is no register and no integer")?;
    let value = match negative {
        true => i64::try_from(magnitude).map(|m| -m).or_else(|_| (magnitude == 1u64 << 63).then_some(i64::MIN).ok_or(())),
        false => Ok(magnitude.cast_signed()),
    };
    value.map(Arg::Imm).map_err(|_| "an x86-64 `asm!` immediate past 64 bits")
}

/// A memory operand: `before` is what is before its `[` (`qword ptr fs:`), `rest` what is after.
fn memory(before: &[u8], rest: &[u8]) -> Result<Arg, &'static str> {
    let mut size = before.trim_ascii();
    let mut seg = None;
    if let Some(named) = size.strip_suffix(b":") {
        let named = named.trim_ascii_end();
        let at = named.iter().rposition(u8::is_ascii_whitespace).map_or(0, |i| i + 1);
        let (sized, name) = named.split_at(at);
        seg = Some(match name {
            n if n.eq_ignore_ascii_case(b"fs") => 0x64,
            n if n.eq_ignore_ascii_case(b"gs") => 0x65,
            _ => return Err("a segment other than `fs` and `gs` in an x86-64 `asm!` template"),
        });
        size = sized;
    }
    let mut words = size.split(|b| b.is_ascii_whitespace()).filter(|w| !w.is_empty());
    let bits = match (words.next(), words.next(), words.next()) {
        (None, ..) => None,
        (Some(w), Some(p), None) if p.eq_ignore_ascii_case(b"ptr") => match w {
            w if w.eq_ignore_ascii_case(b"word") => Some(16),
            w if w.eq_ignore_ascii_case(b"dword") => Some(32),
            w if w.eq_ignore_ascii_case(b"qword") => Some(64),
            w if w.eq_ignore_ascii_case(b"xmmword") => Some(128),
            _ => return Err("a memory operand of other than `word`, `dword`, `qword` or `xmmword ptr` in an x86-64 `asm!` template"),
        },
        _ => return Err("a memory operand's size in an x86-64 `asm!` template that is not `<size> ptr`"),
    };
    let mut inner = rest.strip_suffix(b"]").ok_or("a memory operand not ended by its `]` in an x86-64 `asm!` template")?;
    let mut at = Mem { seg, ..Mem::default() };
    let mut disp = 0i64;
    let (mut rip, mut named) = (false, None);
    let mut negative = false;
    let mut first = true;
    loop {
        // One term, up to the sign before the next.
        inner = inner.trim_ascii_start();
        if first && let Some(after) = inner.strip_prefix(b"-") {
            (negative, inner) = (true, after.trim_ascii_start());
        }
        first = false;
        let end = inner.iter().position(|b| matches!(b, b'+' | b'-')).unwrap_or(inner.len());
        let (term, after) = inner.split_at(end);
        let term = term.trim_ascii();
        const PART: &str = "a part of an x86-64 `asm!` address that is no 64-bit register, scaled register or integer";
        if let Some(v) = unsigned(term) {
            let v = i64::try_from(v).map_err(|_| PART)?;
            disp = disp.checked_add(if negative { -v } else { v }).ok_or(PART)?;
        } else if negative {
            return Err("a register taken away in an x86-64 `asm!` address");
        } else if term.eq_ignore_ascii_case(b"rip") {
            rip = true;
        } else if let Some(operand) = sym(term) {
            named = Some(operand);
        } else {
            let (reg, scale) = match term.iter().position(|&b| b == b'*') {
                None => (term, None),
                Some(star) => {
                    let (a, b) = (term.get(..star).unwrap_or(&[]).trim_ascii(), term.get(star + 1..).unwrap_or(&[]).trim_ascii());
                    // `rax*8`, or `8*rax`.
                    let (reg, by) = if gpr_named(a).is_some() { (a, b) } else { (b, a) };
                    (reg, Some(match by {
                        b"1" => 0,
                        b"2" => 1,
                        b"4" => 2,
                        b"8" => 3,
                        _ => return Err("an x86-64 `asm!` address scaled by other than 1, 2, 4 or 8"),
                    }))
                }
            };
            let Some(Gpr { num, bits: 64 }) = gpr_named(reg) else { return Err(PART) };
            match (scale, at.base, at.index) {
                (None, None, _) => at.base = Some(num),
                (Some(by), _, None) => at.index = Some((num, by)),
                // Two registers unscaled: the first is the base, unless the second is `rsp`,
                // which can only be one.
                (None, Some(base), None) if num == RSP => (at.base, at.index) = (Some(num), Some((base, 0))),
                (None, Some(_), None) => at.index = Some((num, 0)),
                _ => return Err("an x86-64 `asm!` address of more than a base and an index"),
            }
        }
        let Some((&sign, next)) = after.split_first() else { break };
        (negative, inner) = (sign == b'-', next);
    }
    if at.index.is_some_and(|(r, _)| r == RSP) {
        return Err("`rsp` as the index of an x86-64 `asm!` address, which no encoding has");
    }
    match (rip, named) {
        (false, None) => {}
        (true, Some(operand)) if at == (Mem { ..Mem::default() }) && disp == 0 => return Ok(Arg::RipSym(operand)),
        _ => return Err("an x86-64 `asm!` address of `rip` or a `sym` other than `[rip + sym]`"),
    }
    at.disp = i32::try_from(disp).map_err(|_| "an x86-64 `asm!` displacement past 32 bits")?;
    Ok(Arg::Mem { at, bits })
}

/// Whether an instruction on memory is 64 bits wide (`true`) or 32: what its `ptr` says and
/// what its register is, which must agree.
fn mem_width(bits: Option<u32>, reg: Option<Gpr>) -> Result<bool, &'static str> {
    match (bits, reg) {
        (None, None) => Err("an x86-64 `asm!` memory operand whose width nothing gives"),
        (Some(m), Some(r)) if m != r.bits => Err("a memory operand and a register of different widths in one x86-64 `asm!` instruction"),
        (_, Some(r)) => word(r),
        (Some(64), None) => Ok(true),
        (Some(32), None) => Ok(false),
        (Some(_), None) => Err("an x86-64 `asm!` instruction on memory of other than 32 or 64 bits"),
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
    use super::{SymSite, SymVia, assemble};
    use blaze_own::Vec;

    fn bytes(text: &str) -> Result<std::vec::Vec<u8>, &'static str> {
        bytes_and_sites(text, false).map(|(code, _)| code)
    }

    fn bytes_and_sites(text: &str, got: bool) -> Result<(std::vec::Vec<u8>, std::vec::Vec<SymSite>), &'static str> {
        let alloc = blaze_own::testing::heap().alloc();
        let mut code: Vec<u8, blaze_own::Alloc<'static>> = Vec::new_in(alloc);
        let mut sites: Vec<SymSite, blaze_own::Alloc<'static>> = Vec::new_in(alloc);
        assemble(text.as_bytes(), got, &mut sites, &mut code)?;
        Ok((code.iter().copied().collect(), sites.iter().copied().collect()))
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
        assert_eq!(bytes("jmp edi"), Err("an x86-64 `asm!` `jmp` or `call` to other than a 64-bit register, a word of memory, a `sym` or a numeric label"));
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

    /// Addresses of every part, segments, the 128-bit and control-word moves, the exchanges and
    /// the indirect jumps, each row's bytes GNU as 2.42's (`as -msyntax=intel`, `objdump -d`).
    #[test]
    fn addresses_encode_as_gnu_as_does() {
        let rows: [(&str, &[u8]); 29] = [
            ("mov rax, qword ptr fs:[0]", &[0x64, 0x48, 0x8b, 0x04, 0x25, 0x00, 0x00, 0x00, 0x00]),
            ("mov r9, gs:[r12 + 8]", &[0x65, 0x4d, 0x8b, 0x4c, 0x24, 0x08]),
            ("movups xmmword ptr [rsp + 112], xmm7", &[0x0f, 0x11, 0x7c, 0x24, 0x70]),
            ("movups xmm9, xmmword ptr [r13]", &[0x45, 0x0f, 0x10, 0x4d, 0x00]),
            ("movaps xmm1, xmm10", &[0x41, 0x0f, 0x28, 0xca]),
            ("movdqa [rax + rcx*4 - 16], xmm3", &[0x66, 0x0f, 0x7f, 0x5c, 0x88, 0xf0]),
            ("movq xmm8, rdi", &[0x66, 0x4c, 0x0f, 0x6e, 0xc7]),
            ("movd ecx, xmm2", &[0x66, 0x0f, 0x7e, 0xd1]),
            ("lea rdi, [rsp + 16]", &[0x48, 0x8d, 0x7c, 0x24, 0x10]),
            ("lea rax, [rbx + 8*r9 + 0x100]", &[0x4a, 0x8d, 0x84, 0xcb, 0x00, 0x01, 0x00, 0x00]),
            ("lea rcx, [r10*2 + 3]", &[0x4a, 0x8d, 0x0c, 0x55, 0x03, 0x00, 0x00, 0x00]),
            ("mov rsi, [rax + rsp]", &[0x48, 0x8b, 0x34, 0x04]),
            ("mov qword ptr [rbp - 8], -1", &[0x48, 0xc7, 0x45, 0xf8, 0xff, 0xff, 0xff, 0xff]),
            ("push qword ptr [rsp + 24]", &[0xff, 0x74, 0x24, 0x18]),
            ("pop qword ptr [r8]", &[0x41, 0x8f, 0x00]),
            ("call qword ptr [rsp]", &[0xff, 0x14, 0x24]),
            ("jmp qword ptr [r11]", &[0x41, 0xff, 0x23]),
            ("call r10", &[0x41, 0xff, 0xd2]),
            ("ret", &[0xc3]),
            ("stmxcsr [rsp + 0x88]", &[0x0f, 0xae, 0x9c, 0x24, 0x88, 0x00, 0x00, 0x00]),
            ("fnstcw [rsp + 0x90]", &[0xd9, 0xbc, 0x24, 0x90, 0x00, 0x00, 0x00]),
            ("ldmxcsr dword ptr [rdi]", &[0x0f, 0xae, 0x17]),
            ("fldcw word ptr [rdi + 0x90]", &[0xd9, 0xaf, 0x90, 0x00, 0x00, 0x00]),
            ("lock xadd qword ptr [rdx], rax", &[0xf0, 0x48, 0x0f, 0xc1, 0x02]),
            ("lock cmpxchg [rsi], ecx", &[0xf0, 0x0f, 0xb1, 0x0e]),
            ("xchg [rdi], r8d", &[0x44, 0x87, 0x07]),
            ("inc dword ptr [rbx]", &[0xff, 0x03]),
            ("dec r15", &[0x49, 0xff, 0xcf]),
            ("test r9, 16", &[0x49, 0xf7, 0xc1, 0x10, 0x00, 0x00, 0x00]),
        ];
        for (text, want) in rows {
            assert_eq!(bytes(text).as_deref(), Ok(want), "{text}");
        }
    }

    /// A jump reaches the nearest label of its number, before it or after it, by a displacement
    /// counted from its own end (blaze-sys's `vfork_call`: `jz 2f`, `ret`, `2:`).
    #[test]
    fn local_labels_are_reached() {
        assert_eq!(bytes("jz 2f\nret\n2:\nud2"), Ok(vec![0x0f, 0x84, 1, 0, 0, 0, 0xc3, 0x0f, 0x0b]));
        assert_eq!(bytes("2: nop; jne 2b\n2: jmp 2b"), Ok(vec![0x90, 0x0f, 0x85, 0xf9, 0xff, 0xff, 0xff, 0xe9, 0xfb, 0xff, 0xff, 0xff]));
        assert_eq!(bytes("jmp 2f\njmp 2f\n2: ret"), Ok(vec![0xe9, 5, 0, 0, 0, 0xe9, 0, 0, 0, 0, 0xc3]));
        assert_eq!(bytes("jmp 2f"), Err("a jump ahead to a label an x86-64 `asm!` template has not after it"));
        assert_eq!(bytes("3: jmp 2b"), Err("a jump back to a label an x86-64 `asm!` template has not before it"));
    }

    /// A `sym` operand's displacement is named for its relocation: a call of the symbol itself,
    /// or through its GOT word where calls go so; its address always by the GOT word.
    #[test]
    fn symbols_are_named_for_their_relocations() {
        let text = "nop\ncall \x0100\nlea rdi, [rip + \x0101]";
        let lea = [0x48, 0x8b, 0x3d, 0, 0, 0, 0];
        let address = |at| SymSite { at, operand: 1, via: SymVia::Got };
        let (code, sites) = bytes_and_sites(text, false).unwrap();
        assert_eq!(code, [&[0x90, 0xe8, 0, 0, 0, 0][..], &lea].concat());
        assert_eq!(sites, [SymSite { at: 2, operand: 0, via: SymVia::Branch }, address(9)]);
        let (code, sites) = bytes_and_sites(text, true).unwrap();
        assert_eq!(code, [&[0x90, 0xff, 0x15, 0, 0, 0, 0][..], &lea].concat());
        assert_eq!(sites, [SymSite { at: 3, operand: 0, via: SymVia::Got }, address(10)]);
    }

    /// What the reader does not read is refused by name, never guessed.
    #[test]
    fn unread_forms_are_refused() {
        assert_eq!(bytes("mov rax, qword ptr ds:[0]"), Err("a segment other than `fs` and `gs` in an x86-64 `asm!` template"));
        assert_eq!(bytes("mov rax, [ecx + 8]"), Err("a part of an x86-64 `asm!` address that is no 64-bit register, scaled register or integer"));
        assert_eq!(bytes("mov rax, [rcx - rdx]"), Err("a register taken away in an x86-64 `asm!` address"));
        assert_eq!(bytes("mov rax, [rcx + rdx + rsi]"), Err("an x86-64 `asm!` address of more than a base and an index"));
        assert_eq!(bytes("mov rax, [rcx + rsp*2]"), Err("`rsp` as the index of an x86-64 `asm!` address, which no encoding has"));
        assert_eq!(bytes("mov rax, [rip + 8]"), Err("an x86-64 `asm!` address of `rip` or a `sym` other than `[rip + sym]`"));
        assert_eq!(bytes("not [rcx]"), Err("an x86-64 `asm!` memory operand whose width nothing gives"));
        assert_eq!(bytes("mov eax, qword ptr [rcx]"), Err("a memory operand and a register of different widths in one x86-64 `asm!` instruction"));
        let lock = Err("a `lock` prefix in an x86-64 `asm!` template on other than arithmetic whose destination is memory");
        assert_eq!(bytes("lock not rcx"), lock);
        assert_eq!(bytes("lock add rcx, [rdx]"), lock);
        assert_eq!(bytes("lock mov [rdx], rcx"), lock);
        assert_eq!(bytes("here:"), Err("a named label in an x86-64 `asm!` template"));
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

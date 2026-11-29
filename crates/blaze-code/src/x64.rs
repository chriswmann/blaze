//! The x86-64 sites a layout completes, in one home (docs/v2/plan/design/x86-64.md, step 2), as
//! [`crate::a64`] is AArch64's: blaze-export's whole-program layout completes through these.
//!
//! An x86-64 site is the 32-bit displacement of one RIP-relative instruction
//! ([`crate::record::SiteKind::len`]): `mov r64, [rip+d]` (REX.W `8B`, a load of the target's
//! word), `lea r64, [rip+d]` (REX.W `8D`, a relro address), `call [rip+d]` (`FF 15`) or
//! `jmp [rip+d]` (`FF 25`, a tail call). The displacement is relative to the end of the
//! instruction, which is the end of the field in each of these forms (no immediate follows it).
//!
//! A target with a home in the image (a function, a static, a vtable) has no word: its address
//! is the answer. The load becomes `lea` of that address and the call a direct `call rel32` /
//! `jmp rel32` behind a one-byte `nop`, so every site keeps its length and a call's return
//! address (the field's end) is where it was (Intel SDM Vol. 2: `8D /r`, `E8 cd`, `E9 cd`).

use crate::image::ImageError;
use crate::record::Symbol;

/// The bytes before a `call [rip+d]`'s displacement.
pub const CALL_RIP: [u8; 2] = [0xFF, 0x15];
/// The bytes before a `jmp [rip+d]`'s displacement.
pub const JMP_RIP: [u8; 2] = [0xFF, 0x25];
/// `mov r64, r/m64` and `lea r64, m`: the opcode byte before the ModRM.
pub const MOV_LOAD: u8 = 0x8B;
pub const LEA: u8 = 0x8D;
/// `nop`, `call rel32`, `jmp rel32`.
pub const NOP: u8 = 0x90;
pub const CALL_REL32: u8 = 0xE8;
pub const JMP_REL32: u8 = 0xE9;

/// The displacement at `field` (its address) that reaches `to`: `to - (field + 4)`, refused when
/// it does not fit a signed 32-bit field (±2 GiB), naming the function and the offset.
pub fn disp32(field: u64, to: u64, symbol: Symbol, at: u64) -> Result<[u8; 4], ImageError> {
    let delta = i128::from(to) - (i128::from(field) + 4);
    match i32::try_from(delta) {
        Ok(d) => Ok(d.to_le_bytes()),
        Err(_) => Err(ImageError::OutOfReach { symbol, at, what: "an x86-64 rel32 (±2 GiB)" }),
    }
}

/// The two bytes before the field at `x` in `code` (a site's `at` is at least 2: the encoder put
/// an opcode there), or `None` when the site is at the code's head.
fn before(code: &[u8], x: usize) -> Option<[u8; 2]> {
    if x < 2 {
        return None;
    }
    Some([*code.get(x - 2)?, *code.get(x - 1)?])
}

/// Completes the load or call site whose field is at `x` in `code` (`field`, its address) to read
/// the word at `word`: the instruction stays as written, its displacement reaches the word.
pub fn through_word(code: &mut [u8], x: usize, field: u64, word: u64, symbol: Symbol, at: u64) -> Result<(), ImageError> {
    let bytes = disp32(field, word, symbol, at)?;
    let slot = code.get_mut(x..x + 4).ok_or(ImageError::NotInstruction { symbol, at, want: "a 32-bit displacement inside the code" })?;
    slot.copy_from_slice(&bytes);
    Ok(())
}

/// Completes the site whose field is at `x` to `to` itself, a target with a home in the image:
/// a load becomes `lea` of `to`, a call `nop; call rel32`, a tail call `nop; jmp rel32`.
pub fn to_home(code: &mut [u8], x: usize, field: u64, to: u64, is_call: bool, symbol: Symbol, at: u64) -> Result<(), ImageError> {
    let bytes = disp32(field, to, symbol, at)?;
    let prior = before(code, x).ok_or(ImageError::NotInstruction { symbol, at, want: "an opcode before the displacement" })?;
    match (is_call, prior) {
        (true, CALL_RIP) => {
            code[x - 2] = NOP;
            code[x - 1] = CALL_REL32;
        }
        (true, JMP_RIP) => {
            code[x - 2] = NOP;
            code[x - 1] = JMP_REL32;
        }
        (false, [MOV_LOAD, _]) => code[x - 2] = LEA,
        (true, _) => return Err(ImageError::NotInstruction { symbol, at, want: "call or jmp [rip+disp32]" }),
        (false, _) => return Err(ImageError::NotInstruction { symbol, at, want: "mov r64, [rip+disp32]" }),
    }
    code[x..x + 4].copy_from_slice(&bytes);
    Ok(())
}

/// Completes the relro site whose field is at `x` (`lea r64, [rip+d]`) to the relro byte at `to`.
pub fn relro(code: &mut [u8], x: usize, field: u64, to: u64, symbol: Symbol, at: u64) -> Result<(), ImageError> {
    if before(code, x).map(|b| b[0]) != Some(LEA) {
        return Err(ImageError::NotInstruction { symbol, at, want: "lea r64, [rip+disp32]" });
    }
    let bytes = disp32(field, to, symbol, at)?;
    code[x..x + 4].copy_from_slice(&bytes);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Symbol = Symbol([0; 32]);

    /// A call through a word keeps `FF 15`; to a home it becomes `90 E8` with the same end; a
    /// load to a home becomes `lea`; a relro site reaches its byte. Each displacement is
    /// `to - (field + 4)`, and one past ±2 GiB is refused.
    #[test]
    fn sites_complete_as_their_forms() {
        // `call [rip+0]` at 0 (field at 2), then `mov rax, [rip+0]` at 6 (field at 9).
        let mut code = [0xFF, 0x15, 0, 0, 0, 0, 0x48, 0x8B, 0x05, 0, 0, 0, 0];
        through_word(&mut code, 2, 0x1002, 0x2000, S, 2).unwrap();
        assert_eq!(&code[..2], &CALL_RIP);
        assert_eq!(i32::from_le_bytes(code[2..6].try_into().unwrap()), 0x2000 - 0x1006);
        to_home(&mut code, 2, 0x1002, 0x1800, true, S, 2).unwrap();
        assert_eq!(&code[..2], &[NOP, CALL_REL32]);
        assert_eq!(i32::from_le_bytes(code[2..6].try_into().unwrap()), 0x1800 - 0x1006);
        to_home(&mut code, 9, 0x1009, 0x1000, false, S, 9).unwrap();
        assert_eq!(code[7], LEA);
        assert_eq!(i32::from_le_bytes(code[9..13].try_into().unwrap()), 0x1000 - 0x100D);
        assert!(relro(&mut code, 9, 0x1009, 0x3000, S, 9).is_ok(), "now a lea, a relro site completes");
        assert!(matches!(disp32(0, 1 << 33, S, 0), Err(ImageError::OutOfReach { .. })));
    }
}

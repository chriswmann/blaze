//! The functions glibc defines in no shared object: `libc.so` of its development files is a
//! linker script, `GROUP ( libc.so.6 libc_nonshared.a .. )`, so `cc` links these into each image
//! that calls them, and an image that imports one instead does not start ("undefined symbol:
//! atexit").
//!
//! Each hands glibc the image it is called from (`__dso_handle`), which is why it cannot be
//! shared (glibc stdlib/atexit.c, stdlib/at_quick_exit.c, nptl/pthread_atfork.c):
//!
//! | name | what it calls |
//! |---|---|
//! | `atexit(f)` | `__cxa_atexit(f, NULL, &__dso_handle)` |
//! | `at_quick_exit(f)` | `__cxa_at_quick_exit(f, &__dso_handle)` |
//! | `pthread_atfork(prepare, parent, child)` | `__register_atfork(prepare, parent, child, &__dso_handle)`; weak, as glibc's |
//!
//! They are blaze's own objects, made here and not read from the machine's archive, so an image
//! is one whichever glibc its builder has. An input of kind
//! [`InputKind::GlibcStatic`](crate::resolve::InputKind) is all of them, each a member pulled
//! only when asked for.
//!
//! x86-64 only: the arm64 forms are unwritten, as this fork builds no arm64 image
//! ([`FUNCTIONS`] is asked for on `LinuxX86_64` alone).

use blaze_own::{AVec, Alloc};

use crate::object::{Bind, Def, Object, ReadError, Reloc, RelocKind, RelocTo, Section, SectionKind, Symbol};

/// One of the functions: its code, and the two fields a relocation fills.
pub struct Function {
    pub name: &'static str,
    bind: Bind,
    code: &'static [u8],
    /// Where the rel32 to `__dso_handle`'s cell is.
    handle: u32,
    /// Where the rel32 to the callee's cell is, and the callee.
    callee: (u32, &'static str),
}

/// Each function (System V AMD64: arguments in `rdi`, `rsi`, `rdx`, `rcx`). The handle is loaded
/// into the argument it is, then the callee is jumped to through its cell: a tail call, so no
/// frame of these is ever unwound.
pub const FUNCTIONS: [Function; 3] = [
    Function {
        name: "atexit",
        bind: Bind::Global,
        // endbr64; mov rdx, [rip+handle]; xor esi, esi; jmp [rip+callee]
        code: &[0xF3, 0x0F, 0x1E, 0xFA, 0x48, 0x8B, 0x15, 0, 0, 0, 0, 0x31, 0xF6, 0xFF, 0x25, 0, 0, 0, 0],
        handle: 7,
        callee: (15, "__cxa_atexit"),
    },
    Function {
        name: "at_quick_exit",
        bind: Bind::Global,
        // endbr64; mov rsi, [rip+handle]; jmp [rip+callee]
        code: &[0xF3, 0x0F, 0x1E, 0xFA, 0x48, 0x8B, 0x35, 0, 0, 0, 0, 0xFF, 0x25, 0, 0, 0, 0],
        handle: 7,
        callee: (13, "__cxa_at_quick_exit"),
    },
    Function {
        name: "pthread_atfork",
        bind: Bind::Weak,
        // endbr64; mov rcx, [rip+handle]; jmp [rip+callee]
        code: &[0xF3, 0x0F, 0x1E, 0xFA, 0x48, 0x8B, 0x0D, 0, 0, 0, 0, 0xFF, 0x25, 0, 0, 0, 0],
        handle: 7,
        callee: (13, "__register_atfork"),
    },
];

impl Function {
    /// The function as the object a compiler makes of it: `.text` and three symbols, the
    /// definition first.
    pub fn object<'a>(&self, alloc: Alloc<'a>) -> Result<Object<'a>, ReadError> {
        let mut sections = AVec::new_in(alloc);
        let text = Section { segment: b"", name: b".text", kind: SectionKind::Code, align_log2: 4, bytes: self.code, size: self.code.len() as u64, relocs: 0..2 };
        sections.try_push(text).map_err(|_| ReadError::Alloc)?;
        let mut symbols = AVec::new_in(alloc);
        let undefined = |name: &'static str| Symbol { name: name.as_bytes(), def: Def::Undefined, bind: Bind::Global, hidden: false };
        for symbol in [
            Symbol { name: self.name.as_bytes(), def: Def::In { section: 0, offset: 0 }, bind: self.bind, hidden: false },
            undefined("__dso_handle"),
            undefined(self.callee.1),
        ] {
            symbols.try_push(symbol).map_err(|_| ReadError::Alloc)?;
        }
        let mut relocs = AVec::new_in(alloc);
        for (offset, symbol) in [(self.handle, 1), (self.callee.0, 2)] {
            // The field ends its instruction, so the address it is from is 4 past it.
            let cell = Reloc { section: 0, offset, kind: RelocKind::GotPcRel32, to: RelocTo::Symbol(symbol), addend: -4 };
            relocs.try_push(cell).map_err(|_| ReadError::Alloc)?;
        }
        Ok(Object { sections, symbols, relocs, unwind: AVec::new_in(alloc), groups: AVec::new_in(alloc) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each field a relocation fills is four zero bytes at the end of an instruction that reads
    /// `[rip+disp32]` (ModRM `mod` 00, `rm` 101), and the code ends with the callee's.
    #[test]
    fn each_field_is_an_instructions_rip_displacement() {
        for f in &FUNCTIONS {
            for at in [f.handle as usize, f.callee.0 as usize] {
                assert_eq!(f.code[at..at + 4], [0; 4], "{}", f.name);
                assert_eq!(f.code[at - 1] & 0b1100_0111, 0b0000_0101, "{}", f.name);
            }
            assert_eq!(f.callee.0 as usize + 4, f.code.len(), "{}", f.name);
        }
    }
}

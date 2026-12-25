//! The soname of a Linux shared library (NATIVE.md 3.5, D235): the `DT_SONAME` entry of an ELF
//! shared object's dynamic section, the name its readers' `DT_NEEDED` carries. Sans-IO: the
//! caller reads the file (blaze-proc-macro `host_reads::host_libraries`) and hands its bytes here.
//!
//! From the System V gABI ("Object Files", "Dynamic Linking"):
//!
//! - `e_type` `ET_DYN` (3) is a shared object file;
//! - a section of type `SHT_DYNAMIC` (6) holds `Elf64_Dyn` entries (`d_tag` then `d_val`, 16
//!   bytes each), ended by `DT_NULL` (0); its `sh_link` is the string table its entries use;
//! - `DT_SONAME` (14): "This element holds the string table offset of a null-terminated
//!   string, giving the name of the shared object", that offset in the table `sh_link` names;
//! - `e_shnum` 0 with section headers present is extended numbering, refused by name here (no
//!   shared library on a host needs it).
//!
//! GNU ld writes a library's `DT_SONAME` into the `DT_NEEDED` of what links it; a library with
//! none would be named by the path it was found at, a fact of the machine, so it is refused
//! ([`SonameError::None`]).

use crate::Platform;
use crate::elf::MAGIC_BYTES;
use crate::object::{ReadError, at32, index, name_at, offset, slice, u8_at, u16_at, u32_at, u64_at};

const ELFCLASS64: u8 = 2;
const ELFDATA2LSB: u8 = 1;
const ET_DYN: u16 = 3;
const EM_AARCH64: u16 = 183;
const EM_X86_64: u16 = 62;
const SHT_DYNAMIC: u32 = 6;
const DT_NULL: u64 = 0;
const DT_SONAME: u64 = 14;
/// `sizeof(Elf64_Shdr)`.
const SHDR: usize = 64;
/// `sizeof(Elf64_Dyn)`.
const DYN: usize = 16;

/// Why a file gives no soname.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SonameError {
    /// The bytes do not read as an ELF file of the platform (its reason).
    Read(ReadError),
    /// An ELF file, but not a shared object: `e_type` is not `ET_DYN` (a GNU ld script, which
    /// is text, is [`SonameError::Read`]).
    NotShared { e_type: u16 },
    /// A shared object for another machine than the platform's.
    Machine { e_machine: u16 },
    /// A shared object with no `SHT_DYNAMIC` section.
    NoDynamic,
    /// A shared object whose dynamic section has no `DT_SONAME`.
    None,
    /// The soname, or a versioned symbol's name or version, is not UTF-8 text of one word.
    NotUtf8,
}

impl From<ReadError> for SonameError {
    fn from(why: ReadError) -> SonameError {
        SonameError::Read(why)
    }
}

/// The `e_machine` of `platform`'s shared objects; macOS has none (its libraries are Mach-O).
fn machine(platform: Platform) -> Option<u16> {
    match platform {
        Platform::LinuxX86_64 => Some(EM_X86_64),
        Platform::LinuxArm64 => Some(EM_AARCH64),
        Platform::MacosArm64 => None,
    }
}

/// One section of a shared object: its bytes, and `sh_link`.
pub(crate) struct Section<'a> {
    pub bytes: &'a [u8],
    link: usize,
    /// Its header's offset in the file.
    header: usize,
}

/// An ELF shared object of a platform, its section headers' place checked.
pub(crate) struct Shared<'a> {
    bytes: &'a [u8],
    shoff: usize,
    shnum: usize,
}

impl<'a> Shared<'a> {
    pub(crate) fn open(platform: Platform, bytes: &'a [u8]) -> Result<Shared<'a>, SonameError> {
        let want = machine(platform).ok_or(ReadError::WrongFormat { want: platform })?;
        if bytes.get(0..4) != Some(&MAGIC_BYTES[..]) || u8_at(bytes, 4)? != ELFCLASS64 || u8_at(bytes, 5)? != ELFDATA2LSB {
            return Err(ReadError::WrongFormat { want: platform }.into());
        }
        let e_type = u16_at(bytes, 0x10)?;
        if e_type != ET_DYN {
            return Err(SonameError::NotShared { e_type });
        }
        let e_machine = u16_at(bytes, 0x12)?;
        if e_machine != want {
            return Err(SonameError::Machine { e_machine });
        }
        let shoff = index(u64_at(bytes, 0x28)?, 0x28)?;
        let shentsize = usize::from(u16_at(bytes, 0x3a)?);
        let shnum = usize::from(u16_at(bytes, 0x3c)?);
        if shentsize != SHDR {
            return Err(ReadError::Unsupported { what: "e_shentsize", value: u32::from(u16_at(bytes, 0x3a)?), at: 0x3a }.into());
        }
        if shnum == 0 && shoff != 0 {
            return Err(ReadError::Unsupported { what: "extended section numbering (e_shnum 0)", value: 0, at: 0x3c }.into());
        }
        Ok(Shared { bytes, shoff, shnum })
    }

    /// The first section of type `kind`.
    pub(crate) fn section(&self, kind: u32) -> Result<Option<Section<'a>>, SonameError> {
        for i in 0..self.shnum {
            let at = offset(self.shoff, i, SHDR, 0x28)?;
            if u32_at(self.bytes, at + 4)? == kind {
                let link = usize::try_from(u32_at(self.bytes, at + 0x28)?).map_err(|_| ReadError::Truncated { at: at32(at + 0x28) })?;
                return Ok(Some(Section { bytes: self.at(at)?, link, header: at }));
            }
        }
        Ok(None)
    }

    /// The bytes of the section `section.link` names: its string table.
    pub(crate) fn linked(&self, section: &Section<'_>) -> Result<&'a [u8], SonameError> {
        if section.link >= self.shnum {
            return Err(ReadError::Malformed { what: "a section's sh_link names no section", at: at32(section.header + 0x28) }.into());
        }
        self.at(offset(self.shoff, section.link, SHDR, section.header + 0x28)?)
    }

    /// The bytes of the section whose header is at `at` (`sh_offset`, `sh_size`).
    fn at(&self, at: usize) -> Result<&'a [u8], SonameError> {
        Ok(slice(self.bytes, index(u64_at(self.bytes, at + 0x18)?, at + 0x18)?, index(u64_at(self.bytes, at + 0x20)?, at + 0x20)?)?)
    }
}

/// The `DT_SONAME` of the ELF shared object `bytes` built for `platform`, borrowed from them.
pub fn soname(platform: Platform, bytes: &[u8]) -> Result<&str, SonameError> {
    let shared = Shared::open(platform, bytes)?;
    let dynamic = shared.section(SHT_DYNAMIC)?.ok_or(SonameError::NoDynamic)?;
    let table = shared.linked(&dynamic)?;
    for entry in dynamic.bytes.chunks_exact(DYN) {
        let tag = u64_at(entry, 0)?;
        if tag == DT_NULL {
            break;
        }
        if tag == DT_SONAME {
            let strx = u32::try_from(u64_at(entry, 8)?).map_err(|_| ReadError::Malformed { what: "DT_SONAME's offset is past 4 GiB", at: at32(dynamic.header) })?;
            let name = name_at(table, strx, dynamic.header)?;
            return core::str::from_utf8(name).map_err(|_| SonameError::NotUtf8);
        }
    }
    Err(SonameError::None)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An ELF64 LE shared object made by hand: the header, then three section headers (the
    /// null one, `.dynamic`, `.dynstr`), then the dynamic entries `entries` and the string
    /// table `strings` (the gABI's layout, each field at its offset).
    fn shared(e_type: u16, e_machine: u16, entries: &[(u64, u64)], strings: &[u8]) -> Built {
        let shoff = 64usize;
        let dyn_at = shoff + 3 * SHDR;
        let dyn_len = entries.len() * DYN;
        let str_at = dyn_at + dyn_len;
        let mut built = Built { bytes: [0u8; 512], len: str_at + strings.len() };
        let b = &mut built.bytes[..built.len];
        b[0..4].copy_from_slice(&MAGIC_BYTES);
        b[4] = ELFCLASS64;
        b[5] = ELFDATA2LSB;
        b[6] = 1;
        b[0x10..0x12].copy_from_slice(&e_type.to_le_bytes());
        b[0x12..0x14].copy_from_slice(&e_machine.to_le_bytes());
        b[0x28..0x30].copy_from_slice(&(shoff as u64).to_le_bytes());
        b[0x3a..0x3c].copy_from_slice(&(SHDR as u16).to_le_bytes());
        b[0x3c..0x3e].copy_from_slice(&3u16.to_le_bytes());
        let header = |b: &mut [u8], i: usize, kind: u32, at: usize, len: usize, link: u32| {
            let h = shoff + i * SHDR;
            b[h + 4..h + 8].copy_from_slice(&kind.to_le_bytes());
            b[h + 0x18..h + 0x20].copy_from_slice(&(at as u64).to_le_bytes());
            b[h + 0x20..h + 0x28].copy_from_slice(&(len as u64).to_le_bytes());
            b[h + 0x28..h + 0x2c].copy_from_slice(&link.to_le_bytes());
        };
        header(b, 1, SHT_DYNAMIC, dyn_at, dyn_len, 2);
        header(b, 2, 3, str_at, strings.len(), 0);
        for (i, (tag, val)) in entries.iter().enumerate() {
            let e = dyn_at + i * DYN;
            b[e..e + 8].copy_from_slice(&tag.to_le_bytes());
            b[e + 8..e + 16].copy_from_slice(&val.to_le_bytes());
        }
        b[str_at..].copy_from_slice(strings);
        built
    }

    /// A made shared object: its first `len` bytes.
    struct Built {
        bytes: [u8; 512],
        len: usize,
    }

    impl core::ops::Deref for Built {
        type Target = [u8];
        fn deref(&self) -> &[u8] {
            &self.bytes[..self.len]
        }
    }

    const STRINGS: &[u8] = b"\0libcrypto.so.3\0libssl.so.3\0";

    /// The soname is the string `DT_SONAME` names, not a `DT_NEEDED` (1) before it.
    #[test]
    fn the_soname_is_the_string_dt_soname_names() {
        let lib = shared(ET_DYN, EM_X86_64, &[(1, 1), (DT_SONAME, 16), (DT_NULL, 0)], STRINGS);
        assert!(soname(Platform::LinuxX86_64, &lib) == Ok("libssl.so.3"));
    }

    /// Each refusal names its cause: no soname, an entry after `DT_NULL`, another machine, an
    /// executable, a GNU ld script, and macOS.
    #[test]
    fn a_file_without_a_soname_is_refused_by_cause() {
        let none = shared(ET_DYN, EM_X86_64, &[(1, 1), (DT_NULL, 0)], STRINGS);
        assert!(soname(Platform::LinuxX86_64, &none) == Err(SonameError::None));
        let after_null = shared(ET_DYN, EM_X86_64, &[(DT_NULL, 0), (DT_SONAME, 16)], STRINGS);
        assert!(soname(Platform::LinuxX86_64, &after_null) == Err(SonameError::None));
        let arm = shared(ET_DYN, EM_AARCH64, &[(DT_SONAME, 16), (DT_NULL, 0)], STRINGS);
        assert!(soname(Platform::LinuxX86_64, &arm) == Err(SonameError::Machine { e_machine: EM_AARCH64 }));
        assert!(soname(Platform::LinuxArm64, &arm) == Ok("libssl.so.3"));
        let exec = shared(2, EM_X86_64, &[(DT_SONAME, 16), (DT_NULL, 0)], STRINGS);
        assert!(soname(Platform::LinuxX86_64, &exec) == Err(SonameError::NotShared { e_type: 2 }));
        let script = b"/* GNU ld script */\nINPUT(libssl.so.3)\n";
        assert!(soname(Platform::LinuxX86_64, script) == Err(SonameError::Read(ReadError::WrongFormat { want: Platform::LinuxX86_64 })));
        assert!(matches!(soname(Platform::MacosArm64, &arm), Err(SonameError::Read(ReadError::WrongFormat { .. }))));
    }

    /// A `DT_SONAME` offset past its string table is refused, not read from other bytes.
    #[test]
    fn a_soname_outside_its_table_is_refused() {
        let lib = shared(ET_DYN, EM_X86_64, &[(DT_SONAME, 400), (DT_NULL, 0)], STRINGS);
        assert!(matches!(soname(Platform::LinuxX86_64, &lib), Err(SonameError::Read(ReadError::Malformed { .. }))));
    }
}

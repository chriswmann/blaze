//! The version tables of an ELF file blaze writes, `.gnu.version` and `.gnu.version_r`: which
//! version of its library's symbol each import names (blaze-native versions.rs says which do, and
//! why). Linux Standard Base, "Symbol Versioning":
//!
//! - `DT_VERSYM`: one 16-bit index per dynamic symbol. 0 is a local symbol, 1 a global one with
//!   no version, a higher one the `vna_other` of the version it names;
//! - `DT_VERNEED`: per library an `Elf64_Verneed` (`vn_version` 1, `vn_cnt`, `vn_file`, `vn_aux`,
//!   `vn_next`) with an `Elf64_Vernaux` (`vna_hash`, `vna_flags`, `vna_other`, `vna_name`,
//!   `vna_next`) for each of its versions; `DT_VERNEEDNUM` counts the libraries.
//!
//! A file whose imports name no version has neither table.

use blaze_native::Platform;
use blaze_native::libraries::Linked;
use blaze_native::versions;
use blaze_own::{AVec, Alloc, Vec};

use crate::bytes;

pub(crate) const DT_VERSYM: u64 = 0x6FFF_FFF0;
pub(crate) const DT_VERNEED: u64 = 0x6FFF_FFFE;
pub(crate) const DT_VERNEEDNUM: u64 = 0x6FFF_FFFF;
/// The dynamic section's entries the tables take.
pub(crate) const DYN_ENTRIES: u64 = 3;

const LOCAL: u16 = 0;
const GLOBAL: u16 = 1;
/// The index of the first version named.
const FIRST: usize = 2;
/// `VER_FLG_WEAK`: a library without the version is no error, each symbol that names it is weak.
const WEAK: u16 = 2;
/// `sizeof(Elf64_Verneed)`, and of `Elf64_Vernaux`.
const ENTRY: u32 = 16;

/// A version the file's imports name.
struct Need<'l> {
    soname: &'l str,
    version: &'l str,
    weak: bool,
}

/// The versions of a file's dynamic symbols, told in the symbol table's order.
pub(crate) struct Imports<'l, 'a> {
    platform: Platform,
    libraries: &'l [Linked<'l>],
    symbols: AVec<'a, u16>,
    needs: AVec<'a, Need<'l>>,
}

/// The tables' bytes; their strings are in the `.dynstr` they were made with.
pub(crate) struct Tables<'a> {
    pub versym: AVec<'a, u8>,
    pub verneed: AVec<'a, u8>,
    /// `DT_VERNEEDNUM`.
    pub files: u64,
}

/// More versions than the 15 bits of an index hold.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct TooMany;

impl<'l, 'a> Imports<'l, 'a> {
    /// The null symbol alone, in a file for `platform` that loads `libraries`.
    pub(crate) fn new_in(platform: Platform, libraries: &'l [Linked<'l>], alloc: Alloc<'a>) -> Self {
        let mut symbols = Vec::new_in(alloc);
        symbols.push(LOCAL);
        Imports { platform, libraries, symbols, needs: Vec::new_in(alloc) }
    }

    /// The next symbol, which the file imports.
    pub(crate) fn import(&mut self, name: &[u8], weak: bool) -> Result<(), TooMany> {
        let Some((soname, version)) = versions::wanted(self.platform, self.libraries, name) else {
            self.symbols.push(GLOBAL);
            return Ok(());
        };
        let place = match self.needs.iter().position(|n| n.soname == soname && n.version == version) {
            Some(place) => {
                self.needs[place].weak &= weak;
                place
            }
            None => {
                self.needs.push(Need { soname, version, weak });
                self.needs.len() - 1
            }
        };
        let index = u16::try_from(FIRST + place).ok().filter(|&index| index < 0x8000).ok_or(TooMany)?;
        self.symbols.push(index);
        Ok(())
    }

    /// The next symbol, which the file defines.
    pub(crate) fn export(&mut self) {
        self.symbols.push(GLOBAL);
    }

    /// The tables, their strings added to `dynstr`; `None` where no import names a version.
    pub(crate) fn tables(&self, dynstr: &mut AVec<'_, u8>, alloc: Alloc<'a>) -> Result<Option<Tables<'a>>, TooMany> {
        if self.needs.is_empty() {
            return Ok(None);
        }
        let mut versym = Vec::with_capacity_in(2 * self.symbols.len(), alloc);
        self.symbols.iter().for_each(|&index| bytes::u16(&mut versym, index));
        let mut intern = |text: &str| {
            let at = u32::try_from(dynstr.len()).map_err(|_| TooMany)?;
            dynstr.extend_from_slice(text.as_bytes());
            dynstr.push(0);
            Ok(at)
        };
        let mut verneed = Vec::new_in(alloc);
        let mut files = 0;
        let heads = |k: usize| !self.needs[..k].iter().any(|before| before.soname == self.needs[k].soname);
        for (k, head) in self.needs.iter().enumerate() {
            if !heads(k) {
                continue;
            }
            files += 1;
            let of = || self.needs.iter().enumerate().skip(k).filter(|(_, need)| need.soname == head.soname);
            let count = of().count();
            let last = !(k + 1..self.needs.len()).any(heads);
            let entries = u32::try_from(count).map_err(|_| TooMany)?;
            bytes::u16(&mut verneed, 1);
            bytes::u16(&mut verneed, u16::try_from(count).map_err(|_| TooMany)?);
            bytes::u32(&mut verneed, intern(head.soname)?);
            bytes::u32(&mut verneed, ENTRY);
            bytes::u32(&mut verneed, if last { 0 } else { ENTRY * (1 + entries) });
            for (nth, (place, need)) in of().enumerate() {
                bytes::u32(&mut verneed, elf_hash(need.version));
                bytes::u16(&mut verneed, if need.weak { WEAK } else { 0 });
                bytes::u16(&mut verneed, u16::try_from(FIRST + place).map_err(|_| TooMany)?);
                bytes::u32(&mut verneed, intern(need.version)?);
                bytes::u32(&mut verneed, if nth + 1 == count { 0 } else { ENTRY });
            }
        }
        Ok(Some(Tables { versym, verneed, files }))
    }
}

/// The System V gABI's symbol hash, which `vna_hash` holds of the version's name.
fn elf_hash(name: &str) -> u32 {
    name.bytes().fold(0u32, |hash, byte| {
        let hash = (hash << 4).wrapping_add(u32::from(byte));
        let high = hash & 0xF000_0000;
        (hash ^ (high >> 24)) & !high
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use blaze_native::libraries::{Library, LibraryKind, host_linked};
    use blaze_native::versions::Versions;

    /// The gABI's hash of the two names glibc's own files hold: `GLIBC_2.2.5` 0x09691a75,
    /// `GLIBC_2.3` 0x0d696913 (`readelf -V` of any program for x86-64 prints them by name).
    #[test]
    fn the_hash_is_the_gabis() {
        assert_eq!(elf_hash("GLIBC_2.2.5"), 0x0969_1a75);
        assert_eq!(elf_hash("GLIBC_2.3"), 0x0d69_6913);
    }

    /// Two libraries, one with two versions: the chain a loader walks names each once, each
    /// symbol its own, and a symbol with one version none.
    #[test]
    fn the_tables_name_each_version_once() {
        let alloc = blaze_own::testing::bump().alloc();
        let library = Library { kind: LibraryKind::Dylib, name: "asound" };
        let versions = Versions::read("snd_get ALSA_0.9.0rc4\n").unwrap();
        let libraries = [host_linked(library, Platform::LinuxX86_64, "libasound.so.2", versions)];
        let mut imports = Imports::new_in(Platform::LinuxX86_64, &libraries, alloc);
        for (name, weak) in [("realpath", true), ("snd_get", false), ("write", false), ("posix_spawnp", false), ("realpath", false)] {
            assert_eq!(imports.import(name.as_bytes(), weak), Ok(()));
        }
        imports.export();
        let mut dynstr = Vec::new_in(alloc);
        dynstr.push(0);
        let tables = imports.tables(&mut dynstr, alloc).unwrap().unwrap();
        let symbols: std::vec::Vec<u16> = tables.versym.chunks(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
        assert_eq!(symbols, [0, 2, 3, 1, 4, 2, 1]);
        let word = |at: usize| u32::from_le_bytes(tables.verneed[at..at + 4].try_into().unwrap());
        let half = |at: usize| u16::from_le_bytes(tables.verneed[at..at + 2].try_into().unwrap());
        let text = |at: u32| std::str::from_utf8(dynstr[at as usize..].split(|&b| b == 0).next().unwrap()).unwrap();
        let mut walked = std::vec::Vec::new();
        let mut file = 0usize;
        for _ in 0..tables.files {
            let mut aux = file + word(file + 8) as usize;
            for _ in 0..half(file + 2) {
                walked.push((text(word(file + 4)), text(word(aux + 8)), half(aux + 6), half(aux + 4)));
                assert_eq!(word(aux), elf_hash(text(word(aux + 8))));
                aux += word(aux + 12) as usize;
            }
            file += word(file + 12) as usize;
        }
        assert_eq!(walked, [("libc.so.6", "GLIBC_2.3", 2, 0), ("libc.so.6", "GLIBC_2.15", 4, 0), ("libasound.so.2", "ALSA_0.9.0rc4", 3, 0)]);
    }

    /// A file whose imports have one version each is written as it was before there were tables,
    /// and arm64's glibc has none of the old ones.
    #[test]
    fn a_file_that_names_no_version_has_no_tables() {
        let alloc = blaze_own::testing::bump().alloc();
        for (platform, name, tables) in [(Platform::LinuxX86_64, "write", false), (Platform::LinuxArm64, "realpath", false), (Platform::LinuxX86_64, "realpath", true)] {
            let mut imports = Imports::new_in(platform, &[], alloc);
            assert_eq!(imports.import(name.as_bytes(), false), Ok(()));
            let mut dynstr = Vec::new_in(alloc);
            assert_eq!(imports.tables(&mut dynstr, alloc).unwrap().is_some(), tables, "{name}");
            assert_eq!(dynstr.is_empty(), !tables);
        }
    }
}

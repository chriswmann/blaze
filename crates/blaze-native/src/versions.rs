//! The symbol versions a Linux link writes: for a symbol its library defines more than once, the
//! version named here is the one a linker binds a new program to.
//!
//! From the Linux Standard Base ("Symbol Versioning") and glibc's loader (elf/dl-lookup.c
//! `check_match`):
//!
//! - a library's `SHT_GNU_versym` gives each dynamic symbol a version index; bit 15 is "hidden",
//!   so of a name defined at several versions one, the DEFAULT (`name@@V`), has it clear;
//! - `SHT_GNU_verdef` names the indexes: 1 is the library's own name, 2 its first version;
//! - a program's reference that names no version binds to a definition at an index of at most 2
//!   where there is one, else to the default.
//!
//! So a reference with no version to `realpath` on x86-64 is glibc's of 2.2.5, which refuses a
//! null buffer with `EINVAL` (std's `canonicalize` hands it one), never the `realpath@@GLIBC_2.3`
//! a linker binds. [`Versions`] holds, of one library, each name whose first version is other
//! code than its default, with the default's version; every other name binds to its default with
//! no version written, so the file runs on each machine it ran on before.
//!
//! Which library a name is of: glibc's are a pinned table ([`GLIBC_X86_64`]: a program's file
//! does not depend on the machine it was linked on); a library found on the host
//! ([`crate::libraries::Source::Host`]) states its own ([`of_library`]). alsa-lib's
//! `snd_pcm_hw_params_get_*`, whose first versions return what the default ones write through a
//! pointer, are such names.

use blaze_own::{AVec, Alloc, Vec};

use crate::Platform;
use crate::libraries::Linked;
use crate::object::{ReadError, at32, index, name_at, u16_at, u32_at, u64_at};
use crate::soname::{Shared, SonameError};

const SHT_DYNSYM: u32 = 11;
const SHT_GNU_VERDEF: u32 = 0x6fff_fffd;
const SHT_GNU_VERSYM: u32 = 0x6fff_ffff;
/// `sizeof(Elf64_Sym)`.
const SYM: usize = 24;
const SHN_UNDEF: u16 = 0;
/// `SHT_GNU_versym`'s "hidden" bit.
const HIDDEN: u16 = 0x8000;
/// The highest version index a reference with no version binds to before the default.
const FIRST: u16 = 2;
/// The most versions one library defines (rule 18); glibc 2.42's `libc.so.6` defines 47.
const MOST_VERSIONS: usize = 1024;

/// One name of a library and the version of its default definition.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Version<'a> {
    pub symbol: &'a str,
    pub version: &'a str,
}

/// The names of one library whose first version is other code than their default, with the
/// default's version, as text: a line `symbol version` each, sorted.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Versions<'a>(&'a str);

impl<'a> Versions<'a> {
    pub const NONE: Versions<'static> = Versions("");

    /// `text` as [`of_library`] writes it; `None` for any other text.
    pub fn read(text: &'a str) -> Option<Versions<'a>> {
        let mut last = "";
        for line in text.split_inclusive('\n') {
            let (symbol, version) = line.strip_suffix('\n')?.split_once(' ')?;
            if symbol <= last || version.is_empty() || version.contains(' ') {
                return None;
            }
            last = symbol;
        }
        Some(Versions(text))
    }

    pub fn text(self) -> &'a str {
        self.0
    }

    pub fn iter(self) -> impl Iterator<Item = Version<'a>> {
        self.0.lines().filter_map(|line| line.split_once(' ')).map(|(symbol, version)| Version { symbol, version })
    }

    fn of(self, symbol: &[u8]) -> Option<&'a str> {
        self.iter().find(|row| row.symbol.as_bytes() == symbol).map(|row| row.version)
    }
}

/// The names of glibc's x86-64 `libc.so.6` whose first version (`GLIBC_2.2.5`) does other than
/// the default one, by its documented contract, with the default's version. Not here, for its
/// first version keeps the contract and the default would refuse an older glibc: `memcpy`
/// (`memmove` at 2.2.5), `pthread_kill` (2.34), and the `libm.so.6` functions whose later
/// versions only leave out the SVID error hook (`exp`, `log`, `pow`, `fmod`, ..). glibc's other
/// architectures start at a version past each of these.
const GLIBC_X86_64: &[(&str, &str)] = &[
    ("fmemopen", "GLIBC_2.22"),
    ("glob", "GLIBC_2.27"),
    ("glob64", "GLIBC_2.27"),
    ("lio_listio", "GLIBC_2.4"),
    ("lio_listio64", "GLIBC_2.4"),
    ("nftw", "GLIBC_2.3.3"),
    ("nftw64", "GLIBC_2.3.3"),
    ("posix_spawn", "GLIBC_2.15"),
    ("posix_spawnp", "GLIBC_2.15"),
    ("pthread_cond_broadcast", "GLIBC_2.3.2"),
    ("pthread_cond_destroy", "GLIBC_2.3.2"),
    ("pthread_cond_init", "GLIBC_2.3.2"),
    ("pthread_cond_signal", "GLIBC_2.3.2"),
    ("pthread_cond_timedwait", "GLIBC_2.3.2"),
    ("pthread_cond_wait", "GLIBC_2.3.2"),
    ("realpath", "GLIBC_2.3"),
    ("regexec", "GLIBC_2.3.4"),
    ("timer_create", "GLIBC_2.3.3"),
    ("timer_delete", "GLIBC_2.3.3"),
    ("timer_getoverrun", "GLIBC_2.3.3"),
    ("timer_gettime", "GLIBC_2.3.3"),
    ("timer_settime", "GLIBC_2.3.3"),
];

/// The soname of the library [`GLIBC_X86_64`] is of.
const LIBC: &str = "libc.so.6";

/// The library (its soname) and version a reference to `symbol` names on `platform`, in a file
/// that loads `libraries`; `None` where it names none.
pub fn wanted<'l>(platform: Platform, libraries: &'l [Linked<'l>], symbol: &[u8]) -> Option<(&'l str, &'l str)> {
    if platform == Platform::LinuxX86_64
        && let Some(&(_, version)) = GLIBC_X86_64.iter().find(|(name, _)| name.as_bytes() == symbol)
    {
        return Some((LIBC, version));
    }
    libraries.iter().find_map(|library| library.versions().of(symbol).map(|version| (library.install(), version)))
}

/// One definition of a library: its name, its version index with the hidden bit, its address.
struct Definition<'a> {
    name: &'a [u8],
    versym: u16,
    at: u64,
}

/// The [`Versions`] text of the shared object `bytes` built for `platform`, appended to `out`.
pub fn of_library(platform: Platform, bytes: &[u8], out: &mut AVec<'_, u8>, alloc: Alloc<'_>) -> Result<(), SonameError> {
    let shared = Shared::open(platform, bytes)?;
    let (Some(symbols), Some(versyms), Some(verdefs)) = (shared.section(SHT_DYNSYM)?, shared.section(SHT_GNU_VERSYM)?, shared.section(SHT_GNU_VERDEF)?) else {
        return Ok(());
    };
    let names = shared.linked(&symbols)?;
    let version_names = shared.linked(&verdefs)?;
    let mut definitions: AVec<'_, Definition<'_>> = Vec::new_in(alloc);
    for (i, symbol) in symbols.bytes.chunks_exact(SYM).enumerate() {
        if u16_at(symbol, 6)? == SHN_UNDEF {
            continue;
        }
        let versym = u16_at(versyms.bytes, index(i as u64 * 2, i)?)?;
        // 0 is a local symbol, no other file's.
        if versym & !HIDDEN != 0 {
            definitions.push(Definition { name: name_at(names, u32_at(symbol, 0)?, i)?, versym, at: u64_at(symbol, 8)? });
        }
    }
    definitions.sort_unstable_by_key(|d| (d.name, d.versym & !HIDDEN));
    for same in definitions.chunk_by(|a, b| a.name == b.name) {
        let first = same.iter().find(|d| d.versym & !HIDDEN <= FIRST);
        let default = same.iter().find(|d| d.versym & HIDDEN == 0);
        let (Some(first), Some(default)) = (first, default) else { continue };
        if first.at == default.at {
            continue;
        }
        let version = version_name(verdefs.bytes, version_names, default.versym)?;
        for name in [default.name, version] {
            if name.is_empty() || name.iter().any(u8::is_ascii_whitespace) || core::str::from_utf8(name).is_err() {
                return Err(SonameError::NotUtf8);
            }
        }
        out.extend_from_slice(default.name);
        out.push(b' ');
        out.extend_from_slice(version);
        out.push(b'\n');
    }
    Ok(())
}

/// The name of version `wanted` in the `SHT_GNU_verdef` section `verdefs`: a chain of
/// `Elf64_Verdef` (`vd_ndx` at 4, `vd_aux` at 12, `vd_next` at 16, both from the entry), the first
/// `Elf64_Verdaux` of each holding the name's offset.
fn version_name<'a>(verdefs: &[u8], names: &'a [u8], wanted: u16) -> Result<&'a [u8], SonameError> {
    let mut at = 0usize;
    for _ in 0..MOST_VERSIONS {
        if u16_at(verdefs, at + 4)? == wanted {
            let aux = at + index(u64::from(u32_at(verdefs, at + 12)?), at)?;
            return Ok(name_at(names, u32_at(verdefs, aux)?, aux)?);
        }
        let next = index(u64::from(u32_at(verdefs, at + 16)?), at)?;
        if next == 0 {
            break;
        }
        at += next;
    }
    Err(ReadError::Malformed { what: "a symbol's version index that SHT_GNU_verdef does not name", at: at32(at) }.into())
}

#[cfg(test)]
#[path = "versions_tests.rs"]
mod tests;

//! A native build script's reads of host files (D235): the paths its traced run (bstd
//! `Hermetic::run_traced`) opened, looked at or listed outside every folder its key already
//! covers, each a read the next command answers again from the host ([`answer`]). The one home
//! of the subjects, of which traced paths are host reads, and of their answers: the run's
//! record and the command's recheck (blaze-cli `sweep.rs`) call the same [`answer`], over bstd's
//! [`host_file`] (links followed, as the run's opens followed them).

use blaze_build_script::instr::SearchKind;
use blaze_build_script::outputs::{HostLibrary, Outputs};
use blaze_ids::ContentId;
use blaze_native::Platform;
use blaze_native::libraries::{self, Library, LibraryKind, Source};
use blaze_native::soname::{SonameError, soname};
use blaze_native::versions;
use blaze_own::{AString, AVec, Alloc, String, Vec};
use bstd::procs::hermetic::{HostFile, TracedCall, TracedRead, host_file};

use crate::script_sandbox::{NOT_A_FILE, NOT_A_FOLDER, Read, file_hasher, listing_answer, stat_answer};

/// The subject of a host path opened or looked at: answered by its bytes (a file), its kind (a
/// folder), or none (nothing there).
pub const OPENED: &str = "host:";
/// The subject of a host folder listed: answered by its entries.
pub const LISTED: &str = "host-list:";

/// The kernel's views: what a run reads there is the machine's state, not a file's, and no
/// command could answer it again.
const NOT_FILES: [&str; 3] = ["/proc", "/dev", "/sys"];

/// Why a host read has no answer now: the system's reason (or that the subject is no host
/// read's).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Unanswered(pub &'static str);

/// A host path or subject as an error holds it, with no allocation: its last 150 bytes (its
/// last names say which file it is).
pub fn named(path: &str) -> blaze_own::fixed::FixedString<160> {
    let mut named = blaze_own::fixed::FixedString::<160>::new();
    let mut from = path.len().saturating_sub(150);
    while !path.is_char_boundary(from) {
        from += 1;
    }
    // 150 bytes fit 160: the push cannot be refused.
    if named.try_push_str(path.get(from..).unwrap_or(path)).is_err() {
        named.clear();
    }
    named
}

/// Whether `subject` is a host read ([`OPENED`] or [`LISTED`]).
pub fn is_host(subject: &str) -> bool {
    subject.starts_with(OPENED) || subject.starts_with(LISTED)
}

/// The reads of `traced` outside `keyed` (folders whose files the run's key already covers:
/// the package, `OUT_DIR`, the shelf, the folders of its dependencies, the fact shim's) and
/// the kernel's views, added to `into`: one subject a path and kind, in order, each answered
/// now. The path that could not be answered, and why, on failure.
pub fn host_reads<'t>(traced: &'t [TracedRead<'_>], keyed: &[&str], into: &mut impl Extend<Read>, alloc: Alloc<'_>) -> Result<(), (&'t str, Unanswered)> {
    let mut seen: AVec<'_, (&str, &str)> = Vec::new_in(alloc);
    for read in traced {
        let path = read.path.as_str();
        if NOT_FILES.iter().chain(keyed.iter()).any(|root| under(path, root)) {
            continue;
        }
        let kind = match read.call {
            TracedCall::List => LISTED,
            TracedCall::Open | TracedCall::Look => OPENED,
        };
        seen.push((kind, path));
    }
    seen.sort_unstable();
    seen.dedup();
    for (kind, path) in seen {
        let digest = answer_path(kind == LISTED, path, alloc).map_err(|why| (path, why))?;
        into.extend([Read { subject: [kind, path].concat(), digest }]);
    }
    Ok(())
}

/// Why a host library a run names gives no soname: the shared object at the path the error
/// holds could not be read, is not a file, or states no soname for the platform.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Unlinked {
    /// The system's reason the file could not be read.
    Unread(&'static str),
    /// Something other than a file is at the path.
    NotAFile,
    /// The file is not a shared object of the platform with a `DT_SONAME`.
    Soname(SonameError),
}

impl Unlinked {
    /// Why, in words.
    pub fn what(self) -> &'static str {
        match self {
            Unlinked::Unread(why) => why,
            Unlinked::NotAFile => "it is not a file (GNU ld links `-l<N>` against the file `lib<N>.so`)",
            Unlinked::Soname(SonameError::Read(_)) => "it is not an ELF64 little-endian file of the target, or is cut short or malformed (a GNU ld script is not read)",
            Unlinked::Soname(SonameError::NotShared { .. }) => "it is an ELF file but not a shared object (`e_type` is not `ET_DYN`)",
            Unlinked::Soname(SonameError::Machine { .. }) => "it is a shared object for another machine than the target's",
            Unlinked::Soname(SonameError::NoDynamic) => "it is a shared object with no dynamic section",
            Unlinked::Soname(SonameError::None) => "it states no `DT_SONAME`, so what links it would name the path it was found at (a fact of this machine)",
            Unlinked::Soname(SonameError::NotUtf8) => "its `DT_SONAME` is not UTF-8",
        }
    }
}

/// The library a `rustc-link-lib` value names as a shared library: `[dylib[:MODS]=]NAME`,
/// without `+verbatim` or a rename; `None` for anything else (a static or framework library, a
/// verbatim or renamed name: the link reads those itself, blaze-ladder natives.rs
/// `parse_link_lib`).
fn dylib_named(line: &str) -> Option<&str> {
    let (head, name) = match line.split_once('=') {
        Some((head, name)) => (Some(head), name),
        None => (None, line),
    };
    if let Some(head) = head {
        let (kind, mods) = head.split_once(':').unwrap_or((head, ""));
        if kind != "dylib" || mods.split(',').any(|modifier| modifier == "+verbatim") {
            return None;
        }
    }
    (!name.is_empty() && !name.contains(':')).then_some(name)
}

/// Each host library `outputs` names (a shared `rustc-link-lib` outside glibc's table:
/// blaze-native `Source::Host`), looked for as `lib<N>.so` in order, as GNU ld looks (D235):
/// first in the script's own `rustc-link-search` folders, in the order it printed them (rustc
/// passes every kind but `framework` to the linker as `-L`), then in `pinned`, the linker's
/// own folders. A search folder that is relative or under a `keyed` root (the package,
/// `OUT_DIR`) is not a host folder and is not looked in: the link reads those itself. Each path
/// looked at is a host read added to `into` ([`OPENED`], answered as [`answer`] answers it, so
/// the next command's recheck agrees), and the first file found gives the library's soname, its
/// `DT_SONAME`, and the versions its names are referenced at (blaze-native versions.rs), held in
/// `outputs.host_libraries` (sorted, distinct). A library in no folder gets none,
/// and its absences are the reads: the link refuses it by name if it reaches it (a script may
/// name a library it also builds into `OUT_DIR`, which the link takes first). The path found
/// and why, when it gives no soname.
pub fn host_libraries<'a>(outputs: &mut Outputs<'a>, platform: Platform, keyed: &[&str], pinned: &[&str], into: &mut impl Extend<Read>, alloc: Alloc<'a>) -> Result<(), (AString<'a>, Unlinked)> {
    let mut searched: AVec<'a, AString<'a>> = Vec::new_in(alloc);
    for (kind, folder) in outputs.link_search.iter() {
        if *kind != SearchKind::Framework && folder.starts_with('/') && !keyed.iter().any(|root| under(folder, root)) {
            searched.push(String::from_str_in(folder, alloc));
        }
    }
    let mut wanted: AVec<'a, AString<'a>> = Vec::new_in(alloc);
    for line in outputs.link_libs.iter() {
        if let Some(name) = dylib_named(line)
            && matches!(libraries::source(platform, Library { kind: LibraryKind::Dylib, name }), Ok(Source::Host { .. }))
        {
            wanted.push(String::from_str_in(name, alloc));
        }
    }
    wanted.sort_unstable();
    wanted.dedup();
    for name in wanted.iter() {
        for folder in searched.iter().map(|folder| folder.as_str()).chain(pinned.iter().copied()) {
            let [lib, stem, so] = libraries::host_file(name.as_str());
            let path = [folder.trim_end_matches('/'), "/", lib, stem, so].concat();
            // The whole file, in the run's allocator: its section headers are at its end.
            let mut hasher = file_hasher();
            let mut bytes: AVec<'a, u8> = Vec::new_in(alloc);
            let mut feed = |chunk: &[u8]| {
                hasher.update(chunk);
                bytes.extend_from_slice(chunk);
            };
            let found = host_file(&path, &mut feed, None).map_err(|errno| (String::from_str_in(&path, alloc), Unlinked::Unread(errno.what())))?;
            match found {
                HostFile::Absent => into.extend([Read { subject: [OPENED, path.as_str()].concat(), digest: None }]),
                HostFile::File => {
                    into.extend([Read { subject: [OPENED, path.as_str()].concat(), digest: Some(hasher.finish()) }]);
                    let stated = soname(platform, &bytes).map_err(|why| (String::from_str_in(&path, alloc), Unlinked::Soname(why)))?;
                    let mut versions = Vec::new_in(alloc);
                    versions::of_library(platform, &bytes, &mut versions, alloc).map_err(|why| (String::from_str_in(&path, alloc), Unlinked::Soname(why)))?;
                    let versions = String::from_utf8(versions).map_err(|_| (String::from_str_in(&path, alloc), Unlinked::Soname(SonameError::NotUtf8)))?;
                    outputs.host_libraries.push(HostLibrary { name: String::from_str_in(name.as_str(), alloc), soname: String::from_str_in(stated, alloc), versions });
                    break;
                }
                HostFile::Folder | HostFile::Other => return Err((String::from_str_in(&path, alloc), Unlinked::NotAFile)),
            }
        }
    }
    Ok(())
}

/// Whether `path` is `root` or under it, by whole names (`/usr/lib` is not under `/usr/li`).
pub(crate) fn under(path: &str, root: &str) -> bool {
    let root = root.trim_end_matches('/');
    path.strip_prefix(root).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// The answer of the host read `subject` now ([`answer_path`]).
pub fn answer(subject: &str, alloc: Alloc<'_>) -> Result<Option<ContentId>, Unanswered> {
    match (subject.strip_prefix(LISTED), subject.strip_prefix(OPENED)) {
        (Some(path), _) => answer_path(true, path, alloc),
        (None, Some(path)) => answer_path(false, path, alloc),
        (None, None) => Err(Unanswered("not a host read's subject")),
    }
}

/// What `path` answers now: `None` where nothing is; a file's bytes ([`file_hasher`], the
/// digest [`crate::script_sandbox::file_answer`] gives); a folder's kind when opened or looked
/// at ([`stat_answer`]), its entries in name order when `listed` ([`listing_answer`]);
/// [`NOT_A_FILE`] for anything else opened, [`NOT_A_FOLDER`] for anything but a folder listed.
fn answer_path(listed: bool, path: &str, alloc: Alloc<'_>) -> Result<Option<ContentId>, Unanswered> {
    let mut hasher = file_hasher();
    let mut names: AVec<'_, (AVec<'_, u8>, bool)> = Vec::new_in(alloc);
    let mut each = |name: &[u8], is_dir: bool| {
        let mut owned = Vec::with_capacity_in(name.len(), alloc);
        owned.extend_from_slice(name);
        names.push((owned, is_dir));
    };
    let entries: Option<&mut dyn FnMut(&[u8], bool)> = if listed { Some(&mut each) } else { None };
    let mut feed = |bytes: &[u8]| {
        hasher.update(bytes);
    };
    let found = host_file(path, &mut feed, entries).map_err(|errno| Unanswered(errno.what()))?;
    Ok(match (found, listed) {
        (HostFile::Absent, _) => None,
        (HostFile::File, false) => Some(hasher.finish()),
        (HostFile::Folder, false) => Some(stat_answer(true, 0)),
        (HostFile::Other, false) => Some(NOT_A_FILE),
        (HostFile::File | HostFile::Other, true) => Some(NOT_A_FOLDER),
        (HostFile::Folder, true) => {
            names.sort_unstable();
            Some(listing_answer(names.iter().map(|(name, is_dir)| (name.as_slice(), *is_dir))))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script_sandbox::file_answer;

    /// This crate's own source folder stands for the host: this file is read and keyed by its
    /// bytes, a keyed folder and the kernel's views are left out, an absent path is none.
    #[test]
    fn host_reads_skip_keyed_folders_and_the_kernels_views() {
        let heap = blaze_own::testing::heap();
        let alloc = heap.alloc();
        let src = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
        let at = |name: &str| AString::from_str_in(&format!("{src}{name}"), alloc);
        let traced = [
            TracedRead { call: TracedCall::Open, path: at("/host_reads.rs") },
            TracedRead { call: TracedCall::Look, path: at("/host_reads.rs") },
            TracedRead { call: TracedCall::Open, path: at("/bin/keyed.rs") },
            TracedRead { call: TracedCall::Look, path: at("/absent.rs") },
            TracedRead { call: TracedCall::List, path: at("") },
            TracedRead { call: TracedCall::Open, path: AString::from_str_in("/proc/self/maps", alloc) },
        ];
        let keyed = format!("{src}/bin");
        let mut reads = Vec::new_in(alloc);
        assert!(host_reads(&traced, &[keyed.as_str()], &mut reads, alloc).is_ok());
        let listed = format!("{LISTED}{src}");
        let opened = format!("{OPENED}{src}/host_reads.rs");
        let absent = format!("{OPENED}{src}/absent.rs");
        assert!(reads.iter().map(|read| read.subject.as_str()).eq([listed.as_str(), absent.as_str(), opened.as_str()]));
        assert!(reads[0].digest.is_some() && reads[0].digest != Some(stat_answer(true, 0)));
        assert!(reads[1].digest.is_none());
        // Streamed through `file_hasher`, the digest `file_answer` gives the whole bytes.
        assert!(reads[2].digest == Some(file_answer(include_bytes!("host_reads.rs"))));
        assert!(answer(&opened, alloc) == Ok(Some(file_answer(include_bytes!("host_reads.rs")))));
        assert!(answer(&format!("{OPENED}{src}"), alloc) == Ok(Some(stat_answer(true, 0))));
    }

    /// Only a shared library outside glibc's table is looked for (not a static one, glibc's
    /// `c`, a verbatim name or a rename), once, in each folder in order: the script's own host
    /// search folders first (not a framework, relative or keyed one), then the pinned ones; each
    /// look is a read answered as [`answer`] answers it, and a library found nowhere gets no
    /// soname.
    #[test]
    fn only_host_libraries_are_looked_for_and_each_look_is_a_read() {
        let heap = blaze_own::testing::heap();
        let alloc = heap.alloc();
        let manifest = env!("CARGO_MANIFEST_DIR");
        let src = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
        let bin = concat!(env!("CARGO_MANIFEST_DIR"), "/src/bin");
        let keyed = concat!(env!("CARGO_MANIFEST_DIR"), "/tests");
        let mut outputs = Outputs::new_in("/out", alloc);
        for line in ["ssl", "static=foo", "c", "dylib:+verbatim=libx.so", "dylib=ssl", "y:z"] {
            outputs.link_libs.push(AString::from_str_in(line, alloc));
        }
        for (kind, folder) in [(SearchKind::Framework, src), (SearchKind::Native, "lib"), (SearchKind::All, keyed), (SearchKind::Native, manifest)] {
            outputs.link_search.push((kind, AString::from_str_in(folder, alloc)));
        }
        let mut reads = Vec::new_in(alloc);
        assert!(host_libraries(&mut outputs, Platform::LinuxX86_64, &[keyed], &[src, bin], &mut reads, alloc).is_ok());
        // One look a folder, in order, each at `<folder>/libssl.so`.
        let folders = [manifest, src, bin];
        assert!(reads.len() == folders.len());
        for (read, folder) in reads.iter().zip(folders) {
            assert!(read.subject.strip_prefix(OPENED).and_then(|path| path.strip_prefix(folder)) == Some("/libssl.so"), "{}", read.subject);
        }
        assert!(reads.iter().all(|read| read.digest.is_none() && answer(&read.subject, alloc) == Ok(None)));
        assert!(outputs.host_libraries.is_empty());
    }
}

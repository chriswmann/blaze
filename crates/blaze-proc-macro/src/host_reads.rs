//! A native build script's reads of host files (D235): the paths its traced run (bstd
//! `Hermetic::run_traced`) opened, looked at or listed outside every folder its key already
//! covers, each a read the next command answers again from the host ([`answer`]). The one home
//! of the subjects, of which traced paths are host reads, and of their answers: the run's
//! record and the command's recheck (blaze-cli `sweep.rs`) call the same [`answer`], over bstd's
//! [`host_file`] (links followed, as the run's opens followed them).

use blaze_ids::ContentId;
use blaze_own::{AVec, Alloc, Vec};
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

/// Whether `path` is `root` or under it, by whole names (`/usr/lib` is not under `/usr/li`).
fn under(path: &str, root: &str) -> bool {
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
    use blaze_own::AString;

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
}

//! What is at a host path now, following links, for a traced run's host reads (D235): the
//! run's record and the next command's recheck (blaze-proc-macro `host_reads`) read each path
//! here, so both see it the same way. The bytes and names go to the caller, which digests them.
//! No allocation: one stack buffer a call.

use core::ffi::CStr;

use blaze_sys::Errno;
use blaze_sys::linux::{AtFlags, CWD, EntryKind, OpenFlags, OwnedFd, StatxMask, getdents64, openat, read, statx};

/// What a host path is now, through any link.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum HostFile {
    /// Nothing is there (or a folder on its way is not one).
    Absent,
    /// A regular file: its bytes went to the caller.
    File,
    /// A folder: its entries went to the caller when it asked for them.
    Folder,
    /// Something else (a device, a socket, a fifo): nothing of it went to the caller.
    Other,
}

/// The most bytes of one host file read (rule 18): past it, [`Errno::FBig`].
pub const MOST_HOST_BYTES: u64 = 1 << 32;
/// The most entries of one host folder listed (rule 18): past it, [`Errno::Overflow`].
pub const MOST_HOST_ENTRIES: u32 = 1 << 20;

/// What is at the absolute host path `path`, following links: a file's bytes to `bytes` in
/// order; a folder's entries to `entries` when given (each name, and whether it is a folder
/// through any link; `.` and `..` left out; in the kernel's order). [`Errno::Inval`] for a
/// path that is not absolute or holds a NUL, [`Errno::NameTooLong`] for one past 4095 bytes.
pub fn host_file(path: &str, bytes: &mut dyn FnMut(&[u8]), entries: Option<&mut dyn FnMut(&[u8], bool)>) -> Result<HostFile, Errno> {
    let mut name = [0u8; 4096];
    let path = nul_ended(path.as_bytes(), &mut name)?;
    let stat = match statx(CWD, blaze_sys::Path::new(path), AtFlags::NONE, StatxMask::TYPE) {
        Ok(stat) => stat,
        Err(Errno::NoEnt | Errno::NotDir) => return Ok(HostFile::Absent),
        Err(errno) => return Err(errno),
    };
    match stat.mode & blaze_sys::linux::Statx::TYPE_MASK {
        blaze_sys::linux::Statx::REGULAR => {
            let file = openat(CWD, blaze_sys::Path::new(path), OpenFlags::READ | OpenFlags::CLOSE_ON_EXEC, 0)?;
            feed(&file, bytes)?;
            Ok(HostFile::File)
        }
        blaze_sys::linux::Statx::DIR => {
            if let Some(entries) = entries {
                let folder = openat(CWD, blaze_sys::Path::new(path), OpenFlags::READ | OpenFlags::DIRECTORY | OpenFlags::CLOSE_ON_EXEC, 0)?;
                list(&folder, entries)?;
            }
            Ok(HostFile::Folder)
        }
        _ => Ok(HostFile::Other),
    }
}

/// `bytes` and a NUL in `into`, as a C string; [`Errno::Inval`] for a path that is not
/// absolute or holds a NUL, [`Errno::NameTooLong`] for one that does not fit.
fn nul_ended<'i>(bytes: &[u8], into: &'i mut [u8; 4096]) -> Result<&'i CStr, Errno> {
    if bytes.first() != Some(&b'/') || bytes.contains(&0) {
        return Err(Errno::Inval);
    }
    into.get_mut(..bytes.len()).ok_or(Errno::NameTooLong)?.copy_from_slice(bytes);
    *into.get_mut(bytes.len()).ok_or(Errno::NameTooLong)? = 0;
    CStr::from_bytes_until_nul(into.as_slice()).map_err(|_| Errno::Inval)
}

/// Every byte of `file` to `bytes`, up to [`MOST_HOST_BYTES`].
fn feed(file: &OwnedFd, bytes: &mut dyn FnMut(&[u8])) -> Result<(), Errno> {
    let mut buffer = [0u8; 1 << 16];
    let mut total: u64 = 0;
    loop {
        let got = match read(file.fd(), &mut buffer) {
            Ok(0) => return Ok(()),
            Ok(got) => got,
            Err(Errno::Intr) => continue,
            Err(errno) => return Err(errno),
        };
        total = total.saturating_add(u64::try_from(got).map_err(|_| Errno::Overflow)?);
        if total > MOST_HOST_BYTES {
            return Err(Errno::FBig);
        }
        bytes(buffer.get(..got).ok_or(Errno::Inval)?);
    }
}

/// Every entry of `folder` but `.` and `..` to `entries`, up to [`MOST_HOST_ENTRIES`]; an
/// entry the listing does not type (a link, an unknown kind) is looked at through its links.
fn list(folder: &OwnedFd, entries: &mut dyn FnMut(&[u8], bool)) -> Result<(), Errno> {
    let mut buffer = [0u8; 1 << 15];
    let mut name = [0u8; 4096];
    let mut count: u32 = 0;
    loop {
        let walk = match getdents64(folder.fd(), &mut buffer) {
            Ok(walk) => walk,
            Err(Errno::Intr) => continue,
            Err(errno) => return Err(errno),
        };
        let mut any = false;
        for entry in walk {
            any = true;
            if entry.name == b"." || entry.name == b".." {
                continue;
            }
            count += 1;
            if count > MOST_HOST_ENTRIES {
                return Err(Errno::Overflow);
            }
            let is_dir = match entry.kind {
                EntryKind::Dir => true,
                EntryKind::Regular | EntryKind::Other(_) => false,
                EntryKind::Link | EntryKind::Unknown => {
                    let len = entry.name.len();
                    name.get_mut(..len).ok_or(Errno::NameTooLong)?.copy_from_slice(entry.name);
                    *name.get_mut(len).ok_or(Errno::NameTooLong)? = 0;
                    let at = CStr::from_bytes_until_nul(name.as_slice()).map_err(|_| Errno::Inval)?;
                    match statx(folder.fd(), blaze_sys::Path::new(at), AtFlags::NONE, StatxMask::TYPE) {
                        Ok(stat) => stat.is_dir(),
                        // A link to nothing, or through a file: no folder.
                        Err(Errno::NoEnt | Errno::NotDir | Errno::Loop) => false,
                        Err(errno) => return Err(errno),
                    }
                }
            };
            entries(entry.name, is_dir);
        }
        if !any {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_file_is_read_through_its_link_and_a_folder_listed() {
        let mut said = [0u8; 8];
        let mut at = 0;
        let mut take = |chunk: &[u8]| {
            for &byte in chunk {
                if let Some(slot) = said.get_mut(at) {
                    *slot = byte;
                    at += 1;
                }
            }
        };
        // `/proc/self/root` is a link to `/`, `/proc/version` a file under it.
        assert!(host_file("/proc/self/root/proc/version", &mut take, None) == Ok(HostFile::File));
        assert_eq!(&said[..5], b"Linux");
        let mut names = 0;
        let mut proc_listed = false;
        let mut each = |name: &[u8], is_dir: bool| {
            names += 1;
            proc_listed |= name == b"proc" && is_dir;
        };
        assert!(host_file("/", &mut |_| {}, Some(&mut each)) == Ok(HostFile::Folder));
        assert!(names > 0 && proc_listed);
        assert!(host_file("/no/such/blaze/path", &mut |_| {}, None) == Ok(HostFile::Absent));
        assert!(host_file("relative", &mut |_| {}, None) == Err(Errno::Inval));
    }
}

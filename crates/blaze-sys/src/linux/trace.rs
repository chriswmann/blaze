//! A hermetic child's reads, traced by seccomp user notification (D235): the child installs a
//! filter that hands each traced call (an open, a stat, an access check, a readlink, a
//! directory listing) to a listener, sends the listener to its parent over a unix socket
//! before `execve`, and the parent reads each call's path out of the child, records it, and
//! lets the call go on unchanged (`SECCOMP_USER_NOTIF_FLAG_CONTINUE`).
//!
//! What it is and is not:
//! - A REPORT, not a guard: Landlock and the deny filter ([`super::confine`]) decide what the
//!   child may touch. The path read here is the one the child passed; the child could change
//!   its memory between the parent's read and the kernel's (a race no confinement depends on).
//!   A program that races its own report only hides a read the confinement still allowed.
//! - The traced calls are those that look a file up by name or list a folder; `execve` is not
//!   traced (the child's own first `execve` happens while its parent waits on `CLONE_VFORK`,
//!   and every program a child may start is granted and keyed by its digest).
//! - Until its parent continues it, the child is stopped in the call: the parent must service
//!   the listener while it waits on the child ([`recv`], [`resume`]).
//!
//! The child's half runs between `clone` and `execve`, so it only makes system calls
//! ([`send_listener`], called by [`super::confine::enter`]); the parent's half is
//! [`recv_listener`], [`recv`], [`still_waiting`], [`resume`] and [`read_path`].

use core::ffi::c_void;

use super::{
    IoSliceMut,
    fdctl::ioctl,
    fs::OwnedFd,
    net::MsgFlags,
    sock::{recvmsg_header, sendmsg_header},
    task::{RemoteSlice, process_vm_readv},
};
use crate::posix::net::{CMSG_DATA, CMSG_FIRSTHDR, ONE_FD_LEN, ONE_FD_SPACE, SCM_RIGHTS, SOL_SOCKET, msghdr};
use crate::{Errno, Fd};

/// The calls a traced child reports, by what the parent learns of the path.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Call {
    /// An open (`open`, `openat`, `openat2`): the file's content, or that it is absent.
    Open,
    /// A look at a path (`stat`, `lstat`, `newfstatat`, `statx`, `access`, `faccessat`,
    /// `faccessat2`, `readlink`, `readlinkat`): what is there, or that nothing is.
    Look,
    /// A directory listed (`getdents64`): its names.
    List,
}

/// Where a call's path is in its arguments.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Names {
    /// A path at argument `path`, relative to the folder open at argument `dir` (`AT_FDCWD`
    /// for the working folder), or to the working folder when `dir` is `None`.
    At { dir: Option<usize>, path: usize },
    /// An open descriptor at argument `fd` (`getdents64`).
    Fd { fd: usize },
}

/// The traced calls of this architecture: number, what is learned, where the path is.
#[cfg(target_arch = "x86_64")]
pub const TRACED: [(u32, Call, Names); 13] = [
    (2, Call::Open, Names::At { dir: None, path: 0 }),               // open
    (4, Call::Look, Names::At { dir: None, path: 0 }),               // stat
    (6, Call::Look, Names::At { dir: None, path: 0 }),               // lstat
    (21, Call::Look, Names::At { dir: None, path: 0 }),              // access
    (89, Call::Look, Names::At { dir: None, path: 0 }),              // readlink
    (217, Call::List, Names::Fd { fd: 0 }),                          // getdents64
    (257, Call::Open, Names::At { dir: Some(0), path: 1 }),          // openat
    (262, Call::Look, Names::At { dir: Some(0), path: 1 }),          // newfstatat
    (267, Call::Look, Names::At { dir: Some(0), path: 1 }),          // readlinkat
    (269, Call::Look, Names::At { dir: Some(0), path: 1 }),          // faccessat
    (332, Call::Look, Names::At { dir: Some(0), path: 1 }),          // statx
    (437, Call::Open, Names::At { dir: Some(0), path: 1 }),          // openat2
    (439, Call::Look, Names::At { dir: Some(0), path: 1 }),          // faccessat2
];
#[cfg(target_arch = "aarch64")]
pub const TRACED: [(u32, Call, Names); 8] = [
    (61, Call::List, Names::Fd { fd: 0 }),                           // getdents64
    (48, Call::Look, Names::At { dir: Some(0), path: 1 }),           // faccessat
    (56, Call::Open, Names::At { dir: Some(0), path: 1 }),           // openat
    (78, Call::Look, Names::At { dir: Some(0), path: 1 }),           // readlinkat
    (79, Call::Look, Names::At { dir: Some(0), path: 1 }),           // newfstatat
    (291, Call::Look, Names::At { dir: Some(0), path: 1 }),          // statx
    (437, Call::Open, Names::At { dir: Some(0), path: 1 }),          // openat2
    (439, Call::Look, Names::At { dir: Some(0), path: 1 }),          // faccessat2
];

/// What call number `nr` is, if traced.
#[blaze::noalloc]
#[blaze::nopanic]
pub fn traced(nr: i32) -> Option<(Call, Names)> {
    // A negative number is no call's: its bits match none of the table's.
    let nr = nr.cast_unsigned();
    TRACED.iter().find(|(number, _, _)| *number == nr).map(|&(_, call, names)| (call, names))
}

/// `AT_FDCWD`.
pub const AT_FDCWD: i32 = -100;

/// `struct seccomp_data` (linux/seccomp.h).
#[derive(Clone, Copy, PartialEq, Eq, Default)]
#[repr(C)]
pub struct SeccompData {
    pub nr: i32,
    pub arch: u32,
    pub instruction_pointer: u64,
    pub args: [u64; 6],
}

/// `struct seccomp_notif`: one call the child is stopped in.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
#[repr(C)]
pub struct Notif {
    /// The notification's id, for [`still_waiting`] and [`resume`].
    pub id: u64,
    /// The calling thread's id, in the parent's pid namespace.
    pub pid: u32,
    pub flags: u32,
    pub data: SeccompData,
}

/// `struct seccomp_notif_resp`.
#[repr(C)]
struct NotifResp {
    id: u64,
    val: i64,
    error: i32,
    flags: u32,
}

const _: () = assert!(size_of::<Notif>() == 80);
const _: () = assert!(size_of::<NotifResp>() == 24);

/// `SECCOMP_IOCTL_NOTIF_RECV`: `_IOWR('!', 0, struct seccomp_notif)`.
const NOTIF_RECV: u64 = 0xC050_2100;
/// `SECCOMP_IOCTL_NOTIF_SEND`: `_IOWR('!', 1, struct seccomp_notif_resp)`.
const NOTIF_SEND: u64 = 0xC018_2101;
/// `SECCOMP_IOCTL_NOTIF_ID_VALID`: `_IOW('!', 2, __u64)`.
const NOTIF_ID_VALID: u64 = 0x4008_2102;
/// `SECCOMP_USER_NOTIF_FLAG_CONTINUE`: the call goes on as if never stopped.
const FLAG_CONTINUE: u32 = 1;

/// In the child, after [`super::seccomp_listener`]: `listener` sent over `socket` (one byte
/// and an `SCM_RIGHTS` message), so the parent holds it after the child's `execve` closes it.
#[blaze::noalloc]
#[blaze::nopanic]
pub fn send_listener(socket: Fd, listener: Fd) -> Result<(), Errno> {
    #[repr(C, align(8))]
    struct Control([u8; 24]);
    const SPACE: usize = ONE_FD_SPACE;
    const _: () = assert!(SPACE <= 24);
    let mut control = Control([0; 24]);
    let mut byte = [0u8];
    let mut part = IoSliceMut::new(&mut byte);
    let mut message = msghdr::ZERO;
    message.msg_iov = core::ptr::from_mut(&mut part).cast();
    message.msg_iovlen = 1;
    message.msg_control = control.0.as_mut_ptr().cast();
    message.msg_controllen = SPACE;
    let header = CMSG_FIRSTHDR(&message);
    if header.is_null() {
        return Err(Errno::Inval);
    }
    // SAFETY: the header and its one `int` lie within `control`, sized by `CMSG_SPACE`.
    unsafe {
        (*header).cmsg_len = ONE_FD_LEN;
        (*header).cmsg_level = SOL_SOCKET;
        (*header).cmsg_type = SCM_RIGHTS;
        CMSG_DATA(header).cast::<i32>().write_unaligned(listener.raw());
    }
    // SAFETY: the part and the control buffer are live across the call.
    match unsafe { sendmsg_header(socket, &message, MsgFlags::NONE) }? {
        1 => Ok(()),
        _ => Err(Errno::Io),
    }
}

/// In the parent, after the child's start: the listener the child sent over `socket`, owned
/// and closed on exec. [`Errno::Again`] when the child sent none (it failed before, or was
/// never traced): the caller names the run.
pub fn recv_listener(socket: Fd) -> Result<OwnedFd, Errno> {
    #[repr(C, align(8))]
    struct Control([u8; 64]);
    let mut control = Control([0; 64]);
    let mut byte = [0u8];
    let mut part = IoSliceMut::new(&mut byte);
    let mut message = msghdr::ZERO;
    message.msg_iov = core::ptr::from_mut(&mut part).cast();
    message.msg_iovlen = 1;
    message.msg_control = control.0.as_mut_ptr().cast();
    message.msg_controllen = control.0.len();
    // SAFETY: the part and the control buffer are live and held for the call.
    let got = unsafe { recvmsg_header(socket, &mut message, MsgFlags::DONT_WAIT | MsgFlags::CMSG_CLOSE_ON_EXEC) }?;
    if got != 1 {
        return Err(Errno::Again);
    }
    let header = CMSG_FIRSTHDR(&message);
    if header.is_null() {
        return Err(Errno::Again);
    }
    // SAFETY: a header the kernel wrote within `control`; its data is one `int` when it is an
    // `SCM_RIGHTS` message of one descriptor's length.
    let fd = unsafe {
        if (*header).cmsg_level != SOL_SOCKET || (*header).cmsg_type != SCM_RIGHTS || (*header).cmsg_len != ONE_FD_LEN {
            return Err(Errno::Inval);
        }
        CMSG_DATA(header).cast::<i32>().read_unaligned()
    };
    // SAFETY: the kernel installed `fd` in this process for this message alone.
    Ok(unsafe { OwnedFd::from_raw(fd) })
}

/// One call the child is stopped in, received into `into` (blocking: poll the listener first).
/// [`Errno::NoEnt`] when the child ended before it was received.
pub fn recv(listener: Fd, into: &mut Notif) -> Result<(), Errno> {
    *into = Notif::default();
    // SAFETY: `into` is a live, zeroed `struct seccomp_notif` the kernel writes.
    unsafe { ioctl(listener, NOTIF_RECV as _, core::ptr::from_mut(into).cast::<c_void>()) }.map(|_| ())
}

/// Whether call `id` is still stopped (its thread did not end): asked after reading its memory,
/// so the path read is the stopped call's.
pub fn still_waiting(listener: Fd, id: u64) -> Result<bool, Errno> {
    let mut id = id;
    // SAFETY: `id` is a live `u64` the kernel reads.
    match unsafe { ioctl(listener, NOTIF_ID_VALID as _, core::ptr::from_mut(&mut id).cast::<c_void>()) } {
        Ok(_) => Ok(true),
        Err(Errno::NoEnt) => Ok(false),
        Err(errno) => Err(errno),
    }
}

/// Call `id` let go on unchanged. A call whose thread already ended is gone ([`Errno::NoEnt`]),
/// which is no failure of the trace: `Ok`.
pub fn resume(listener: Fd, id: u64) -> Result<(), Errno> {
    let mut resp = NotifResp { id, val: 0, error: 0, flags: FLAG_CONTINUE };
    // SAFETY: `resp` is a live `struct seccomp_notif_resp` the kernel reads.
    match unsafe { ioctl(listener, NOTIF_SEND as _, core::ptr::from_mut(&mut resp).cast::<c_void>()) } {
        Ok(_) | Err(Errno::NoEnt) => Ok(()),
        Err(errno) => Err(errno),
    }
}

/// The NUL-terminated path at `address` in thread `pid`, read page by page (a path may end
/// just before an unmapped page): the bytes before the NUL. [`Errno::NameTooLong`] when
/// `into` fills before one.
pub fn read_path<'i>(pid: u32, address: u64, into: &'i mut [u8; 4096]) -> Result<&'i [u8], Errno> {
    const PAGE: u64 = 4096;
    // A thread id is under the kernel's `PID_MAX_LIMIT` (2^22): its bits are the same `pid_t`.
    let pid = pid.cast_signed();
    let mut at = 0usize;
    let mut from = address;
    while at < into.len() {
        let to_page = usize::try_from(PAGE - from % PAGE).map_err(|_| Errno::Inval)?;
        let room = into.get_mut(at..).ok_or(Errno::Inval)?;
        let want = to_page.min(room.len());
        let chunk = room.get_mut(..want).ok_or(Errno::Inval)?;
        let base = usize::try_from(from).map_err(|_| Errno::Fault)?;
        let got = process_vm_readv(pid, &mut [IoSliceMut::new(chunk)], &[RemoteSlice { base, len: want }])?;
        if got == 0 {
            return Err(Errno::Fault);
        }
        let read = chunk.get(..got).ok_or(Errno::Inval)?;
        if let Some(end) = read.iter().position(|&b| b == 0) {
            return into.get(..at + end).ok_or(Errno::Inval);
        }
        at += got;
        from += u64::try_from(got).map_err(|_| Errno::Inval)?;
    }
    Err(Errno::NameTooLong)
}
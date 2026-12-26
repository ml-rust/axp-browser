//! Safe helpers for inheriting a connected Unix `socketpair` descriptor across `exec`.

#![allow(unsafe_code)]

use std::io;
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt as _;
use std::process::Command;

/// Canonical inherited IPC descriptor number (`FD 3`) expected by sandboxed renderer children.
pub const RENDERER_IPC_FD: i32 = 3;

/// Async-signal-safe helper moving `raw_fd` onto [`RENDERER_IPC_FD`] (`FD 3`) with
/// `FD_CLOEXEC` cleared so a spawned renderer child inherits it across `exec`.
///
/// Performs zero heap allocations and invokes only POSIX async-signal-safe syscalls
/// (`fcntl`, `dup2`, and `close`), making it safe to call inside `CommandExt::pre_exec`.
///
/// - Rejects descriptors `< RENDERER_IPC_FD` (`< 3`) with `EBADF`.
/// - When `raw_fd == RENDERER_IPC_FD`, clears `FD_CLOEXEC` in place via `fcntl`.
/// - Otherwise duplicates `raw_fd` onto [`RENDERER_IPC_FD`] via `dup2` (which atomically
///   clears `FD_CLOEXEC` on descriptor `3`), retrying on `EINTR`, and closes `raw_fd`.
pub fn prepare_inherited_fd3(raw_fd: i32) -> io::Result<()> {
    if raw_fd < RENDERER_IPC_FD {
        return Err(io::Error::from_raw_os_error(libc::EBADF));
    }

    if raw_fd == RENDERER_IPC_FD {
        // SAFETY: `fcntl(F_GETFD)` reads integer descriptor flags without dereferencing pointers
        // and is async-signal-safe per POSIX.
        let flags = unsafe { libc::fcntl(RENDERER_IPC_FD, libc::F_GETFD) };
        if flags < 0 {
            return Err(io::Error::last_os_error());
        }
        let updated = flags & !libc::FD_CLOEXEC;
        if updated != flags {
            // SAFETY: `fcntl(F_SETFD)` writes integer descriptor flags without dereferencing
            // pointers and is async-signal-safe per POSIX.
            let rc = unsafe { libc::fcntl(RENDERER_IPC_FD, libc::F_SETFD, updated) };
            if rc < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        return Ok(());
    }

    loop {
        // SAFETY: `dup2` duplicates a valid descriptor onto `RENDERER_IPC_FD` (`3`) with
        // `FD_CLOEXEC` cleared, touches no Rust memory, and is async-signal-safe per POSIX.
        let rc = unsafe { libc::dup2(raw_fd, RENDERER_IPC_FD) };
        if rc >= 0 {
            // SAFETY: `raw_fd > RENDERER_IPC_FD` was just duplicated onto FD 3; closing it
            // prevents leaking a duplicate descriptor into the child process.
            let _ = unsafe { libc::close(raw_fd) };
            return Ok(());
        }
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EINTR) {
            continue;
        }
        return Err(err);
    }
}

/// Configure `cmd` to pass `--ipc-fd 3` and move `child_fd` onto [`RENDERER_IPC_FD`] (`FD 3`)
/// in `CommandExt::pre_exec` while closing the original descriptor number.
///
/// The caller must keep `child_fd` alive until `cmd.spawn()` completes so the descriptor
/// remains open across `fork`.
pub fn configure_child_ipc_fd(cmd: &mut Command, child_fd: &OwnedFd) {
    let raw_fd = child_fd.as_raw_fd();
    cmd.arg("--ipc-fd").arg(RENDERER_IPC_FD.to_string());
    // SAFETY: `prepare_inherited_fd3` performs zero heap allocations and invokes only
    // async-signal-safe POSIX syscalls (`fcntl`, `dup2`, `close`). The caller keeps
    // `child_fd` open until `spawn` finishes.
    unsafe {
        cmd.pre_exec(move || prepare_inherited_fd3(raw_fd));
    }
}

/// Create a Unix `socketpair` whose child end is inheritable across `exec`.
///
/// Keeps `FD_CLOEXEC` set on the returned parent `UnixStream` and clears it
/// only on the returned child [`OwnedFd`].
pub fn inheritable_socketpair() -> io::Result<(UnixStream, OwnedFd)> {
    let (parent, child) = UnixStream::pair()?;
    set_cloexec(parent.as_raw_fd(), true)?;
    set_cloexec(child.as_raw_fd(), false)?;
    #[cfg(target_os = "macos")]
    {
        crate::scm_rights::set_nosigpipe(parent.as_raw_fd())?;
        crate::scm_rights::set_nosigpipe(child.as_raw_fd())?;
    }
    Ok((parent, OwnedFd::from(child)))
}

/// Validate and adopt an inherited Unix domain socket descriptor from the parent process.
///
/// Rejects standard descriptors (`< 3`) and non-socket descriptors, sets `FD_CLOEXEC`
/// so grandchild processes cannot inherit it, and transfers ownership to a `UnixStream`.
pub fn adopt_inherited_stream(raw_fd: i32) -> io::Result<UnixStream> {
    if raw_fd < RENDERER_IPC_FD {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("inherited ipc fd must be >= {RENDERER_IPC_FD}, got {raw_fd}"),
        ));
    }

    let mut stat = MaybeUninit::<libc::stat>::zeroed();
    // SAFETY: `stat` points to valid writable storage for `libc::fstat`.
    let rc = unsafe { libc::fstat(raw_fd, stat.as_mut_ptr()) };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fstat` succeeded above and initialized `stat`.
    let stat = unsafe { stat.assume_init() };
    if (stat.st_mode & libc::S_IFMT) != libc::S_IFSOCK {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("inherited ipc fd {raw_fd} is not a socket"),
        ));
    }

    let domain = get_socket_domain(raw_fd)?;
    if domain != libc::AF_UNIX {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("inherited ipc fd {raw_fd} is not AF_UNIX (domain={domain})"),
        ));
    }
    let sock_type = get_socket_opt(raw_fd, libc::SO_TYPE)?;
    if sock_type != libc::SOCK_STREAM {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("inherited ipc fd {raw_fd} is not SOCK_STREAM (type={sock_type})"),
        ));
    }

    set_cloexec(raw_fd, true)?;
    #[cfg(target_os = "macos")]
    crate::scm_rights::set_nosigpipe(raw_fd)?;

    // SAFETY: `raw_fd` passed `>= 3` and `fstat` confirmed it is an open socket.
    // The caller guarantees unique ownership of this inherited descriptor.
    let stream = unsafe { UnixStream::from_raw_fd(raw_fd) };
    Ok(stream)
}

fn set_cloexec(fd: RawFd, cloexec: bool) -> io::Result<()> {
    // SAFETY: `fcntl(F_GETFD)` reads descriptor flags without dereferencing pointers.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    let updated = if cloexec {
        flags | libc::FD_CLOEXEC
    } else {
        flags & !libc::FD_CLOEXEC
    };
    if updated == flags {
        return Ok(());
    }
    // SAFETY: `fcntl(F_SETFD)` writes integer descriptor flags without dereferencing pointers.
    let rc = unsafe { libc::fcntl(fd, libc::F_SETFD, updated) };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn get_socket_domain(fd: RawFd) -> io::Result<libc::c_int> {
    get_socket_opt(fd, libc::SO_DOMAIN)
}

#[cfg(not(target_os = "linux"))]
fn get_socket_domain(fd: RawFd) -> io::Result<libc::c_int> {
    let mut addr = MaybeUninit::<libc::sockaddr_storage>::zeroed();
    let mut len = std::mem::size_of::<libc::sockaddr_storage>() as libc::socklen_t;
    // SAFETY: `addr` and `len` point to valid writable stack storage for `libc::getsockname`.
    let rc =
        unsafe { libc::getsockname(fd, addr.as_mut_ptr().cast::<libc::sockaddr>(), &raw mut len) };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    let min_len = (std::mem::offset_of!(libc::sockaddr_storage, ss_family)
        + std::mem::size_of::<libc::sa_family_t>()) as libc::socklen_t;
    if len < min_len {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unexpected getsockname length {len}"),
        ));
    }
    // SAFETY: `getsockname` succeeded and initialized at least through `ss_family`.
    let addr = unsafe { addr.assume_init() };
    Ok(libc::c_int::from(addr.ss_family))
}

fn get_socket_opt(fd: RawFd, optname: libc::c_int) -> io::Result<libc::c_int> {
    let mut val: libc::c_int = 0;
    let mut len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
    // SAFETY: `val` and `len` point to valid writable stack storage matching `c_int`.
    let rc = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            optname,
            (&raw mut val).cast::<libc::c_void>(),
            &raw mut len,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    if len != std::mem::size_of::<libc::c_int>() as libc::socklen_t {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unexpected getsockopt length {len} for option {optname}"),
        ));
    }
    Ok(val)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepare_inherited_fd3_rejects_negative_and_standard_fds() {
        assert_eq!(RENDERER_IPC_FD, 3);
        for bad_fd in [-1, 0, 1, 2] {
            let err = prepare_inherited_fd3(bad_fd).expect_err("fd < 3 must fail");
            assert_eq!(err.raw_os_error(), Some(libc::EBADF));
        }
    }
}

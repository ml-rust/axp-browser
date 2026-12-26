//! Unix `SCM_RIGHTS` file descriptor passing and `SO_PEERCRED` peer UID lookup.

#![allow(unsafe_code)]

use std::io;
use std::mem;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::ptr;

use tokio::io::Interest;
use tokio::net::UnixStream;

use crate::error::IpcError;
use crate::limits::{MAX_FDS_PER_MSG, MAX_FRAME_BYTES};

/// Maximum extra descriptor slots reserved in `recvmsg` so excess descriptors
/// can be extracted and closed immediately instead of leaking.
const EXCESS_FD_PROBE_SLOTS: usize = 8;

/// Return the current process effective user ID (`geteuid`).
#[must_use]
pub fn current_euid() -> u32 {
    // SAFETY: `libc::geteuid()` is an infallible POSIX syscall with no pointer arguments.
    unsafe { libc::geteuid() }
}

/// Enable `SO_NOSIGPIPE` on a macOS socket descriptor so writes to a closed peer
/// return `EPIPE` instead of terminating the process with `SIGPIPE`.
#[cfg(target_os = "macos")]
pub fn set_nosigpipe(fd: RawFd) -> io::Result<()> {
    let enable: libc::c_int = 1;
    // SAFETY: `enable` is a valid stack `c_int` matching `SO_NOSIGPIPE` option size.
    let rc = unsafe {
        libc::setsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_NOSIGPIPE,
            (&raw const enable).cast::<libc::c_void>(),
            mem::size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Read the kernel-attested peer user ID (`SO_PEERCRED`) from a connected Unix stream.
pub fn peer_uid(stream: &UnixStream) -> Result<u32, IpcError> {
    let cred = stream
        .peer_cred()
        .map_err(|e| IpcError::Io(e.to_string()))?;
    Ok(cred.uid())
}

/// Send `payload` together with up to `MAX_FDS_PER_MSG` file descriptors over `SCM_RIGHTS`.
///
/// Rejects empty payloads, payloads larger than `MAX_FRAME_BYTES`, and descriptor
/// slices exceeding `MAX_FDS_PER_MSG`.
///
/// This is a single-shot `sendmsg` call: on a `SOCK_STREAM` socket it can return
/// fewer bytes than `payload.len()`. Callers framing multi-part messages must loop
/// sending the remaining bytes with an empty `fds` slice so descriptors are attached
/// only once.
pub async fn send_with_fds(
    stream: &UnixStream,
    payload: &[u8],
    fds: &[RawFd],
) -> Result<usize, IpcError> {
    if payload.is_empty() {
        return Err(IpcError::Io("empty ipc payload".to_string()));
    }
    if payload.len() > MAX_FRAME_BYTES {
        return Err(IpcError::FrameTooLarge {
            limit: MAX_FRAME_BYTES,
            actual: payload.len(),
        });
    }
    if fds.len() > MAX_FDS_PER_MSG {
        return Err(IpcError::TooManyFds {
            limit: MAX_FDS_PER_MSG,
            actual: fds.len(),
        });
    }

    stream
        .async_io(Interest::WRITABLE, || {
            sendmsg_raw(stream.as_raw_fd(), payload, fds)
        })
        .await
        .map_err(|e| IpcError::Io(e.to_string()))
}

/// Receive a payload and up to `MAX_FDS_PER_MSG` attached `SCM_RIGHTS` descriptors.
///
/// Sets `FD_CLOEXEC` on received descriptors (`MSG_CMSG_CLOEXEC` on Linux,
/// `fcntl(F_SETFD, FD_CLOEXEC)` on other Unix targets) and immediately closes all
/// received descriptors before returning `IpcError::TooManyFds` when the peer
/// sends more than `MAX_FDS_PER_MSG` descriptors or truncates ancillary data.
pub async fn recv_with_fds(
    stream: &UnixStream,
    buf: &mut [u8],
) -> Result<(usize, Vec<OwnedFd>), IpcError> {
    if buf.is_empty() {
        return Err(IpcError::Io("empty ipc receive buffer".to_string()));
    }

    let (bytes_read, fds, truncated) = stream
        .async_io(Interest::READABLE, || recvmsg_raw(stream.as_raw_fd(), buf))
        .await
        .map_err(|e| IpcError::Io(e.to_string()))?;

    if truncated {
        let actual = fds.len().saturating_add(1);
        drop(fds);
        return Err(IpcError::TooManyFds {
            limit: MAX_FDS_PER_MSG,
            actual,
        });
    }

    if fds.len() > MAX_FDS_PER_MSG {
        let actual = fds.len();
        drop(fds);
        return Err(IpcError::TooManyFds {
            limit: MAX_FDS_PER_MSG,
            actual,
        });
    }

    Ok((bytes_read, fds))
}

fn sendmsg_raw(sock_fd: RawFd, payload: &[u8], fds: &[RawFd]) -> io::Result<usize> {
    let mut iov = libc::iovec {
        iov_base: payload.as_ptr().cast_mut().cast(),
        iov_len: payload.len(),
    };

    let (mut cmsg_words, cmsg_space) = if fds.is_empty() {
        (Vec::new(), 0usize)
    } else {
        let data_bytes = mem::size_of_val(fds);
        // SAFETY: `CMSG_SPACE` is a pure size calculation on Unix targets.
        let space = unsafe { libc::CMSG_SPACE(data_bytes as u32) } as usize;
        (vec![0u64; space.div_ceil(mem::size_of::<u64>())], space)
    };

    // SAFETY: `libc::msghdr` is a plain C struct; all-zero initialization is valid.
    let mut msg: libc::msghdr = unsafe { mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;

    if !fds.is_empty() {
        let data_bytes = mem::size_of_val(fds);
        msg.msg_control = cmsg_words.as_mut_ptr().cast();
        msg.msg_controllen = cmsg_space as _;

        // SAFETY: `msg_control` is 8-byte aligned (`Vec<u64>`) and sized via `CMSG_SPACE`
        // for `data_bytes`, so `CMSG_FIRSTHDR` returns a valid pointer within `cmsg_words`.
        let cmsg = unsafe { libc::CMSG_FIRSTHDR(&msg) };
        if cmsg.is_null() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "failed to initialize SCM_RIGHTS control header",
            ));
        }

        // SAFETY: `cmsg` points to writable, aligned storage of size `CMSG_SPACE(data_bytes)`.
        // `CMSG_DATA(cmsg)` points to `data_bytes` writable bytes inside `cmsg_words`.
        unsafe {
            (*cmsg).cmsg_level = libc::SOL_SOCKET;
            (*cmsg).cmsg_type = libc::SCM_RIGHTS;
            (*cmsg).cmsg_len = libc::CMSG_LEN(data_bytes as u32) as _;
            ptr::copy_nonoverlapping(fds.as_ptr().cast::<u8>(), libc::CMSG_DATA(cmsg), data_bytes);
        }
    }

    #[cfg(target_os = "macos")]
    set_nosigpipe(sock_fd)?;

    #[cfg(target_os = "linux")]
    let send_flags = libc::MSG_NOSIGNAL;
    #[cfg(not(target_os = "linux"))]
    let send_flags = 0;

    // SAFETY: `sock_fd` is a live socket owned by the caller's `UnixStream`.
    // `msg`, `iov`, `payload`, and `cmsg_words` remain valid for the duration of the call.
    let sent = unsafe { libc::sendmsg(sock_fd, &msg, send_flags) };
    if sent < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(sent as usize)
}

fn recvmsg_raw(sock_fd: RawFd, buf: &mut [u8]) -> io::Result<(usize, Vec<OwnedFd>, bool)> {
    let mut iov = libc::iovec {
        iov_base: buf.as_mut_ptr().cast(),
        iov_len: buf.len(),
    };

    let fd_probe_bytes = (MAX_FDS_PER_MSG + EXCESS_FD_PROBE_SLOTS) * mem::size_of::<RawFd>();
    // SAFETY: `CMSG_SPACE` is a pure size calculation on Unix targets.
    let cmsg_space = unsafe { libc::CMSG_SPACE(fd_probe_bytes as u32) } as usize;
    let mut cmsg_words = vec![0u64; cmsg_space.div_ceil(mem::size_of::<u64>())];

    // SAFETY: `libc::msghdr` is a plain C struct; all-zero initialization is valid.
    let mut msg: libc::msghdr = unsafe { mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = cmsg_words.as_mut_ptr().cast();
    msg.msg_controllen = cmsg_space as _;

    #[cfg(target_os = "linux")]
    let recv_flags = libc::MSG_CMSG_CLOEXEC;
    #[cfg(not(target_os = "linux"))]
    let recv_flags = 0;

    // SAFETY: `sock_fd` is a live socket owned by the caller's `UnixStream`.
    // `msg`, `iov`, `buf`, and `cmsg_words` remain valid and exclusively borrowed for the call.
    let recvd = unsafe { libc::recvmsg(sock_fd, &mut msg, recv_flags) };
    if recvd < 0 {
        return Err(io::Error::last_os_error());
    }

    let truncated = (msg.msg_flags & libc::MSG_CTRUNC) != 0;
    let fds = extract_rights_fds(&msg);
    Ok((recvd as usize, fds, truncated))
}

#[cfg(target_os = "linux")]
fn cmsg_len_to_usize(len: usize) -> usize {
    len
}

#[cfg(not(target_os = "linux"))]
fn cmsg_len_to_usize(len: libc::socklen_t) -> usize {
    len as usize
}

fn extract_rights_fds(msg: &libc::msghdr) -> Vec<OwnedFd> {
    let mut fds = Vec::new();
    // SAFETY: `CMSG_LEN(0)` is a pure header-size calculation on Unix targets.
    let header_len = unsafe { libc::CMSG_LEN(0) } as usize;

    // SAFETY: `msg` was just populated by a successful `recvmsg` call, and its
    // backing `cmsg_words` buffer is still alive and immutable.
    let mut cmsg = unsafe { libc::CMSG_FIRSTHDR(msg) };
    while !cmsg.is_null() {
        // SAFETY: `cmsg` is a valid aligned pointer returned by `CMSG_FIRSTHDR`/`CMSG_NXTHDR`.
        let (level, ty, len) = unsafe { ((*cmsg).cmsg_level, (*cmsg).cmsg_type, (*cmsg).cmsg_len) };
        if level == libc::SOL_SOCKET && ty == libc::SCM_RIGHTS {
            let len = cmsg_len_to_usize(len);
            let data_bytes = len.saturating_sub(header_len);
            let fd_count = data_bytes / mem::size_of::<RawFd>();
            // SAFETY: `cmsg` is a valid `SCM_RIGHTS` control message with `data_bytes`
            // of payload bytes containing `fd_count` kernel-duplicated descriptors.
            let data_ptr = unsafe { libc::CMSG_DATA(cmsg) };
            for idx in 0..fd_count {
                let offset = idx * mem::size_of::<RawFd>();
                // SAFETY: `offset + size_of::<RawFd>() <= data_bytes`, and `read_unaligned`
                // handles any alignment within the `SCM_RIGHTS` control payload.
                let raw_fd = unsafe { ptr::read_unaligned(data_ptr.add(offset).cast::<RawFd>()) };
                if raw_fd >= 0 {
                    // On non-Linux Unix, `recvmsg` lacks `MSG_CMSG_CLOEXEC`, so set
                    // `FD_CLOEXEC` immediately after receiving each descriptor.
                    #[cfg(not(target_os = "linux"))]
                    {
                        // SAFETY: `fcntl(F_SETFD)` sets integer descriptor flags on the
                        // freshly received `raw_fd` without dereferencing pointers.
                        let _ = unsafe { libc::fcntl(raw_fd, libc::F_SETFD, libc::FD_CLOEXEC) };
                    }
                    // SAFETY: `raw_fd` was freshly duplicated by the kernel for this process
                    // with `FD_CLOEXEC`, transferring unique ownership to `OwnedFd`.
                    fds.push(unsafe { OwnedFd::from_raw_fd(raw_fd) });
                }
            }
        }
        // SAFETY: `cmsg` came from `msg` and `msg.msg_control` has not been mutated.
        cmsg = unsafe { libc::CMSG_NXTHDR(msg, cmsg) };
    }
    fds
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_euid_matches_unix_euid() {
        let uid = current_euid();
        // SAFETY: `libc::geteuid()` is infallible.
        assert_eq!(uid, unsafe { libc::geteuid() });
    }
}

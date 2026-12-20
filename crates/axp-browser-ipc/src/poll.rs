//! Safe wrapper around `libc::poll` with deadline-preserving `EINTR` retries.

#![allow(unsafe_code)]

use std::io;
use std::os::fd::{AsRawFd, BorrowedFd};
use std::time::{Duration, Instant};

/// Bitmask constants for [`PollTarget::events`] and [`PollTarget::revents`].
pub struct PollFlags;

impl PollFlags {
    /// Descriptor has data ready to read.
    pub const READABLE: i16 = libc::POLLIN;
    /// Descriptor is ready for non-blocking writes.
    pub const WRITABLE: i16 = libc::POLLOUT;
    /// Error condition reported on the descriptor.
    pub const ERROR: i16 = libc::POLLERR;
    /// Remote peer closed its end or hung up.
    pub const HANGUP: i16 = libc::POLLHUP;
}

/// Borrowed descriptor and event interest/readiness flags passed to [`poll_fds`].
pub struct PollTarget<'a> {
    /// Borrowed file descriptor kept alive for the duration of the poll call.
    pub fd: BorrowedFd<'a>,
    /// Requested event mask (for example [`PollFlags::READABLE`]).
    pub events: i16,
    /// Returned event mask populated by [`poll_fds`].
    pub revents: i16,
}

fn timeout_ms(duration: Option<Duration>, deadline: Option<Instant>) -> libc::c_int {
    let Some(remaining) = deadline.map_or(duration, |end| {
        Some(end.saturating_duration_since(Instant::now()))
    }) else {
        return -1;
    };
    let ms = remaining.as_millis();
    if ms > i32::MAX as u128 {
        i32::MAX
    } else if ms == 0 && remaining > Duration::ZERO {
        1
    } else {
        ms as libc::c_int
    }
}

/// Poll `targets` for readiness with an optional bounded timeout.
///
/// Retries on `EINTR` using the remaining deadline so signals cannot extend timeouts
/// indefinitely. Durations larger than `i32::MAX` milliseconds are clamped to `i32::MAX`.
pub fn poll_fds(targets: &mut [PollTarget<'_>], timeout: Option<Duration>) -> io::Result<usize> {
    let mut fds: Vec<libc::pollfd> = targets
        .iter()
        .map(|target| libc::pollfd {
            fd: target.fd.as_raw_fd(),
            events: target.events,
            revents: 0,
        })
        .collect();
    let nfds = libc::nfds_t::try_from(fds.len()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "poll target count exceeds nfds_t",
        )
    })?;
    let deadline = timeout.and_then(|dur| Instant::now().checked_add(dur));

    let ready = loop {
        let wait_ms = timeout_ms(timeout, deadline);
        // SAFETY: `fds` is a valid contiguous buffer of `nfds` `pollfd` structs
        // whose descriptors remain borrowed alive in `targets` for the entire call.
        let rc = unsafe { libc::poll(fds.as_mut_ptr(), nfds, wait_ms) };
        if rc >= 0 {
            break rc as usize;
        }
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Interrupted {
            if let Some(end) = deadline
                && Instant::now() >= end
            {
                break 0;
            }
            continue;
        }
        return Err(err);
    };

    for (target, raw) in targets.iter_mut().zip(fds.iter()) {
        target.revents = raw.revents;
    }
    Ok(ready)
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::os::fd::{AsFd, FromRawFd, OwnedFd};

    use super::*;

    fn pipe_pair() -> (OwnedFd, OwnedFd) {
        let mut fds = [0 as libc::c_int; 2];
        // SAFETY: `fds` is a valid writable 2-element array for `pipe`.
        let rc = unsafe { libc::pipe(fds.as_mut_ptr()) };
        assert_eq!(rc, 0, "pipe failed: {}", io::Error::last_os_error());
        // SAFETY: `pipe` succeeded and returned two distinct owned descriptors.
        unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) }
    }

    #[test]
    fn poll_fds_reports_idle_zero_timeout_and_readable_pipe() {
        let (read_fd, write_fd) = pipe_pair();
        let mut targets = [PollTarget {
            fd: read_fd.as_fd(),
            events: PollFlags::READABLE,
            revents: 0,
        }];
        let idle = poll_fds(&mut targets, Some(Duration::ZERO)).expect("idle poll");
        assert_eq!(idle, 0);
        assert_eq!(targets[0].revents, 0);

        let mut writer = std::fs::File::from(write_fd);
        writer.write_all(b"x").expect("write pipe byte");

        let ready = poll_fds(&mut targets, Some(Duration::from_millis(200))).expect("ready poll");
        assert_eq!(ready, 1);
        assert_ne!(targets[0].revents & PollFlags::READABLE, 0);
    }

    #[test]
    fn timeout_ms_clamps_large_durations_and_maps_none() {
        assert_eq!(timeout_ms(None, None), -1);
        assert_eq!(
            timeout_ms(Some(Duration::from_secs(u64::MAX / 2)), None),
            i32::MAX
        );
        assert_eq!(timeout_ms(Some(Duration::from_nanos(1)), None), 1);
        assert_eq!(timeout_ms(Some(Duration::ZERO), None), 0);
    }
}

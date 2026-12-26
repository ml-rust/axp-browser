//! macOS unlinked `shm_open` shared-memory snapshot helpers with `fstat` + `PROT_READ`.

#![allow(unsafe_code)]

use std::ffi::CStr;
use std::io;
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::ptr;
use std::slice;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::IpcError;
use crate::surface_transport::SharedSurfaceTransport;

static SHM_SEQ: AtomicU64 = AtomicU64::new(1);

/// Read-only memory mapping over an unlinked macOS POSIX shared-memory object (`shm_open`).
///
/// The backing `OwnedFd` is dropped immediately after `mmap` succeeds so callers
/// retain zero extra open file descriptors.
pub struct MacOsShmMap {
    ptr: *mut libc::c_void,
    len: usize,
}

impl MacOsShmMap {
    /// Create a freshly unlinked `shm_open` object containing `data` and return its `OwnedFd`.
    ///
    /// Immediately calls `shm_unlink` so no name persists in the global POSIX namespace,
    /// sizes the backing object via `ftruncate`, writes `data`, and sets `FD_CLOEXEC`.
    pub fn create_unlinked(name: &CStr, data: &[u8]) -> io::Result<OwnedFd> {
        if data.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "macOS shm snapshot payload must be non-empty",
            ));
        }
        if data.len() > isize::MAX as usize {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "macOS shm snapshot exceeds isize::MAX",
            ));
        }

        // SAFETY: `name` is a valid NUL-terminated C string.
        let raw_fd = unsafe {
            libc::shm_open(
                name.as_ptr(),
                libc::O_CREAT | libc::O_EXCL | libc::O_RDWR,
                0o600 as libc::c_uint,
            )
        };
        if raw_fd < 0 {
            return Err(io::Error::last_os_error());
        }

        // Immediately unlink so no shared-memory name persists even on error paths.
        // SAFETY: `name` is the valid NUL-terminated C string just created by `shm_open`.
        let _ = unsafe { libc::shm_unlink(name.as_ptr()) };

        // SAFETY: `raw_fd` is a newly created descriptor uniquely owned here.
        let fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };

        // SAFETY: `fcntl(F_SETFD)` sets `FD_CLOEXEC` on the live descriptor.
        let rc = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) };
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }

        let target_len = libc::off_t::try_from(data.len()).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "macOS shm snapshot size overflows off_t",
            )
        })?;
        // SAFETY: `fd` is a live writable shm descriptor.
        let trunc_rc = unsafe { libc::ftruncate(fd.as_raw_fd(), target_len) };
        if trunc_rc < 0 {
            return Err(io::Error::last_os_error());
        }

        // SAFETY: `fd` is backed by `data.len() > 0` bytes after `ftruncate`.
        let writable = unsafe {
            libc::mmap(
                ptr::null_mut(),
                data.len(),
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd.as_raw_fd(),
                0,
            )
        };
        if writable == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }

        // SAFETY: `writable` points to `data.len()` writable bytes and does not overlap `data`.
        unsafe {
            ptr::copy_nonoverlapping(data.as_ptr(), writable.cast::<u8>(), data.len());
            let _ = libc::munmap(writable, data.len());
        }

        Ok(fd)
    }

    /// Validate `fstat` size against `expected_len` and `max_bytes`, map `fd` read-only
    /// (`PROT_READ | MAP_SHARED`), and drop `fd`.
    pub fn from_fd(fd: OwnedFd, expected_len: usize, max_bytes: usize) -> io::Result<Self> {
        let actual_len = checked_shm_len(&fd, max_bytes)?;
        if expected_len == 0 || expected_len > max_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid expected macOS shm length {expected_len} (max {max_bytes})"),
            ));
        }
        if actual_len < expected_len {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("macOS shm object shorter than expected: {actual_len} < {expected_len}"),
            ));
        }

        let map_len = expected_len;
        if map_len > isize::MAX as usize {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "macOS shm mapping exceeds isize::MAX",
            ));
        }

        // SAFETY: `fd` has verified size `actual_len >= map_len > 0`.
        let ptr = unsafe {
            libc::mmap(
                ptr::null_mut(),
                map_len,
                libc::PROT_READ,
                libc::MAP_SHARED,
                fd.as_raw_fd(),
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        drop(fd);
        Ok(Self { ptr, len: map_len })
    }

    /// Validate `fstat` size `0 < size <= max_bytes`, map the full object read-only
    /// (`PROT_READ | MAP_SHARED`), and drop `fd`.
    pub fn from_fd_full(fd: OwnedFd, max_bytes: usize) -> io::Result<Self> {
        let actual_len = checked_shm_len(&fd, max_bytes)?;
        Self::from_fd(fd, actual_len, max_bytes)
    }

    /// Return the read-only byte slice of the mapped snapshot.
    #[must_use]
    pub fn as_slice(&self) -> &[u8] {
        // SAFETY: `self.ptr` is a live `PROT_READ` mapping of length `self.len`.
        unsafe { slice::from_raw_parts(self.ptr.cast::<u8>(), self.len) }
    }

    /// Return the mapped length in bytes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.len
    }

    /// Return `true` if the mapped length is zero (always `false` for valid maps).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl Drop for MacOsShmMap {
    fn drop(&mut self) {
        // SAFETY: `self.ptr` and `self.len` came from a successful `mmap` and are unmapped once.
        unsafe {
            let _ = libc::munmap(self.ptr, self.len);
        }
    }
}

// SAFETY: `MacOsShmMap` exposes only a read-only `PROT_READ` slice and has no interior mutability.
unsafe impl Send for MacOsShmMap {}
// SAFETY: See `Send` impl above; concurrent read-only access is safe.
unsafe impl Sync for MacOsShmMap {}

fn checked_shm_len(fd: &OwnedFd, max_bytes: usize) -> io::Result<usize> {
    let mut stat = MaybeUninit::<libc::stat>::uninit();
    // SAFETY: `fd` is a live descriptor and `stat` points to writable stack storage.
    let rc = unsafe { libc::fstat(fd.as_raw_fd(), stat.as_mut_ptr()) };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fstat` succeeded and initialized `stat`.
    let stat = unsafe { stat.assume_init() };
    if stat.st_size <= 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "macOS shm object must have positive size",
        ));
    }
    let len = usize::try_from(stat.st_size).map_err(|_| {
        io::Error::new(io::ErrorKind::InvalidData, "macOS shm size overflows usize")
    })?;
    if len > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("macOS shm exceeds max size {max_bytes} bytes"),
        ));
    }
    Ok(len)
}

/// macOS [`SharedSurfaceTransport`] implementation backed by [`MacOsShmMap`].
#[derive(Debug, Default, Clone, Copy)]
pub struct MacOsShmSurfaceTransport;

impl SharedSurfaceTransport for MacOsShmSurfaceTransport {
    type Handle = OwnedFd;
    type Mapped = MacOsShmMap;

    fn create_sealed(&self, bytes: &[u8]) -> Result<Self::Handle, IpcError> {
        let seq = SHM_SEQ.fetch_add(1, Ordering::Relaxed);
        let name_str = format!("/axp-{}-{seq}\0", std::process::id());
        let name = CStr::from_bytes_with_nul(name_str.as_bytes())
            .map_err(|err| IpcError::Io(err.to_string()))?;
        MacOsShmMap::create_unlinked(name, bytes).map_err(|err| IpcError::Io(err.to_string()))
    }

    fn map_read_only(
        &self,
        handle: Self::Handle,
        max_bytes: usize,
    ) -> Result<Self::Mapped, IpcError> {
        MacOsShmMap::from_fd_full(handle, max_bytes).map_err(|err| IpcError::Io(err.to_string()))
    }
}

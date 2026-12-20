//! Shared sealed `memfd` creation, seal verification, and read-only `mmap` helpers.

#![allow(unsafe_code)]

use std::ffi::CStr;
use std::fs::File;
use std::io::{self, Seek, SeekFrom, Write};
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::ptr;
use std::slice;

/// Immutable seal bitmask required on every shared sealed `memfd`.
pub(crate) const REQUIRED_SEALS: libc::c_int =
    libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_WRITE | libc::F_SEAL_SEAL;

/// Owned read-only `PROT_READ | MAP_PRIVATE` memory mapping backed by a sealed `memfd`.
pub(crate) struct MappedRegion {
    ptr: *mut libc::c_void,
    len: usize,
}

impl MappedRegion {
    /// Map `len` bytes of a verified, immutable `fd` read-only (`len` must be `> 0`).
    pub(crate) fn map_read_only(fd: &OwnedFd, len: usize) -> io::Result<Self> {
        if len == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "cannot mmap zero-byte memfd",
            ));
        }
        if len > isize::MAX as usize {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "memfd length exceeds isize::MAX",
            ));
        }
        // SAFETY: `fd` is a valid sealed regular `memfd` of verified size `len > 0`.
        let ptr = unsafe {
            libc::mmap(
                ptr::null_mut(),
                len,
                libc::PROT_READ,
                libc::MAP_PRIVATE,
                fd.as_raw_fd(),
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { ptr, len })
    }

    pub(crate) fn as_slice(&self) -> &[u8] {
        // SAFETY: `ptr` was returned by a successful `mmap` of length `len` with `PROT_READ`
        // backed by a sealed immutable `memfd`. It stays mapped for the lifetime of `self`.
        unsafe { slice::from_raw_parts(self.ptr.cast::<u8>(), self.len) }
    }

    pub(crate) fn len(&self) -> usize {
        self.len
    }
}

impl Drop for MappedRegion {
    fn drop(&mut self) {
        // SAFETY: `self.ptr` and `self.len` come from a successful `mmap` call in
        // `MappedRegion::map_read_only` and are unmapped exactly once here.
        unsafe {
            let _ = libc::munmap(self.ptr, self.len);
        }
    }
}

// SAFETY: `MappedRegion` is an immutable `PROT_READ | MAP_PRIVATE` mapping backed by a
// sealed `memfd` (`F_SEAL_SHRINK | F_SEAL_GROW | F_SEAL_WRITE | F_SEAL_SEAL`). It has no
// interior mutability and is safe to send or share across threads.
unsafe impl Send for MappedRegion {}
// SAFETY: See `Send` impl above; only shared read-only slices are exposed.
unsafe impl Sync for MappedRegion {}

/// Read-only memory mapping over a sealed Linux `memfd`.
///
/// The backing `OwnedFd` is dropped immediately after `mmap` succeeds so callers
/// retain zero extra open file descriptors.
pub struct SealedMemfdMap {
    region: MappedRegion,
}

impl SealedMemfdMap {
    /// Verify `S_IFREG`, immutable seals, and `0 < size <= max_bytes`, then map `fd`
    /// read-only (`PROT_READ | MAP_PRIVATE`) and drop `fd`.
    pub fn from_fd(fd: OwnedFd, max_bytes: usize) -> io::Result<Self> {
        verify_immutable_seals(&fd, "sealed memfd is missing required immutable seals")?;
        let len = checked_regular_file_len(&fd, 0, max_bytes, "sealed memfd")?;
        let region = MappedRegion::map_read_only(&fd, len)?;
        drop(fd);
        Ok(Self { region })
    }

    /// Create an anonymous `memfd` with `MFD_CLOEXEC | MFD_ALLOW_SEALING`, write `data`,
    /// rewind to offset 0, apply `F_SEAL_SHRINK | F_SEAL_GROW | F_SEAL_WRITE | F_SEAL_SEAL`,
    /// and return the sealed descriptor.
    pub fn create_sealed(name: &CStr, data: &[u8]) -> io::Result<OwnedFd> {
        if data.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "sealed memfd payload must be non-empty",
            ));
        }
        let raw_fd = create_sealable_memfd(name)?;
        // SAFETY: `raw_fd` was just returned by a successful `memfd_create` call and is
        // uniquely owned here.
        let mut file = unsafe { File::from_raw_fd(raw_fd) };
        file.write_all(data)?;
        file.flush()?;
        file.seek(SeekFrom::Start(0))?;
        let fd: OwnedFd = file.into();
        apply_immutable_seals(&fd)?;
        Ok(fd)
    }

    /// Return the immutable byte contents of the mapped `memfd`.
    #[must_use]
    pub fn as_slice(&self) -> &[u8] {
        self.region.as_slice()
    }

    /// Return the mapped length in bytes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.region.len()
    }

    /// Return `true` if the mapped length is zero (always `false` for valid maps).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.region.len() == 0
    }
}

pub(crate) fn create_sealable_memfd(name: &CStr) -> io::Result<libc::c_int> {
    // SAFETY: `name` is a valid NUL-terminated C string.
    let raw_fd =
        unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING) };
    if raw_fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(raw_fd)
}

pub(crate) fn apply_immutable_seals(fd: &OwnedFd) -> io::Result<()> {
    // SAFETY: `fd` is a valid live `memfd` created with `MFD_ALLOW_SEALING`.
    let rc = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_ADD_SEALS, REQUIRED_SEALS) };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub(crate) fn verify_immutable_seals(fd: &OwnedFd, err_msg: &'static str) -> io::Result<()> {
    // SAFETY: `fd` is a live descriptor borrowed from `OwnedFd`.
    let seals = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GET_SEALS) };
    if seals < 0 {
        return Err(io::Error::last_os_error());
    }
    if (seals & REQUIRED_SEALS) != REQUIRED_SEALS {
        return Err(io::Error::new(io::ErrorKind::InvalidData, err_msg));
    }
    Ok(())
}

pub(crate) fn checked_regular_file_len(
    fd: &OwnedFd,
    min_exclusive: usize,
    max_inclusive: usize,
    label: &str,
) -> io::Result<usize> {
    let mut stat = MaybeUninit::<libc::stat>::uninit();
    // SAFETY: `fd` is a live descriptor and `stat` points to writable stack storage.
    let rc = unsafe { libc::fstat(fd.as_raw_fd(), stat.as_mut_ptr()) };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fstat` succeeded and initialized `stat`.
    let stat = unsafe { stat.assume_init() };
    if (stat.st_mode & libc::S_IFMT) != libc::S_IFREG {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{label} fd must be a regular file"),
        ));
    }
    if stat.st_size < 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{label} size must be positive"),
        ));
    }
    let len = usize::try_from(stat.st_size).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{label} size overflows usize"),
        )
    })?;
    if len <= min_exclusive {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{label} size must exceed {min_exclusive} bytes"),
        ));
    }
    if len > max_inclusive {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{label} exceeds max size {max_inclusive} bytes"),
        ));
    }
    Ok(len)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_sealed_memfd() {
        let payload = b"axp-sealed-surface-bytes";
        let fd = SealedMemfdMap::create_sealed(c"axp-test-sealed", payload).expect("create sealed");
        let mapped = SealedMemfdMap::from_fd(fd, payload.len()).expect("map sealed");
        assert_eq!(mapped.as_slice(), payload);
        assert_eq!(mapped.len(), payload.len());
        assert!(!mapped.is_empty());
    }

    #[test]
    fn rejects_empty_create_and_oversized_fd() {
        let err = SealedMemfdMap::create_sealed(c"axp-empty", &[]).expect_err("empty must fail");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);

        let payload = b"0123456789";
        let fd = SealedMemfdMap::create_sealed(c"axp-big", payload).expect("create sealed");
        let err = SealedMemfdMap::from_fd(fd, payload.len() - 1)
            .err()
            .expect("oversized must fail");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn rejects_unsealed_fd() {
        let raw_fd = create_sealable_memfd(c"axp-unsealed").expect("create memfd");
        // SAFETY: `raw_fd` is a valid unique descriptor returned by `memfd_create`.
        let mut file = unsafe { File::from_raw_fd(raw_fd) };
        file.write_all(b"mutable").expect("write");
        let fd = OwnedFd::from(file);
        let err = SealedMemfdMap::from_fd(fd, 1024)
            .err()
            .expect("unsealed must fail");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn rejects_zero_byte_sealed_fd() {
        let raw_fd = create_sealable_memfd(c"axp-zero").expect("create memfd");
        // SAFETY: `raw_fd` is a valid unique descriptor returned by `memfd_create`.
        let fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };
        apply_immutable_seals(&fd).expect("seal empty memfd");
        let err = SealedMemfdMap::from_fd(fd, 1024)
            .err()
            .expect("zero-byte must fail");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }
}

//! Windows `CreateFileMappingW` read-only shared-memory snapshot helpers with `VirtualQuery`.

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::io;
use std::mem::{MaybeUninit, size_of};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::ptr;
use std::slice;

use windows_sys::Win32::Foundation::{DuplicateHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_READ, FILE_MAP_WRITE, MEMORY_BASIC_INFORMATION,
    MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, PAGE_READWRITE, UnmapViewOfFile, VirtualQuery,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

use crate::error::IpcError;
use crate::surface_transport::SharedSurfaceTransport;

const HEADER_LEN: usize = size_of::<u64>();

/// Read-only memory mapping over a Windows `CreateFileMappingW` section (`FILE_MAP_READ`).
///
/// The backing `OwnedHandle` is dropped immediately after `MapViewOfFile` and
/// `VirtualQuery` validation succeed. An 8-byte little-endian payload length header
/// is stored at the start of the section so [`Self::as_slice`] and [`Self::len`]
/// expose the exact payload byte length rather than the page-rounded `RegionSize`.
pub struct WindowsFileMappingMap {
    ptr: *mut c_void,
    data_offset: usize,
    len: usize,
}

impl WindowsFileMappingMap {
    /// Allocate an anonymous pagefile-backed mapping containing an 8-byte exact-length
    /// header followed by `data`, duplicate it with `FILE_MAP_READ` only, close the
    /// writable handle, and return the read-only handle.
    pub fn create_read_only_handle(data: &[u8]) -> io::Result<OwnedHandle> {
        if data.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Windows file mapping payload must be non-empty",
            ));
        }
        let total_len = HEADER_LEN.checked_add(data.len()).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "Windows file mapping payload length overflow",
            )
        })?;
        if total_len > isize::MAX as usize {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Windows file mapping payload exceeds isize::MAX",
            ));
        }

        let size_u64 = total_len as u64;
        let high = (size_u64 >> 32) as u32;
        let low = (size_u64 & 0xFFFF_FFFF) as u32;

        // SAFETY: Creating an anonymous pagefile-backed section with default security.
        let raw_mapping = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                ptr::null(),
                PAGE_READWRITE,
                high,
                low,
                ptr::null(),
            )
        };
        if raw_mapping.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `raw_mapping` is a valid non-null handle returned by `CreateFileMappingW`.
        let writable_handle = unsafe { OwnedHandle::from_raw_handle(raw_mapping as RawHandle) };

        // SAFETY: `writable_handle` is a live `PAGE_READWRITE` section of size `total_len`.
        let view = unsafe { MapViewOfFile(raw_mapping, FILE_MAP_WRITE, 0, 0, total_len) };
        if view.Value.is_null() {
            return Err(io::Error::last_os_error());
        }

        let len_header = (data.len() as u64).to_le_bytes();
        // SAFETY: `view.Value` points to `total_len` writable bytes (`HEADER_LEN + data.len()`)
        // and does not overlap `len_header` or `data`.
        unsafe {
            let dst = view.Value.cast::<u8>();
            ptr::copy_nonoverlapping(len_header.as_ptr(), dst, HEADER_LEN);
            ptr::copy_nonoverlapping(data.as_ptr(), dst.add(HEADER_LEN), data.len());
            let _ = UnmapViewOfFile(view);
        }

        let mut ro_raw: HANDLE = ptr::null_mut();
        // SAFETY: `GetCurrentProcess()` returns a pseudo-handle valid for `DuplicateHandle`;
        // `writable_handle` is live and `ro_raw` receives a new handle with `FILE_MAP_READ` only.
        let dup_ok = unsafe {
            let current = GetCurrentProcess();
            DuplicateHandle(
                current,
                writable_handle.as_raw_handle() as HANDLE,
                current,
                &raw mut ro_raw,
                FILE_MAP_READ,
                0,
                0,
            )
        };
        drop(writable_handle);
        if dup_ok == 0 || ro_raw.is_null() {
            return Err(io::Error::last_os_error());
        }

        // SAFETY: `ro_raw` is a newly duplicated handle uniquely owned here.
        Ok(unsafe { OwnedHandle::from_raw_handle(ro_raw as RawHandle) })
    }

    /// Map `handle` read-only (`FILE_MAP_READ`), validate its exact stored payload length
    /// against `expected_len`, `max_bytes`, and `VirtualQuery`'s `RegionSize`, and drop `handle`.
    pub fn from_handle(
        handle: OwnedHandle,
        expected_len: usize,
        max_bytes: usize,
    ) -> io::Result<Self> {
        if expected_len == 0 || expected_len > max_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid expected Windows mapping length {expected_len} (max {max_bytes})"),
            ));
        }

        let mapped = Self::from_handle_full(handle, max_bytes)?;
        if mapped.len() != expected_len {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "Windows file mapping payload length mismatch: {} != {expected_len}",
                    mapped.len()
                ),
            ));
        }
        Ok(mapped)
    }

    /// Map `handle` read-only (`FILE_MAP_READ`), read the 8-byte exact payload length header,
    /// validate `0 < byte_len <= max_bytes` and `HEADER_LEN + byte_len <= RegionSize`, and
    /// drop `handle`.
    pub fn from_handle_full(handle: OwnedHandle, max_bytes: usize) -> io::Result<Self> {
        if max_bytes == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "max_bytes must be non-zero",
            ));
        }

        // SAFETY: `handle` is a valid file mapping handle owned by the caller.
        let view =
            unsafe { MapViewOfFile(handle.as_raw_handle() as HANDLE, FILE_MAP_READ, 0, 0, 0) };
        drop(handle);
        if view.Value.is_null() {
            return Err(io::Error::last_os_error());
        }

        let region_size = match query_mapped_region_size(view.Value) {
            Ok(size) => size,
            Err(err) => {
                // SAFETY: `view` was just returned by `MapViewOfFile`.
                unsafe {
                    let _ = UnmapViewOfFile(view);
                }
                return Err(err);
            }
        };

        let byte_len = match read_and_validate_header(view.Value, region_size, max_bytes) {
            Ok(len) => len,
            Err(err) => {
                // SAFETY: `view` was just returned by `MapViewOfFile`.
                unsafe {
                    let _ = UnmapViewOfFile(view);
                }
                return Err(err);
            }
        };

        Ok(Self {
            ptr: view.Value,
            data_offset: HEADER_LEN,
            len: byte_len,
        })
    }

    /// Return the read-only byte slice of the mapped snapshot.
    #[must_use]
    pub fn as_slice(&self) -> &[u8] {
        // SAFETY: `self.ptr` is a live `FILE_MAP_READ` view of at least
        // `self.data_offset + self.len` bytes, validated against `VirtualQuery`.
        unsafe { slice::from_raw_parts(self.ptr.cast::<u8>().add(self.data_offset), self.len) }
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

impl Drop for WindowsFileMappingMap {
    fn drop(&mut self) {
        // SAFETY: `self.ptr` came from a successful `MapViewOfFile` and is unmapped once.
        unsafe {
            let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: self.ptr });
        }
    }
}

// SAFETY: `WindowsFileMappingMap` exposes only a read-only `FILE_MAP_READ` view.
unsafe impl Send for WindowsFileMappingMap {}
// SAFETY: See `Send` impl above; concurrent read-only access is safe.
unsafe impl Sync for WindowsFileMappingMap {}

fn read_and_validate_header(
    ptr: *const c_void,
    region_size: usize,
    max_bytes: usize,
) -> io::Result<usize> {
    if region_size < HEADER_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "Windows file mapping region too small for header: {region_size} < {HEADER_LEN}"
            ),
        ));
    }
    let mut header = [0u8; HEADER_LEN];
    // SAFETY: `ptr` is a live `FILE_MAP_READ` view of at least `region_size >= HEADER_LEN` bytes.
    unsafe {
        ptr::copy_nonoverlapping(ptr.cast::<u8>(), header.as_mut_ptr(), HEADER_LEN);
    }
    let byte_len_u64 = u64::from_le_bytes(header);
    let byte_len = usize::try_from(byte_len_u64).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Windows file mapping payload length {byte_len_u64} exceeds usize::MAX"),
        )
    })?;
    let total_required = HEADER_LEN.checked_add(byte_len).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "Windows file mapping payload length overflow",
        )
    })?;
    if byte_len == 0 || byte_len > max_bytes || total_required > region_size {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "Windows file mapping payload length {byte_len} out of bounds \
                 (max {max_bytes}, region {region_size})"
            ),
        ));
    }
    Ok(byte_len)
}

fn query_mapped_region_size(ptr: *const c_void) -> io::Result<usize> {
    let mut mbi = MaybeUninit::<MEMORY_BASIC_INFORMATION>::zeroed();
    // SAFETY: `ptr` is a valid mapped address and `mbi` points to writable stack storage.
    let written =
        unsafe { VirtualQuery(ptr, mbi.as_mut_ptr(), size_of::<MEMORY_BASIC_INFORMATION>()) };
    if written == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `VirtualQuery` succeeded and initialized `mbi`.
    let mbi = unsafe { mbi.assume_init() };
    Ok(mbi.RegionSize)
}

/// Windows [`SharedSurfaceTransport`] implementation backed by [`WindowsFileMappingMap`].
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsSurfaceTransport;

impl SharedSurfaceTransport for WindowsSurfaceTransport {
    type Handle = OwnedHandle;
    type Mapped = WindowsFileMappingMap;

    fn create_sealed(&self, bytes: &[u8]) -> Result<Self::Handle, IpcError> {
        WindowsFileMappingMap::create_read_only_handle(bytes)
            .map_err(|err| IpcError::Io(err.to_string()))
    }

    fn map_read_only(
        &self,
        handle: Self::Handle,
        max_bytes: usize,
    ) -> Result<Self::Mapped, IpcError> {
        WindowsFileMappingMap::from_handle_full(handle, max_bytes)
            .map_err(|err| IpcError::Io(err.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_surface_transport_preserves_exact_non_page_aligned_length() {
        let transport = WindowsSurfaceTransport;
        let payload = [0x11u8, 0x22, 0x33, 0x44];
        let handle = transport.create_sealed(&payload).expect("create sealed");
        let mapped = transport
            .map_read_only(handle, payload.len())
            .expect("map read-only");
        assert_eq!(mapped.len(), payload.len());
        assert_eq!(mapped.as_slice(), &payload);
    }

    #[test]
    fn from_handle_rejects_mismatched_expected_length() {
        let payload = [1u8, 2, 3, 4, 5];
        let handle =
            WindowsFileMappingMap::create_read_only_handle(&payload).expect("create handle");
        let err = WindowsFileMappingMap::from_handle(handle, 4, 64)
            .expect_err("expected length mismatch must fail");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }
}

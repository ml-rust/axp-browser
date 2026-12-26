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

/// Read-only memory mapping over a Windows `CreateFileMappingW` section (`FILE_MAP_READ`).
///
/// The backing `OwnedHandle` is dropped immediately after `MapViewOfFile` and
/// `VirtualQuery` validation succeed.
pub struct WindowsFileMappingMap {
    ptr: *mut c_void,
    len: usize,
}

impl WindowsFileMappingMap {
    /// Allocate an anonymous pagefile-backed mapping containing `data`, duplicate it
    /// with `FILE_MAP_READ` only, close the writable handle, and return the read-only handle.
    pub fn create_read_only_handle(data: &[u8]) -> io::Result<OwnedHandle> {
        if data.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Windows file mapping payload must be non-empty",
            ));
        }
        if data.len() > isize::MAX as usize {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Windows file mapping payload exceeds isize::MAX",
            ));
        }

        let size_u64 = data.len() as u64;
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

        // SAFETY: `writable_handle` is a live `PAGE_READWRITE` section of size `data.len()`.
        let view = unsafe { MapViewOfFile(raw_mapping, FILE_MAP_WRITE, 0, 0, data.len()) };
        if view.Value.is_null() {
            return Err(io::Error::last_os_error());
        }

        // SAFETY: `view.Value` points to `data.len()` writable bytes and does not overlap `data`.
        unsafe {
            ptr::copy_nonoverlapping(data.as_ptr(), view.Value.cast::<u8>(), data.len());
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

    /// Map `handle` read-only (`FILE_MAP_READ`), validate its size via `VirtualQuery`
    /// against `expected_len` and `max_bytes`, and drop `handle`.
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

        if region_size < expected_len {
            // SAFETY: `view` was just returned by `MapViewOfFile`.
            unsafe {
                let _ = UnmapViewOfFile(view);
            }
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "Windows file mapping region shorter than expected: {region_size} < {expected_len}"
                ),
            ));
        }

        Ok(Self {
            ptr: view.Value,
            len: expected_len,
        })
    }

    /// Map `handle` read-only (`FILE_MAP_READ`), validate its `VirtualQuery` region size
    /// fits `0 < size <= max_bytes`, and drop `handle`.
    pub fn from_handle_full(handle: OwnedHandle, max_bytes: usize) -> io::Result<Self> {
        // SAFETY: `handle` is a valid file mapping handle owned by the caller.
        let view =
            unsafe { MapViewOfFile(handle.as_raw_handle() as HANDLE, FILE_MAP_READ, 0, 0, 0) };
        drop(handle);
        if view.Value.is_null() {
            return Err(io::Error::last_os_error());
        }

        let region_size = match query_mapped_region_size(view.Value) {
            Ok(size) if size > 0 && size <= max_bytes => size,
            Ok(size) => {
                // SAFETY: `view` was just returned by `MapViewOfFile`.
                unsafe {
                    let _ = UnmapViewOfFile(view);
                }
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("Windows file mapping size {size} out of bounds (max {max_bytes})"),
                ));
            }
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
            len: region_size,
        })
    }

    /// Return the read-only byte slice of the mapped snapshot.
    #[must_use]
    pub fn as_slice(&self) -> &[u8] {
        // SAFETY: `self.ptr` is a live `FILE_MAP_READ` view of at least `self.len` bytes.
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

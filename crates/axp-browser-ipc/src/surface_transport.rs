//! Cross-OS trait boundary for sealed shared surface buffer transport.

use crate::error::IpcError;

/// Abstraction over platform-specific immutable shared memory buffers used for
/// frame and surface transport between processes.
pub trait SharedSurfaceTransport {
    /// Transferable handle passed across an IPC boundary (for example an `OwnedFd` on Linux).
    type Handle;
    /// Read-only mapped view created from a received [`Self::Handle`].
    type Mapped;

    /// Allocate an immutable shared buffer containing `bytes` and return its transferable handle.
    fn create_sealed(&self, bytes: &[u8]) -> Result<Self::Handle, IpcError>;

    /// Validate and map `handle` read-only with an upper bound of `max_bytes`.
    fn map_read_only(
        &self,
        handle: Self::Handle,
        max_bytes: usize,
    ) -> Result<Self::Mapped, IpcError>;
}

/// Linux [`SharedSurfaceTransport`] implementation backed by [`crate::SealedMemfdMap`].
#[cfg(target_os = "linux")]
#[derive(Debug, Default, Clone, Copy)]
pub struct MemfdSurfaceTransport;

#[cfg(target_os = "linux")]
impl SharedSurfaceTransport for MemfdSurfaceTransport {
    type Handle = std::os::fd::OwnedFd;
    type Mapped = crate::SealedMemfdMap;

    fn create_sealed(&self, bytes: &[u8]) -> Result<Self::Handle, IpcError> {
        crate::SealedMemfdMap::create_sealed(c"axp-surface", bytes)
            .map_err(|err| IpcError::Io(err.to_string()))
    }

    fn map_read_only(
        &self,
        handle: Self::Handle,
        max_bytes: usize,
    ) -> Result<Self::Mapped, IpcError> {
        crate::SealedMemfdMap::from_fd(handle, max_bytes)
            .map_err(|err| IpcError::Io(err.to_string()))
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn memfd_surface_transport_round_trips_bytes() {
        let transport = MemfdSurfaceTransport;
        let payload = [0x11u8, 0x22, 0x33, 0x44];
        let handle = transport.create_sealed(&payload).expect("create sealed");
        let mapped = transport
            .map_read_only(handle, payload.len())
            .expect("map read-only");
        assert_eq!(mapped.as_slice(), &payload);
    }
}

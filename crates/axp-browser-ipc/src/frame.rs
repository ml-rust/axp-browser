//! Wire frame headers and `rkyv` + `bytecheck` handshake messages.

use rkyv::rancor::Error as RkyvError;
use rkyv::util::AlignedVec;

use crate::error::IpcError;
use crate::limits::{
    FRAME_HEADER_BYTES, IPC_MAGIC, IPC_PROTOCOL_VERSION, MAX_FDS_PER_MSG, MAX_FRAME_BYTES,
};

/// Discriminator tag identifying the payload type of an IPC frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum MessageTag {
    /// Initial bidirectional session handshake checked before application frames.
    Handshake = 1,
    /// Projection patch or delta sent from a renderer to the host.
    ProjectionPatch = 2,
    /// Shared read-only font map descriptor passed from host to renderer.
    SharedFontMap = 3,
    /// Rendered surface frame descriptor passed from renderer to compositor.
    PresentFrame = 4,
    /// Control or query command sent from the host to a renderer.
    HostCommand = 5,
    /// Correlated reply sent from a renderer to the host.
    RendererReply = 6,
}

impl MessageTag {
    /// Parse a wire `u32` tag into a typed `MessageTag`.
    pub fn from_raw(raw: u32) -> Result<Self, IpcError> {
        match raw {
            1 => Ok(Self::Handshake),
            2 => Ok(Self::ProjectionPatch),
            3 => Ok(Self::SharedFontMap),
            4 => Ok(Self::PresentFrame),
            5 => Ok(Self::HostCommand),
            6 => Ok(Self::RendererReply),
            other => Err(IpcError::UnknownTag(other)),
        }
    }

    /// Maximum `SCM_RIGHTS` file descriptors allowed for this message tag.
    #[must_use]
    pub const fn max_fds(self) -> usize {
        match self {
            Self::SharedFontMap | Self::PresentFrame => MAX_FDS_PER_MSG,
            Self::Handshake | Self::ProjectionPatch | Self::HostCommand | Self::RendererReply => 0,
        }
    }
}

/// Fixed 8-byte wire frame prefix `(payload_len, msg_tag)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameHeader {
    /// Byte length of the payload immediately following this header.
    pub payload_len: u32,
    /// Discriminator tag for the payload.
    pub tag: MessageTag,
}

impl FrameHeader {
    /// Construct a checked frame header enforcing `MAX_FRAME_BYTES` and FD limits.
    pub fn new(payload_len: usize, tag: MessageTag, fd_count: usize) -> Result<Self, IpcError> {
        if payload_len > MAX_FRAME_BYTES {
            return Err(IpcError::FrameTooLarge {
                limit: MAX_FRAME_BYTES,
                actual: payload_len,
            });
        }
        let max_fds = tag.max_fds();
        if fd_count > max_fds {
            return Err(IpcError::InvalidFdCount {
                tag: tag as u32,
                limit: max_fds,
                actual: fd_count,
            });
        }
        let payload_len = u32::try_from(payload_len).map_err(|_| IpcError::FrameTooLarge {
            limit: MAX_FRAME_BYTES,
            actual: payload_len,
        })?;
        Ok(Self { payload_len, tag })
    }

    /// Encode this header into its 8-byte little-endian wire representation.
    #[must_use]
    pub fn encode(self) -> [u8; FRAME_HEADER_BYTES] {
        let mut out = [0u8; FRAME_HEADER_BYTES];
        out[0..4].copy_from_slice(&self.payload_len.to_le_bytes());
        out[4..8].copy_from_slice(&(self.tag as u32).to_le_bytes());
        out
    }

    /// Decode an 8-byte header and enforce `MAX_FRAME_BYTES` and FD caps before allocation.
    pub fn decode(raw: [u8; FRAME_HEADER_BYTES], fd_count: usize) -> Result<Self, IpcError> {
        let len = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]) as usize;
        let tag_raw = u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]);
        let tag = MessageTag::from_raw(tag_raw)?;
        Self::new(len, tag, fd_count)
    }
}

/// Session handshake exchanged immediately after spawning a renderer `socketpair`.
// SAFETY: `rkyv` derives emit internal unsafe code for archived byte layout;
// all untrusted buffers are checked with `bytecheck` via `rkyv::access`.
#[allow(unsafe_code)]
#[derive(Debug, Clone, PartialEq, Eq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct Handshake {
    /// Four-byte magic (`IPC_MAGIC`).
    pub magic: [u8; 4],
    /// Wire IPC protocol version (`IPC_PROTOCOL_VERSION`).
    pub protocol_version: u32,
    /// Build identifier hash that must match between host and renderer binary.
    pub build_id: String,
    /// Role capability label (`"renderer"` or `"host"`).
    pub role_cap: String,
}

impl Handshake {
    /// Create a handshake using the current magic and protocol version.
    #[must_use]
    pub fn new(build_id: impl Into<String>, role_cap: impl Into<String>) -> Self {
        Self {
            magic: IPC_MAGIC,
            protocol_version: IPC_PROTOCOL_VERSION,
            build_id: build_id.into(),
            role_cap: role_cap.into(),
        }
    }

    /// Serialize this handshake using `rkyv` and enforce `MAX_FRAME_BYTES`.
    pub fn encode(&self) -> Result<Vec<u8>, IpcError> {
        let bytes =
            rkyv::to_bytes::<RkyvError>(self).map_err(|e| IpcError::Codec(e.to_string()))?;
        if bytes.len() > MAX_FRAME_BYTES {
            return Err(IpcError::FrameTooLarge {
                limit: MAX_FRAME_BYTES,
                actual: bytes.len(),
            });
        }
        Ok(bytes.to_vec())
    }

    /// Run `rkyv::bytecheck` verification and deserialize a handshake payload.
    pub fn decode_checked(bytes: &[u8]) -> Result<Self, IpcError> {
        if bytes.len() > MAX_FRAME_BYTES {
            return Err(IpcError::FrameTooLarge {
                limit: MAX_FRAME_BYTES,
                actual: bytes.len(),
            });
        }
        let mut aligned = AlignedVec::<16>::with_capacity(bytes.len());
        aligned.extend_from_slice(bytes);
        let archived = rkyv::access::<ArchivedHandshake, RkyvError>(&aligned)
            .map_err(|e| IpcError::Codec(e.to_string()))?;
        rkyv::deserialize::<Self, RkyvError>(archived).map_err(|e| IpcError::Codec(e.to_string()))
    }

    /// Check that magic, protocol version, `expected_build_id`, and `expected_role_cap` match.
    pub fn check_against(
        &self,
        expected_build_id: &str,
        expected_role_cap: &str,
    ) -> Result<(), IpcError> {
        if self.magic != IPC_MAGIC {
            return Err(IpcError::HandshakeMismatch("magic mismatch"));
        }
        if self.protocol_version != IPC_PROTOCOL_VERSION {
            return Err(IpcError::HandshakeMismatch("protocol version mismatch"));
        }
        if self.build_id != expected_build_id {
            return Err(IpcError::HandshakeMismatch("build id mismatch"));
        }
        if self.role_cap != expected_role_cap {
            return Err(IpcError::HandshakeMismatch("role capability mismatch"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_enforces_size_and_fd_caps() -> Result<(), IpcError> {
        let header = FrameHeader::new(128, MessageTag::PresentFrame, 2)?;
        let decoded = FrameHeader::decode(header.encode(), 2)?;
        assert_eq!(decoded, header);

        assert!(matches!(
            FrameHeader::new(MAX_FRAME_BYTES + 1, MessageTag::Handshake, 0),
            Err(IpcError::FrameTooLarge { .. })
        ));
        assert!(matches!(
            FrameHeader::new(64, MessageTag::Handshake, 1),
            Err(IpcError::InvalidFdCount { .. })
        ));
        Ok(())
    }

    #[test]
    fn handshake_rkyv_round_trip_and_check() -> Result<(), IpcError> {
        let hello = Handshake::new("build-abc", "renderer");
        let bytes = hello.encode()?;
        let decoded = Handshake::decode_checked(&bytes)?;
        assert_eq!(decoded, hello);
        decoded.check_against("build-abc", "renderer")?;
        assert!(decoded.check_against("build-other", "renderer").is_err());
        assert_eq!(
            decoded.check_against("build-abc", "host"),
            Err(IpcError::HandshakeMismatch("role capability mismatch"))
        );
        Ok(())
    }
}

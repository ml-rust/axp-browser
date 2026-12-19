//! Authenticated generational `OpaqueRef` binary codec.

use hmac::{Hmac, Mac};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use zeroize::Zeroize;

use crate::error::ProtoError;

type HmacSha256 = Hmac<Sha256>;

const PAYLOAD_BYTES: usize = 48;
const TAG_BYTES: usize = 16;
const OPAQUE_REF_DOMAIN: &[u8] = b"axp-browser-opaque-ref-v1";

/// Fixed binary length of an authenticated `OpaqueRef` (48-byte payload + 16-byte tag).
pub const OPAQUE_REF_BYTES: usize = PAYLOAD_BYTES + TAG_BYTES;

/// Per-session 256-bit HMAC signing key that zeroizes itself on drop.
#[derive(Clone)]
pub struct SessionKey([u8; 32]);

impl SessionKey {
    /// Construct a session key from 32 random bytes.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// Borrow the raw key bytes for MAC computation.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl Drop for SessionKey {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// Fixed binary identity encoded inside every authenticated `OpaqueRef`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OpaqueRefPayload {
    /// Owning AXP session identifier.
    pub session_id: u64,
    /// Owning tab identifier.
    pub tab_id: u64,
    /// Owning frame identifier in the host `FrameTree`.
    pub frame_id: u64,
    /// Monotonic origin identifier never reused within host lifetime.
    pub origin_id: u64,
    /// Monotonic document epoch bumped on navigation, replacement, or BFCache restore.
    pub document_epoch: u64,
    /// Flat DOM slab index inside the renderer document.
    pub slot_index: u32,
    /// Generational counter bumped on every slab slot reuse.
    pub slot_generation: u32,
}

impl OpaqueRefPayload {
    /// Encode payload fields into canonical little-endian bytes.
    #[must_use]
    pub fn to_le_bytes(self) -> [u8; PAYLOAD_BYTES] {
        let mut buf = [0u8; PAYLOAD_BYTES];
        buf[0..8].copy_from_slice(&self.session_id.to_le_bytes());
        buf[8..16].copy_from_slice(&self.tab_id.to_le_bytes());
        buf[16..24].copy_from_slice(&self.frame_id.to_le_bytes());
        buf[24..32].copy_from_slice(&self.origin_id.to_le_bytes());
        buf[32..40].copy_from_slice(&self.document_epoch.to_le_bytes());
        buf[40..44].copy_from_slice(&self.slot_index.to_le_bytes());
        buf[44..48].copy_from_slice(&self.slot_generation.to_le_bytes());
        buf
    }

    /// Decode payload fields from canonical little-endian bytes.
    #[must_use]
    pub fn from_le_bytes(buf: &[u8; PAYLOAD_BYTES]) -> Self {
        Self {
            session_id: read_u64(buf, 0),
            tab_id: read_u64(buf, 8),
            frame_id: read_u64(buf, 16),
            origin_id: read_u64(buf, 24),
            document_epoch: read_u64(buf, 32),
            slot_index: read_u32(buf, 40),
            slot_generation: read_u32(buf, 44),
        }
    }
}

/// Authenticated opaque element handle carrying a payload and a 128-bit HMAC-SHA256 tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpaqueRef {
    bytes: [u8; OPAQUE_REF_BYTES],
}

impl OpaqueRef {
    /// Sign `payload` with `key` and produce an authenticated `OpaqueRef`.
    pub fn seal(payload: OpaqueRefPayload, key: &SessionKey) -> Result<Self, ProtoError> {
        let raw_payload = payload.to_le_bytes();
        let tag = compute_tag(&raw_payload, key)?;
        let mut bytes = [0u8; OPAQUE_REF_BYTES];
        bytes[..PAYLOAD_BYTES].copy_from_slice(&raw_payload);
        bytes[PAYLOAD_BYTES..].copy_from_slice(&tag);
        Ok(Self { bytes })
    }

    /// Construct an `OpaqueRef` from raw wire bytes before checking its signature.
    pub fn from_slice(raw: &[u8]) -> Result<Self, ProtoError> {
        if raw.len() != OPAQUE_REF_BYTES {
            return Err(ProtoError::InvalidOpaqueRefLength {
                expected: OPAQUE_REF_BYTES,
                actual: raw.len(),
            });
        }
        let mut bytes = [0u8; OPAQUE_REF_BYTES];
        bytes.copy_from_slice(raw);
        Ok(Self { bytes })
    }

    /// Return the fixed binary representation.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; OPAQUE_REF_BYTES] {
        &self.bytes
    }

    /// Check the 128-bit HMAC tag in constant time and decode the payload.
    pub fn open(&self, key: &SessionKey) -> Result<OpaqueRefPayload, ProtoError> {
        let mut raw_payload = [0u8; PAYLOAD_BYTES];
        raw_payload.copy_from_slice(&self.bytes[..PAYLOAD_BYTES]);
        let expected_tag = compute_tag(&raw_payload, key)?;
        let actual_tag = &self.bytes[PAYLOAD_BYTES..];

        let valid: bool = expected_tag.ct_eq(actual_tag).into();
        if !valid {
            return Err(ProtoError::InvalidSignature);
        }
        Ok(OpaqueRefPayload::from_le_bytes(&raw_payload))
    }
}

fn compute_tag(
    payload: &[u8; PAYLOAD_BYTES],
    key: &SessionKey,
) -> Result<[u8; TAG_BYTES], ProtoError> {
    let mut mac = HmacSha256::new_from_slice(key.as_bytes()).map_err(|_| ProtoError::InvalidKey)?;
    mac.update(OPAQUE_REF_DOMAIN);
    mac.update(payload);
    let full = mac.finalize().into_bytes();
    let mut tag = [0u8; TAG_BYTES];
    tag.copy_from_slice(&full[..TAG_BYTES]);
    Ok(tag)
}

fn read_u64(buf: &[u8; PAYLOAD_BYTES], offset: usize) -> u64 {
    let mut slice = [0u8; 8];
    slice.copy_from_slice(&buf[offset..offset + 8]);
    u64::from_le_bytes(slice)
}

fn read_u32(buf: &[u8; PAYLOAD_BYTES], offset: usize) -> u32 {
    let mut slice = [0u8; 4];
    slice.copy_from_slice(&buf[offset..offset + 4]);
    u32::from_le_bytes(slice)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_payload() -> OpaqueRefPayload {
        OpaqueRefPayload {
            session_id: 1,
            tab_id: 2,
            frame_id: 3,
            origin_id: 4,
            document_epoch: 5,
            slot_index: 42,
            slot_generation: 7,
        }
    }

    #[test]
    fn seal_and_open_round_trip() -> Result<(), ProtoError> {
        let key = SessionKey::from_bytes([0x5A; 32]);
        let payload = sample_payload();
        let token = OpaqueRef::seal(payload, &key)?;
        let opened = token.open(&key)?;
        assert_eq!(opened, payload);
        Ok(())
    }

    #[test]
    fn tampered_bytes_reject_signature() -> Result<(), ProtoError> {
        let key = SessionKey::from_bytes([0x11; 32]);
        let token = OpaqueRef::seal(sample_payload(), &key)?;
        let mut corrupted = *token.as_bytes();
        corrupted[0] ^= 0x01;
        let parsed = OpaqueRef::from_slice(&corrupted)?;
        assert_eq!(parsed.open(&key), Err(ProtoError::InvalidSignature));
        Ok(())
    }

    #[test]
    fn wrong_key_rejects_signature() -> Result<(), ProtoError> {
        let key_a = SessionKey::from_bytes([0x11; 32]);
        let key_b = SessionKey::from_bytes([0x22; 32]);
        let token = OpaqueRef::seal(sample_payload(), &key_a)?;
        assert_eq!(token.open(&key_b), Err(ProtoError::InvalidSignature));
        Ok(())
    }
}

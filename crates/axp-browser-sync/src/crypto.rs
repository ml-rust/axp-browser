//! Key derivation and authenticated segment encryption for sync envelopes.

use std::fmt;

use ring::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey};
use ring::hkdf::{HKDF_SHA256, KeyType, Salt};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::error::SyncError;

/// Length in bytes of master and per-profile sync keys.
pub const SYNC_KEY_LEN: usize = 32;

/// Length in bytes of ChaCha20-Poly1305 segment nonces.
pub const SYNC_NONCE_LEN: usize = 12;

/// Domain-separation salt used for HKDF-SHA256 per-profile key derivation.
pub const HKDF_SALT: &[u8] = b"browsr-sync-v1";

const EPHEMERAL_PREFIX: &str = "ephemeral:";
const MAX_ID_LEN: usize = 64;

/// Root symmetric key held by a user across synced devices.
///
/// Key material is zeroized on drop and redacted in `Debug` output.
pub struct MasterSyncKey {
    bytes: Zeroizing<[u8; SYNC_KEY_LEN]>,
}

impl fmt::Debug for MasterSyncKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("MasterSyncKey").field(&"[REDACTED]").finish()
    }
}

impl MasterSyncKey {
    /// Generates a fresh 256-bit master sync key using OS randomness.
    pub fn generate() -> Result<Self, SyncError> {
        let mut raw = Zeroizing::new([0u8; SYNC_KEY_LEN]);
        getrandom::fill(&mut *raw).map_err(|err| SyncError::Crypto(err.to_string()))?;
        Ok(Self { bytes: raw })
    }

    /// Constructs a master sync key from raw 32-byte key material.
    pub fn from_bytes(bytes: [u8; SYNC_KEY_LEN]) -> Self {
        Self {
            bytes: Zeroizing::new(bytes),
        }
    }

    /// Returns a read-only view of the raw key bytes.
    pub fn as_bytes(&self) -> &[u8; SYNC_KEY_LEN] {
        &self.bytes
    }

    /// Derives an isolated 256-bit key for `profile_id` via HKDF-SHA256.
    ///
    /// Rejects empty identifiers, unsafe identifiers, and `ephemeral:*` profiles.
    pub fn derive_profile_key(&self, profile_id: &str) -> Result<ProfileSyncKey, SyncError> {
        validate_profile_id(profile_id)?;
        let salt = Salt::new(HKDF_SALT_ALG, HKDF_SALT);
        let prk = salt.extract(&*self.bytes);
        let info = [profile_id.as_bytes()];
        let okm = prk
            .expand(&info, ProfileKeyLen)
            .map_err(|_| SyncError::Crypto("hkdf expand failed".to_owned()))?;
        let mut derived = Zeroizing::new([0u8; SYNC_KEY_LEN]);
        okm.fill(&mut *derived)
            .map_err(|_| SyncError::Crypto("hkdf fill failed".to_owned()))?;
        Ok(ProfileSyncKey { bytes: derived })
    }
}

const HKDF_SALT_ALG: ring::hkdf::Algorithm = HKDF_SHA256;

struct ProfileKeyLen;

impl KeyType for ProfileKeyLen {
    fn len(&self) -> usize {
        SYNC_KEY_LEN
    }
}

/// Profile-scoped symmetric key derived from [`MasterSyncKey`].
///
/// Key material is zeroized on drop and redacted in `Debug` output.
pub struct ProfileSyncKey {
    bytes: Zeroizing<[u8; SYNC_KEY_LEN]>,
}

impl fmt::Debug for ProfileSyncKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("ProfileSyncKey")
            .field(&"[REDACTED]")
            .finish()
    }
}

/// Authenticated encrypted delta log segment envelope.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncryptedSegment {
    /// Sync payload schema version bound into AAD.
    pub schema_ver: u16,
    /// Target profile identifier bound into AAD.
    pub profile_id: String,
    /// Originating device identifier bound into AAD.
    pub device_id: String,
    /// Monotonic segment sequence number bound into AAD.
    pub segment_seq: u64,
    /// Fresh 96-bit ChaCha20-Poly1305 nonce.
    pub nonce: [u8; SYNC_NONCE_LEN],
    /// Ciphertext bytes with trailing 16-byte Poly1305 tag.
    pub ciphertext: Vec<u8>,
}

/// Returns `true` when `id` matches `[a-zA-Z0-9_-]{1,64}`.
pub(crate) fn is_valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID_LEN
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Validates a sync profile identifier, rejecting `ephemeral:*` and unsafe IDs.
pub(crate) fn validate_profile_id(profile_id: &str) -> Result<(), SyncError> {
    if profile_id.starts_with(EPHEMERAL_PREFIX) {
        return Err(SyncError::EphemeralProfileForbidden {
            profile_id: profile_id.to_owned(),
        });
    }
    if !is_valid_id(profile_id) {
        return Err(SyncError::InvalidProfileId {
            profile_id: profile_id.to_owned(),
        });
    }
    Ok(())
}

/// Validates a sync device identifier against `[a-zA-Z0-9_-]{1,64}`.
pub(crate) fn validate_device_id(device_id: &str) -> Result<(), SyncError> {
    if !is_valid_id(device_id) {
        return Err(SyncError::InvalidDeviceId {
            device_id: device_id.to_owned(),
        });
    }
    Ok(())
}

fn build_aad(schema_ver: u16, profile_id: &str, device_id: &str, segment_seq: u64) -> Vec<u8> {
    let mut aad = Vec::with_capacity(2 + 4 + profile_id.len() + 4 + device_id.len() + 8);
    aad.extend_from_slice(&schema_ver.to_be_bytes());
    let prof_len = u32::try_from(profile_id.len()).unwrap_or(u32::MAX);
    aad.extend_from_slice(&prof_len.to_be_bytes());
    aad.extend_from_slice(profile_id.as_bytes());
    let dev_len = u32::try_from(device_id.len()).unwrap_or(u32::MAX);
    aad.extend_from_slice(&dev_len.to_be_bytes());
    aad.extend_from_slice(device_id.as_bytes());
    aad.extend_from_slice(&segment_seq.to_be_bytes());
    aad
}

fn make_aead_key(key: &ProfileSyncKey) -> Result<LessSafeKey, SyncError> {
    let unbound = UnboundKey::new(&CHACHA20_POLY1305, &*key.bytes)
        .map_err(|_| SyncError::InvalidKey("failed to initialize ChaCha20-Poly1305 key".into()))?;
    Ok(LessSafeKey::new(unbound))
}

/// Encrypts `plaintext` into an [`EncryptedSegment`] with a fresh nonce and bound AAD.
pub fn encrypt_segment(
    key: &ProfileSyncKey,
    schema_ver: u16,
    profile_id: &str,
    device_id: &str,
    segment_seq: u64,
    plaintext: &[u8],
) -> Result<EncryptedSegment, SyncError> {
    validate_profile_id(profile_id)?;
    validate_device_id(device_id)?;

    let mut nonce_bytes = [0u8; SYNC_NONCE_LEN];
    getrandom::fill(&mut nonce_bytes).map_err(|err| SyncError::Crypto(err.to_string()))?;

    let aead_key = make_aead_key(key)?;
    let aad_bytes = build_aad(schema_ver, profile_id, device_id, segment_seq);
    let mut in_out = Zeroizing::new(plaintext.to_vec());

    aead_key
        .seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce_bytes),
            Aad::from(&aad_bytes),
            &mut *in_out,
        )
        .map_err(|_| SyncError::Crypto("segment encryption failed".to_owned()))?;

    let ciphertext = std::mem::take(&mut *in_out);
    Ok(EncryptedSegment {
        schema_ver,
        profile_id: profile_id.to_owned(),
        device_id: device_id.to_owned(),
        segment_seq,
        nonce: nonce_bytes,
        ciphertext,
    })
}

/// Decrypts and authenticates an [`EncryptedSegment`], verifying its bound AAD.
pub fn decrypt_segment(
    key: &ProfileSyncKey,
    segment: &EncryptedSegment,
) -> Result<Zeroizing<Vec<u8>>, SyncError> {
    validate_profile_id(&segment.profile_id)?;
    validate_device_id(&segment.device_id)?;

    let aead_key = make_aead_key(key)?;
    let aad_bytes = build_aad(
        segment.schema_ver,
        &segment.profile_id,
        &segment.device_id,
        segment.segment_seq,
    );

    let mut buf = Zeroizing::new(segment.ciphertext.clone());
    let plain_len = aead_key
        .open_in_place(
            Nonce::assume_unique_for_key(segment.nonce),
            Aad::from(&aad_bytes),
            &mut buf,
        )
        .map_err(|_| SyncError::Crypto("segment authentication failed".to_owned()))?
        .len();
    buf.truncate(plain_len);
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_redacts_key_material() {
        let master = MasterSyncKey::from_bytes([0xAB; SYNC_KEY_LEN]);
        let profile = master
            .derive_profile_key("default")
            .unwrap_or_else(|e| panic!("derive failed: {e}"));
        let master_dbg = format!("{master:?}");
        let profile_dbg = format!("{profile:?}");
        assert!(master_dbg.contains("[REDACTED]"));
        assert!(profile_dbg.contains("[REDACTED]"));
        assert!(!master_dbg.contains("171"));
        assert!(!profile_dbg.contains("171"));
    }

    #[test]
    fn hkdf_isolates_profiles_and_rejects_ephemeral_or_empty() {
        let master = MasterSyncKey::generate().unwrap_or_else(|e| panic!("gen failed: {e}"));
        let k_a = master
            .derive_profile_key("work")
            .unwrap_or_else(|e| panic!("derive work failed: {e}"));
        let k_b = master
            .derive_profile_key("personal")
            .unwrap_or_else(|e| panic!("derive personal failed: {e}"));
        assert_ne!(&*k_a.bytes, &*k_b.bytes);

        let seg = encrypt_segment(&k_a, 1, "work", "dev1", 1, b"hello")
            .unwrap_or_else(|e| panic!("encrypt failed: {e}"));
        assert!(decrypt_segment(&k_b, &seg).is_err());

        assert!(matches!(
            master.derive_profile_key(""),
            Err(SyncError::InvalidProfileId { .. })
        ));
        assert!(matches!(
            master.derive_profile_key("ephemeral:tab-1"),
            Err(SyncError::EphemeralProfileForbidden { .. })
        ));
    }

    #[test]
    fn roundtrip_and_aad_tamper_rejection() {
        let master = MasterSyncKey::generate().unwrap_or_else(|e| panic!("gen failed: {e}"));
        let key = master
            .derive_profile_key("default")
            .unwrap_or_else(|e| panic!("derive failed: {e}"));
        let seg = encrypt_segment(&key, 1, "default", "laptop", 42, b"secret payload")
            .unwrap_or_else(|e| panic!("encrypt failed: {e}"));

        let plain = decrypt_segment(&key, &seg).unwrap_or_else(|e| panic!("decrypt failed: {e}"));
        assert_eq!(&*plain, b"secret payload");

        let mut tampered_seq = seg.clone();
        tampered_seq.segment_seq = 43;
        assert!(decrypt_segment(&key, &tampered_seq).is_err());

        let mut tampered_ver = seg.clone();
        tampered_ver.schema_ver = 2;
        assert!(decrypt_segment(&key, &tampered_ver).is_err());

        let mut tampered_dev = seg.clone();
        tampered_dev.device_id = "other".to_owned();
        assert!(decrypt_segment(&key, &tampered_dev).is_err());

        let mut tampered_prof = seg.clone();
        tampered_prof.profile_id = "other".to_owned();
        assert!(decrypt_segment(&key, &tampered_prof).is_err());

        let mut tampered_ct = seg;
        tampered_ct.ciphertext[0] ^= 0x01;
        assert!(decrypt_segment(&key, &tampered_ct).is_err());
    }
}

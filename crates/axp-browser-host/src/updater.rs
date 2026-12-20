//! Signed Ed25519 update manifest verification and SHA-256 artifact checking.

use ring::digest::{SHA256, digest};
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::error::HostError;

const MANIFEST_DOMAIN_PREFIX: &[u8] = b"axp-browser-update-manifest-v1\0";
const SHA256_BYTES: usize = 32;
const ED25519_SIG_BYTES: usize = 64;

/// Signed release metadata describing a downloadable browser update artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateManifest {
    /// Semantic release version string (for example `0.2.0`).
    pub version: String,
    /// Release channel name (for example `stable`, `beta`, or `nightly`).
    pub channel: String,
    /// Target platform triple or identifier (for example `x86_64-unknown-linux-gnu`).
    pub platform: String,
    /// HTTPS download URL for the update artifact.
    pub artifact_url: String,
    /// Expected lowercase or uppercase hex-encoded SHA-256 digest of the artifact bytes.
    pub sha256_hex: String,
    /// RFC 3339 publication timestamp.
    pub published_at: String,
    /// Hex-encoded 64-byte Ed25519 signature over [`canonical_manifest_payload`].
    pub signature_hex: String,
}

/// Build the unambiguous, length-prefixed byte payload signed by Ed25519.
#[must_use]
pub fn canonical_manifest_payload(manifest: &UpdateManifest) -> Vec<u8> {
    let fields = [
        manifest.version.as_bytes(),
        manifest.channel.as_bytes(),
        manifest.platform.as_bytes(),
        manifest.artifact_url.as_bytes(),
        manifest.sha256_hex.as_bytes(),
        manifest.published_at.as_bytes(),
    ];
    let total_len =
        MANIFEST_DOMAIN_PREFIX.len() + fields.iter().map(|f| 8 + f.len()).sum::<usize>();
    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(MANIFEST_DOMAIN_PREFIX);
    for field in fields {
        let len = u64::try_from(field.len()).unwrap_or(u64::MAX);
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(field);
    }
    out
}

/// Verify an [`UpdateManifest`]'s URL policy, digest encoding, and Ed25519 signature.
pub fn verify_update_manifest(
    manifest: &UpdateManifest,
    public_key_bytes: &[u8; 32],
) -> Result<(), HostError> {
    if manifest.version.trim().is_empty()
        || manifest.channel.trim().is_empty()
        || manifest.platform.trim().is_empty()
        || manifest.published_at.trim().is_empty()
    {
        return Err(HostError::InvalidInput(
            "update manifest contains an empty required field".to_owned(),
        ));
    }
    if manifest.artifact_url.bytes().any(|b| b.is_ascii_control()) {
        return Err(HostError::InvalidInput(
            "update manifest artifact_url contains ASCII control characters".to_owned(),
        ));
    }
    let parsed_url = Url::parse(&manifest.artifact_url).map_err(|err| {
        HostError::InvalidInput(format!("update manifest artifact_url is invalid: {err}"))
    })?;
    if parsed_url.scheme() != "https"
        || !parsed_url.username().is_empty()
        || parsed_url.password().is_some()
        || parsed_url.host_str().is_none_or(str::is_empty)
    {
        return Err(HostError::InvalidInput(
            "update manifest artifact_url must use https with a non-empty host and no credentials"
                .to_owned(),
        ));
    }
    let _expected_hash = decode_fixed_hex::<SHA256_BYTES>(&manifest.sha256_hex, "sha256_hex")?;
    let signature =
        decode_fixed_hex::<ED25519_SIG_BYTES>(&manifest.signature_hex, "signature_hex")?;
    let payload = canonical_manifest_payload(manifest);
    let verifier = UnparsedPublicKey::new(&ED25519, public_key_bytes);
    verifier.verify(&payload, &signature).map_err(|_| {
        HostError::Unauthorized("update manifest Ed25519 signature verification failed".to_owned())
    })
}

/// Verify that `bytes` match `expected_sha256_hex` using constant-time digest comparison.
pub fn verify_artifact_sha256(bytes: &[u8], expected_sha256_hex: &str) -> Result<(), HostError> {
    let expected = decode_fixed_hex::<SHA256_BYTES>(expected_sha256_hex, "sha256_hex")?;
    let actual = digest(&SHA256, bytes);
    let mut diff: u8 = 0;
    for (a, b) in actual.as_ref().iter().zip(expected.iter()) {
        diff |= a ^ b;
    }
    if std::hint::black_box(diff) != 0 {
        return Err(HostError::InvalidInput(
            "update artifact sha256 digest mismatch".to_owned(),
        ));
    }
    Ok(())
}

fn decode_fixed_hex<const N: usize>(input: &str, field_name: &str) -> Result<[u8; N], HostError> {
    let bytes = input.as_bytes();
    if bytes.len() != N * 2 {
        return Err(HostError::InvalidInput(format!(
            "update manifest {field_name} must be {} hex characters, got {}",
            N * 2,
            bytes.len()
        )));
    }
    let mut out = [0u8; N];
    for (i, dst) in out.iter_mut().enumerate() {
        let hi = decode_nibble(bytes[i * 2], field_name)?;
        let lo = decode_nibble(bytes[i * 2 + 1], field_name)?;
        *dst = (hi << 4) | lo;
    }
    Ok(out)
}

fn decode_nibble(b: u8, field_name: &str) -> Result<u8, HostError> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(HostError::InvalidInput(format!(
            "update manifest {field_name} contains non-hex character"
        ))),
    }
}

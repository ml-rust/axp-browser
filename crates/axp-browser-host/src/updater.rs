//! Signed Ed25519 update manifest verification and SHA-256 artifact checking.

use std::cmp::Ordering;

use ring::digest::{SHA256, digest};
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::error::HostError;

const MANIFEST_DOMAIN_PREFIX: &[u8] = b"axp-browser-update-manifest-v1\0";
const SHA256_BYTES: usize = 32;
const ED25519_SIG_BYTES: usize = 64;

/// Pinned Ed25519 release signing public keys as `(key_id, raw_key_bytes)` pairs.
///
/// Production builds populate this keyring for key rotation; empty by default until
/// official release signing keys are provisioned.
pub const RELEASE_PUBLIC_KEYS: &[(&str, [u8; 32])] = &[];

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
    /// Optional identifier selecting a signing key from a keyring during rotation.
    #[serde(default)]
    pub key_id: String,
}

/// Parsed semantic version (SemVer 2.0.0 core plus optional pre-release tag).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    /// Major version component.
    pub major: u64,
    /// Minor version component.
    pub minor: u64,
    /// Patch version component.
    pub patch: u64,
    /// Optional pre-release identifier (for example `alpha.1` or `rc.2`).
    pub pre: Option<String>,
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| compare_prerelease(self.pre.as_deref(), other.pre.as_deref()))
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Parse a SemVer 2.0.0 version string (with optional leading `v` and build metadata).
pub fn parse_semver(input: &str) -> Result<SemVer, HostError> {
    let trimmed = input.trim();
    let without_v = trimmed.strip_prefix('v').unwrap_or(trimmed);
    if without_v.is_empty() {
        return Err(HostError::InvalidInput("empty semver string".to_owned()));
    }
    let without_build = match without_v.split_once('+') {
        Some((before, build)) => {
            if build.is_empty() {
                return Err(HostError::InvalidInput(format!(
                    "semver build metadata is empty: {input}"
                )));
            }
            before
        }
        None => without_v,
    };
    let (core, pre) = match without_build.split_once('-') {
        Some((c, p)) => {
            validate_prerelease(p, input)?;
            (c, Some(p.to_owned()))
        }
        None => (without_build, None),
    };
    let mut parts = core.split('.');
    let major = parse_semver_num(parts.next(), input)?;
    let minor = parse_semver_num(parts.next(), input)?;
    let patch = parse_semver_num(parts.next(), input)?;
    if parts.next().is_some() {
        return Err(HostError::InvalidInput(format!(
            "semver has more than three core components: {input}"
        )));
    }
    Ok(SemVer {
        major,
        minor,
        patch,
        pre,
    })
}

/// Return whether `candidate` is allowed to replace `current`.
///
/// Rejects `candidate <= current` (returns `Ok(false)`) unless `allow_channel_switch` is `true`.
pub fn is_newer_version(
    candidate: &str,
    current: &str,
    allow_channel_switch: bool,
) -> Result<bool, HostError> {
    let cand = parse_semver(candidate)?;
    let cur = parse_semver(current)?;
    if cand > cur {
        return Ok(true);
    }
    Ok(allow_channel_switch)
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
    verify_manifest_inner(manifest, public_key_bytes, false)
}

/// Verify an [`UpdateManifest`] against a keyring of `(key_id, public_key_bytes)` entries.
///
/// When `manifest.key_id` is non-empty, only the exact matching key entry is accepted and
/// unknown `key_id` values are rejected. When `manifest.key_id` is empty, each key in `keys`
/// is tried in order.
pub fn verify_manifest_with_keyring(
    manifest: &UpdateManifest,
    keys: &[(&str, [u8; 32])],
) -> Result<(), HostError> {
    verify_keyring_inner(manifest, keys, false)
}

#[cfg(test)]
pub(crate) fn verify_manifest_with_keyring_allow_loopback(
    manifest: &UpdateManifest,
    keys: &[(&str, [u8; 32])],
) -> Result<(), HostError> {
    verify_keyring_inner(manifest, keys, true)
}

fn verify_keyring_inner(
    manifest: &UpdateManifest,
    keys: &[(&str, [u8; 32])],
    allow_loopback_http: bool,
) -> Result<(), HostError> {
    if keys.is_empty() {
        return Err(HostError::Unauthorized(
            "update manifest keyring is empty".to_owned(),
        ));
    }
    if !manifest.key_id.is_empty() {
        let Some((_, key_bytes)) = keys.iter().find(|(id, _)| *id == manifest.key_id) else {
            return Err(HostError::Unauthorized(format!(
                "unknown update signing key_id: {}",
                manifest.key_id
            )));
        };
        return verify_manifest_inner(manifest, key_bytes, allow_loopback_http);
    }
    let mut last_err = None;
    for (_, key_bytes) in keys {
        match verify_manifest_inner(manifest, key_bytes, allow_loopback_http) {
            Ok(()) => return Ok(()),
            Err(HostError::Unauthorized(msg)) => last_err = Some(HostError::Unauthorized(msg)),
            Err(other) => return Err(other),
        }
    }
    Err(last_err.unwrap_or_else(|| {
        HostError::Unauthorized("update manifest Ed25519 signature verification failed".to_owned())
    }))
}

fn verify_manifest_inner(
    manifest: &UpdateManifest,
    public_key_bytes: &[u8; 32],
    allow_loopback_http: bool,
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
    validate_update_url(&manifest.artifact_url, "artifact_url", allow_loopback_http)?;
    let _expected_hash = decode_fixed_hex::<SHA256_BYTES>(&manifest.sha256_hex, "sha256_hex")?;
    let signature =
        decode_fixed_hex::<ED25519_SIG_BYTES>(&manifest.signature_hex, "signature_hex")?;
    let payload = canonical_manifest_payload(manifest);
    let verifier = UnparsedPublicKey::new(&ED25519, public_key_bytes);
    verifier.verify(&payload, &signature).map_err(|_| {
        HostError::Unauthorized("update manifest Ed25519 signature verification failed".to_owned())
    })
}

pub(crate) fn validate_update_url(
    raw_url: &str,
    field_name: &str,
    allow_loopback_http: bool,
) -> Result<Url, HostError> {
    if raw_url.bytes().any(|b| b.is_ascii_control()) {
        return Err(HostError::InvalidInput(format!(
            "update manifest {field_name} contains ASCII control characters"
        )));
    }
    let parsed = Url::parse(raw_url).map_err(|err| {
        HostError::InvalidInput(format!("update manifest {field_name} is invalid: {err}"))
    })?;
    let scheme_ok = parsed.scheme() == "https"
        || (allow_loopback_http
            && parsed.scheme() == "http"
            && matches!(parsed.host_str(), Some("127.0.0.1") | Some("[::1]")));
    if !scheme_ok
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.host_str().is_none_or(str::is_empty)
    {
        return Err(HostError::InvalidInput(format!(
            "update manifest {field_name} must use https with a non-empty host and no credentials"
        )));
    }
    Ok(parsed)
}

/// Verify that `bytes` match `expected_sha256_hex` using constant-time digest comparison.
pub fn verify_artifact_sha256(bytes: &[u8], expected_sha256_hex: &str) -> Result<(), HostError> {
    let actual = digest(&SHA256, bytes);
    verify_digest_hex_constant_time(actual.as_ref(), expected_sha256_hex)
}

pub(crate) fn verify_digest_hex_constant_time(
    actual_digest: &[u8],
    expected_sha256_hex: &str,
) -> Result<(), HostError> {
    let expected = decode_fixed_hex::<SHA256_BYTES>(expected_sha256_hex, "sha256_hex")?;
    if actual_digest.len() != SHA256_BYTES {
        return Err(HostError::InvalidInput(
            "update artifact sha256 digest length mismatch".to_owned(),
        ));
    }
    let mut diff: u8 = 0;
    for (a, b) in actual_digest.iter().zip(expected.iter()) {
        diff |= a ^ b;
    }
    if std::hint::black_box(diff) != 0 {
        return Err(HostError::InvalidInput(
            "update artifact sha256 digest mismatch".to_owned(),
        ));
    }
    Ok(())
}

fn parse_semver_num(part: Option<&str>, full: &str) -> Result<u64, HostError> {
    let Some(s) = part else {
        return Err(HostError::InvalidInput(format!(
            "semver missing numeric component: {full}"
        )));
    };
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(HostError::InvalidInput(format!(
            "semver contains non-numeric core component: {full}"
        )));
    }
    s.parse::<u64>()
        .map_err(|_| HostError::InvalidInput(format!("semver numeric overflow: {full}")))
}

fn validate_prerelease(pre: &str, full: &str) -> Result<(), HostError> {
    if pre.is_empty() {
        return Err(HostError::InvalidInput(format!(
            "semver pre-release is empty: {full}"
        )));
    }
    for ident in pre.split('.') {
        if ident.is_empty()
            || !ident
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(HostError::InvalidInput(format!(
                "semver pre-release contains invalid identifier: {full}"
            )));
        }
    }
    Ok(())
}

fn compare_prerelease(a: Option<&str>, b: Option<&str>) -> Ordering {
    match (a, b) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(lhs), Some(rhs)) => {
            let mut l_iter = lhs.split('.');
            let mut r_iter = rhs.split('.');
            loop {
                match (l_iter.next(), r_iter.next()) {
                    (None, None) => return Ordering::Equal,
                    (None, Some(_)) => return Ordering::Less,
                    (Some(_), None) => return Ordering::Greater,
                    (Some(li), Some(ri)) => {
                        let ord = compare_pre_ident(li, ri);
                        if ord != Ordering::Equal {
                            return ord;
                        }
                    }
                }
            }
        }
    }
}

fn compare_pre_ident(lhs: &str, rhs: &str) -> Ordering {
    let l_num = lhs.bytes().all(|b| b.is_ascii_digit());
    let r_num = rhs.bytes().all(|b| b.is_ascii_digit());
    match (l_num, r_num) {
        (true, true) => match (lhs.parse::<u64>(), rhs.parse::<u64>()) {
            (Ok(ln), Ok(rn)) => ln.cmp(&rn),
            _ => lhs.cmp(rhs),
        },
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        (false, false) => lhs.cmp(rhs),
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::encode_hex;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    fn signed_manifest(seed: [u8; 32], key_id: &str, version: &str) -> (UpdateManifest, [u8; 32]) {
        let kp = Ed25519KeyPair::from_seed_unchecked(&seed).unwrap();
        let pub_key: [u8; 32] = kp.public_key().as_ref().try_into().unwrap();
        let mut manifest = UpdateManifest {
            version: version.to_owned(),
            channel: "stable".to_owned(),
            platform: "x86_64-unknown-linux-gnu".to_owned(),
            artifact_url: "https://updates.example.test/app-1.0.0.tar.gz".to_owned(),
            sha256_hex: encode_hex(digest(&SHA256, b"payload").as_ref()),
            published_at: "2026-12-22T00:00:00Z".to_owned(),
            signature_hex: String::new(),
            key_id: key_id.to_owned(),
        };
        let payload = canonical_manifest_payload(&manifest);
        manifest.signature_hex = encode_hex(kp.sign(&payload).as_ref());
        (manifest, pub_key)
    }

    #[test]
    fn semver_parsing_and_ordering() {
        let a = parse_semver("v1.2.3-alpha.1+build.9").unwrap();
        let b = parse_semver("1.2.3-alpha.2").unwrap();
        let c = parse_semver("1.2.3-beta").unwrap();
        let d = parse_semver("1.2.3").unwrap();
        let e = parse_semver("1.10.0").unwrap();
        assert!(a < b);
        assert!(b < c);
        assert!(c < d);
        assert!(d < e);
        assert_eq!(a.major, 1);
        assert_eq!(a.minor, 2);
        assert_eq!(a.patch, 3);
        assert_eq!(a.pre.as_deref(), Some("alpha.1"));
        assert!(parse_semver("1.2").is_err());
        assert!(parse_semver("1.2.3-").is_err());
        assert!(parse_semver("1.2.3+").is_err());
        assert!(parse_semver("1.2.x").is_err());
    }

    #[test]
    fn anti_rollback_blocks_older_and_equal_versions() {
        assert!(is_newer_version("0.2.0", "0.1.9", false).unwrap());
        assert!(is_newer_version("1.0.0", "1.0.0-rc.1", false).unwrap());
        assert!(!is_newer_version("0.1.9", "0.2.0", false).unwrap());
        assert!(!is_newer_version("0.2.0", "0.2.0", false).unwrap());
        assert!(is_newer_version("0.1.9", "0.2.0", true).unwrap());
        assert!(is_newer_version("0.2.0", "0.2.0", true).unwrap());
    }

    #[test]
    fn keyring_verifies_key_id_and_rejects_unknown_key() {
        let (m1, pk1) = signed_manifest([1u8; 32], "k1", "0.2.0");
        let (m2, pk2) = signed_manifest([2u8; 32], "k2", "0.2.0");
        let (m_legacy, _) = signed_manifest([2u8; 32], "", "0.2.0");
        let keyring = [("k1", pk1), ("k2", pk2)];

        assert!(verify_manifest_with_keyring(&m1, &keyring).is_ok());
        assert!(verify_manifest_with_keyring(&m2, &keyring).is_ok());
        assert!(verify_manifest_with_keyring(&m_legacy, &keyring).is_ok());

        let (m_unknown, _) = signed_manifest([3u8; 32], "k3", "0.2.0");
        assert!(matches!(
            verify_manifest_with_keyring(&m_unknown, &keyring),
            Err(HostError::Unauthorized(_))
        ));

        let mut wrong_id = m1;
        wrong_id.key_id = "k2".to_owned();
        assert!(matches!(
            verify_manifest_with_keyring(&wrong_id, &keyring),
            Err(HostError::Unauthorized(_))
        ));

        assert!(matches!(
            verify_manifest_with_keyring(&m_legacy, &[]),
            Err(HostError::Unauthorized(_))
        ));
    }
}

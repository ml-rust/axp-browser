//! Transfer size caps, `Content-Disposition` filename sanitization, and SHA-256 digests.

use sha2::{Digest, Sha256};

use crate::error::NetError;

/// Default maximum approved upload size (100 MiB).
pub const DEFAULT_MAX_UPLOAD_BYTES: u64 = 100 * 1024 * 1024;

/// Default maximum download size (256 MiB).
pub const DEFAULT_MAX_DOWNLOAD_BYTES: u64 = 256 * 1024 * 1024;

/// Maximum sanitized filename length in UTF-8 bytes.
pub const MAX_FILENAME_BYTES: usize = 255;

/// Transfer size caps enforced by the network broker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransferLimits {
    /// Maximum upload payload size in bytes.
    pub max_upload_bytes: u64,
    /// Maximum download payload size in bytes.
    pub max_download_bytes: u64,
}

impl Default for TransferLimits {
    fn default() -> Self {
        Self {
            max_upload_bytes: DEFAULT_MAX_UPLOAD_BYTES,
            max_download_bytes: DEFAULT_MAX_DOWNLOAD_BYTES,
        }
    }
}

impl TransferLimits {
    /// Check an upload byte count against `max_upload_bytes`.
    pub fn check_upload_size(&self, bytes: u64) -> Result<(), NetError> {
        if bytes > self.max_upload_bytes {
            return Err(NetError::TransferTooLarge {
                limit: self.max_upload_bytes,
                actual: bytes,
            });
        }
        Ok(())
    }

    /// Check a download byte count against `max_download_bytes`.
    pub fn check_download_size(&self, bytes: u64) -> Result<(), NetError> {
        if bytes > self.max_download_bytes {
            return Err(NetError::TransferTooLarge {
                limit: self.max_download_bytes,
                actual: bytes,
            });
        }
        Ok(())
    }
}

/// Sanitize an untrusted `Content-Disposition` filename.
///
/// Strips directory components (`/`, `\`), traversal segments (`..`), NUL and
/// control characters, and leading dots, then truncates safely to at most
/// `MAX_FILENAME_BYTES` UTF-8 bytes.
pub fn sanitize_filename(raw: &str) -> Result<String, NetError> {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = base
        .chars()
        .filter(|ch| !ch.is_control() && *ch != '\0')
        .collect();
    let without_traversal = cleaned.replace("..", "");
    let trimmed = without_traversal.trim().trim_start_matches('.');
    if trimmed.is_empty() {
        return Err(NetError::EmptyFilename);
    }

    let mut out = String::new();
    for ch in trimmed.chars() {
        if out.len() + ch.len_utf8() > MAX_FILENAME_BYTES {
            break;
        }
        out.push(ch);
    }
    if out.is_empty() {
        return Err(NetError::EmptyFilename);
    }
    Ok(out)
}

/// Compute the lowercase hex SHA-256 digest for `bytes`.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest_to_hex(&digest)
}

pub(crate) fn digest_to_hex(digest: &[u8]) -> String {
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let hi = HEX_CHARS[usize::from(byte >> 4)];
        let lo = HEX_CHARS[usize::from(byte & 0x0F)];
        hex.push(hi as char);
        hex.push(lo as char);
    }
    hex
}

const HEX_CHARS: &[u8; 16] = b"0123456789abcdef";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_strips_paths_dots_and_controls() -> Result<(), NetError> {
        assert_eq!(sanitize_filename("../../etc/passwd")?, "passwd");
        assert_eq!(
            sanitize_filename("C:\\temp\\..\\.hidden.step\0")?,
            "hidden.step"
        );
        assert_eq!(sanitize_filename("..."), Err(NetError::EmptyFilename));
        Ok(())
    }

    #[test]
    fn sha256_hex_matches_known_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}

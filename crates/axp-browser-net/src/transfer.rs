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
/// control characters, leading dots, and trailing dots/spaces. Prefixes Windows
/// reserved device names (`CON`, `PRN`, `AUX`, `NUL`, `COM1`..`COM9`,
/// `LPT1`..`LPT9`, case-insensitive stem before the first `.`) with `_`, then
/// truncates safely to at most `MAX_FILENAME_BYTES` UTF-8 bytes.
pub fn sanitize_filename(raw: &str) -> Result<String, NetError> {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = base
        .chars()
        .filter(|ch| !ch.is_control() && *ch != '\0')
        .collect();
    let without_traversal = cleaned.replace("..", "");
    let trimmed = without_traversal
        .trim()
        .trim_start_matches('.')
        .trim_end_matches(['.', ' ']);
    if trimmed.is_empty() {
        return Err(NetError::EmptyFilename);
    }

    let mut out = String::new();
    if is_windows_reserved_name(trimmed) {
        out.push('_');
    }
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

fn is_windows_reserved_name(name: &str) -> bool {
    const RESERVED: [&str; 22] = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    let stem = name
        .split('.')
        .next()
        .map_or(name, |s| s.trim_end_matches(' '));
    RESERVED.iter().any(|name| stem.eq_ignore_ascii_case(name))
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
        assert_eq!(sanitize_filename("... . "), Err(NetError::EmptyFilename));
        assert_eq!(sanitize_filename("file.txt... ")?, "file.txt");
        Ok(())
    }

    #[test]
    fn sanitize_prefixes_windows_reserved_names() -> Result<(), NetError> {
        assert_eq!(sanitize_filename("CON.txt")?, "_CON.txt");
        assert_eq!(sanitize_filename("CON .txt")?, "_CON .txt");
        assert_eq!(sanitize_filename("nul")?, "_nul");
        assert_eq!(sanitize_filename("COM1")?, "_COM1");
        assert_eq!(sanitize_filename("lpt9.tar.gz")?, "_lpt9.tar.gz");
        assert_eq!(sanitize_filename("aux.")?, "_aux");
        assert_eq!(sanitize_filename("console.txt")?, "console.txt");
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

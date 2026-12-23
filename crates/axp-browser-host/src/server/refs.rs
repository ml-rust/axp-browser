//! `OpaqueRef` hex helpers, surface token minting, and profile ID validation.

use axp_browser_proto::{OPAQUE_REF_BYTES, OpaqueRef};
use zeroize::Zeroize;

use crate::error::HostError;

const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";
const SURFACE_TOKEN_BYTES: usize = 32;

/// Validate a browser profile identifier (`[a-z0-9_-]{1,64}`).
pub fn validate_profile_id(profile: &str) -> Result<(), HostError> {
    if profile.is_empty() || profile.len() > 64 {
        return Err(HostError::InvalidParams(format!(
            "invalid profile id `{profile}`: must be 1..=64 bytes matching [a-z0-9_-]"
        )));
    }
    if !profile
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
    {
        return Err(HostError::InvalidParams(format!(
            "invalid profile id `{profile}`: must contain only ASCII lowercase letters, digits, '_', or '-'"
        )));
    }
    Ok(())
}

/// Mint a fresh 32-byte CSPRNG visual surface token encoded as lowercase hex.
pub fn mint_surface_token() -> Result<String, HostError> {
    let mut raw = [0u8; SURFACE_TOKEN_BYTES];
    if let Err(err) = getrandom::fill(&mut raw) {
        raw.zeroize();
        return Err(HostError::Entropy(err.to_string()));
    }
    let hex = encode_hex(&raw);
    raw.zeroize();
    Ok(hex)
}

/// Encode raw bytes as a lowercase hexadecimal string.
#[must_use]
pub fn encode_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(char::from(HEX_DIGITS[usize::from(byte >> 4)]));
        out.push(char::from(HEX_DIGITS[usize::from(byte & 0x0f)]));
    }
    out
}

/// Decode a 128-character hexadecimal string into an unverified [`OpaqueRef`].
pub fn decode_hex_opaque_ref(hex: &str) -> Result<OpaqueRef, HostError> {
    let expected_len = OPAQUE_REF_BYTES * 2;
    let bytes = hex.as_bytes();
    if bytes.len() != expected_len {
        return Err(HostError::InvalidParams(format!(
            "opaque_ref must be {expected_len} hex characters, got {}",
            bytes.len()
        )));
    }
    let mut decoded = [0u8; OPAQUE_REF_BYTES];
    for (idx, chunk) in bytes.as_chunks::<2>().0.iter().enumerate() {
        let hi = decode_nibble(chunk[0])?;
        let lo = decode_nibble(chunk[1])?;
        decoded[idx] = (hi << 4) | lo;
    }
    OpaqueRef::from_slice(&decoded).map_err(|err| HostError::Protocol(err.to_string()))
}

fn decode_nibble(byte: u8) -> Result<u8, HostError> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err(HostError::InvalidParams(
            "opaque_ref contains non-hex character".to_owned(),
        )),
    }
}

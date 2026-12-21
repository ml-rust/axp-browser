//! Pure-Rust RFC 3174 SHA-1, RFC 4648 base64, and CSPRNG key helpers for RFC 6455.

use crate::error::NetError;

const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const BASE64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Compute the RFC 3174 SHA-1 digest of `input`.
#[must_use]
pub fn sha1(input: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];

    let bit_len = (input.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(input.len() + 72);
    padded.extend_from_slice(input);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let (chunks, _) = padded.as_chunks::<64>();
    for chunk in chunks {
        let mut w = [0u32; 80];
        for (i, word) in w.iter_mut().enumerate().take(16) {
            let offset = i * 4;
            *word = u32::from_be_bytes([
                chunk[offset],
                chunk[offset + 1],
                chunk[offset + 2],
                chunk[offset + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }

        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, &word) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDCu32),
                _ => (b ^ c ^ d, 0xCA62_C1D6u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }

    let mut out = [0u8; 20];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..(i + 1) * 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// Encode `input` as standard RFC 4648 base64 with `=` padding.
#[must_use]
pub fn base64_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);

        out.push(BASE64_ALPHABET[usize::from(b0 >> 2)] as char);
        out.push(BASE64_ALPHABET[usize::from(((b0 & 0x03) << 4) | (b1 >> 4))] as char);
        if chunk.len() > 1 {
            out.push(BASE64_ALPHABET[usize::from(((b1 & 0x0F) << 2) | (b2 >> 6))] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(BASE64_ALPHABET[usize::from(b2 & 0x3F)] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Decode standard RFC 4648 base64 with `=` padding, rejecting invalid characters,
/// non-multiple-of-4 lengths, misplaced `=`, or non-canonical trailing bits.
pub fn base64_decode(input: &str) -> Result<Vec<u8>, NetError> {
    if input.is_empty() {
        return Ok(Vec::new());
    }
    let bytes = input.as_bytes();
    if !bytes.len().is_multiple_of(4) {
        return Err(NetError::InvalidBase64 {
            reason: "length must be a multiple of 4".to_owned(),
        });
    }
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3);
    let num_chunks = bytes.len() / 4;
    for (idx, chunk) in bytes.as_chunks::<4>().0.iter().enumerate() {
        let is_last = idx + 1 == num_chunks;
        let pad = match (chunk[2] == b'=', chunk[3] == b'=') {
            (false, false) => 0,
            (false, true) if is_last => 1,
            (true, true) if is_last => 2,
            _ => {
                return Err(NetError::InvalidBase64 {
                    reason: "invalid padding".to_owned(),
                });
            }
        };
        let a = decode_b64_char(chunk[0])?;
        let b = decode_b64_char(chunk[1])?;
        let c = if pad >= 2 {
            0
        } else {
            decode_b64_char(chunk[2])?
        };
        let d = if pad >= 1 {
            0
        } else {
            decode_b64_char(chunk[3])?
        };
        if pad == 2 && (b & 0x0F) != 0 {
            return Err(NetError::InvalidBase64 {
                reason: "non-canonical padding".to_owned(),
            });
        }
        if pad == 1 && (c & 0x03) != 0 {
            return Err(NetError::InvalidBase64 {
                reason: "non-canonical padding".to_owned(),
            });
        }
        out.push((a << 2) | (b >> 4));
        if pad < 2 {
            out.push(((b & 0x0F) << 4) | (c >> 2));
        }
        if pad == 0 {
            out.push(((c & 0x03) << 6) | d);
        }
    }
    Ok(out)
}

fn decode_b64_char(byte: u8) -> Result<u8, NetError> {
    match byte {
        b'A'..=b'Z' => Ok(byte - b'A'),
        b'a'..=b'z' => Ok(byte - b'a' + 26),
        b'0'..=b'9' => Ok(byte - b'0' + 52),
        b'+' => Ok(62),
        b'/' => Ok(63),
        _ => Err(NetError::InvalidBase64 {
            reason: format!("invalid character 0x{byte:02x}"),
        }),
    }
}

/// Compute the RFC 6455 `Sec-WebSocket-Accept` header value from `client_key`.
#[must_use]
pub fn compute_accept_key(client_key: &str) -> String {
    let mut combined = String::with_capacity(client_key.len() + WS_GUID.len());
    combined.push_str(client_key.trim());
    combined.push_str(WS_GUID);
    base64_encode(&sha1(combined.as_bytes()))
}

/// Generate a random 16-byte base64-encoded `Sec-WebSocket-Key`.
pub fn generate_client_key() -> Result<String, NetError> {
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce).map_err(|err| NetError::Http(format!("CSPRNG failed: {err}")))?;
    Ok(base64_encode(&nonce))
}

/// Generate a random 4-byte RFC 6455 client masking key.
pub fn generate_mask_key() -> Result<[u8; 4], NetError> {
    let mut key = [0u8; 4];
    getrandom::fill(&mut key).map_err(|err| NetError::Http(format!("CSPRNG failed: {err}")))?;
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_rfc6455_section_1_3_accept_key_vector() {
        assert_eq!(
            compute_accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[test]
    fn random_keys_are_generated_with_expected_lengths() -> Result<(), NetError> {
        let key = generate_client_key()?;
        assert_eq!(key.len(), 24);
        assert_eq!(generate_mask_key()?.len(), 4);
        Ok(())
    }

    #[test]
    fn base64_decode_round_trips_and_rejects_invalid_inputs() -> Result<(), NetError> {
        assert_eq!(base64_decode("")?, Vec::<u8>::new());
        for sample in [
            b"".as_slice(),
            b"a".as_slice(),
            b"ab".as_slice(),
            b"abc".as_slice(),
            &[0x00, 0xFF, 0x80, 0x7F, 0x18, 0x89, 0x50, 0x4E],
        ] {
            let encoded = base64_encode(sample);
            assert_eq!(base64_decode(&encoded)?, sample);
        }
        assert!(base64_decode("abc").is_err());
        assert!(base64_decode("ab!d").is_err());
        assert!(base64_decode("a=cd").is_err());
        assert!(base64_decode("AB==").is_err());
        assert!(base64_decode("AAB=").is_err());
        Ok(())
    }
}

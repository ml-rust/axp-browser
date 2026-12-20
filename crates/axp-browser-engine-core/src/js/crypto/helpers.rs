//! Shared algorithm enums, buffer conversion, key usage flags, and base64url helpers.

use boa_engine::object::builtins::{AlignedVec, JsArray, JsArrayBuffer, JsTypedArray};
use boa_engine::{Context, JsNativeError, JsResult, JsValue, js_string};
use ring::{digest, hkdf, hmac, pbkdf2};

use crate::js::web_apis::make_dom_exception_error;

pub(super) const USAGE_SIGN: u8 = 1 << 0;
pub(super) const USAGE_VERIFY: u8 = 1 << 1;
pub(super) const USAGE_ENCRYPT: u8 = 1 << 2;
pub(super) const USAGE_DECRYPT: u8 = 1 << 3;
pub(super) const USAGE_DERIVE_BITS: u8 = 1 << 4;
pub(super) const USAGE_DERIVE_KEY: u8 = 1 << 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HashAlg {
    Sha256,
    Sha384,
    Sha512,
}

impl HashAlg {
    pub(super) fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_uppercase().as_str() {
            "SHA-256" => Some(Self::Sha256),
            "SHA-384" => Some(Self::Sha384),
            "SHA-512" => Some(Self::Sha512),
            _ => None,
        }
    }

    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Sha256 => "SHA-256",
            Self::Sha384 => "SHA-384",
            Self::Sha512 => "SHA-512",
        }
    }

    pub(super) fn jwk_hmac_alg(self) -> &'static str {
        match self {
            Self::Sha256 => "HS256",
            Self::Sha384 => "HS384",
            Self::Sha512 => "HS512",
        }
    }

    pub(super) fn digest_alg(self) -> &'static digest::Algorithm {
        match self {
            Self::Sha256 => &digest::SHA256,
            Self::Sha384 => &digest::SHA384,
            Self::Sha512 => &digest::SHA512,
        }
    }

    pub(super) fn hmac_alg(self) -> hmac::Algorithm {
        match self {
            Self::Sha256 => hmac::HMAC_SHA256,
            Self::Sha384 => hmac::HMAC_SHA384,
            Self::Sha512 => hmac::HMAC_SHA512,
        }
    }

    pub(super) fn hkdf_alg(self) -> hkdf::Algorithm {
        match self {
            Self::Sha256 => hkdf::HKDF_SHA256,
            Self::Sha384 => hkdf::HKDF_SHA384,
            Self::Sha512 => hkdf::HKDF_SHA512,
        }
    }

    pub(super) fn pbkdf2_alg(self) -> pbkdf2::Algorithm {
        match self {
            Self::Sha256 => pbkdf2::PBKDF2_HMAC_SHA256,
            Self::Sha384 => pbkdf2::PBKDF2_HMAC_SHA384,
            Self::Sha512 => pbkdf2::PBKDF2_HMAC_SHA512,
        }
    }
}

pub(super) fn read_algorithm_name(val: &JsValue, context: &mut Context) -> JsResult<String> {
    if let Some(obj) = val.as_object() {
        return Ok(obj
            .get(js_string!("name"), context)?
            .to_string(context)?
            .to_std_string_escaped());
    }
    Ok(val.to_string(context)?.to_std_string_escaped())
}

pub(super) fn parse_hash_algorithm(val: &JsValue, context: &mut Context) -> JsResult<HashAlg> {
    let name = read_algorithm_name(val, context)?;
    HashAlg::from_name(&name).ok_or_else(|| {
        make_dom_exception_error(
            context,
            &format!("unsupported digest algorithm `{name}`"),
            "NotSupportedError",
        )
    })
}

pub(super) fn extract_buffer_bytes(val: &JsValue, context: &mut Context) -> JsResult<Vec<u8>> {
    let Some(obj) = val.as_object() else {
        return Err(JsNativeError::typ()
            .with_message("expected ArrayBuffer or TypedArray")
            .into());
    };
    if let Ok(ab) = JsArrayBuffer::from_object(obj.clone()) {
        let data = ab
            .data()
            .ok_or_else(|| JsNativeError::typ().with_message("ArrayBuffer is detached"))?;
        return Ok(data.to_vec());
    }
    let typed = JsTypedArray::from_object(obj)?;
    let byte_length = typed.byte_length(context)?;
    let byte_offset = typed.byte_offset(context)?;
    let buf_val = typed.buffer(context)?;
    let buf_obj = buf_val
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("TypedArray buffer missing"))?;
    let ab = JsArrayBuffer::from_object(buf_obj)?;
    let data = ab
        .data()
        .ok_or_else(|| JsNativeError::typ().with_message("ArrayBuffer is detached"))?;
    let end = byte_offset
        .checked_add(byte_length)
        .ok_or_else(|| JsNativeError::range().with_message("TypedArray bounds overflow"))?;
    let slice = data
        .get(byte_offset..end)
        .ok_or_else(|| JsNativeError::range().with_message("TypedArray out of buffer bounds"))?;
    Ok(slice.to_vec())
}

pub(super) fn bytes_to_array_buffer(
    bytes: &[u8],
    context: &mut Context,
) -> JsResult<JsArrayBuffer> {
    let aligned = AlignedVec::from_iter(0, bytes.iter().copied());
    JsArrayBuffer::from_byte_block(aligned, context)
}

pub(super) fn parse_key_usages(
    val: &JsValue,
    context: &mut Context,
) -> JsResult<(u8, Vec<String>)> {
    let Some(obj) = val.as_object() else {
        return Err(make_dom_exception_error(
            context,
            "keyUsages must be an array",
            "SyntaxError",
        ));
    };
    let arr = JsArray::from_object(obj).map_err(|_| {
        make_dom_exception_error(context, "keyUsages must be an array", "SyntaxError")
    })?;
    let len = arr.length(context)?;
    let mut mask = 0u8;
    let mut out = Vec::new();
    for idx in 0..len {
        let usage = arr
            .get(idx, context)?
            .to_string(context)?
            .to_std_string_escaped();
        let bit = match usage.as_str() {
            "sign" => USAGE_SIGN,
            "verify" => USAGE_VERIFY,
            "encrypt" => USAGE_ENCRYPT,
            "decrypt" => USAGE_DECRYPT,
            "deriveBits" => USAGE_DERIVE_BITS,
            "deriveKey" => USAGE_DERIVE_KEY,
            other => {
                return Err(make_dom_exception_error(
                    context,
                    &format!("unsupported key usage `{other}`"),
                    "SyntaxError",
                ));
            }
        };
        if mask & bit == 0 {
            mask |= bit;
            out.push(usage);
        }
    }
    if out.is_empty() {
        return Err(make_dom_exception_error(
            context,
            "keyUsages must not be empty",
            "SyntaxError",
        ));
    }
    Ok((mask, out))
}

const B64URL_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Encode raw bytes as unpadded RFC 4648 base64url.
pub(super) fn base64url_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let mut i = 0;
    while i < input.len() {
        let b0 = u32::from(input[i]);
        let b1 = input.get(i + 1).copied().map(u32::from);
        let b2 = input.get(i + 2).copied().map(u32::from);
        let triple = (b0 << 16) | (b1.unwrap_or(0) << 8) | b2.unwrap_or(0);
        out.push(B64URL_ALPHABET[((triple >> 18) & 0x3f) as usize] as char);
        out.push(B64URL_ALPHABET[((triple >> 12) & 0x3f) as usize] as char);
        if b1.is_some() {
            out.push(B64URL_ALPHABET[((triple >> 6) & 0x3f) as usize] as char);
        }
        if b2.is_some() {
            out.push(B64URL_ALPHABET[(triple & 0x3f) as usize] as char);
        }
        i += 3;
    }
    out
}

/// Decode unpadded or padded RFC 4648 base64url into raw bytes.
pub(super) fn base64url_decode(input: &str) -> Option<Vec<u8>> {
    let trimmed = input.trim().trim_end_matches('=');
    let mut buf = 0u32;
    let mut bits = 0u32;
    let mut out = Vec::with_capacity((trimmed.len() * 3) / 4);
    for byte in trimmed.bytes() {
        let val = match byte {
            b'A'..=b'Z' => u32::from(byte - b'A'),
            b'a'..=b'z' => u32::from(byte - b'a') + 26,
            b'0'..=b'9' => u32::from(byte - b'0') + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            _ => return None,
        };
        buf = (buf << 6) | val;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }
    if bits >= 6 {
        return None;
    }
    Some(out)
}

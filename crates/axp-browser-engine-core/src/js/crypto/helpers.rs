//! Shared algorithm enums, buffer conversion, key usage flags, and base64url helpers for `ecmar`.

use ecmar::heap::{CellRef, HeapObject, JsArrayBuffer};
use ecmar::{EcmaResult, Handle, JsValue, Vm};
use ring::{digest, hkdf, hmac, pbkdf2};

use crate::js::ecmar_rt::{dom_exception, get_prop, range_error, type_error};

pub(super) const USAGE_SIGN: u8 = 1 << 0;
pub(super) const USAGE_VERIFY: u8 = 1 << 1;
pub(super) const USAGE_ENCRYPT: u8 = 1 << 2;
pub(super) const USAGE_DECRYPT: u8 = 1 << 3;
pub(super) const USAGE_DERIVE_BITS: u8 = 1 << 4;
pub(super) const USAGE_DERIVE_KEY: u8 = 1 << 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HashAlg {
    Sha1,
    Sha256,
    Sha384,
    Sha512,
}

impl HashAlg {
    pub(super) fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_uppercase().as_str() {
            "SHA-1" => Some(Self::Sha1),
            "SHA-256" => Some(Self::Sha256),
            "SHA-384" => Some(Self::Sha384),
            "SHA-512" => Some(Self::Sha512),
            _ => None,
        }
    }

    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Sha1 => "SHA-1",
            Self::Sha256 => "SHA-256",
            Self::Sha384 => "SHA-384",
            Self::Sha512 => "SHA-512",
        }
    }

    pub(super) fn jwk_hmac_alg(self) -> &'static str {
        match self {
            Self::Sha1 => "HS1",
            Self::Sha256 => "HS256",
            Self::Sha384 => "HS384",
            Self::Sha512 => "HS512",
        }
    }

    pub(super) fn digest_alg(self) -> &'static digest::Algorithm {
        match self {
            Self::Sha1 => &digest::SHA1_FOR_LEGACY_USE_ONLY,
            Self::Sha256 => &digest::SHA256,
            Self::Sha384 => &digest::SHA384,
            Self::Sha512 => &digest::SHA512,
        }
    }

    pub(super) fn hmac_alg(self) -> hmac::Algorithm {
        match self {
            Self::Sha1 => hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY,
            Self::Sha256 => hmac::HMAC_SHA256,
            Self::Sha384 => hmac::HMAC_SHA384,
            Self::Sha512 => hmac::HMAC_SHA512,
        }
    }

    pub(super) fn hkdf_alg(self) -> hkdf::Algorithm {
        match self {
            Self::Sha1 => hkdf::HKDF_SHA1_FOR_LEGACY_USE_ONLY,
            Self::Sha256 => hkdf::HKDF_SHA256,
            Self::Sha384 => hkdf::HKDF_SHA384,
            Self::Sha512 => hkdf::HKDF_SHA512,
        }
    }

    pub(super) fn pbkdf2_alg(self) -> pbkdf2::Algorithm {
        match self {
            Self::Sha1 => pbkdf2::PBKDF2_HMAC_SHA1,
            Self::Sha256 => pbkdf2::PBKDF2_HMAC_SHA256,
            Self::Sha384 => pbkdf2::PBKDF2_HMAC_SHA384,
            Self::Sha512 => pbkdf2::PBKDF2_HMAC_SHA512,
        }
    }
}

pub(super) fn read_algorithm_name(vm: &mut Vm, val: JsValue) -> EcmaResult<String> {
    if let Some(obj) = val.as_handle()
        && obj.kind() == ecmar::HeapKind::Object
    {
        let name = get_prop(vm, obj, "name")?;
        return Ok(vm.format_value(name));
    }
    Ok(vm.format_value(val))
}

pub(super) fn parse_hash_algorithm(vm: &mut Vm, val: JsValue) -> EcmaResult<HashAlg> {
    let name = read_algorithm_name(vm, val)?;
    HashAlg::from_name(&name).ok_or_else(|| {
        dom_exception(
            "NotSupportedError",
            &format!("unsupported digest algorithm `{name}`"),
        )
    })
}

pub(super) fn extract_buffer_bytes(vm: &Vm, val: JsValue) -> EcmaResult<Vec<u8>> {
    let handle = val
        .as_handle()
        .ok_or_else(|| type_error("expected ArrayBuffer or TypedArray"))?;
    match vm.heap.cell(handle) {
        Some(CellRef::ArrayBuffer(ab)) => Ok(ab.data.clone()),
        Some(CellRef::TypedArray(ta)) => {
            let byte_len = ta.length.saturating_mul(ta.kind.byte_width());
            let data = vm
                .heap
                .buffer_bytes(ta.buffer)
                .ok_or_else(|| type_error("ArrayBuffer is detached"))?;
            let end = ta
                .byte_offset
                .checked_add(byte_len)
                .ok_or_else(|| range_error("TypedArray bounds overflow"))?;
            let slice = data
                .get(ta.byte_offset..end)
                .ok_or_else(|| range_error("TypedArray out of buffer bounds"))?;
            Ok(slice.to_vec())
        }
        _ => Err(type_error("expected ArrayBuffer or TypedArray")),
    }
}

pub(super) fn bytes_to_array_buffer(vm: &mut Vm, bytes: &[u8]) -> EcmaResult<Handle> {
    vm.heap
        .alloc(HeapObject::ArrayBuffer(Box::new(JsArrayBuffer {
            data: bytes.to_vec(),
            max_byte_length: None,
            detached: false,
            immutable: false,
            dirty: false,
            on_before_read: None,
        })))
}

pub(super) fn parse_key_usages(vm: &mut Vm, val: JsValue) -> EcmaResult<(u8, Vec<String>)> {
    let Some(obj) = val.as_handle() else {
        return Err(dom_exception("SyntaxError", "keyUsages must be an array"));
    };
    if vm.heap.array(obj).is_none() {
        return Err(dom_exception("SyntaxError", "keyUsages must be an array"));
    }
    let len_val = get_prop(vm, obj, "length")?;
    let len = vm.to_number(len_val).max(0.0) as usize;
    let mut mask = 0u8;
    let mut out = Vec::new();
    for idx in 0..len {
        let item = get_prop(vm, obj, &idx.to_string())?;
        let usage = vm.format_value(item);
        let bit = match usage.as_str() {
            "sign" => USAGE_SIGN,
            "verify" => USAGE_VERIFY,
            "encrypt" => USAGE_ENCRYPT,
            "decrypt" => USAGE_DECRYPT,
            "deriveBits" => USAGE_DERIVE_BITS,
            "deriveKey" => USAGE_DERIVE_KEY,
            other => {
                return Err(dom_exception(
                    "SyntaxError",
                    &format!("unsupported key usage `{other}`"),
                ));
            }
        };
        if mask & bit == 0 {
            mask |= bit;
            out.push(usage);
        }
    }
    if out.is_empty() {
        return Err(dom_exception("SyntaxError", "keyUsages must not be empty"));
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

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};

    #[test]
    fn subtle_digest_supports_lowercase_sha1() {
        let mut dom = parse_html_chunked(r#"<!doctype html><body><div id="out"></div></body>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var data = new TextEncoder().encode("abc");
                crypto.subtle.digest("sha-1", data).then(function(buf) {
                    var hex = Array.from(new Uint8Array(buf))
                        .map(function(b) { return b.toString(16).padStart(2, "0"); })
                        .join("");
                    document.getElementById("out").textContent = hex;
                });
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval sha-1 digest");
        let out = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out.slot_index),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
    }
}

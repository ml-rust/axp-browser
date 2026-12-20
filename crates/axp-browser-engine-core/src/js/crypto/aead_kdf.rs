//! AES-GCM (128/256-bit), HKDF, and PBKDF2 implementations backed by `ring 0.17`.

use std::num::NonZeroU32;

use boa_engine::{Context, JsObject, JsResult, js_string};
use ring::{aead, hkdf, pbkdf2};

use crate::js::crypto::helpers::{extract_buffer_bytes, parse_hash_algorithm};
use crate::js::web_apis::make_dom_exception_error;

const AES_GCM_NONCE_LEN: usize = 12;
const MAX_PBKDF2_ITERATIONS: u32 = 1_000_000;
const MAX_DERIVE_BYTES: usize = 16_384;

pub(super) fn aes_gcm_algorithm(
    key_len: usize,
    context: &mut Context,
) -> JsResult<&'static aead::Algorithm> {
    match key_len {
        16 => Ok(&aead::AES_128_GCM),
        32 => Ok(&aead::AES_256_GCM),
        24 => Err(make_dom_exception_error(
            context,
            "AES-192-GCM is not supported",
            "NotSupportedError",
        )),
        _ => Err(make_dom_exception_error(
            context,
            "AES-GCM key length must be 128 or 256 bits",
            "DataError",
        )),
    }
}

pub(super) fn aes_gcm_encrypt(
    raw_key: &[u8],
    alg_obj: &JsObject,
    plaintext: &[u8],
    context: &mut Context,
) -> JsResult<Vec<u8>> {
    let alg = aes_gcm_algorithm(raw_key.len(), context)?;
    let (nonce_bytes, aad_bytes) = read_aes_gcm_params(alg_obj, context)?;
    let unbound = aead::UnboundKey::new(alg, raw_key).map_err(|_| {
        make_dom_exception_error(context, "invalid AES-GCM key material", "DataError")
    })?;
    let key = aead::LessSafeKey::new(unbound);
    let nonce = aead::Nonce::assume_unique_for_key(nonce_bytes);
    let mut in_out = plaintext.to_vec();
    key.seal_in_place_append_tag(nonce, aead::Aad::from(aad_bytes.as_slice()), &mut in_out)
        .map_err(|_| {
            make_dom_exception_error(context, "AES-GCM encryption failed", "OperationError")
        })?;
    Ok(in_out)
}

pub(super) fn aes_gcm_decrypt(
    raw_key: &[u8],
    alg_obj: &JsObject,
    ciphertext: &[u8],
    context: &mut Context,
) -> JsResult<Vec<u8>> {
    let alg = aes_gcm_algorithm(raw_key.len(), context)?;
    let (nonce_bytes, aad_bytes) = read_aes_gcm_params(alg_obj, context)?;
    let unbound = aead::UnboundKey::new(alg, raw_key).map_err(|_| {
        make_dom_exception_error(context, "invalid AES-GCM key material", "DataError")
    })?;
    let key = aead::LessSafeKey::new(unbound);
    let nonce = aead::Nonce::assume_unique_for_key(nonce_bytes);
    let mut in_out = ciphertext.to_vec();
    let plain = key
        .open_in_place(nonce, aead::Aad::from(aad_bytes.as_slice()), &mut in_out)
        .map_err(|_| {
            make_dom_exception_error(
                context,
                "AES-GCM decryption authentication failed",
                "OperationError",
            )
        })?;
    Ok(plain.to_vec())
}

fn read_aes_gcm_params(alg_obj: &JsObject, context: &mut Context) -> JsResult<([u8; 12], Vec<u8>)> {
    let iv_val = alg_obj.get(js_string!("iv"), context)?;
    let iv = extract_buffer_bytes(&iv_val, context)?;
    let nonce_bytes: [u8; AES_GCM_NONCE_LEN] = iv.try_into().map_err(|_| {
        make_dom_exception_error(
            context,
            "AES-GCM iv must be exactly 12 bytes",
            "NotSupportedError",
        )
    })?;
    let aad_val = alg_obj.get(js_string!("additionalData"), context)?;
    let aad = if aad_val.is_undefined() || aad_val.is_null() {
        Vec::new()
    } else {
        extract_buffer_bytes(&aad_val, context)?
    };
    Ok((nonce_bytes, aad))
}

struct ExactLen(usize);

impl hkdf::KeyType for ExactLen {
    fn len(&self) -> usize {
        self.0
    }
}

pub(super) fn hkdf_derive_bytes(
    ikm: &[u8],
    alg_obj: &JsObject,
    length_bits: usize,
    context: &mut Context,
) -> JsResult<Vec<u8>> {
    let byte_len = checked_derive_byte_len(length_bits, context)?;
    let hash_val = alg_obj.get(js_string!("hash"), context)?;
    let hash = parse_hash_algorithm(&hash_val, context)?;
    let salt_val = alg_obj.get(js_string!("salt"), context)?;
    let salt_bytes = if salt_val.is_undefined() || salt_val.is_null() {
        Vec::new()
    } else {
        extract_buffer_bytes(&salt_val, context)?
    };
    let info_val = alg_obj.get(js_string!("info"), context)?;
    let info_bytes = if info_val.is_undefined() || info_val.is_null() {
        Vec::new()
    } else {
        extract_buffer_bytes(&info_val, context)?
    };
    let salt = hkdf::Salt::new(hash.hkdf_alg(), &salt_bytes);
    let prk = salt.extract(ikm);
    let info_slice = [info_bytes.as_slice()];
    let okm = prk
        .expand(&info_slice, ExactLen(byte_len))
        .map_err(|_| make_dom_exception_error(context, "HKDF expand failed", "OperationError"))?;
    let mut out = vec![0u8; byte_len];
    okm.fill(&mut out)
        .map_err(|_| make_dom_exception_error(context, "HKDF fill failed", "OperationError"))?;
    Ok(out)
}

pub(super) fn pbkdf2_derive_bytes(
    password: &[u8],
    alg_obj: &JsObject,
    length_bits: usize,
    context: &mut Context,
) -> JsResult<Vec<u8>> {
    let byte_len = checked_derive_byte_len(length_bits, context)?;
    let hash_val = alg_obj.get(js_string!("hash"), context)?;
    let hash = parse_hash_algorithm(&hash_val, context)?;
    let salt_val = alg_obj.get(js_string!("salt"), context)?;
    let salt = extract_buffer_bytes(&salt_val, context)?;
    let iter_num = alg_obj
        .get(js_string!("iterations"), context)?
        .to_number(context)?;
    if !iter_num.is_finite() || iter_num < 1.0 {
        return Err(make_dom_exception_error(
            context,
            "PBKDF2 iterations must be >= 1",
            "DataError",
        ));
    }
    let iter_u32 = iter_num as u32;
    if iter_u32 > MAX_PBKDF2_ITERATIONS {
        return Err(make_dom_exception_error(
            context,
            "PBKDF2 iterations exceeds safety cap",
            "NotSupportedError",
        ));
    }
    let Some(iterations) = NonZeroU32::new(iter_u32) else {
        return Err(make_dom_exception_error(
            context,
            "PBKDF2 iterations must be >= 1",
            "DataError",
        ));
    };
    let mut out = vec![0u8; byte_len];
    pbkdf2::derive(hash.pbkdf2_alg(), iterations, &salt, password, &mut out);
    Ok(out)
}

fn checked_derive_byte_len(length_bits: usize, context: &mut Context) -> JsResult<usize> {
    if length_bits == 0 || !length_bits.is_multiple_of(8) {
        return Err(make_dom_exception_error(
            context,
            "deriveBits length must be a positive multiple of 8",
            "OperationError",
        ));
    }
    let bytes = length_bits / 8;
    if bytes > MAX_DERIVE_BYTES {
        return Err(make_dom_exception_error(
            context,
            "deriveBits length exceeds maximum allowed size",
            "OperationError",
        ));
    }
    Ok(bytes)
}

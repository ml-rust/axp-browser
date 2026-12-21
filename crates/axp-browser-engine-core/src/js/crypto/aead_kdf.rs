//! AES-GCM (128/256-bit), HKDF, and PBKDF2 implementations backed by `ring 0.17`.

use std::num::NonZeroU32;

use ecmar::{EcmaResult, Handle, Vm};
use ring::{aead, hkdf, pbkdf2};

use crate::js::crypto::helpers::{extract_buffer_bytes, parse_hash_algorithm};
use crate::js::ecmar_rt::{dom_exception, get_prop};

const AES_GCM_NONCE_LEN: usize = 12;
const MAX_PBKDF2_ITERATIONS: u32 = 1_000_000;
const MAX_DERIVE_BYTES: usize = 16_384;

pub(super) fn aes_gcm_algorithm(key_len: usize) -> EcmaResult<&'static aead::Algorithm> {
    match key_len {
        16 => Ok(&aead::AES_128_GCM),
        32 => Ok(&aead::AES_256_GCM),
        24 => Err(dom_exception(
            "NotSupportedError",
            "AES-192-GCM is not supported",
        )),
        _ => Err(dom_exception(
            "DataError",
            "AES-GCM key length must be 128 or 256 bits",
        )),
    }
}

pub(super) fn aes_gcm_encrypt(
    vm: &mut Vm,
    raw_key: &[u8],
    alg_obj: Handle,
    plaintext: &[u8],
) -> EcmaResult<Vec<u8>> {
    let alg = aes_gcm_algorithm(raw_key.len())?;
    let (nonce_bytes, aad_bytes) = read_aes_gcm_params(vm, alg_obj)?;
    let unbound = aead::UnboundKey::new(alg, raw_key)
        .map_err(|_| dom_exception("DataError", "invalid AES-GCM key material"))?;
    let key = aead::LessSafeKey::new(unbound);
    let nonce = aead::Nonce::assume_unique_for_key(nonce_bytes);
    let mut in_out = plaintext.to_vec();
    key.seal_in_place_append_tag(nonce, aead::Aad::from(aad_bytes.as_slice()), &mut in_out)
        .map_err(|_| dom_exception("OperationError", "AES-GCM encryption failed"))?;
    Ok(in_out)
}

pub(super) fn aes_gcm_decrypt(
    vm: &mut Vm,
    raw_key: &[u8],
    alg_obj: Handle,
    ciphertext: &[u8],
) -> EcmaResult<Vec<u8>> {
    let alg = aes_gcm_algorithm(raw_key.len())?;
    let (nonce_bytes, aad_bytes) = read_aes_gcm_params(vm, alg_obj)?;
    let unbound = aead::UnboundKey::new(alg, raw_key)
        .map_err(|_| dom_exception("DataError", "invalid AES-GCM key material"))?;
    let key = aead::LessSafeKey::new(unbound);
    let nonce = aead::Nonce::assume_unique_for_key(nonce_bytes);
    let mut in_out = ciphertext.to_vec();
    let plain = key
        .open_in_place(nonce, aead::Aad::from(aad_bytes.as_slice()), &mut in_out)
        .map_err(|_| dom_exception("OperationError", "AES-GCM decryption authentication failed"))?;
    Ok(plain.to_vec())
}

fn read_aes_gcm_params(vm: &mut Vm, alg_obj: Handle) -> EcmaResult<([u8; 12], Vec<u8>)> {
    let iv_val = get_prop(vm, alg_obj, "iv")?;
    let iv = extract_buffer_bytes(vm, iv_val)?;
    let nonce_bytes: [u8; AES_GCM_NONCE_LEN] = iv
        .try_into()
        .map_err(|_| dom_exception("NotSupportedError", "AES-GCM iv must be exactly 12 bytes"))?;
    let aad_val = get_prop(vm, alg_obj, "additionalData")?;
    let aad = if aad_val.is_nullish() {
        Vec::new()
    } else {
        extract_buffer_bytes(vm, aad_val)?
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
    vm: &mut Vm,
    ikm: &[u8],
    alg_obj: Handle,
    length_bits: usize,
) -> EcmaResult<Vec<u8>> {
    let byte_len = checked_derive_byte_len(length_bits)?;
    let hash_val = get_prop(vm, alg_obj, "hash")?;
    let hash = parse_hash_algorithm(vm, hash_val)?;
    let salt_val = get_prop(vm, alg_obj, "salt")?;
    let salt_bytes = if salt_val.is_nullish() {
        Vec::new()
    } else {
        extract_buffer_bytes(vm, salt_val)?
    };
    let info_val = get_prop(vm, alg_obj, "info")?;
    let info_bytes = if info_val.is_nullish() {
        Vec::new()
    } else {
        extract_buffer_bytes(vm, info_val)?
    };
    let salt = hkdf::Salt::new(hash.hkdf_alg(), &salt_bytes);
    let prk = salt.extract(ikm);
    let info_slice = [info_bytes.as_slice()];
    let okm = prk
        .expand(&info_slice, ExactLen(byte_len))
        .map_err(|_| dom_exception("OperationError", "HKDF expand failed"))?;
    let mut out = vec![0u8; byte_len];
    okm.fill(&mut out)
        .map_err(|_| dom_exception("OperationError", "HKDF fill failed"))?;
    Ok(out)
}

pub(super) fn pbkdf2_derive_bytes(
    vm: &mut Vm,
    password: &[u8],
    alg_obj: Handle,
    length_bits: usize,
) -> EcmaResult<Vec<u8>> {
    let byte_len = checked_derive_byte_len(length_bits)?;
    let hash_val = get_prop(vm, alg_obj, "hash")?;
    let hash = parse_hash_algorithm(vm, hash_val)?;
    let salt_val = get_prop(vm, alg_obj, "salt")?;
    let salt = extract_buffer_bytes(vm, salt_val)?;
    let iter_val = get_prop(vm, alg_obj, "iterations")?;
    let iter_num = vm.to_number(iter_val);
    if !iter_num.is_finite() || iter_num < 1.0 {
        return Err(dom_exception("DataError", "PBKDF2 iterations must be >= 1"));
    }
    let iter_u32 = iter_num as u32;
    if iter_u32 > MAX_PBKDF2_ITERATIONS {
        return Err(dom_exception(
            "NotSupportedError",
            "PBKDF2 iterations exceeds safety cap",
        ));
    }
    let Some(iterations) = NonZeroU32::new(iter_u32) else {
        return Err(dom_exception("DataError", "PBKDF2 iterations must be >= 1"));
    };
    let mut out = vec![0u8; byte_len];
    pbkdf2::derive(hash.pbkdf2_alg(), iterations, &salt, password, &mut out);
    Ok(out)
}

fn checked_derive_byte_len(length_bits: usize) -> EcmaResult<usize> {
    if length_bits == 0 || !length_bits.is_multiple_of(8) {
        return Err(dom_exception(
            "OperationError",
            "deriveBits length must be a positive multiple of 8",
        ));
    }
    let bytes = length_bits / 8;
    if bytes > MAX_DERIVE_BYTES {
        return Err(dom_exception(
            "OperationError",
            "deriveBits length exceeds maximum allowed size",
        ));
    }
    Ok(bytes)
}

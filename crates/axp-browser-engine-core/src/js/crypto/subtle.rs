//! `crypto` and `crypto.subtle` installation, `CryptoKey` metadata, and operation dispatch for `ecmar`.

use std::any::Any;

use ecmar::heap::{HeapObject, TypedArrayKind};
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};
use ring::{digest, hmac};

use crate::js::crypto::aead_kdf::{
    aes_gcm_algorithm, aes_gcm_decrypt, aes_gcm_encrypt, hkdf_derive_bytes, pbkdf2_derive_bytes,
};
use crate::js::crypto::ecdsa::{generate_p256_keypair, sign_p256, verify_p256};
use crate::js::crypto::helpers::{
    HashAlg, USAGE_DECRYPT, USAGE_DERIVE_BITS, USAGE_DERIVE_KEY, USAGE_ENCRYPT, USAGE_SIGN,
    USAGE_VERIFY, bytes_to_array_buffer, extract_buffer_bytes, parse_hash_algorithm,
    parse_key_usages, read_algorithm_name,
};
use crate::js::crypto::jwk::{export_jwk_key, import_jwk_key, parse_aes_gcm_key_length};
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, arg_bool, arg_f64, arg_str, define_method,
    define_readonly_prop, dom_exception, get_prop, install_host_data_object, js_bool, js_num,
    js_str, make_dom_exception_obj, make_rejected_promise, make_resolved_promise, range_error,
    set_prop, type_error,
};

const MAX_RANDOM_VALUES_BYTES: usize = 65_536;

#[derive(Clone)]
pub(super) enum CryptoKeyKind {
    Hmac {
        hash: HashAlg,
        raw: Vec<u8>,
    },
    AesGcm {
        raw: Vec<u8>,
    },
    Hkdf {
        raw: Vec<u8>,
    },
    Pbkdf2 {
        raw: Vec<u8>,
    },
    EcdsaPublic {
        pub_raw: Vec<u8>,
    },
    EcdsaPrivate {
        pkcs8: Option<Vec<u8>>,
        d: Option<Vec<u8>>,
        pub_raw: Vec<u8>,
    },
}

#[derive(Clone)]
struct CryptoKeyData {
    kind: CryptoKeyKind,
    extractable: bool,
    usages: u8,
    usage_names: Vec<String>,
}

impl HostData for CryptoKeyData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// Install `crypto` (including `crypto.subtle`) on both `window` and the global object.
pub(crate) fn install_crypto_api(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let subtle_obj = alloc_object(vm)?;
    define_method(vm, subtle_obj, "digest", Box::new(subtle_digest))?;
    define_method(vm, subtle_obj, "importKey", Box::new(subtle_import_key))?;
    define_method(vm, subtle_obj, "exportKey", Box::new(subtle_export_key))?;
    define_method(vm, subtle_obj, "generateKey", Box::new(subtle_generate_key))?;
    define_method(vm, subtle_obj, "encrypt", Box::new(subtle_encrypt))?;
    define_method(vm, subtle_obj, "decrypt", Box::new(subtle_decrypt))?;
    define_method(vm, subtle_obj, "sign", Box::new(subtle_sign))?;
    define_method(vm, subtle_obj, "verify", Box::new(subtle_verify))?;
    define_method(vm, subtle_obj, "deriveBits", Box::new(subtle_derive_bits))?;
    define_method(vm, subtle_obj, "deriveKey", Box::new(subtle_derive_key))?;

    let crypto_obj = alloc_object(vm)?;
    define_method(
        vm,
        crypto_obj,
        "getRandomValues",
        Box::new(crypto_get_random_values),
    )?;
    define_method(vm, crypto_obj, "randomUUID", Box::new(crypto_random_uuid))?;
    define_readonly_prop(vm, crypto_obj, "subtle", JsValue::from_handle(subtle_obj))?;

    let crypto_val = JsValue::from_handle(crypto_obj);
    set_prop(vm, window, "crypto", crypto_val)?;
    vm.set_global("crypto", crypto_val);
    Ok(())
}

fn crypto_get_random_values(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target_val = arg(args, 0);
    let Some(handle) = target_val.as_handle() else {
        return Err(dom_exception(
            "TypeMismatchError",
            "getRandomValues requires an integer TypedArray",
        ));
    };
    let (buffer, byte_offset, byte_len) = match vm.heap.get(handle) {
        Some(HeapObject::TypedArray(ta)) => {
            if matches!(
                ta.kind,
                TypedArrayKind::Float16 | TypedArrayKind::Float32 | TypedArrayKind::Float64
            ) {
                return Err(dom_exception(
                    "TypeMismatchError",
                    "getRandomValues does not support floating-point TypedArrays",
                ));
            }
            (
                ta.buffer,
                ta.byte_offset,
                ta.length.saturating_mul(ta.kind.byte_width()),
            )
        }
        _ => {
            return Err(dom_exception(
                "TypeMismatchError",
                "getRandomValues requires an integer TypedArray",
            ));
        }
    };
    if byte_len > MAX_RANDOM_VALUES_BYTES {
        return Err(dom_exception(
            "QuotaExceededError",
            "getRandomValues byteLength exceeds 65536 bytes",
        ));
    }
    let data = vm
        .heap
        .buffer_bytes_mut(buffer)
        .ok_or_else(|| type_error("ArrayBuffer is detached"))?;
    let end = byte_offset
        .checked_add(byte_len)
        .ok_or_else(|| range_error("TypedArray bounds overflow"))?;
    let slice = data
        .get_mut(byte_offset..end)
        .ok_or_else(|| range_error("TypedArray out of buffer bounds"))?;
    getrandom::fill(slice).map_err(|err| type_error(&format!("CSPRNG failed: {err}")))?;
    Ok(target_val)
}

fn crypto_random_uuid(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|err| type_error(&format!("CSPRNG failed: {err}")))?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let uuid = format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15],
    );
    js_str(vm, &uuid)
}

fn resolve_promise_or_reject(vm: &mut Vm, res: EcmaResult<JsValue>) -> EcmaResult<JsValue> {
    match res {
        Ok(val) => make_resolved_promise(vm, val),
        Err(err) => {
            let text = err.to_string();
            let reason = if let Some((name, msg)) = text.split_once(": ")
                && name.ends_with("Error")
                && !name.contains(' ')
            {
                make_dom_exception_obj(vm, name, msg)?
            } else {
                js_str(vm, &text)?
            };
            make_rejected_promise(vm, reason)
        }
    }
}

fn subtle_digest(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let res = (|| {
        let alg = parse_hash_algorithm(vm, arg(args, 0))?;
        let data = extract_buffer_bytes(vm, arg(args, 1))?;
        let sum = digest::digest(alg.digest_alg(), &data);
        let buf = bytes_to_array_buffer(vm, sum.as_ref())?;
        Ok(JsValue::from_handle(buf))
    })();
    resolve_promise_or_reject(vm, res)
}

fn subtle_import_key(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let res = (|| {
        let format = arg_str(vm, args, 0);
        let alg_val = arg(args, 2);
        let extractable = arg_bool(vm, args, 3);
        let (usages, usage_names) = parse_key_usages(vm, arg(args, 4))?;
        let kind = if format.eq_ignore_ascii_case("jwk") {
            import_jwk_key(vm, arg(args, 1), alg_val)?
        } else if format.eq_ignore_ascii_case("raw") {
            import_raw_key(vm, arg(args, 1), alg_val)?
        } else {
            return Err(dom_exception(
                "NotSupportedError",
                &format!("unsupported importKey format `{format}`"),
            ));
        };
        let key = build_key_object(vm, kind, extractable, usages, usage_names)?;
        Ok(JsValue::from_handle(key))
    })();
    resolve_promise_or_reject(vm, res)
}

fn import_raw_key(vm: &mut Vm, data_val: JsValue, alg_val: JsValue) -> EcmaResult<CryptoKeyKind> {
    let key_bytes = extract_buffer_bytes(vm, data_val)?;
    let alg_name = read_algorithm_name(vm, alg_val)?;
    match alg_name.to_ascii_uppercase().as_str() {
        "HMAC" => {
            if key_bytes.is_empty() {
                return Err(dom_exception("DataError", "HMAC keyData must not be empty"));
            }
            let alg_obj = alg_val
                .as_handle()
                .ok_or_else(|| dom_exception("SyntaxError", "HMAC algorithm must be an object"))?;
            let hash_val = get_prop(vm, alg_obj, "hash")?;
            let hash = parse_hash_algorithm(vm, hash_val)?;
            Ok(CryptoKeyKind::Hmac {
                hash,
                raw: key_bytes,
            })
        }
        "AES-GCM" => {
            let _ = aes_gcm_algorithm(key_bytes.len())?;
            Ok(CryptoKeyKind::AesGcm { raw: key_bytes })
        }
        "HKDF" => Ok(CryptoKeyKind::Hkdf { raw: key_bytes }),
        "PBKDF2" => Ok(CryptoKeyKind::Pbkdf2 { raw: key_bytes }),
        other => Err(dom_exception(
            "NotSupportedError",
            &format!("unsupported importKey algorithm `{other}`"),
        )),
    }
}

fn subtle_export_key(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let res = (|| {
        let format = arg_str(vm, args, 0);
        let key_data = extract_key(vm, arg(args, 1))?;
        if !key_data.extractable {
            return Err(dom_exception(
                "InvalidAccessError",
                "CryptoKey is not extractable",
            ));
        }
        if format.eq_ignore_ascii_case("jwk") {
            let jwk = export_jwk_key(
                vm,
                &key_data.kind,
                key_data.extractable,
                &key_data.usage_names,
            )?;
            return Ok(JsValue::from_handle(jwk));
        }
        if format.eq_ignore_ascii_case("raw") {
            let bytes = match &key_data.kind {
                CryptoKeyKind::Hmac { raw, .. } | CryptoKeyKind::AesGcm { raw } => raw.as_slice(),
                CryptoKeyKind::EcdsaPublic { pub_raw } => pub_raw.as_slice(),
                _ => {
                    return Err(dom_exception(
                        "NotSupportedError",
                        "raw export not supported for this key type",
                    ));
                }
            };
            let buf = bytes_to_array_buffer(vm, bytes)?;
            return Ok(JsValue::from_handle(buf));
        }
        Err(dom_exception(
            "NotSupportedError",
            &format!("unsupported exportKey format `{format}`"),
        ))
    })();
    resolve_promise_or_reject(vm, res)
}

fn subtle_generate_key(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let res = (|| {
        let alg_val = arg(args, 0);
        let alg_name = read_algorithm_name(vm, alg_val)?;
        let extractable = arg_bool(vm, args, 1);
        let (usages, usage_names) = parse_key_usages(vm, arg(args, 2))?;
        match alg_name.to_ascii_uppercase().as_str() {
            "AES-GCM" => {
                let len = parse_aes_gcm_key_length(vm, alg_val)?;
                let mut raw = vec![0u8; len];
                getrandom::fill(&mut raw)
                    .map_err(|e| type_error(&format!("CSPRNG failed: {e}")))?;
                let key = build_key_object(
                    vm,
                    CryptoKeyKind::AesGcm { raw },
                    extractable,
                    usages,
                    usage_names,
                )?;
                Ok(JsValue::from_handle(key))
            }
            "ECDSA" => {
                let alg_obj = alg_val.as_handle().ok_or_else(|| {
                    dom_exception("SyntaxError", "ECDSA algorithm must be an object")
                })?;
                let curve_val = get_prop(vm, alg_obj, "namedCurve")?;
                let curve = vm.format_value(curve_val);
                if curve != "P-256" {
                    return Err(dom_exception(
                        "NotSupportedError",
                        &format!("unsupported ECDSA namedCurve `{curve}`"),
                    ));
                }
                let (pkcs8, pub_raw, d_raw) = generate_p256_keypair()?;
                let priv_key = build_key_object(
                    vm,
                    CryptoKeyKind::EcdsaPrivate {
                        pkcs8: Some(pkcs8),
                        d: d_raw,
                        pub_raw: pub_raw.clone(),
                    },
                    extractable,
                    usages & USAGE_SIGN,
                    usage_names
                        .iter()
                        .filter(|u| u.as_str() == "sign")
                        .cloned()
                        .collect(),
                )?;
                let pub_key = build_key_object(
                    vm,
                    CryptoKeyKind::EcdsaPublic { pub_raw },
                    true,
                    usages & USAGE_VERIFY,
                    usage_names
                        .iter()
                        .filter(|u| u.as_str() == "verify")
                        .cloned()
                        .collect(),
                )?;
                let pair = alloc_object(vm)?;
                set_prop(vm, pair, "publicKey", JsValue::from_handle(pub_key))?;
                set_prop(vm, pair, "privateKey", JsValue::from_handle(priv_key))?;
                Ok(JsValue::from_handle(pair))
            }
            other => Err(dom_exception(
                "NotSupportedError",
                &format!("unsupported generateKey algorithm `{other}`"),
            )),
        }
    })();
    resolve_promise_or_reject(vm, res)
}

fn subtle_encrypt(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let res = (|| {
        let alg_val = arg(args, 0);
        let alg_name = read_algorithm_name(vm, alg_val)?;
        if !alg_name.eq_ignore_ascii_case("AES-GCM") {
            return Err(dom_exception(
                "NotSupportedError",
                &format!("unsupported encrypt algorithm `{alg_name}`"),
            ));
        }
        let key_data = extract_key(vm, arg(args, 1))?;
        require_usage(&key_data, USAGE_ENCRYPT, "encrypt")?;
        let CryptoKeyKind::AesGcm { raw } = &key_data.kind else {
            return Err(dom_exception(
                "InvalidAccessError",
                "key algorithm does not match AES-GCM",
            ));
        };
        let alg_obj = alg_val
            .as_handle()
            .ok_or_else(|| dom_exception("SyntaxError", "AES-GCM params must be an object"))?;
        let plaintext = extract_buffer_bytes(vm, arg(args, 2))?;
        let ct = aes_gcm_encrypt(vm, raw, alg_obj, &plaintext)?;
        let buf = bytes_to_array_buffer(vm, &ct)?;
        Ok(JsValue::from_handle(buf))
    })();
    resolve_promise_or_reject(vm, res)
}

fn subtle_decrypt(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let res = (|| {
        let alg_val = arg(args, 0);
        let alg_name = read_algorithm_name(vm, alg_val)?;
        if !alg_name.eq_ignore_ascii_case("AES-GCM") {
            return Err(dom_exception(
                "NotSupportedError",
                &format!("unsupported decrypt algorithm `{alg_name}`"),
            ));
        }
        let key_data = extract_key(vm, arg(args, 1))?;
        require_usage(&key_data, USAGE_DECRYPT, "decrypt")?;
        let CryptoKeyKind::AesGcm { raw } = &key_data.kind else {
            return Err(dom_exception(
                "InvalidAccessError",
                "key algorithm does not match AES-GCM",
            ));
        };
        let alg_obj = alg_val
            .as_handle()
            .ok_or_else(|| dom_exception("SyntaxError", "AES-GCM params must be an object"))?;
        let ciphertext = extract_buffer_bytes(vm, arg(args, 2))?;
        let pt = aes_gcm_decrypt(vm, raw, alg_obj, &ciphertext)?;
        let buf = bytes_to_array_buffer(vm, &pt)?;
        Ok(JsValue::from_handle(buf))
    })();
    resolve_promise_or_reject(vm, res)
}

fn subtle_sign(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let res = (|| {
        let alg_name = read_algorithm_name(vm, arg(args, 0))?;
        let key_data = extract_key(vm, arg(args, 1))?;
        require_usage(&key_data, USAGE_SIGN, "sign")?;
        let data = extract_buffer_bytes(vm, arg(args, 2))?;
        let sig = match (alg_name.to_ascii_uppercase().as_str(), &key_data.kind) {
            ("HMAC", CryptoKeyKind::Hmac { hash, raw }) => {
                let key = hmac::Key::new(hash.hmac_alg(), raw);
                hmac::sign(&key, &data).as_ref().to_vec()
            }
            ("ECDSA", CryptoKeyKind::EcdsaPrivate { pkcs8, d, pub_raw }) => {
                sign_p256(pkcs8.as_deref(), d.as_deref(), pub_raw, &data)?
            }
            ("HMAC" | "ECDSA", _) => {
                return Err(dom_exception(
                    "InvalidAccessError",
                    "CryptoKey algorithm does not match sign algorithm",
                ));
            }
            (other, _) => {
                return Err(dom_exception(
                    "NotSupportedError",
                    &format!("unsupported sign algorithm `{other}`"),
                ));
            }
        };
        let buf = bytes_to_array_buffer(vm, &sig)?;
        Ok(JsValue::from_handle(buf))
    })();
    resolve_promise_or_reject(vm, res)
}

fn subtle_verify(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let res = (|| {
        let alg_name = read_algorithm_name(vm, arg(args, 0))?;
        let key_data = extract_key(vm, arg(args, 1))?;
        require_usage(&key_data, USAGE_VERIFY, "verify")?;
        let sig = extract_buffer_bytes(vm, arg(args, 2))?;
        let data = extract_buffer_bytes(vm, arg(args, 3))?;
        let ok = match (alg_name.to_ascii_uppercase().as_str(), &key_data.kind) {
            ("HMAC", CryptoKeyKind::Hmac { hash, raw }) => {
                let key = hmac::Key::new(hash.hmac_alg(), raw);
                hmac::verify(&key, &data, &sig).is_ok()
            }
            ("ECDSA", CryptoKeyKind::EcdsaPublic { pub_raw }) => verify_p256(pub_raw, &sig, &data),
            ("HMAC" | "ECDSA", _) => {
                return Err(dom_exception(
                    "InvalidAccessError",
                    "CryptoKey algorithm does not match verify algorithm",
                ));
            }
            (other, _) => {
                return Err(dom_exception(
                    "NotSupportedError",
                    &format!("unsupported verify algorithm `{other}`"),
                ));
            }
        };
        Ok(js_bool(ok))
    })();
    resolve_promise_or_reject(vm, res)
}

fn subtle_derive_bits(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let res = (|| {
        let alg_val = arg(args, 0);
        let key_data = extract_key(vm, arg(args, 1))?;
        require_usage(&key_data, USAGE_DERIVE_BITS, "deriveBits")?;
        let len_num = arg_f64(vm, args, 2).unwrap_or(f64::NAN);
        if !len_num.is_finite() || len_num < 0.0 {
            return Err(dom_exception(
                "OperationError",
                "deriveBits length must be a non-negative number",
            ));
        }
        let derived = derive_raw_bytes(vm, alg_val, &key_data, len_num as usize)?;
        let buf = bytes_to_array_buffer(vm, &derived)?;
        Ok(JsValue::from_handle(buf))
    })();
    resolve_promise_or_reject(vm, res)
}

fn subtle_derive_key(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let res = (|| {
        let alg_val = arg(args, 0);
        let base_key = extract_key(vm, arg(args, 1))?;
        require_usage(&base_key, USAGE_DERIVE_KEY, "deriveKey")?;
        let derived_alg_val = arg(args, 2);
        let derived_name = read_algorithm_name(vm, derived_alg_val)?;
        let extractable = arg_bool(vm, args, 3);
        let (usages, usage_names) = parse_key_usages(vm, arg(args, 4))?;
        let kind = match derived_name.to_ascii_uppercase().as_str() {
            "AES-GCM" => {
                let bytes = parse_aes_gcm_key_length(vm, derived_alg_val)?;
                let raw = derive_raw_bytes(vm, alg_val, &base_key, bytes * 8)?;
                CryptoKeyKind::AesGcm { raw }
            }
            "HMAC" => {
                let alg_obj = derived_alg_val.as_handle().ok_or_else(|| {
                    dom_exception("SyntaxError", "HMAC algorithm must be an object")
                })?;
                let hash_val = get_prop(vm, alg_obj, "hash")?;
                let hash = parse_hash_algorithm(vm, hash_val)?;
                let raw = derive_raw_bytes(vm, alg_val, &base_key, 256)?;
                CryptoKeyKind::Hmac { hash, raw }
            }
            other => {
                return Err(dom_exception(
                    "NotSupportedError",
                    &format!("unsupported deriveKey target algorithm `{other}`"),
                ));
            }
        };
        let key = build_key_object(vm, kind, extractable, usages, usage_names)?;
        Ok(JsValue::from_handle(key))
    })();
    resolve_promise_or_reject(vm, res)
}

fn derive_raw_bytes(
    vm: &mut Vm,
    alg_val: JsValue,
    key_data: &CryptoKeyData,
    length_bits: usize,
) -> EcmaResult<Vec<u8>> {
    let alg_name = read_algorithm_name(vm, alg_val)?;
    let alg_obj = alg_val
        .as_handle()
        .ok_or_else(|| dom_exception("SyntaxError", "KDF algorithm must be an object"))?;
    match (alg_name.to_ascii_uppercase().as_str(), &key_data.kind) {
        ("HKDF", CryptoKeyKind::Hkdf { raw }) => hkdf_derive_bytes(vm, raw, alg_obj, length_bits),
        ("PBKDF2", CryptoKeyKind::Pbkdf2 { raw }) => {
            pbkdf2_derive_bytes(vm, raw, alg_obj, length_bits)
        }
        ("HKDF" | "PBKDF2", _) => Err(dom_exception(
            "InvalidAccessError",
            "CryptoKey algorithm does not match KDF algorithm",
        )),
        (other, _) => Err(dom_exception(
            "NotSupportedError",
            &format!("unsupported key derivation algorithm `{other}`"),
        )),
    }
}

fn extract_key(vm: &Vm, val: JsValue) -> EcmaResult<CryptoKeyData> {
    val.as_handle()
        .and_then(|h| vm.host_data::<CryptoKeyData>(h).cloned())
        .ok_or_else(|| dom_exception("InvalidAccessError", "invalid CryptoKey"))
}

fn require_usage(key: &CryptoKeyData, bit: u8, label: &str) -> EcmaResult<()> {
    if key.usages & bit == 0 {
        return Err(dom_exception(
            "InvalidAccessError",
            &format!("CryptoKey does not support {label} usage"),
        ));
    }
    Ok(())
}

fn build_key_object(
    vm: &mut Vm,
    kind: CryptoKeyKind,
    extractable: bool,
    usages: u8,
    usage_names: Vec<String>,
) -> EcmaResult<Handle> {
    let key_type = match &kind {
        CryptoKeyKind::EcdsaPublic { .. } => "public",
        CryptoKeyKind::EcdsaPrivate { .. } => "private",
        _ => "secret",
    };
    let alg_meta = alloc_object(vm)?;
    match &kind {
        CryptoKeyKind::Hmac { hash, .. } => {
            let hash_obj = alloc_object(vm)?;
            let h_name = js_str(vm, hash.as_str())?;
            define_readonly_prop(vm, hash_obj, "name", h_name)?;
            let name = js_str(vm, "HMAC")?;
            define_readonly_prop(vm, alg_meta, "name", name)?;
            define_readonly_prop(vm, alg_meta, "hash", JsValue::from_handle(hash_obj))?;
        }
        CryptoKeyKind::AesGcm { raw } => {
            let name = js_str(vm, "AES-GCM")?;
            define_readonly_prop(vm, alg_meta, "name", name)?;
            define_readonly_prop(vm, alg_meta, "length", js_num((raw.len() * 8) as f64))?;
        }
        CryptoKeyKind::Hkdf { .. } => {
            let name = js_str(vm, "HKDF")?;
            define_readonly_prop(vm, alg_meta, "name", name)?;
        }
        CryptoKeyKind::Pbkdf2 { .. } => {
            let name = js_str(vm, "PBKDF2")?;
            define_readonly_prop(vm, alg_meta, "name", name)?;
        }
        CryptoKeyKind::EcdsaPublic { .. } | CryptoKeyKind::EcdsaPrivate { .. } => {
            let name = js_str(vm, "ECDSA")?;
            let curve = js_str(vm, "P-256")?;
            define_readonly_prop(vm, alg_meta, "name", name)?;
            define_readonly_prop(vm, alg_meta, "namedCurve", curve)?;
        }
    }
    let mut usage_vals = Vec::with_capacity(usage_names.len());
    for u in &usage_names {
        usage_vals.push(js_str(vm, u)?);
    }
    let usages_arr = alloc_array(vm, usage_vals)?;
    let obj = install_host_data_object(
        vm,
        vm.object_proto(),
        CryptoKeyData {
            kind,
            extractable,
            usages,
            usage_names,
        },
    )?;
    let type_js = js_str(vm, key_type)?;
    define_readonly_prop(vm, obj, "type", type_js)?;
    define_readonly_prop(vm, obj, "extractable", js_bool(extractable))?;
    define_readonly_prop(vm, obj, "algorithm", JsValue::from_handle(alg_meta))?;
    define_readonly_prop(vm, obj, "usages", JsValue::from_handle(usages_arr))?;
    Ok(obj)
}

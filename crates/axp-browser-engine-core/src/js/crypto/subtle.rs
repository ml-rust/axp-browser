//! `crypto` and `crypto.subtle` installation, `CryptoKey` metadata, and operation dispatch.

use boa_engine::object::ObjectInitializer;
use boa_engine::object::builtins::{
    JsArray, JsArrayBuffer, JsFloat32Array, JsFloat64Array, JsPromise, JsTypedArray,
};
use boa_engine::property::Attribute;
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsString, JsValue,
    NativeFunction, Trace, js_string,
};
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
use crate::js::web_apis::make_dom_exception_error;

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

#[derive(Clone, Trace, Finalize, JsData)]
struct CryptoKeyData {
    #[unsafe_ignore_trace]
    kind: CryptoKeyKind,
    #[unsafe_ignore_trace]
    extractable: bool,
    #[unsafe_ignore_trace]
    usages: u8,
    #[unsafe_ignore_trace]
    usage_names: Vec<String>,
}

/// Install `crypto` (including `crypto.subtle`) on both `window` and the global object.
pub(crate) fn install_crypto_api(context: &mut Context, window_obj: &JsObject) -> JsResult<()> {
    let subtle_obj = ObjectInitializer::new(context)
        .function(
            NativeFunction::from_fn_ptr(subtle_digest),
            js_string!("digest"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(subtle_import_key),
            js_string!("importKey"),
            5,
        )
        .function(
            NativeFunction::from_fn_ptr(subtle_export_key),
            js_string!("exportKey"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(subtle_generate_key),
            js_string!("generateKey"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(subtle_encrypt),
            js_string!("encrypt"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(subtle_decrypt),
            js_string!("decrypt"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(subtle_sign),
            js_string!("sign"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(subtle_verify),
            js_string!("verify"),
            4,
        )
        .function(
            NativeFunction::from_fn_ptr(subtle_derive_bits),
            js_string!("deriveBits"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(subtle_derive_key),
            js_string!("deriveKey"),
            5,
        )
        .build();

    let crypto_obj = ObjectInitializer::new(context)
        .function(
            NativeFunction::from_fn_ptr(crypto_get_random_values),
            js_string!("getRandomValues"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(crypto_random_uuid),
            js_string!("randomUUID"),
            0,
        )
        .property(
            js_string!("subtle"),
            subtle_obj,
            Attribute::READONLY | Attribute::ENUMERABLE | Attribute::CONFIGURABLE,
        )
        .build();

    window_obj.set(js_string!("crypto"), crypto_obj.clone(), false, context)?;
    context.register_global_property(js_string!("crypto"), crypto_obj, Attribute::all())?;
    Ok(())
}

fn crypto_get_random_values(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let target_val = args.get_or_undefined(0).clone();
    let Some(obj) = target_val.as_object() else {
        return Err(make_dom_exception_error(
            context,
            "getRandomValues requires an integer TypedArray",
            "TypeMismatchError",
        ));
    };
    if JsFloat32Array::from_object(obj.clone()).is_ok()
        || JsFloat64Array::from_object(obj.clone()).is_ok()
    {
        return Err(make_dom_exception_error(
            context,
            "getRandomValues does not support floating-point TypedArrays",
            "TypeMismatchError",
        ));
    }
    let typed = JsTypedArray::from_object(obj).map_err(|_| {
        make_dom_exception_error(
            context,
            "getRandomValues requires an integer TypedArray",
            "TypeMismatchError",
        )
    })?;
    let byte_length = typed.byte_length(context)?;
    if byte_length > MAX_RANDOM_VALUES_BYTES {
        return Err(make_dom_exception_error(
            context,
            "getRandomValues byteLength exceeds 65536 bytes",
            "QuotaExceededError",
        ));
    }
    let byte_offset = typed.byte_offset(context)?;
    let buf_val = typed.buffer(context)?;
    let buf_obj = buf_val
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("TypedArray buffer missing"))?;
    let array_buffer = JsArrayBuffer::from_object(buf_obj)?;
    let mut data = array_buffer
        .data_mut()
        .ok_or_else(|| JsNativeError::typ().with_message("ArrayBuffer is detached"))?;
    let end = byte_offset
        .checked_add(byte_length)
        .ok_or_else(|| JsNativeError::range().with_message("TypedArray bounds overflow"))?;
    let slice = data
        .get_mut(byte_offset..end)
        .ok_or_else(|| JsNativeError::range().with_message("TypedArray out of buffer bounds"))?;
    getrandom::fill(slice)
        .map_err(|err| JsNativeError::error().with_message(format!("CSPRNG failed: {err}")))?;
    drop(data);
    Ok(target_val)
}

fn crypto_random_uuid(
    _this: &JsValue,
    _args: &[JsValue],
    _context: &mut Context,
) -> JsResult<JsValue> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes)
        .map_err(|err| JsNativeError::error().with_message(format!("CSPRNG failed: {err}")))?;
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
    Ok(JsString::from(uuid).into())
}

fn resolve_promise_or_reject(res: JsResult<JsValue>, context: &mut Context) -> JsResult<JsValue> {
    match res {
        Ok(val) => Ok(JsPromise::resolve(val, context).into()),
        Err(err) => Ok(JsPromise::reject(err, context).into()),
    }
}

fn subtle_digest(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let res = (|| {
        let alg = parse_hash_algorithm(args.get_or_undefined(0), context)?;
        let data = extract_buffer_bytes(args.get_or_undefined(1), context)?;
        let sum = digest::digest(alg.digest_alg(), &data);
        let buf = bytes_to_array_buffer(sum.as_ref(), context)?;
        Ok(JsValue::from(buf))
    })();
    resolve_promise_or_reject(res, context)
}

fn subtle_import_key(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let res = (|| {
        let format = args
            .get_or_undefined(0)
            .to_string(context)?
            .to_std_string_escaped();
        let alg_val = args.get_or_undefined(2);
        let extractable = args.get_or_undefined(3).to_boolean();
        let (usages, usage_names) = parse_key_usages(args.get_or_undefined(4), context)?;
        let kind = if format.eq_ignore_ascii_case("jwk") {
            import_jwk_key(args.get_or_undefined(1), alg_val, context)?
        } else if format.eq_ignore_ascii_case("raw") {
            import_raw_key(args.get_or_undefined(1), alg_val, context)?
        } else {
            return Err(make_dom_exception_error(
                context,
                &format!("unsupported importKey format `{format}`"),
                "NotSupportedError",
            ));
        };
        Ok(JsValue::from(build_key_object(
            kind,
            extractable,
            usages,
            usage_names,
            context,
        )))
    })();
    resolve_promise_or_reject(res, context)
}

fn import_raw_key(
    data_val: &JsValue,
    alg_val: &JsValue,
    context: &mut Context,
) -> JsResult<CryptoKeyKind> {
    let key_bytes = extract_buffer_bytes(data_val, context)?;
    let alg_name = read_algorithm_name(alg_val, context)?;
    match alg_name.to_ascii_uppercase().as_str() {
        "HMAC" => {
            if key_bytes.is_empty() {
                return Err(make_dom_exception_error(
                    context,
                    "HMAC keyData must not be empty",
                    "DataError",
                ));
            }
            let alg_obj = alg_val.as_object().ok_or_else(|| {
                make_dom_exception_error(context, "HMAC algorithm must be an object", "SyntaxError")
            })?;
            let hash_val = alg_obj.get(js_string!("hash"), context)?;
            let hash = parse_hash_algorithm(&hash_val, context)?;
            Ok(CryptoKeyKind::Hmac {
                hash,
                raw: key_bytes,
            })
        }
        "AES-GCM" => {
            let _ = aes_gcm_algorithm(key_bytes.len(), context)?;
            Ok(CryptoKeyKind::AesGcm { raw: key_bytes })
        }
        "HKDF" => Ok(CryptoKeyKind::Hkdf { raw: key_bytes }),
        "PBKDF2" => Ok(CryptoKeyKind::Pbkdf2 { raw: key_bytes }),
        other => Err(make_dom_exception_error(
            context,
            &format!("unsupported importKey algorithm `{other}`"),
            "NotSupportedError",
        )),
    }
}

fn subtle_export_key(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let res = (|| {
        let format = args
            .get_or_undefined(0)
            .to_string(context)?
            .to_std_string_escaped();
        let key_data = extract_key(args.get_or_undefined(1), context)?;
        if !key_data.extractable {
            return Err(make_dom_exception_error(
                context,
                "CryptoKey is not extractable",
                "InvalidAccessError",
            ));
        }
        if format.eq_ignore_ascii_case("jwk") {
            let jwk = export_jwk_key(
                &key_data.kind,
                key_data.extractable,
                &key_data.usage_names,
                context,
            )?;
            return Ok(JsValue::from(jwk));
        }
        if format.eq_ignore_ascii_case("raw") {
            let bytes = match &key_data.kind {
                CryptoKeyKind::Hmac { raw, .. } | CryptoKeyKind::AesGcm { raw } => raw.as_slice(),
                CryptoKeyKind::EcdsaPublic { pub_raw } => pub_raw.as_slice(),
                _ => {
                    return Err(make_dom_exception_error(
                        context,
                        "raw export not supported for this key type",
                        "NotSupportedError",
                    ));
                }
            };
            return Ok(JsValue::from(bytes_to_array_buffer(bytes, context)?));
        }
        Err(make_dom_exception_error(
            context,
            &format!("unsupported exportKey format `{format}`"),
            "NotSupportedError",
        ))
    })();
    resolve_promise_or_reject(res, context)
}

fn subtle_generate_key(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let res = (|| {
        let alg_val = args.get_or_undefined(0);
        let alg_name = read_algorithm_name(alg_val, context)?;
        let extractable = args.get_or_undefined(1).to_boolean();
        let (usages, usage_names) = parse_key_usages(args.get_or_undefined(2), context)?;
        match alg_name.to_ascii_uppercase().as_str() {
            "AES-GCM" => {
                let len = parse_aes_gcm_key_length(alg_val, context)?;
                let mut raw = vec![0u8; len];
                getrandom::fill(&mut raw).map_err(|e| {
                    JsNativeError::error().with_message(format!("CSPRNG failed: {e}"))
                })?;
                Ok(JsValue::from(build_key_object(
                    CryptoKeyKind::AesGcm { raw },
                    extractable,
                    usages,
                    usage_names,
                    context,
                )))
            }
            "ECDSA" => {
                let alg_obj = alg_val.as_object().ok_or_else(|| {
                    make_dom_exception_error(
                        context,
                        "ECDSA algorithm must be an object",
                        "SyntaxError",
                    )
                })?;
                let curve = alg_obj
                    .get(js_string!("namedCurve"), context)?
                    .to_string(context)?
                    .to_std_string_escaped();
                if curve != "P-256" {
                    return Err(make_dom_exception_error(
                        context,
                        &format!("unsupported ECDSA namedCurve `{curve}`"),
                        "NotSupportedError",
                    ));
                }
                let (pkcs8, pub_raw, d_raw) = generate_p256_keypair(context)?;
                let priv_key = build_key_object(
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
                    context,
                );
                let pub_key = build_key_object(
                    CryptoKeyKind::EcdsaPublic { pub_raw },
                    true,
                    usages & USAGE_VERIFY,
                    usage_names
                        .iter()
                        .filter(|u| u.as_str() == "verify")
                        .cloned()
                        .collect(),
                    context,
                );
                let pair = ObjectInitializer::new(context)
                    .property(js_string!("publicKey"), pub_key, Attribute::all())
                    .property(js_string!("privateKey"), priv_key, Attribute::all())
                    .build();
                Ok(JsValue::from(pair))
            }
            other => Err(make_dom_exception_error(
                context,
                &format!("unsupported generateKey algorithm `{other}`"),
                "NotSupportedError",
            )),
        }
    })();
    resolve_promise_or_reject(res, context)
}

fn subtle_encrypt(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let res = (|| {
        let alg_val = args.get_or_undefined(0);
        let alg_name = read_algorithm_name(alg_val, context)?;
        if !alg_name.eq_ignore_ascii_case("AES-GCM") {
            return Err(make_dom_exception_error(
                context,
                &format!("unsupported encrypt algorithm `{alg_name}`"),
                "NotSupportedError",
            ));
        }
        let key_data = extract_key(args.get_or_undefined(1), context)?;
        require_usage(&key_data, USAGE_ENCRYPT, "encrypt", context)?;
        let CryptoKeyKind::AesGcm { raw } = &key_data.kind else {
            return Err(make_dom_exception_error(
                context,
                "key algorithm does not match AES-GCM",
                "InvalidAccessError",
            ));
        };
        let alg_obj = alg_val.as_object().ok_or_else(|| {
            make_dom_exception_error(context, "AES-GCM params must be an object", "SyntaxError")
        })?;
        let plaintext = extract_buffer_bytes(args.get_or_undefined(2), context)?;
        let ct = aes_gcm_encrypt(raw, &alg_obj, &plaintext, context)?;
        Ok(JsValue::from(bytes_to_array_buffer(&ct, context)?))
    })();
    resolve_promise_or_reject(res, context)
}

fn subtle_decrypt(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let res = (|| {
        let alg_val = args.get_or_undefined(0);
        let alg_name = read_algorithm_name(alg_val, context)?;
        if !alg_name.eq_ignore_ascii_case("AES-GCM") {
            return Err(make_dom_exception_error(
                context,
                &format!("unsupported decrypt algorithm `{alg_name}`"),
                "NotSupportedError",
            ));
        }
        let key_data = extract_key(args.get_or_undefined(1), context)?;
        require_usage(&key_data, USAGE_DECRYPT, "decrypt", context)?;
        let CryptoKeyKind::AesGcm { raw } = &key_data.kind else {
            return Err(make_dom_exception_error(
                context,
                "key algorithm does not match AES-GCM",
                "InvalidAccessError",
            ));
        };
        let alg_obj = alg_val.as_object().ok_or_else(|| {
            make_dom_exception_error(context, "AES-GCM params must be an object", "SyntaxError")
        })?;
        let ciphertext = extract_buffer_bytes(args.get_or_undefined(2), context)?;
        let pt = aes_gcm_decrypt(raw, &alg_obj, &ciphertext, context)?;
        Ok(JsValue::from(bytes_to_array_buffer(&pt, context)?))
    })();
    resolve_promise_or_reject(res, context)
}

fn subtle_sign(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let res = (|| {
        let alg_name = read_algorithm_name(args.get_or_undefined(0), context)?;
        let key_data = extract_key(args.get_or_undefined(1), context)?;
        require_usage(&key_data, USAGE_SIGN, "sign", context)?;
        let data = extract_buffer_bytes(args.get_or_undefined(2), context)?;
        let sig = match (alg_name.to_ascii_uppercase().as_str(), &key_data.kind) {
            ("HMAC", CryptoKeyKind::Hmac { hash, raw }) => {
                let key = hmac::Key::new(hash.hmac_alg(), raw);
                hmac::sign(&key, &data).as_ref().to_vec()
            }
            ("ECDSA", CryptoKeyKind::EcdsaPrivate { pkcs8, d, pub_raw }) => {
                sign_p256(pkcs8.as_deref(), d.as_deref(), pub_raw, &data, context)?
            }
            ("HMAC" | "ECDSA", _) => {
                return Err(make_dom_exception_error(
                    context,
                    "CryptoKey algorithm does not match sign algorithm",
                    "InvalidAccessError",
                ));
            }
            (other, _) => {
                return Err(make_dom_exception_error(
                    context,
                    &format!("unsupported sign algorithm `{other}`"),
                    "NotSupportedError",
                ));
            }
        };
        Ok(JsValue::from(bytes_to_array_buffer(&sig, context)?))
    })();
    resolve_promise_or_reject(res, context)
}

fn subtle_verify(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let res = (|| {
        let alg_name = read_algorithm_name(args.get_or_undefined(0), context)?;
        let key_data = extract_key(args.get_or_undefined(1), context)?;
        require_usage(&key_data, USAGE_VERIFY, "verify", context)?;
        let sig = extract_buffer_bytes(args.get_or_undefined(2), context)?;
        let data = extract_buffer_bytes(args.get_or_undefined(3), context)?;
        let ok = match (alg_name.to_ascii_uppercase().as_str(), &key_data.kind) {
            ("HMAC", CryptoKeyKind::Hmac { hash, raw }) => {
                let key = hmac::Key::new(hash.hmac_alg(), raw);
                hmac::verify(&key, &data, &sig).is_ok()
            }
            ("ECDSA", CryptoKeyKind::EcdsaPublic { pub_raw }) => verify_p256(pub_raw, &sig, &data),
            ("HMAC" | "ECDSA", _) => {
                return Err(make_dom_exception_error(
                    context,
                    "CryptoKey algorithm does not match verify algorithm",
                    "InvalidAccessError",
                ));
            }
            (other, _) => {
                return Err(make_dom_exception_error(
                    context,
                    &format!("unsupported verify algorithm `{other}`"),
                    "NotSupportedError",
                ));
            }
        };
        Ok(JsValue::from(ok))
    })();
    resolve_promise_or_reject(res, context)
}

fn subtle_derive_bits(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let res = (|| {
        let alg_val = args.get_or_undefined(0);
        let key_data = extract_key(args.get_or_undefined(1), context)?;
        require_usage(&key_data, USAGE_DERIVE_BITS, "deriveBits", context)?;
        let len_num = args.get_or_undefined(2).to_number(context)?;
        if !len_num.is_finite() || len_num < 0.0 {
            return Err(make_dom_exception_error(
                context,
                "deriveBits length must be a non-negative number",
                "OperationError",
            ));
        }
        let derived = derive_raw_bytes(alg_val, &key_data, len_num as usize, context)?;
        Ok(JsValue::from(bytes_to_array_buffer(&derived, context)?))
    })();
    resolve_promise_or_reject(res, context)
}

fn subtle_derive_key(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let res = (|| {
        let alg_val = args.get_or_undefined(0);
        let base_key = extract_key(args.get_or_undefined(1), context)?;
        require_usage(&base_key, USAGE_DERIVE_KEY, "deriveKey", context)?;
        let derived_alg_val = args.get_or_undefined(2);
        let derived_name = read_algorithm_name(derived_alg_val, context)?;
        let extractable = args.get_or_undefined(3).to_boolean();
        let (usages, usage_names) = parse_key_usages(args.get_or_undefined(4), context)?;
        let (kind, _len_bits) = match derived_name.to_ascii_uppercase().as_str() {
            "AES-GCM" => {
                let bytes = parse_aes_gcm_key_length(derived_alg_val, context)?;
                let raw = derive_raw_bytes(alg_val, &base_key, bytes * 8, context)?;
                (CryptoKeyKind::AesGcm { raw }, bytes * 8)
            }
            "HMAC" => {
                let alg_obj = derived_alg_val.as_object().ok_or_else(|| {
                    make_dom_exception_error(
                        context,
                        "HMAC algorithm must be an object",
                        "SyntaxError",
                    )
                })?;
                let hash_val = alg_obj.get(js_string!("hash"), context)?;
                let hash = parse_hash_algorithm(&hash_val, context)?;
                let raw = derive_raw_bytes(alg_val, &base_key, 256, context)?;
                (CryptoKeyKind::Hmac { hash, raw }, 256)
            }
            other => {
                return Err(make_dom_exception_error(
                    context,
                    &format!("unsupported deriveKey target algorithm `{other}`"),
                    "NotSupportedError",
                ));
            }
        };
        Ok(JsValue::from(build_key_object(
            kind,
            extractable,
            usages,
            usage_names,
            context,
        )))
    })();
    resolve_promise_or_reject(res, context)
}

fn derive_raw_bytes(
    alg_val: &JsValue,
    key_data: &CryptoKeyData,
    length_bits: usize,
    context: &mut Context,
) -> JsResult<Vec<u8>> {
    let alg_name = read_algorithm_name(alg_val, context)?;
    let alg_obj = alg_val.as_object().ok_or_else(|| {
        make_dom_exception_error(context, "KDF algorithm must be an object", "SyntaxError")
    })?;
    match (alg_name.to_ascii_uppercase().as_str(), &key_data.kind) {
        ("HKDF", CryptoKeyKind::Hkdf { raw }) => {
            hkdf_derive_bytes(raw, &alg_obj, length_bits, context)
        }
        ("PBKDF2", CryptoKeyKind::Pbkdf2 { raw }) => {
            pbkdf2_derive_bytes(raw, &alg_obj, length_bits, context)
        }
        ("HKDF" | "PBKDF2", _) => Err(make_dom_exception_error(
            context,
            "CryptoKey algorithm does not match KDF algorithm",
            "InvalidAccessError",
        )),
        (other, _) => Err(make_dom_exception_error(
            context,
            &format!("unsupported key derivation algorithm `{other}`"),
            "NotSupportedError",
        )),
    }
}

fn extract_key(val: &JsValue, context: &mut Context) -> JsResult<CryptoKeyData> {
    val.as_object()
        .and_then(|obj| obj.downcast_ref::<CryptoKeyData>().map(|k| k.clone()))
        .ok_or_else(|| make_dom_exception_error(context, "invalid CryptoKey", "InvalidAccessError"))
}

fn require_usage(key: &CryptoKeyData, bit: u8, label: &str, context: &mut Context) -> JsResult<()> {
    if key.usages & bit == 0 {
        return Err(make_dom_exception_error(
            context,
            &format!("CryptoKey does not support {label} usage"),
            "InvalidAccessError",
        ));
    }
    Ok(())
}

fn build_key_object(
    kind: CryptoKeyKind,
    extractable: bool,
    usages: u8,
    usage_names: Vec<String>,
    context: &mut Context,
) -> JsObject {
    let attrs = Attribute::READONLY | Attribute::ENUMERABLE;
    let key_type = match &kind {
        CryptoKeyKind::EcdsaPublic { .. } => "public",
        CryptoKeyKind::EcdsaPrivate { .. } => "private",
        _ => "secret",
    };
    let alg_meta = match &kind {
        CryptoKeyKind::Hmac { hash, .. } => {
            let hash_obj = ObjectInitializer::new(context)
                .property(js_string!("name"), JsString::from(hash.as_str()), attrs)
                .build();
            ObjectInitializer::new(context)
                .property(js_string!("name"), js_string!("HMAC"), attrs)
                .property(js_string!("hash"), hash_obj, attrs)
                .build()
        }
        CryptoKeyKind::AesGcm { raw } => ObjectInitializer::new(context)
            .property(js_string!("name"), js_string!("AES-GCM"), attrs)
            .property(
                js_string!("length"),
                JsValue::from((raw.len() * 8) as u32),
                attrs,
            )
            .build(),
        CryptoKeyKind::Hkdf { .. } => ObjectInitializer::new(context)
            .property(js_string!("name"), js_string!("HKDF"), attrs)
            .build(),
        CryptoKeyKind::Pbkdf2 { .. } => ObjectInitializer::new(context)
            .property(js_string!("name"), js_string!("PBKDF2"), attrs)
            .build(),
        CryptoKeyKind::EcdsaPublic { .. } | CryptoKeyKind::EcdsaPrivate { .. } => {
            ObjectInitializer::new(context)
                .property(js_string!("name"), js_string!("ECDSA"), attrs)
                .property(js_string!("namedCurve"), js_string!("P-256"), attrs)
                .build()
        }
    };
    let usage_values: Vec<JsValue> = usage_names
        .iter()
        .map(|u| JsString::from(u.as_str()).into())
        .collect();
    let usages_arr = JsArray::from_iter(usage_values, context);
    ObjectInitializer::with_native_data(
        CryptoKeyData {
            kind,
            extractable,
            usages,
            usage_names,
        },
        context,
    )
    .property(js_string!("type"), JsString::from(key_type), attrs)
    .property(js_string!("extractable"), JsValue::from(extractable), attrs)
    .property(js_string!("algorithm"), alg_meta, attrs)
    .property(js_string!("usages"), usages_arr, attrs)
    .build()
}

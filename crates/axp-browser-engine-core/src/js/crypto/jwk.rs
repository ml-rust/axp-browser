//! JWK (`importKey("jwk", ...)` and `exportKey("jwk", ...)`) for HMAC, AES-GCM, and ECDSA P-256.

use boa_engine::object::ObjectInitializer;
use boa_engine::object::builtins::JsArray;
use boa_engine::property::Attribute;
use boa_engine::{Context, JsObject, JsResult, JsString, JsValue, js_string};
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair};

use crate::js::crypto::ecdsa::{p256_pub_coords, p256_pub_from_coords};
use crate::js::crypto::helpers::{
    base64url_decode, base64url_encode, parse_hash_algorithm, read_algorithm_name,
};
use crate::js::crypto::subtle::CryptoKeyKind;
use crate::js::web_apis::make_dom_exception_error;

pub(super) fn import_jwk_key(
    jwk_val: &JsValue,
    alg_val: &JsValue,
    context: &mut Context,
) -> JsResult<CryptoKeyKind> {
    let Some(jwk) = jwk_val.as_object() else {
        return Err(make_dom_exception_error(
            context,
            "JWK keyData must be an object",
            "DataError",
        ));
    };
    let kty = get_required_str(&jwk, "kty", context)?;
    let alg_name = read_algorithm_name(alg_val, context)?;
    match alg_name.to_ascii_uppercase().as_str() {
        "HMAC" => {
            if kty != "oct" {
                return Err(make_dom_exception_error(
                    context,
                    "HMAC JWK requires kty `oct`",
                    "DataError",
                ));
            }
            let raw = decode_jwk_field(&jwk, "k", context)?;
            if raw.is_empty() {
                return Err(make_dom_exception_error(
                    context,
                    "HMAC JWK key must not be empty",
                    "DataError",
                ));
            }
            let alg_obj = alg_val.as_object().ok_or_else(|| {
                make_dom_exception_error(context, "HMAC algorithm must be an object", "SyntaxError")
            })?;
            let hash_val = alg_obj.get(js_string!("hash"), context)?;
            let hash = parse_hash_algorithm(&hash_val, context)?;
            Ok(CryptoKeyKind::Hmac { hash, raw })
        }
        "AES-GCM" => {
            if kty != "oct" {
                return Err(make_dom_exception_error(
                    context,
                    "AES-GCM JWK requires kty `oct`",
                    "DataError",
                ));
            }
            let raw = decode_jwk_field(&jwk, "k", context)?;
            if raw.len() == 24 {
                return Err(make_dom_exception_error(
                    context,
                    "AES-192-GCM is not supported",
                    "NotSupportedError",
                ));
            }
            if raw.len() != 16 && raw.len() != 32 {
                return Err(make_dom_exception_error(
                    context,
                    "AES-GCM JWK key length must be 128 or 256 bits",
                    "DataError",
                ));
            }
            Ok(CryptoKeyKind::AesGcm { raw })
        }
        "ECDSA" => import_ecdsa_jwk(&jwk, &kty, alg_val, context),
        other => Err(make_dom_exception_error(
            context,
            &format!("unsupported JWK import algorithm `{other}`"),
            "NotSupportedError",
        )),
    }
}

fn import_ecdsa_jwk(
    jwk: &JsObject,
    kty: &str,
    alg_val: &JsValue,
    context: &mut Context,
) -> JsResult<CryptoKeyKind> {
    if kty != "EC" {
        return Err(make_dom_exception_error(
            context,
            "ECDSA JWK requires kty `EC`",
            "DataError",
        ));
    }
    let crv = get_required_str(jwk, "crv", context)?;
    if crv != "P-256" {
        return Err(make_dom_exception_error(
            context,
            &format!("unsupported ECDSA curve `{crv}`"),
            "NotSupportedError",
        ));
    }
    if let Some(alg_obj) = alg_val.as_object() {
        let named = alg_obj
            .get(js_string!("namedCurve"), context)?
            .to_string(context)?
            .to_std_string_escaped();
        if named != "P-256" {
            return Err(make_dom_exception_error(
                context,
                &format!("unsupported ECDSA namedCurve `{named}`"),
                "NotSupportedError",
            ));
        }
    }
    let x = decode_jwk_field(jwk, "x", context)?;
    let y = decode_jwk_field(jwk, "y", context)?;
    let pub_raw = p256_pub_from_coords(&x, &y).ok_or_else(|| {
        make_dom_exception_error(context, "ECDSA JWK x/y must be 32 bytes each", "DataError")
    })?;
    let d_val = jwk.get(js_string!("d"), context)?;
    if d_val.is_undefined() || d_val.is_null() {
        return Ok(CryptoKeyKind::EcdsaPublic { pub_raw });
    }
    let d_str = d_val.to_string(context)?.to_std_string_escaped();
    let d_raw = base64url_decode(&d_str).ok_or_else(|| {
        make_dom_exception_error(context, "invalid base64url in JWK `d`", "DataError")
    })?;
    // Validate the keypair immediately on import.
    let rng = SystemRandom::new();
    EcdsaKeyPair::from_private_key_and_public_key(
        &ECDSA_P256_SHA256_FIXED_SIGNING,
        &d_raw,
        &pub_raw,
        &rng,
    )
    .map_err(|_| make_dom_exception_error(context, "invalid ECDSA JWK keypair", "DataError"))?;
    Ok(CryptoKeyKind::EcdsaPrivate {
        pkcs8: None,
        d: Some(d_raw),
        pub_raw,
    })
}

pub(super) fn export_jwk_key(
    kind: &CryptoKeyKind,
    extractable: bool,
    usage_names: &[String],
    context: &mut Context,
) -> JsResult<JsObject> {
    let attrs = Attribute::all();
    let ops = JsArray::from_iter(
        usage_names
            .iter()
            .map(|u| JsValue::from(JsString::from(u.as_str()))),
        context,
    );
    match kind {
        CryptoKeyKind::Hmac { hash, raw } => Ok(ObjectInitializer::new(context)
            .property(js_string!("kty"), js_string!("oct"), attrs)
            .property(
                js_string!("k"),
                JsString::from(base64url_encode(raw)),
                attrs,
            )
            .property(
                js_string!("alg"),
                JsString::from(hash.jwk_hmac_alg()),
                attrs,
            )
            .property(js_string!("ext"), JsValue::from(extractable), attrs)
            .property(js_string!("key_ops"), ops, attrs)
            .build()),
        CryptoKeyKind::AesGcm { raw } => {
            let alg = match raw.len() {
                16 => "A128GCM",
                32 => "A256GCM",
                _ => {
                    return Err(make_dom_exception_error(
                        context,
                        "unsupported AES-GCM key length",
                        "DataError",
                    ));
                }
            };
            Ok(ObjectInitializer::new(context)
                .property(js_string!("kty"), js_string!("oct"), attrs)
                .property(
                    js_string!("k"),
                    JsString::from(base64url_encode(raw)),
                    attrs,
                )
                .property(js_string!("alg"), JsString::from(alg), attrs)
                .property(js_string!("ext"), JsValue::from(extractable), attrs)
                .property(js_string!("key_ops"), ops, attrs)
                .build())
        }
        CryptoKeyKind::EcdsaPublic { pub_raw } => {
            build_ecdsa_jwk(pub_raw, None, extractable, ops, context)
        }
        CryptoKeyKind::EcdsaPrivate { d, pub_raw, .. } => {
            let Some(d_raw) = d.as_deref() else {
                return Err(make_dom_exception_error(
                    context,
                    "ECDSA private key lacks JWK `d` parameter",
                    "OperationError",
                ));
            };
            build_ecdsa_jwk(pub_raw, Some(d_raw), extractable, ops, context)
        }
        CryptoKeyKind::Hkdf { .. } | CryptoKeyKind::Pbkdf2 { .. } => Err(make_dom_exception_error(
            context,
            "JWK export is not supported for KDF keys",
            "NotSupportedError",
        )),
    }
}

fn build_ecdsa_jwk(
    pub_raw: &[u8],
    d_raw: Option<&[u8]>,
    extractable: bool,
    ops: JsArray,
    context: &mut Context,
) -> JsResult<JsObject> {
    let Some((x, y)) = p256_pub_coords(pub_raw) else {
        return Err(make_dom_exception_error(
            context,
            "invalid ECDSA P-256 public key bytes",
            "DataError",
        ));
    };
    let attrs = Attribute::all();
    let mut init = ObjectInitializer::new(context);
    init.property(js_string!("kty"), js_string!("EC"), attrs)
        .property(js_string!("crv"), js_string!("P-256"), attrs)
        .property(js_string!("x"), JsString::from(base64url_encode(x)), attrs)
        .property(js_string!("y"), JsString::from(base64url_encode(y)), attrs)
        .property(js_string!("ext"), JsValue::from(extractable), attrs)
        .property(js_string!("key_ops"), ops, attrs);
    if let Some(d) = d_raw {
        init.property(js_string!("d"), JsString::from(base64url_encode(d)), attrs);
    }
    Ok(init.build())
}

fn get_required_str(obj: &JsObject, key: &str, context: &mut Context) -> JsResult<String> {
    let val = obj.get(js_string!(key), context)?;
    if val.is_undefined() || val.is_null() {
        return Err(make_dom_exception_error(
            context,
            &format!("JWK missing required field `{key}`"),
            "DataError",
        ));
    }
    Ok(val.to_string(context)?.to_std_string_escaped())
}

fn decode_jwk_field(obj: &JsObject, key: &str, context: &mut Context) -> JsResult<Vec<u8>> {
    let raw = get_required_str(obj, key, context)?;
    base64url_decode(&raw).ok_or_else(|| {
        make_dom_exception_error(
            context,
            &format!("invalid base64url in JWK `{key}`"),
            "DataError",
        )
    })
}

pub(super) fn parse_aes_gcm_key_length(
    alg_val: &JsValue,
    context: &mut Context,
) -> JsResult<usize> {
    let Some(obj) = alg_val.as_object() else {
        return Err(make_dom_exception_error(
            context,
            "AES-GCM algorithm must be an object",
            "SyntaxError",
        ));
    };
    let len_bits = obj.get(js_string!("length"), context)?.to_number(context)?;
    if !len_bits.is_finite() {
        return Err(make_dom_exception_error(
            context,
            "AES-GCM length must be 128 or 256",
            "OperationError",
        ));
    }
    match len_bits as u32 {
        128 => Ok(16),
        256 => Ok(32),
        192 => Err(make_dom_exception_error(
            context,
            "AES-192-GCM is not supported",
            "NotSupportedError",
        )),
        _ => Err(make_dom_exception_error(
            context,
            "AES-GCM length must be 128 or 256",
            "OperationError",
        )),
    }
}

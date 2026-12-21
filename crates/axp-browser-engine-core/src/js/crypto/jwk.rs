//! JWK (`importKey("jwk", ...)` and `exportKey("jwk", ...)`) for HMAC, AES-GCM, and ECDSA P-256.

use ecmar::{EcmaResult, Handle, JsValue, Vm};
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair};

use crate::js::crypto::ecdsa::{p256_pub_coords, p256_pub_from_coords};
use crate::js::crypto::helpers::{
    base64url_decode, base64url_encode, parse_hash_algorithm, read_algorithm_name,
};
use crate::js::crypto::subtle::CryptoKeyKind;
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, dom_exception, get_prop, js_bool, js_str, set_prop,
};

pub(super) fn import_jwk_key(
    vm: &mut Vm,
    jwk_val: JsValue,
    alg_val: JsValue,
) -> EcmaResult<CryptoKeyKind> {
    let Some(jwk) = jwk_val.as_handle() else {
        return Err(dom_exception("DataError", "JWK keyData must be an object"));
    };
    if jwk.kind() != ecmar::HeapKind::Object {
        return Err(dom_exception("DataError", "JWK keyData must be an object"));
    }
    let kty = get_required_str(vm, jwk, "kty")?;
    let alg_name = read_algorithm_name(vm, alg_val)?;
    match alg_name.to_ascii_uppercase().as_str() {
        "HMAC" => {
            if kty != "oct" {
                return Err(dom_exception("DataError", "HMAC JWK requires kty `oct`"));
            }
            let raw = decode_jwk_field(vm, jwk, "k")?;
            if raw.is_empty() {
                return Err(dom_exception("DataError", "HMAC JWK key must not be empty"));
            }
            let alg_obj = alg_val
                .as_handle()
                .ok_or_else(|| dom_exception("SyntaxError", "HMAC algorithm must be an object"))?;
            let hash_val = get_prop(vm, alg_obj, "hash")?;
            let hash = parse_hash_algorithm(vm, hash_val)?;
            Ok(CryptoKeyKind::Hmac { hash, raw })
        }
        "AES-GCM" => {
            if kty != "oct" {
                return Err(dom_exception("DataError", "AES-GCM JWK requires kty `oct`"));
            }
            let raw = decode_jwk_field(vm, jwk, "k")?;
            if raw.len() == 24 {
                return Err(dom_exception(
                    "NotSupportedError",
                    "AES-192-GCM is not supported",
                ));
            }
            if raw.len() != 16 && raw.len() != 32 {
                return Err(dom_exception(
                    "DataError",
                    "AES-GCM JWK key length must be 128 or 256 bits",
                ));
            }
            Ok(CryptoKeyKind::AesGcm { raw })
        }
        "ECDSA" => import_ecdsa_jwk(vm, jwk, &kty, alg_val),
        other => Err(dom_exception(
            "NotSupportedError",
            &format!("unsupported JWK import algorithm `{other}`"),
        )),
    }
}

fn import_ecdsa_jwk(
    vm: &mut Vm,
    jwk: Handle,
    kty: &str,
    alg_val: JsValue,
) -> EcmaResult<CryptoKeyKind> {
    if kty != "EC" {
        return Err(dom_exception("DataError", "ECDSA JWK requires kty `EC`"));
    }
    let crv = get_required_str(vm, jwk, "crv")?;
    if crv != "P-256" {
        return Err(dom_exception(
            "NotSupportedError",
            &format!("unsupported ECDSA curve `{crv}`"),
        ));
    }
    if let Some(alg_obj) = alg_val.as_handle()
        && alg_obj.kind() == ecmar::HeapKind::Object
    {
        let named_val = get_prop(vm, alg_obj, "namedCurve")?;
        let named = vm.format_value(named_val);
        if named != "P-256" {
            return Err(dom_exception(
                "NotSupportedError",
                &format!("unsupported ECDSA namedCurve `{named}`"),
            ));
        }
    }
    let x = decode_jwk_field(vm, jwk, "x")?;
    let y = decode_jwk_field(vm, jwk, "y")?;
    let pub_raw = p256_pub_from_coords(&x, &y)
        .ok_or_else(|| dom_exception("DataError", "ECDSA JWK x/y must be 32 bytes each"))?;
    let d_val = get_prop(vm, jwk, "d")?;
    if d_val.is_nullish() {
        return Ok(CryptoKeyKind::EcdsaPublic { pub_raw });
    }
    let d_str = vm.format_value(d_val);
    let d_raw = base64url_decode(&d_str)
        .ok_or_else(|| dom_exception("DataError", "invalid base64url in JWK `d`"))?;
    let rng = SystemRandom::new();
    EcdsaKeyPair::from_private_key_and_public_key(
        &ECDSA_P256_SHA256_FIXED_SIGNING,
        &d_raw,
        &pub_raw,
        &rng,
    )
    .map_err(|_| dom_exception("DataError", "invalid ECDSA JWK keypair"))?;
    Ok(CryptoKeyKind::EcdsaPrivate {
        pkcs8: None,
        d: Some(d_raw),
        pub_raw,
    })
}

pub(super) fn export_jwk_key(
    vm: &mut Vm,
    kind: &CryptoKeyKind,
    extractable: bool,
    usage_names: &[String],
) -> EcmaResult<Handle> {
    let mut ops_vals = Vec::with_capacity(usage_names.len());
    for u in usage_names {
        ops_vals.push(js_str(vm, u)?);
    }
    let ops = alloc_array(vm, ops_vals)?;
    match kind {
        CryptoKeyKind::Hmac { hash, raw } => {
            let obj = alloc_object(vm)?;
            let kty = js_str(vm, "oct")?;
            let k = js_str(vm, &base64url_encode(raw))?;
            let alg = js_str(vm, hash.jwk_hmac_alg())?;
            set_prop(vm, obj, "kty", kty)?;
            set_prop(vm, obj, "k", k)?;
            set_prop(vm, obj, "alg", alg)?;
            set_prop(vm, obj, "ext", js_bool(extractable))?;
            set_prop(vm, obj, "key_ops", JsValue::from_handle(ops))?;
            Ok(obj)
        }
        CryptoKeyKind::AesGcm { raw } => {
            let alg_str = match raw.len() {
                16 => "A128GCM",
                32 => "A256GCM",
                _ => return Err(dom_exception("DataError", "unsupported AES-GCM key length")),
            };
            let obj = alloc_object(vm)?;
            let kty = js_str(vm, "oct")?;
            let k = js_str(vm, &base64url_encode(raw))?;
            let alg = js_str(vm, alg_str)?;
            set_prop(vm, obj, "kty", kty)?;
            set_prop(vm, obj, "k", k)?;
            set_prop(vm, obj, "alg", alg)?;
            set_prop(vm, obj, "ext", js_bool(extractable))?;
            set_prop(vm, obj, "key_ops", JsValue::from_handle(ops))?;
            Ok(obj)
        }
        CryptoKeyKind::EcdsaPublic { pub_raw } => {
            build_ecdsa_jwk(vm, pub_raw, None, extractable, ops)
        }
        CryptoKeyKind::EcdsaPrivate { d, pub_raw, .. } => {
            let Some(d_raw) = d.as_deref() else {
                return Err(dom_exception(
                    "OperationError",
                    "ECDSA private key lacks JWK `d` parameter",
                ));
            };
            build_ecdsa_jwk(vm, pub_raw, Some(d_raw), extractable, ops)
        }
        CryptoKeyKind::Hkdf { .. } | CryptoKeyKind::Pbkdf2 { .. } => Err(dom_exception(
            "NotSupportedError",
            "JWK export is not supported for KDF keys",
        )),
    }
}

fn build_ecdsa_jwk(
    vm: &mut Vm,
    pub_raw: &[u8],
    d_raw: Option<&[u8]>,
    extractable: bool,
    ops: Handle,
) -> EcmaResult<Handle> {
    let Some((x, y)) = p256_pub_coords(pub_raw) else {
        return Err(dom_exception(
            "DataError",
            "invalid ECDSA P-256 public key bytes",
        ));
    };
    let obj = alloc_object(vm)?;
    let kty = js_str(vm, "EC")?;
    let crv = js_str(vm, "P-256")?;
    let x_js = js_str(vm, &base64url_encode(x))?;
    let y_js = js_str(vm, &base64url_encode(y))?;
    set_prop(vm, obj, "kty", kty)?;
    set_prop(vm, obj, "crv", crv)?;
    set_prop(vm, obj, "x", x_js)?;
    set_prop(vm, obj, "y", y_js)?;
    set_prop(vm, obj, "ext", js_bool(extractable))?;
    set_prop(vm, obj, "key_ops", JsValue::from_handle(ops))?;
    if let Some(d) = d_raw {
        let d_js = js_str(vm, &base64url_encode(d))?;
        set_prop(vm, obj, "d", d_js)?;
    }
    Ok(obj)
}

fn get_required_str(vm: &mut Vm, obj: Handle, key: &str) -> EcmaResult<String> {
    let val = get_prop(vm, obj, key)?;
    if val.is_nullish() {
        return Err(dom_exception(
            "DataError",
            &format!("JWK missing required field `{key}`"),
        ));
    }
    Ok(vm.format_value(val))
}

fn decode_jwk_field(vm: &mut Vm, obj: Handle, key: &str) -> EcmaResult<Vec<u8>> {
    let raw = get_required_str(vm, obj, key)?;
    base64url_decode(&raw)
        .ok_or_else(|| dom_exception("DataError", &format!("invalid base64url in JWK `{key}`")))
}

pub(super) fn parse_aes_gcm_key_length(vm: &mut Vm, alg_val: JsValue) -> EcmaResult<usize> {
    let Some(obj) = alg_val.as_handle() else {
        return Err(dom_exception(
            "SyntaxError",
            "AES-GCM algorithm must be an object",
        ));
    };
    let len_val = get_prop(vm, obj, "length")?;
    let len_bits = vm.to_number(len_val);
    if !len_bits.is_finite() {
        return Err(dom_exception(
            "OperationError",
            "AES-GCM length must be 128 or 256",
        ));
    }
    match len_bits as u32 {
        128 => Ok(16),
        256 => Ok(32),
        192 => Err(dom_exception(
            "NotSupportedError",
            "AES-192-GCM is not supported",
        )),
        _ => Err(dom_exception(
            "OperationError",
            "AES-GCM length must be 128 or 256",
        )),
    }
}

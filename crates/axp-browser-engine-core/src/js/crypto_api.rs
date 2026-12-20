//! Pure-Rust Web Crypto API (`crypto.getRandomValues`, `crypto.randomUUID`, `crypto.subtle`).

use boa_engine::object::ObjectInitializer;
use boa_engine::object::builtins::{
    AlignedVec, JsArray, JsArrayBuffer, JsFloat32Array, JsFloat64Array, JsPromise, JsTypedArray,
};
use boa_engine::property::Attribute;
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsString, JsValue,
    NativeFunction, Trace, js_string,
};
use ring::{digest, hmac};

use crate::js::web_apis::make_dom_exception_error;

const MAX_RANDOM_VALUES_BYTES: usize = 65_536;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HashAlg {
    Sha256,
    Sha384,
    Sha512,
}

impl HashAlg {
    fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_uppercase().as_str() {
            "SHA-256" => Some(Self::Sha256),
            "SHA-384" => Some(Self::Sha384),
            "SHA-512" => Some(Self::Sha512),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Sha256 => "SHA-256",
            Self::Sha384 => "SHA-384",
            Self::Sha512 => "SHA-512",
        }
    }

    fn digest_alg(self) -> &'static digest::Algorithm {
        match self {
            Self::Sha256 => &digest::SHA256,
            Self::Sha384 => &digest::SHA384,
            Self::Sha512 => &digest::SHA512,
        }
    }

    fn hmac_alg(self) -> hmac::Algorithm {
        match self {
            Self::Sha256 => hmac::HMAC_SHA256,
            Self::Sha384 => hmac::HMAC_SHA384,
            Self::Sha512 => hmac::HMAC_SHA512,
        }
    }
}

#[derive(Clone, Trace, Finalize, JsData)]
struct CryptoKeyData {
    #[unsafe_ignore_trace]
    hmac_key: hmac::Key,
    #[unsafe_ignore_trace]
    can_sign: bool,
    #[unsafe_ignore_trace]
    can_verify: bool,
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
            NativeFunction::from_fn_ptr(subtle_sign),
            js_string!("sign"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(subtle_verify),
            js_string!("verify"),
            4,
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

fn read_algorithm_name(val: &JsValue, context: &mut Context) -> JsResult<String> {
    if let Some(obj) = val.as_object() {
        return Ok(obj
            .get(js_string!("name"), context)?
            .to_string(context)?
            .to_std_string_escaped());
    }
    Ok(val.to_string(context)?.to_std_string_escaped())
}

fn parse_hash_algorithm(val: &JsValue, context: &mut Context) -> JsResult<HashAlg> {
    let name = read_algorithm_name(val, context)?;
    HashAlg::from_name(&name).ok_or_else(|| {
        make_dom_exception_error(
            context,
            &format!("unsupported digest algorithm `{name}`"),
            "NotSupportedError",
        )
    })
}

fn extract_buffer_bytes(val: &JsValue, context: &mut Context) -> JsResult<Vec<u8>> {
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

fn bytes_to_array_buffer(bytes: &[u8], context: &mut Context) -> JsResult<JsArrayBuffer> {
    let aligned = AlignedVec::from_iter(0, bytes.iter().copied());
    JsArrayBuffer::from_byte_block(aligned, context)
}

fn subtle_digest(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let alg = match parse_hash_algorithm(args.get_or_undefined(0), context) {
        Ok(a) => a,
        Err(err) => return Ok(JsPromise::reject(err, context).into()),
    };
    let data = match extract_buffer_bytes(args.get_or_undefined(1), context) {
        Ok(b) => b,
        Err(err) => return Ok(JsPromise::reject(err, context).into()),
    };
    let sum = digest::digest(alg.digest_alg(), &data);
    let buf = bytes_to_array_buffer(sum.as_ref(), context)?;
    Ok(JsPromise::resolve(JsValue::from(buf), context).into())
}

fn parse_key_usages(val: &JsValue, context: &mut Context) -> JsResult<(bool, bool, Vec<String>)> {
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
    let mut can_sign = false;
    let mut can_verify = false;
    let mut out = Vec::new();
    for idx in 0..len {
        let usage = arr
            .get(idx, context)?
            .to_string(context)?
            .to_std_string_escaped();
        match usage.as_str() {
            "sign" => {
                can_sign = true;
                out.push(usage);
            }
            "verify" => {
                can_verify = true;
                out.push(usage);
            }
            other => {
                return Err(make_dom_exception_error(
                    context,
                    &format!("unsupported key usage `{other}`"),
                    "SyntaxError",
                ));
            }
        }
    }
    if out.is_empty() {
        return Err(make_dom_exception_error(
            context,
            "keyUsages must not be empty",
            "SyntaxError",
        ));
    }
    Ok((can_sign, can_verify, out))
}

fn subtle_import_key(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let format = match args
        .get_or_undefined(0)
        .to_string(context)
        .map(|s| s.to_std_string_escaped())
    {
        Ok(s) => s,
        Err(err) => return Ok(JsPromise::reject(err, context).into()),
    };
    if !format.eq_ignore_ascii_case("raw") {
        let err = make_dom_exception_error(
            context,
            &format!("unsupported importKey format `{format}`"),
            "NotSupportedError",
        );
        return Ok(JsPromise::reject(err, context).into());
    }
    let key_bytes = match extract_buffer_bytes(args.get_or_undefined(1), context) {
        Ok(b) => b,
        Err(err) => return Ok(JsPromise::reject(err, context).into()),
    };
    if key_bytes.is_empty() {
        let err = make_dom_exception_error(context, "HMAC keyData must not be empty", "DataError");
        return Ok(JsPromise::reject(err, context).into());
    }
    let alg_val = args.get_or_undefined(2);
    let alg_name = match read_algorithm_name(alg_val, context) {
        Ok(name) => name,
        Err(err) => return Ok(JsPromise::reject(err, context).into()),
    };
    if !alg_name.eq_ignore_ascii_case("HMAC") {
        let err = make_dom_exception_error(
            context,
            &format!("unsupported importKey algorithm `{alg_name}`"),
            "NotSupportedError",
        );
        return Ok(JsPromise::reject(err, context).into());
    }
    let Some(alg_obj) = alg_val.as_object() else {
        let err =
            make_dom_exception_error(context, "HMAC algorithm must be an object", "SyntaxError");
        return Ok(JsPromise::reject(err, context).into());
    };
    let hash_val = match alg_obj.get(js_string!("hash"), context) {
        Ok(v) => v,
        Err(err) => return Ok(JsPromise::reject(err, context).into()),
    };
    let hash = match parse_hash_algorithm(&hash_val, context) {
        Ok(h) => h,
        Err(err) => return Ok(JsPromise::reject(err, context).into()),
    };
    let extractable = args.get_or_undefined(3).to_boolean();
    let (can_sign, can_verify, usages) = match parse_key_usages(args.get_or_undefined(4), context) {
        Ok(parsed) => parsed,
        Err(err) => return Ok(JsPromise::reject(err, context).into()),
    };
    let hmac_key = hmac::Key::new(hash.hmac_alg(), &key_bytes);

    Ok(JsPromise::resolve(
        build_crypto_key_object(
            hash,
            hmac_key,
            extractable,
            can_sign,
            can_verify,
            usages,
            context,
        ),
        context,
    )
    .into())
}

fn build_crypto_key_object(
    hash: HashAlg,
    hmac_key: hmac::Key,
    extractable: bool,
    can_sign: bool,
    can_verify: bool,
    usages: Vec<String>,
    context: &mut Context,
) -> JsObject {
    let hash_obj = ObjectInitializer::new(context)
        .property(
            js_string!("name"),
            JsString::from(hash.as_str()),
            Attribute::READONLY | Attribute::ENUMERABLE,
        )
        .build();
    let alg_meta = ObjectInitializer::new(context)
        .property(
            js_string!("name"),
            js_string!("HMAC"),
            Attribute::READONLY | Attribute::ENUMERABLE,
        )
        .property(
            js_string!("hash"),
            hash_obj,
            Attribute::READONLY | Attribute::ENUMERABLE,
        )
        .build();
    let usage_values: Vec<JsValue> = usages
        .into_iter()
        .map(|u| JsString::from(u).into())
        .collect();
    let usages_arr = JsArray::from_iter(usage_values, context);
    let attrs = Attribute::READONLY | Attribute::ENUMERABLE;
    ObjectInitializer::with_native_data(
        CryptoKeyData {
            hmac_key,
            can_sign,
            can_verify,
        },
        context,
    )
    .property(js_string!("type"), js_string!("secret"), attrs)
    .property(js_string!("extractable"), JsValue::from(extractable), attrs)
    .property(js_string!("algorithm"), alg_meta, attrs)
    .property(js_string!("usages"), usages_arr, attrs)
    .build()
}

fn extract_hmac_key(val: &JsValue) -> Option<CryptoKeyData> {
    let obj = val.as_object()?;
    let key = obj.downcast_ref::<CryptoKeyData>()?;
    Some(key.clone())
}

fn subtle_sign(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let alg_name = match read_algorithm_name(args.get_or_undefined(0), context) {
        Ok(name) => name,
        Err(err) => return Ok(JsPromise::reject(err, context).into()),
    };
    if !alg_name.eq_ignore_ascii_case("HMAC") {
        let err = make_dom_exception_error(
            context,
            &format!("unsupported sign algorithm `{alg_name}`"),
            "NotSupportedError",
        );
        return Ok(JsPromise::reject(err, context).into());
    }
    let Some(key_data) = extract_hmac_key(args.get_or_undefined(1)) else {
        let err = make_dom_exception_error(context, "invalid CryptoKey", "InvalidAccessError");
        return Ok(JsPromise::reject(err, context).into());
    };
    if !key_data.can_sign {
        let err = make_dom_exception_error(
            context,
            "CryptoKey does not support sign usage",
            "InvalidAccessError",
        );
        return Ok(JsPromise::reject(err, context).into());
    }
    let data = match extract_buffer_bytes(args.get_or_undefined(2), context) {
        Ok(b) => b,
        Err(err) => return Ok(JsPromise::reject(err, context).into()),
    };
    let tag = hmac::sign(&key_data.hmac_key, &data);
    let buf = bytes_to_array_buffer(tag.as_ref(), context)?;
    Ok(JsPromise::resolve(JsValue::from(buf), context).into())
}

fn subtle_verify(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let alg_name = match read_algorithm_name(args.get_or_undefined(0), context) {
        Ok(name) => name,
        Err(err) => return Ok(JsPromise::reject(err, context).into()),
    };
    if !alg_name.eq_ignore_ascii_case("HMAC") {
        let err = make_dom_exception_error(
            context,
            &format!("unsupported verify algorithm `{alg_name}`"),
            "NotSupportedError",
        );
        return Ok(JsPromise::reject(err, context).into());
    }
    let Some(key_data) = extract_hmac_key(args.get_or_undefined(1)) else {
        let err = make_dom_exception_error(context, "invalid CryptoKey", "InvalidAccessError");
        return Ok(JsPromise::reject(err, context).into());
    };
    if !key_data.can_verify {
        let err = make_dom_exception_error(
            context,
            "CryptoKey does not support verify usage",
            "InvalidAccessError",
        );
        return Ok(JsPromise::reject(err, context).into());
    }
    let sig = match extract_buffer_bytes(args.get_or_undefined(2), context) {
        Ok(b) => b,
        Err(err) => return Ok(JsPromise::reject(err, context).into()),
    };
    let data = match extract_buffer_bytes(args.get_or_undefined(3), context) {
        Ok(b) => b,
        Err(err) => return Ok(JsPromise::reject(err, context).into()),
    };
    let ok = hmac::verify(&key_data.hmac_key, &data, &sig).is_ok();
    Ok(JsPromise::resolve(JsValue::from(ok), context).into())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use crate::dom::{SlabDom, parse_html_chunked};
    use crate::js::backend::JsLimits;
    use crate::js::runtime::eval_script_on_dom_with_fetch;

    fn text_by_id(dom: &SlabDom, id: &str) -> String {
        let slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some(id))
            .expect("element with id");
        dom.text_content(slot.slot_index)
    }

    #[test]
    fn get_random_values_fills_int_array_and_rejects_oversize_and_float() {
        let mut dom = parse_html_chunked(
            r#"<html><body>
                <div id="ok"></div>
                <div id="quota"></div>
                <div id="float"></div>
            </body></html>"#,
        );
        let script = r#"
            const buf = new Uint8Array(32);
            const ret = crypto.getRandomValues(buf);
            document.getElementById('ok').textContent = String(ret === buf && buf.length === 32);
            try {
                crypto.getRandomValues(new Uint8Array(65537));
            } catch (e) {
                document.getElementById('quota').textContent = e.name;
            }
            try {
                crypto.getRandomValues(new Float32Array(4));
            } catch (e) {
                document.getElementById('float').textContent = e.name;
            }
        "#;
        let (_out, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            None,
            JsLimits::default(),
            &HashMap::new(),
            None,
        );
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(text_by_id(&dom, "ok"), "true");
        assert_eq!(text_by_id(&dom, "quota"), "QuotaExceededError");
        assert_eq!(text_by_id(&dom, "float"), "TypeMismatchError");
    }

    #[test]
    fn random_uuid_matches_rfc4122_v4_format() {
        let mut dom = parse_html_chunked(r#"<html><body><div id="u"></div></body></html>"#);
        let script = r#"document.getElementById('u').textContent = crypto.randomUUID();"#;
        let (_out, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            None,
            JsLimits::default(),
            &HashMap::new(),
            None,
        );
        assert!(err.is_none(), "unexpected error: {err:?}");
        let uuid = text_by_id(&dom, "u");
        assert_eq!(uuid.len(), 36);
        let bytes = uuid.as_bytes();
        assert_eq!(bytes[8], b'-');
        assert_eq!(bytes[13], b'-');
        assert_eq!(bytes[14], b'4');
        assert_eq!(bytes[18], b'-');
        assert!(matches!(bytes[19], b'8' | b'9' | b'a' | b'b'));
        assert_eq!(bytes[23], b'-');
    }

    #[test]
    fn subtle_digest_sha256_matches_known_vector() {
        let mut dom = parse_html_chunked(r#"<html><body><div id="h"></div></body></html>"#);
        let script = r#"
            const data = new Uint8Array([97, 98, 99]); // "abc"
            crypto.subtle.digest("SHA-256", data).then(function(buf) {
                const bytes = new Uint8Array(buf);
                let hex = "";
                for (let i = 0; i < bytes.length; i++) {
                    hex += bytes[i].toString(16).padStart(2, "0");
                }
                document.getElementById('h').textContent = hex;
            });
        "#;
        let (_out, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            None,
            JsLimits::default(),
            &HashMap::new(),
            None,
        );
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(
            text_by_id(&dom, "h"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn subtle_hmac_sha256_round_trip_and_tamper_rejection() {
        let mut dom = parse_html_chunked(r#"<html><body><div id="r"></div></body></html>"#);
        let script = r#"
            const keyBytes = new Uint8Array([1, 2, 3, 4, 5, 6, 7, 8]);
            const msg = new Uint8Array([104, 101, 108, 108, 111]);
            const badMsg = new Uint8Array([104, 101, 108, 108, 112]);
            crypto.subtle.importKey("raw", keyBytes, { name: "HMAC", hash: "SHA-256" }, false, ["sign", "verify"])
                .then(function(key) {
                    return crypto.subtle.sign("HMAC", key, msg).then(function(sig) {
                        return Promise.all([
                            crypto.subtle.verify("HMAC", key, sig, msg),
                            crypto.subtle.verify("HMAC", key, sig, badMsg)
                        ]);
                    });
                })
                .then(function(results) {
                    document.getElementById('r').textContent = String(results[0]) + ":" + String(results[1]);
                });
        "#;
        let (_out, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            None,
            JsLimits::default(),
            &HashMap::new(),
            None,
        );
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(text_by_id(&dom, "r"), "true:false");
    }
}

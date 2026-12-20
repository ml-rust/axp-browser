//! Global `Blob` constructor and bounded `blob:` object URL store.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use boa_engine::object::builtins::{
    AlignedVec, JsArrayBuffer, JsPromise, JsTypedArray, JsUint8Array,
};
use boa_engine::object::{FunctionObjectBuilder, ObjectInitializer};
use boa_engine::property::Attribute;
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsString, JsValue,
    NativeFunction, Trace, js_string,
};

use crate::js::fetch_response::ResponseBlobData;
use crate::js::web_apis::make_dom_exception_error;

/// Maximum number of live `blob:` object URLs stored in one realm.
const MAX_BLOB_URLS: usize = 1_024;
/// Aggregate byte quota for all live `blob:` object URLs in one realm (`128 MiB`).
const MAX_BLOB_TOTAL_BYTES: usize = 128 * 1024 * 1024;
/// Maximum byte size assembled inside a single `Blob` constructor call (`16 MiB`).
const MAX_BLOB_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Trace, Finalize, JsData)]
struct BlobData {
    #[unsafe_ignore_trace]
    bytes: Rc<Vec<u8>>,
    #[unsafe_ignore_trace]
    mime_type: String,
}

#[derive(Default, Trace, Finalize, JsData)]
struct BlobStore {
    #[unsafe_ignore_trace]
    blobs: RefCell<HashMap<String, (Vec<u8>, String)>>,
    #[unsafe_ignore_trace]
    total_bytes: Cell<usize>,
    #[unsafe_ignore_trace]
    next_id: Cell<u64>,
}

/// Look up a `blob:` URL created via `URL.createObjectURL(blob)`.
pub(crate) fn lookup_blob(context: &Context, url: &str) -> Option<(Vec<u8>, String)> {
    context
        .get_data::<BlobStore>()?
        .blobs
        .try_borrow()
        .ok()?
        .get(url)
        .cloned()
}

/// Return a cloned snapshot of all live `blob:` URLs registered in `context`.
pub(crate) fn snapshot_blobs(context: &Context) -> HashMap<String, (Vec<u8>, String)> {
    context
        .get_data::<BlobStore>()
        .and_then(|store| store.blobs.try_borrow().ok())
        .map(|map| map.clone())
        .unwrap_or_default()
}

/// Register the global `Blob` constructor.
pub(crate) fn install_blob_api(context: &mut Context, window_obj: &JsObject) -> JsResult<()> {
    context.insert_data(BlobStore::default());
    let ctor = FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(blob_ctor))
        .name(js_string!("Blob"))
        .length(0)
        .constructor(true)
        .build();
    window_obj.set(js_string!("Blob"), ctor.clone(), false, context)?;
    context.register_global_property(js_string!("Blob"), ctor, Attribute::all())?;
    Ok(())
}

/// Register a `Blob` or `ResponseBlobData` object as a `blob:` URL if `obj` matches.
///
/// Returns `Ok(None)` when `obj` is not a blob-backed object.
pub(crate) fn register_blob_url(obj: &JsObject, context: &mut Context) -> JsResult<Option<String>> {
    let blob_entry = obj
        .downcast_ref::<BlobData>()
        .map(|b| (b.bytes.as_ref().clone(), b.mime_type.clone()))
        .or_else(|| {
            obj.downcast_ref::<ResponseBlobData>()
                .map(|b| (b.bytes.clone(), b.content_type.clone()))
        });
    let Some(entry) = blob_entry else {
        return Ok(None);
    };
    let added = entry.0.len();
    let url = {
        let store = context
            .get_data::<BlobStore>()
            .ok_or_else(|| JsNativeError::error().with_message("blob store not initialized"))?;
        let mut map = store
            .blobs
            .try_borrow_mut()
            .map_err(|_| JsNativeError::error().with_message("blob store re-entrancy error"))?;
        let next_total = store.total_bytes.get().saturating_add(added);
        if map.len() >= MAX_BLOB_URLS || next_total > MAX_BLOB_TOTAL_BYTES {
            None
        } else {
            let id = store.next_id.get().wrapping_add(1);
            store.next_id.set(id);
            let url = format!("blob:axp://{id}");
            store.total_bytes.set(next_total);
            map.insert(url.clone(), entry);
            Some(url)
        }
    };
    let Some(url) = url else {
        return Err(make_dom_exception_error(
            context,
            "Blob object URL quota exceeded",
            "QuotaExceededError",
        ));
    };
    Ok(Some(url))
}

/// Revoke a `blob:` URL previously registered via [`register_blob_url`].
pub(crate) fn revoke_blob_url(context: &Context, url: &str) {
    if let Some(store) = context.get_data::<BlobStore>()
        && let Ok(mut map) = store.blobs.try_borrow_mut()
        && let Some((bytes, _)) = map.remove(url)
    {
        store
            .total_bytes
            .set(store.total_bytes.get().saturating_sub(bytes.len()));
    }
}

fn build_blob_object(bytes: Vec<u8>, mime_type: String, context: &mut Context) -> JsObject {
    let size = bytes.len() as f64;
    let mime_val = JsString::from(mime_type.as_str());
    let attrs = Attribute::READONLY | Attribute::ENUMERABLE;
    ObjectInitializer::with_native_data(
        BlobData {
            bytes: Rc::new(bytes),
            mime_type,
        },
        context,
    )
    .property(js_string!("size"), size, attrs)
    .property(js_string!("type"), mime_val, attrs)
    .function(
        NativeFunction::from_fn_ptr(blob_text),
        js_string!("text"),
        0,
    )
    .function(
        NativeFunction::from_fn_ptr(blob_array_buffer),
        js_string!("arrayBuffer"),
        0,
    )
    .function(
        NativeFunction::from_fn_ptr(blob_bytes),
        js_string!("bytes"),
        0,
    )
    .function(
        NativeFunction::from_fn_ptr(blob_slice),
        js_string!("slice"),
        2,
    )
    .build()
}

fn append_blob_part(val: &JsValue, out: &mut Vec<u8>, context: &mut Context) -> JsResult<()> {
    if let Some(obj) = val.as_object() {
        if let Some(blob) = obj.downcast_ref::<BlobData>() {
            out.extend_from_slice(&blob.bytes);
            return Ok(());
        }
        if let Ok(ab) = JsArrayBuffer::from_object(obj.clone()) {
            if let Some(data) = ab.data() {
                out.extend_from_slice(&data);
            }
            return Ok(());
        }
        if let Ok(typed) = JsTypedArray::from_object(obj.clone()) {
            let (len, offset) = (typed.byte_length(context)?, typed.byte_offset(context)?);
            if let Some(buf_obj) = typed.buffer(context)?.as_object()
                && let Ok(ab) = JsArrayBuffer::from_object(buf_obj)
                && let Some(data) = ab.data()
                && let Some(end) = offset.checked_add(len)
                && let Some(slice) = data.get(offset..end)
            {
                out.extend_from_slice(slice);
            }
            return Ok(());
        }
    }
    out.extend_from_slice(val.to_string(context)?.to_std_string_escaped().as_bytes());
    Ok(())
}

fn blob_ctor(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let mut bytes = Vec::new();
    if let Some(parts_obj) = args.first().and_then(JsValue::as_object) {
        let len = parts_obj
            .get(js_string!("length"), context)?
            .to_u32(context)? as usize;
        for idx in 0..len {
            append_blob_part(&parts_obj.get(idx, context)?, &mut bytes, context)?;
            if bytes.len() > MAX_BLOB_BYTES {
                return Err(make_dom_exception_error(
                    context,
                    "Blob byte quota (16 MiB) exceeded",
                    "QuotaExceededError",
                ));
            }
        }
    }
    let mime_type = match args.get(1).and_then(JsValue::as_object) {
        Some(opts) => {
            let t = opts.get(js_string!("type"), context)?;
            if t.is_undefined() {
                String::new()
            } else {
                t.to_string(context)?
                    .to_std_string_escaped()
                    .to_ascii_lowercase()
            }
        }
        None => String::new(),
    };
    Ok(build_blob_object(bytes, mime_type, context).into())
}

fn read_blob_data(this: &JsValue) -> JsResult<(Vec<u8>, String)> {
    let obj = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid Blob receiver"))?;
    let data = obj
        .downcast_ref::<BlobData>()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid Blob receiver"))?;
    Ok((data.bytes.as_ref().clone(), data.mime_type.clone()))
}

fn blob_text(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (bytes, _) = read_blob_data(this)?;
    Ok(JsPromise::resolve(
        JsString::from(String::from_utf8_lossy(&bytes).into_owned()),
        context,
    )
    .into())
}

fn blob_array_buffer(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (bytes, _) = read_blob_data(this)?;
    let ab = JsArrayBuffer::from_byte_block(AlignedVec::from_iter(0, bytes), context)?;
    Ok(JsPromise::resolve(ab, context).into())
}

fn blob_bytes(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (bytes, _) = read_blob_data(this)?;
    Ok(JsPromise::resolve(JsUint8Array::from_iter(bytes, context)?, context).into())
}

fn blob_slice(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (bytes, orig_mime) = read_blob_data(this)?;
    let len = bytes.len() as i64;
    let mut idx = |v: &JsValue, def: i64| -> i64 {
        if v.is_undefined() {
            return def;
        }
        let n = v.to_number(context).unwrap_or(def as f64);
        let i = if n.is_finite() { n as i64 } else { def };
        if i < 0 { (len + i).max(0) } else { i.min(len) }
    };
    let (start, end) = (
        idx(args.get_or_undefined(0), 0) as usize,
        idx(args.get_or_undefined(1), len) as usize,
    );
    let sliced = if start < end {
        bytes[start..end].to_vec()
    } else {
        Vec::new()
    };
    let mime = match args.get(2).filter(|v| !v.is_undefined()) {
        Some(v) => v
            .to_string(context)?
            .to_std_string_escaped()
            .to_ascii_lowercase(),
        None => orig_mime,
    };
    Ok(build_blob_object(sliced, mime, context).into())
}

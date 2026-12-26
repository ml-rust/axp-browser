//! Global `Blob` constructor and bounded `blob:` object URL store for `ecmar`.

use std::any::Any;
use std::collections::HashMap;
use std::rc::Rc;

use ecmar::heap::{CellRef, HeapObject, JsArrayBuffer, JsTypedArray, TypedArrayKind};
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{
    arg, arg_str, define_method, define_readonly_prop, dom_exception, get_prop, get_this_data,
    get_vm_data, get_vm_data_mut, install_host_data_object, js_num, js_str, make_resolved_promise,
    set_prop, set_vm_data, type_error,
};
use crate::js::fetch_response::ResponseBlobData;

/// Maximum number of live `blob:` object URLs stored in one realm.
const MAX_BLOB_URLS: usize = 2_048;
/// Aggregate byte quota for all live `blob:` object URLs in one realm (`128 MiB`).
const MAX_BLOB_TOTAL_BYTES: usize = 256 * 1024 * 1024;
/// Maximum byte size assembled inside a single `Blob` constructor call (`16 MiB`).
const MAX_BLOB_BYTES: usize = 16 * 1024 * 1024;

/// Opaque backing storage attached to JS `Blob` objects.
#[derive(Clone, Debug)]
pub(crate) struct BlobData {
    pub(crate) bytes: Rc<Vec<u8>>,
    pub(crate) mime_type: String,
}

impl HostData for BlobData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[derive(Clone)]
struct BlobEntry {
    bytes: Vec<u8>,
    mime_type: String,
    doc_id: Option<u32>,
}

#[derive(Default)]
struct BlobStore {
    blobs: HashMap<String, BlobEntry>,
    total_bytes: usize,
    next_id: u64,
}

/// Look up a `blob:` URL created via `URL.createObjectURL(blob)`.
#[must_use]
pub(crate) fn lookup_blob(vm: &Vm, url: &str) -> Option<(Vec<u8>, String)> {
    let entry = get_vm_data::<BlobStore>(vm)?.blobs.get(url)?;
    Some((entry.bytes.clone(), entry.mime_type.clone()))
}

/// Return a cloned snapshot of all live `blob:` URLs registered in `vm`.
#[cfg(test)]
#[must_use]
pub(crate) fn snapshot_blobs(vm: &Vm) -> HashMap<String, (Vec<u8>, String)> {
    get_vm_data::<BlobStore>(vm)
        .map(|store| {
            store
                .blobs
                .iter()
                .map(|(url, entry)| (url.clone(), (entry.bytes.clone(), entry.mime_type.clone())))
                .collect()
        })
        .unwrap_or_default()
}

/// Register the global `Blob` constructor.
pub(crate) fn install_blob_api(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    set_vm_data(vm, BlobStore::default());
    let (ctor_handle, proto) = vm.create_constructor(Box::new(blob_ctor))?;
    crate::js::ecmar_rt::define_to_string_tag(vm, proto, "Blob")?;
    let ctor_val = JsValue::from_handle(ctor_handle);
    set_prop(vm, window, "Blob", ctor_val)?;
    vm.set_global("Blob", ctor_val);
    Ok(())
}

/// Alias for [`install_blob_api`].
#[allow(dead_code)]
pub(crate) fn install_blob_constructor(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    install_blob_api(vm, window)
}

/// Register a `Blob` or `ResponseBlobData` object as a `blob:` URL if `obj` matches.
///
/// Returns `Ok(None)` when `obj` is not a blob-backed object.
pub(crate) fn register_blob_url(vm: &mut Vm, obj: Handle) -> EcmaResult<Option<String>> {
    let entry = vm
        .host_data::<BlobData>(obj)
        .map(|b| (b.bytes.as_ref().clone(), b.mime_type.clone()))
        .or_else(|| {
            vm.host_data::<ResponseBlobData>(obj)
                .map(|b| (b.bytes.clone(), b.content_type.clone()))
        });
    let Some(entry) = entry else {
        return Ok(None);
    };
    let doc_id = with_bridge(vm, |state| state.active_doc).unwrap_or(None);
    let added = entry.0.len();
    let store =
        get_vm_data_mut::<BlobStore>(vm).ok_or_else(|| type_error("blob store not initialized"))?;
    let next_total = store.total_bytes.saturating_add(added);
    if store.blobs.len() >= MAX_BLOB_URLS || next_total > MAX_BLOB_TOTAL_BYTES {
        return Err(dom_exception(
            "QuotaExceededError",
            "Blob object URL quota exceeded",
        ));
    }
    store.next_id = store.next_id.wrapping_add(1);
    let url = format!("blob:axp://{}", store.next_id);
    store.total_bytes = next_total;
    store.blobs.insert(
        url.clone(),
        BlobEntry {
            bytes: entry.0,
            mime_type: entry.1,
            doc_id,
        },
    );
    Ok(Some(url))
}

/// Revoke a `blob:` URL previously registered via [`register_blob_url`].
pub(crate) fn revoke_blob_url(vm: &mut Vm, url: &str) {
    if let Some(store) = get_vm_data_mut::<BlobStore>(vm)
        && let Some(entry) = store.blobs.remove(url)
    {
        store.total_bytes = store.total_bytes.saturating_sub(entry.bytes.len());
    }
}

/// Revoke all `blob:` object URLs created while child iframe `doc_id` was active.
pub(crate) fn evict_doc_blobs(vm: &mut Vm, doc_id: u32) {
    if let Some(store) = get_vm_data_mut::<BlobStore>(vm) {
        let mut freed = 0usize;
        store.blobs.retain(|_, entry| {
            if entry.doc_id == Some(doc_id) {
                freed = freed.saturating_add(entry.bytes.len());
                false
            } else {
                true
            }
        });
        store.total_bytes = store.total_bytes.saturating_sub(freed);
    }
}

/// Construct a JS `Blob` object backed by `bytes` and `mime_type`.
pub(crate) fn make_blob_object(
    bytes: Vec<u8>,
    mime_type: String,
    vm: &mut Vm,
) -> EcmaResult<Handle> {
    let size = bytes.len() as f64;
    let obj = install_host_data_object(
        vm,
        vm.object_proto(),
        BlobData {
            bytes: Rc::new(bytes),
            mime_type: mime_type.clone(),
        },
    )?;
    let mime_val = js_str(vm, &mime_type)?;
    define_readonly_prop(vm, obj, "size", js_num(size))?;
    define_readonly_prop(vm, obj, "type", mime_val)?;
    define_method(vm, obj, "text", Box::new(blob_text))?;
    define_method(vm, obj, "arrayBuffer", Box::new(blob_array_buffer))?;
    define_method(vm, obj, "bytes", Box::new(blob_bytes))?;
    define_method(vm, obj, "slice", Box::new(blob_slice))?;
    Ok(obj)
}

fn append_blob_part(val: JsValue, out: &mut Vec<u8>, vm: &Vm) {
    if let Some(handle) = val.as_handle() {
        if let Some(blob) = vm.host_data::<BlobData>(handle) {
            out.extend_from_slice(&blob.bytes);
            return;
        }
        match vm.heap.cell(handle) {
            Some(CellRef::ArrayBuffer(ab)) => {
                out.extend_from_slice(&ab.data);
                return;
            }
            Some(CellRef::TypedArray(ta)) => {
                let byte_len = ta.length.saturating_mul(ta.kind.byte_width());
                if let Some(data) = vm.heap.buffer_bytes(ta.buffer)
                    && let Some(end) = ta.byte_offset.checked_add(byte_len)
                    && let Some(slice) = data.get(ta.byte_offset..end)
                {
                    out.extend_from_slice(slice);
                }
                return;
            }
            _ => {}
        }
    }
    out.extend_from_slice(vm.format_value(val).as_bytes());
}

fn blob_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let mut bytes = Vec::new();
    if let Some(parts_handle) = arg(args, 0).as_handle() {
        let len_val = get_prop(vm, parts_handle, "length")?;
        let len = vm.to_number(len_val).max(0.0) as usize;
        for idx in 0..len {
            let item = get_prop(vm, parts_handle, &idx.to_string())?;
            append_blob_part(item, &mut bytes, vm);
            if bytes.len() > MAX_BLOB_BYTES {
                return Err(dom_exception(
                    "QuotaExceededError",
                    "Blob byte quota (16 MiB) exceeded",
                ));
            }
        }
    }
    let mime_type = match arg(args, 1).as_handle() {
        Some(opts) => {
            let t = get_prop(vm, opts, "type")?;
            if t.is_undefined() {
                String::new()
            } else {
                vm.format_value(t).to_ascii_lowercase()
            }
        }
        None => String::new(),
    };
    let obj = make_blob_object(bytes, mime_type, vm)?;
    Ok(JsValue::from_handle(obj))
}

fn read_blob_data(vm: &Vm, this: JsValue) -> EcmaResult<(Vec<u8>, String)> {
    let data =
        get_this_data::<BlobData>(vm, this).ok_or_else(|| type_error("invalid Blob receiver"))?;
    Ok((data.bytes.as_ref().clone(), data.mime_type.clone()))
}

fn blob_text(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (bytes, _) = read_blob_data(vm, this)?;
    let text = js_str(vm, &String::from_utf8_lossy(&bytes))?;
    make_resolved_promise(vm, text)
}

fn blob_array_buffer(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (bytes, _) = read_blob_data(vm, this)?;
    let ab = vm
        .heap
        .alloc(HeapObject::ArrayBuffer(Box::new(JsArrayBuffer {
            data: bytes,
            max_byte_length: None,
            detached: false,
            immutable: false,
            dirty: false,
            on_before_read: None,
        })))?;
    make_resolved_promise(vm, JsValue::from_handle(ab))
}

fn blob_bytes(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (bytes, _) = read_blob_data(vm, this)?;
    let length = bytes.len();
    let buffer = vm
        .heap
        .alloc(HeapObject::ArrayBuffer(Box::new(JsArrayBuffer {
            data: bytes,
            max_byte_length: None,
            detached: false,
            immutable: false,
            dirty: false,
            on_before_read: None,
        })))?;
    let ta = vm.heap.alloc(HeapObject::TypedArray(JsTypedArray {
        kind: TypedArrayKind::Uint8,
        buffer,
        byte_offset: 0,
        length,
        auto_length: false,
    }))?;
    make_resolved_promise(vm, JsValue::from_handle(ta))
}

fn blob_slice(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (bytes, orig_mime) = read_blob_data(vm, this)?;
    let len = bytes.len() as i64;
    let resolve_idx = |v: JsValue, def: i64| -> i64 {
        if v.is_undefined() {
            return def;
        }
        let n = vm.to_number(v);
        let i = if n.is_finite() { n as i64 } else { def };
        if i < 0 { (len + i).max(0) } else { i.min(len) }
    };
    let start = resolve_idx(arg(args, 0), 0) as usize;
    let end = resolve_idx(arg(args, 1), len) as usize;
    let sliced = if start < end {
        bytes[start..end].to_vec()
    } else {
        Vec::new()
    };
    let mime = if !arg(args, 2).is_undefined() {
        arg_str(vm, args, 2).to_ascii_lowercase()
    } else {
        orig_mime
    };
    let obj = make_blob_object(sliced, mime, vm)?;
    Ok(JsValue::from_handle(obj))
}

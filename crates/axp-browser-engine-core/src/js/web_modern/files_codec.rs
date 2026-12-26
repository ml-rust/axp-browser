use std::any::Any;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::dom::NodeKind;
use crate::js::blob::BlobData;
use crate::js::ecmar_rt::{
    alloc_object, arg, arg_str, define_accessor, define_method, define_readonly_prop,
    dom_exception, get_prop, get_this_data, get_vm_data, get_vm_data_mut, install_host_data_object,
    js_bool, js_null, js_num, js_str, js_undef, make_resolved_promise, pin_internal_gc_root,
    range_error, set_prop, set_vm_data, type_error,
};
use crate::js::fetch_response::{alloc_array_buffer, alloc_uint8_array};
use crate::js::iframe::with_target_dom;
use crate::js::iframe_lifecycle::{active_doc_id, call_in_doc};
use crate::js::streams::make_byte_readable_stream;

use super::install::{extract_bytes_from_val, is_callable};

const MAX_FILE_BYTES: usize = 16 * 1024 * 1024;

pub(super) fn file_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let mut bytes = Vec::new();
    if let Some(parts) = arg(args, 0).as_handle() {
        let len = get_prop(vm, parts, "length")
            .map(|v| vm.to_number(v).max(0.0) as usize)
            .unwrap_or(0);
        for i in 0..len {
            let item = get_prop(vm, parts, &i.to_string())?;
            if let Some(b) = extract_bytes_from_val(vm, item) {
                bytes.extend_from_slice(&b);
            } else {
                bytes.extend_from_slice(vm.format_value(item).as_bytes());
            }
            if bytes.len() > MAX_FILE_BYTES {
                return Err(dom_exception("QuotaExceededError", "File exceeds 16 MiB"));
            }
        }
    }
    let opts = arg(args, 2).as_handle();
    let mime = opts
        .and_then(|o| get_prop(vm, o, "type").ok())
        .filter(|v| !v.is_undefined())
        .map(|v| vm.format_value(v).to_ascii_lowercase())
        .unwrap_or_default();
    let last_mod = opts
        .and_then(|o| get_prop(vm, o, "lastModified").ok())
        .filter(|v| !v.is_undefined())
        .map_or(0.0, |v| vm.to_number(v));
    Ok(JsValue::from_handle(make_file_object(
        vm,
        bytes,
        arg_str(vm, args, 1),
        mime,
        last_mod,
    )?))
}

fn make_file_object(
    vm: &mut Vm,
    bytes: Vec<u8>,
    name: String,
    mime: String,
    last_mod: f64,
) -> EcmaResult<Handle> {
    let size = bytes.len() as f64;
    let obj = install_host_data_object(
        vm,
        vm.object_proto(),
        BlobData {
            bytes: Rc::new(bytes),
            mime_type: mime.clone(),
        },
    )?;
    let (name_v, mime_v) = (js_str(vm, &name)?, js_str(vm, &mime)?);
    define_readonly_prop(vm, obj, "name", name_v)?;
    define_readonly_prop(vm, obj, "lastModified", js_num(last_mod))?;
    define_readonly_prop(vm, obj, "size", js_num(size))?;
    define_readonly_prop(vm, obj, "type", mime_v)?;
    define_method(
        vm,
        obj,
        "text",
        Box::new(|vm, this, _| {
            let bytes = get_this_data::<BlobData>(vm, this)
                .ok_or_else(|| type_error("invalid File"))?
                .bytes
                .as_ref()
                .clone();
            let v = js_str(vm, &String::from_utf8_lossy(&bytes))?;
            make_resolved_promise(vm, v)
        }),
    )?;
    define_method(
        vm,
        obj,
        "arrayBuffer",
        Box::new(|vm, this, _| {
            let bytes = get_this_data::<BlobData>(vm, this)
                .ok_or_else(|| type_error("invalid File"))?
                .bytes
                .as_ref()
                .clone();
            let ab = alloc_array_buffer(vm, bytes)?;
            make_resolved_promise(vm, JsValue::from_handle(ab))
        }),
    )?;
    define_method(vm, obj, "slice", Box::new(file_slice))?;
    define_method(
        vm,
        obj,
        "stream",
        Box::new(|vm, this, _| {
            let bytes = get_this_data::<BlobData>(vm, this)
                .ok_or_else(|| type_error("invalid File"))?
                .bytes
                .as_ref()
                .clone();
            Ok(JsValue::from_handle(make_byte_readable_stream(vm, bytes)?))
        }),
    )?;
    Ok(obj)
}

fn file_slice(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (bytes, orig_mime) = {
        let d = get_this_data::<BlobData>(vm, this).ok_or_else(|| type_error("invalid File"))?;
        (d.bytes.as_ref().clone(), d.mime_type.clone())
    };
    let len = bytes.len() as i64;
    let clamp = |v: JsValue, def: i64| {
        let n = if v.is_undefined() {
            def
        } else {
            vm.to_number(v) as i64
        };
        if n < 0 {
            (len + n).max(0) as usize
        } else {
            n.min(len) as usize
        }
    };
    let (s, e) = (clamp(arg(args, 0), 0), clamp(arg(args, 1), len));
    let sliced = if s < e {
        bytes[s..e].to_vec()
    } else {
        Vec::new()
    };
    let mime = if arg(args, 2).is_undefined() {
        orig_mime
    } else {
        arg_str(vm, args, 2).to_ascii_lowercase()
    };
    Ok(JsValue::from_handle(make_file_object(
        vm,
        sliced,
        String::new(),
        mime,
        0.0,
    )?))
}

struct FileReaderData {
    doc_id: Option<u32>,
}

impl HostData for FileReaderData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

pub(super) fn file_reader_ctor(
    vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = active_doc_id(vm);
    let obj = install_host_data_object(vm, vm.object_proto(), FileReaderData { doc_id })?;
    set_prop(vm, obj, "readyState", js_num(0.0))?;
    for k in ["result", "onload", "onerror", "onloadend"] {
        set_prop(vm, obj, k, js_null())?;
    }
    define_method(
        vm,
        obj,
        "readAsText",
        Box::new(|vm, this, args| {
            let obj = this
                .as_handle()
                .ok_or_else(|| type_error("invalid FileReader"))?;
            let v = js_str(
                vm,
                &String::from_utf8_lossy(
                    &extract_bytes_from_val(vm, arg(args, 0)).unwrap_or_default(),
                ),
            )?;
            finish_fr(vm, obj, v)
        }),
    )?;
    define_method(
        vm,
        obj,
        "readAsArrayBuffer",
        Box::new(|vm, this, args| {
            let obj = this
                .as_handle()
                .ok_or_else(|| type_error("invalid FileReader"))?;
            let ab = alloc_array_buffer(
                vm,
                extract_bytes_from_val(vm, arg(args, 0)).unwrap_or_default(),
            )?;
            finish_fr(vm, obj, JsValue::from_handle(ab))
        }),
    )?;
    define_method(vm, obj, "readAsDataURL", Box::new(fr_read_as_data_url))?;
    define_method(
        vm,
        obj,
        "abort",
        Box::new(|vm, this, _| {
            if let Some(obj) = this.as_handle() {
                set_prop(vm, obj, "readyState", js_num(2.0))?;
                set_prop(vm, obj, "result", js_null())?;
                fire_fr_event(vm, obj, "onloadend")?;
            }
            Ok(js_undef())
        }),
    )?;
    Ok(JsValue::from_handle(obj))
}

fn fire_fr_event(vm: &mut Vm, obj: Handle, prop: &str) -> EcmaResult<()> {
    let cb = get_prop(vm, obj, prop)?;
    if is_callable(cb) {
        let doc_id = vm.host_data::<FileReaderData>(obj).and_then(|d| d.doc_id);
        let ev = alloc_object(vm)?;
        set_prop(vm, ev, "target", JsValue::from_handle(obj))?;
        let _ = call_in_doc(
            vm,
            doc_id,
            cb,
            JsValue::from_handle(obj),
            &[JsValue::from_handle(ev)],
        )?;
    }
    Ok(())
}

#[derive(Default)]
struct FileReaderQueue {
    entries: Vec<(Handle, JsValue)>,
}

impl HostData for FileReaderQueue {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for &(obj, result) in &self.entries {
            visitor(JsValue::from_handle(obj));
            visitor(result);
        }
    }
}

#[derive(Clone, Copy)]
struct FileReaderQueueRoot(Handle);

fn ensure_file_reader_queue(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<FileReaderQueueRoot>(vm).copied() {
        return Ok(root.0);
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::new(FileReaderQueue::default()))?;
    pin_internal_gc_root(vm, holder);
    set_vm_data(vm, FileReaderQueueRoot(holder));
    Ok(holder)
}

fn deliver_next_file_reader(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let next = get_vm_data::<FileReaderQueueRoot>(vm)
        .copied()
        .and_then(|root| vm.host_data_mut::<FileReaderQueue>(root.0))
        .and_then(|q| {
            if q.entries.is_empty() {
                None
            } else {
                Some(q.entries.remove(0))
            }
        });
    let Some((obj, result)) = next else {
        return Ok(js_undef());
    };
    set_prop(vm, obj, "readyState", js_num(2.0))?;
    set_prop(vm, obj, "result", result)?;
    fire_fr_event(vm, obj, "onload")?;
    fire_fr_event(vm, obj, "onloadend")?;
    Ok(js_undef())
}

fn finish_fr(vm: &mut Vm, obj: Handle, result: JsValue) -> EcmaResult<JsValue> {
    set_prop(vm, obj, "readyState", js_num(1.0))?;
    let root = ensure_file_reader_queue(vm)?;
    if let Some(q) = vm.host_data_mut::<FileReaderQueue>(root) {
        q.entries.push((obj, result));
    }
    let cb = vm.alloc_host_method(Box::new(deliver_next_file_reader))?;
    crate::js::web_apis::push_zero_delay_task(vm, cb, None)?;
    Ok(js_undef())
}

fn fr_read_as_data_url(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let obj = this
        .as_handle()
        .ok_or_else(|| type_error("invalid FileReader"))?;
    let bytes = extract_bytes_from_val(vm, arg(args, 0)).unwrap_or_default();
    let mime = arg(args, 0)
        .as_handle()
        .and_then(|h| vm.host_data::<BlobData>(h))
        .map(|b| b.mime_type.as_str())
        .filter(|m| !m.is_empty())
        .unwrap_or("application/octet-stream");
    let v = js_str(vm, &format!("data:{mime};base64,{}", base64_encode(&bytes)))?;
    finish_fr(vm, obj, v)
}

fn base64_encode(input: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for c in input.chunks(3) {
        let n = ((c[0] as u32) << 16)
            | ((c.get(1).copied().unwrap_or(0) as u32) << 8)
            | c.get(2).copied().unwrap_or(0) as u32;
        out.push(T[((n >> 18) & 63) as usize] as char);
        out.push(T[((n >> 12) & 63) as usize] as char);
        out.push(if c.len() > 1 {
            T[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if c.len() > 2 {
            T[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

struct TextDecoderData {
    encoding: String,
    fatal: bool,
    ignore_bom: bool,
    pending: RefCell<Vec<u8>>,
}

impl HostData for TextDecoderData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

pub(super) fn text_encoder_ctor(
    vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let obj = alloc_object(vm)?;
    let enc = js_str(vm, "utf-8")?;
    define_readonly_prop(vm, obj, "encoding", enc)?;
    define_method(
        vm,
        obj,
        "encode",
        Box::new(|vm, _, args| {
            Ok(JsValue::from_handle(alloc_uint8_array(
                vm,
                arg_str(vm, args, 0).into_bytes(),
            )?))
        }),
    )?;
    define_method(vm, obj, "encodeInto", Box::new(te_encode_into))?;
    Ok(JsValue::from_handle(obj))
}

fn te_encode_into(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let src = arg_str(vm, args, 0);
    let dst_h = arg(args, 1)
        .as_handle()
        .ok_or_else(|| type_error("encodeInto expects Uint8Array"))?;
    let (buffer, byte_offset, length) = match vm.heap.typed_array(dst_h) {
        Some(ta) => (ta.buffer, ta.byte_offset, ta.length),
        None => return Err(type_error("encodeInto expects Uint8Array")),
    };
    let (mut read, mut written, mut buf) = (0usize, 0usize, [0u8; 4]);
    if let Some(target) = vm.heap.buffer_bytes_mut(buffer) {
        for ch in src.chars() {
            let enc = ch.encode_utf8(&mut buf).as_bytes();
            if written + enc.len() > length {
                break;
            }
            if let Some(sl) =
                target.get_mut(byte_offset + written..byte_offset + written + enc.len())
            {
                sl.copy_from_slice(enc);
                written += enc.len();
                read += ch.len_utf16();
            } else {
                break;
            }
        }
    }
    let out = alloc_object(vm)?;
    set_prop(vm, out, "read", js_num(read as f64))?;
    set_prop(vm, out, "written", js_num(written as f64))?;
    Ok(JsValue::from_handle(out))
}

pub(super) fn text_decoder_ctor(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let raw = if arg(args, 0).is_undefined() {
        "utf-8".to_owned()
    } else {
        arg_str(vm, args, 0)
    };
    let encoding = match raw.trim().to_ascii_lowercase().as_str() {
        "" | "utf-8" | "utf8" | "unicode-1-1-utf-8" => "utf-8",
        "windows-1252" | "latin1" | "iso-8859-1" | "ascii" | "us-ascii" => "windows-1252",
        "utf-16le" | "utf-16" => "utf-16le",
        "utf-16be" => "utf-16be",
        _ => return Err(range_error(&format!("Invalid encoding label '{raw}'"))),
    };
    let opts = arg(args, 1).as_handle();
    let fatal = opts
        .and_then(|o| get_prop(vm, o, "fatal").ok())
        .is_some_and(|v| vm.is_truthy(v));
    let ignore_bom = opts
        .and_then(|o| get_prop(vm, o, "ignoreBOM").ok())
        .is_some_and(|v| vm.is_truthy(v));
    let enc_v = js_str(vm, encoding)?;
    let obj = install_host_data_object(
        vm,
        vm.object_proto(),
        TextDecoderData {
            encoding: encoding.to_owned(),
            fatal,
            ignore_bom,
            pending: RefCell::new(Vec::new()),
        },
    )?;
    define_readonly_prop(vm, obj, "encoding", enc_v)?;
    define_readonly_prop(vm, obj, "fatal", js_bool(fatal))?;
    define_readonly_prop(vm, obj, "ignoreBOM", js_bool(ignore_bom))?;
    define_method(vm, obj, "decode", Box::new(td_decode))?;
    Ok(JsValue::from_handle(obj))
}

fn td_decode(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (enc, fatal, ignore_bom) = {
        let d = get_this_data::<TextDecoderData>(vm, this)
            .ok_or_else(|| type_error("invalid TextDecoder"))?;
        (d.encoding.clone(), d.fatal, d.ignore_bom)
    };
    let stream = arg(args, 1)
        .as_handle()
        .and_then(|o| get_prop(vm, o, "stream").ok())
        .is_some_and(|v| vm.is_truthy(v));
    let bytes = if arg(args, 0).is_undefined() {
        Vec::new()
    } else {
        extract_bytes_from_val(vm, arg(args, 0))
            .ok_or_else(|| type_error("decode expects BufferSource"))?
    };
    let mut combined = {
        let d = get_this_data::<TextDecoderData>(vm, this)
            .ok_or_else(|| type_error("invalid TextDecoder"))?;
        d.pending.take()
    };
    if !bytes.is_empty() {
        combined.extend_from_slice(&bytes);
    }
    let (text, new_pending) = match enc.as_str() {
        "utf-8" => decode_utf8_chunk(&combined, fatal, ignore_bom, stream).map_err(type_error)?,
        "windows-1252" | "iso-8859-1" => {
            (combined.iter().map(|&b| b as char).collect(), Vec::new())
        }
        "utf-16le" | "utf-16be" => {
            decode_utf16_chunk(&combined, enc == "utf-16le", fatal, ignore_bom, stream)
                .map_err(type_error)?
        }
        _ => return Err(range_error("unsupported encoding")),
    };
    if !new_pending.is_empty()
        && let Some(d) = get_this_data::<TextDecoderData>(vm, this)
    {
        *d.pending.borrow_mut() = new_pending;
    }
    js_str(vm, &text)
}

fn decode_utf8_chunk(
    bytes: &[u8],
    fatal: bool,
    ignore_bom: bool,
    stream: bool,
) -> Result<(String, Vec<u8>), &'static str> {
    let mut s = if !ignore_bom && bytes.starts_with(&[0xef, 0xbb, 0xbf]) {
        &bytes[3..]
    } else {
        bytes
    };
    if !stream {
        return if fatal {
            std::str::from_utf8(s)
                .map(|t| (t.to_owned(), Vec::new()))
                .map_err(|_| "Invalid utf-8")
        } else {
            Ok((String::from_utf8_lossy(s).into_owned(), Vec::new()))
        };
    }
    let mut out = String::new();
    loop {
        match std::str::from_utf8(s) {
            Ok(valid) => {
                out.push_str(valid);
                return Ok((out, Vec::new()));
            }
            Err(err) => {
                let valid_up_to = err.valid_up_to();
                if let Ok(valid) = std::str::from_utf8(&s[..valid_up_to]) {
                    out.push_str(valid);
                }
                match err.error_len() {
                    None => return Ok((out, s[valid_up_to..].to_vec())),
                    Some(bad_len) => {
                        if fatal {
                            return Err("Invalid utf-8");
                        }
                        out.push('\u{FFFD}');
                        s = &s[valid_up_to + bad_len..];
                    }
                }
            }
        }
    }
}

fn decode_utf16_chunk(
    bytes: &[u8],
    le: bool,
    fatal: bool,
    ignore_bom: bool,
    stream: bool,
) -> Result<(String, Vec<u8>), &'static str> {
    let s = if !ignore_bom
        && ((le && bytes.starts_with(&[0xff, 0xfe])) || (!le && bytes.starts_with(&[0xfe, 0xff])))
    {
        &bytes[2..]
    } else {
        bytes
    };
    let (complete, tail) = if stream && s.len() % 2 != 0 {
        (&s[..s.len() - 1], s[s.len() - 1..].to_vec())
    } else {
        if fatal && s.len() % 2 != 0 {
            return Err("Invalid UTF-16 byte length");
        }
        (s, Vec::new())
    };
    let u: Vec<u16> = complete
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| {
            if le {
                u16::from_le_bytes(*c)
            } else {
                u16::from_be_bytes(*c)
            }
        })
        .collect();
    let mut text = if fatal {
        String::from_utf16(&u).map_err(|_| "Invalid UTF-16")?
    } else {
        String::from_utf16_lossy(&u)
    };
    if !stream && !fatal && s.len() % 2 != 0 {
        text.push('\u{FFFD}');
    }
    Ok((text, tail))
}

const MAX_INPUT_FILES_PER_SLOT: usize = 64;

/// Backing file metadata attached to an `<input type="file">` slot.
#[derive(Clone, Debug)]
pub(crate) struct InputFileRecord {
    pub(crate) name: String,
    pub(crate) mime: String,
    pub(crate) last_modified: f64,
    pub(crate) bytes: Vec<u8>,
}

#[derive(Default)]
struct InputFilesStore {
    slots: BTreeMap<u32, Vec<InputFileRecord>>,
}

struct FileListData {
    files: Vec<Handle>,
}

impl HostData for FileListData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for &h in &self.files {
            visitor(JsValue::from_handle(h));
        }
    }
}

/// Initialize the per-realm `<input type="file">` attachment store.
pub(super) fn init_input_files_store(vm: &mut Vm) {
    set_vm_data(vm, InputFilesStore::default());
}

/// Attach `files` to the given DOM element `slot` for `<input type="file">.files`.
#[allow(dead_code)]
pub(crate) fn set_input_files(vm: &mut Vm, slot: u32, mut files: Vec<InputFileRecord>) {
    files.truncate(MAX_INPUT_FILES_PER_SLOT);
    if let Some(store) = get_vm_data_mut::<InputFilesStore>(vm) {
        if files.is_empty() {
            store.slots.remove(&slot);
        } else {
            store.slots.insert(slot, files);
        }
    }
}

/// Build a `FileList`-shaped JS object with `length`, `item(i)`, and numeric indexing `0..length`.
pub(crate) fn build_file_list(vm: &mut Vm, files: Vec<Handle>) -> EcmaResult<Handle> {
    let len = files.len();
    let list = install_host_data_object(vm, vm.object_proto(), FileListData { files })?;
    define_readonly_prop(vm, list, "length", js_num(len as f64))?;
    let handles: Vec<Handle> = vm
        .host_data::<FileListData>(list)
        .map(|d| d.files.clone())
        .unwrap_or_default();
    for (idx, h) in handles.into_iter().enumerate() {
        define_readonly_prop(vm, list, &idx.to_string(), JsValue::from_handle(h))?;
    }
    define_method(
        vm,
        list,
        "item",
        Box::new(|vm, this, args| {
            let idx_num = vm.to_number(arg(args, 0));
            if !idx_num.is_finite() || idx_num < 0.0 {
                return Ok(js_null());
            }
            let idx = idx_num as usize;
            let found =
                get_this_data::<FileListData>(vm, this).and_then(|d| d.files.get(idx).copied());
            Ok(found.map_or_else(js_null, JsValue::from_handle))
        }),
    )?;
    Ok(list)
}

/// Install the `files` getter on `HTMLInputElement.prototype` returning a `FileList` for `<input type="file">`.
pub(super) fn install_input_files_accessor(vm: &mut Vm) -> EcmaResult<()> {
    let Some(proto) = crate::js::dom_constructors::html_proto_for_ctor(vm, "HTMLInputElement")
    else {
        return Ok(());
    };
    define_accessor(vm, proto, "files", Some(Box::new(input_get_files)), None)?;
    Ok(())
}

fn input_get_files(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(eh) = this.as_handle().and_then(|h| {
        vm.host_data::<crate::js::element::ElementWrapperData>(h)
            .map(|d| d.handle.clone())
    }) else {
        return Ok(js_null());
    };
    let is_file_input = with_target_dom(vm, eh.doc_id, |dom, _limits, _has_frames| {
        let Some(node) = dom.get(eh.slot) else {
            return false;
        };
        if node.generation != eh.generation {
            return false;
        }
        let is_input =
            matches!(&node.kind, NodeKind::Element { tag } if tag.eq_ignore_ascii_case("input"));
        is_input
            && node
                .attr("type")
                .is_some_and(|ty| ty.eq_ignore_ascii_case("file"))
    })
    .unwrap_or(false);
    if !is_file_input {
        return Ok(js_null());
    }
    let records = get_vm_data::<InputFilesStore>(vm)
        .and_then(|s| s.slots.get(&eh.slot).cloned())
        .unwrap_or_default();
    let mut handles = Vec::with_capacity(records.len());
    for rec in records {
        let file = make_file_object(vm, rec.bytes, rec.name, rec.mime, rec.last_modified)?;
        handles.push(file);
    }
    let list = build_file_list(vm, handles)?;
    Ok(JsValue::from_handle(list))
}

#[cfg(test)]
mod tests {
    use super::{
        InputFileRecord, build_file_list, decode_utf8_chunk, decode_utf16_chunk,
        init_input_files_store, make_file_object, set_input_files,
    };
    use crate::js::ecmar_rt::{alloc_object, set_prop};
    use ecmar::{JsValue, Realm};

    #[test]
    fn file_list_drag_event_and_data_transfer_files() {
        let mut realm = Realm::new().unwrap();
        let (win, doc) = (
            alloc_object(realm.vm_mut()).unwrap(),
            alloc_object(realm.vm_mut()).unwrap(),
        );
        let el_proto = alloc_object(realm.vm_mut()).unwrap();
        crate::js::event_ctors::install_event_constructors(realm.vm_mut(), win).unwrap();
        crate::js::focus_forms::install_section5_apis(realm.vm_mut(), win, doc, el_proto).unwrap();
        init_input_files_store(realm.vm_mut());

        // Exercise per-slot input file attachment store directly.
        set_input_files(
            realm.vm_mut(),
            42,
            vec![InputFileRecord {
                name: "a.txt".to_owned(),
                mime: "text/plain".to_owned(),
                last_modified: 123.0,
                bytes: b"hello".to_vec(),
            }],
        );
        let f = make_file_object(
            realm.vm_mut(),
            b"world".to_vec(),
            "b.txt".to_owned(),
            "text/plain".to_owned(),
            456.0,
        )
        .unwrap();
        let fl = build_file_list(realm.vm_mut(), vec![f]).unwrap();
        realm.vm_mut().set_global("fl", JsValue::from_handle(fl));
        set_prop(realm.vm_mut(), win, "fl", JsValue::from_handle(fl)).unwrap();

        realm
            .eval(
                r#"
                var dt = new DataTransfer();
                var emptyDtOk = (dt.files.length === 0 && dt.files.item(0) === null);
                var evDefault = new DragEvent("dragover");
                var defaultNull = (evDefault.dataTransfer === null);
                var ev = new DragEvent("drop", { bubbles: true, dataTransfer: dt });
                var dragOk = (ev instanceof DragEvent) && (ev instanceof Event) && (ev.dataTransfer === dt);
                var flOk = (fl.length === 1 && fl[0].name === "b.txt" && fl.item(0).name === "b.txt" && fl.item(1) === null && fl.item(-1) === null);
                var result = emptyDtOk + ":" + defaultNull + ":" + dragOk + ":" + flOk;
                "#,
            )
            .unwrap();
        let result = realm.vm_mut().get_global("result").unwrap();
        assert_eq!(realm.vm_mut().format_value(result), "true:true:true:true");
    }

    #[test]
    fn utf8_stream_decodes_split_2_3_and_4_byte_sequences() {
        // 2-byte 'é' (C3 A9), 3-byte '中' (E4 B8 AD), 4-byte '😀' (F0 9F 98 80)
        let (p1, pend) = decode_utf8_chunk(&[0xC3], false, false, true).expect("2b part 1");
        assert_eq!(p1, "");
        assert_eq!(pend, vec![0xC3]);

        let mut c2 = pend;
        c2.extend_from_slice(&[0xA9, 0xE4, 0xB8]);
        let (p2, pend) = decode_utf8_chunk(&c2, false, false, true).expect("3b part 1");
        assert_eq!(p2, "é");
        assert_eq!(pend, vec![0xE4, 0xB8]);

        let mut c3 = pend;
        c3.extend_from_slice(&[0xAD, 0xF0, 0x9F]);
        let (p3, pend) = decode_utf8_chunk(&c3, false, false, true).expect("4b part 1");
        assert_eq!(p3, "中");
        assert_eq!(pend, vec![0xF0, 0x9F]);

        let mut c4 = pend;
        c4.extend_from_slice(&[0x98, 0x80]);
        let (p4, pend) = decode_utf8_chunk(&c4, false, false, true).expect("4b part 2");
        assert_eq!(p4, "😀");
        assert!(pend.is_empty());
    }

    #[test]
    fn utf8_stream_flush_emits_replacement_or_errors_when_fatal() {
        let (flushed, pend) = decode_utf8_chunk(&[0xF0, 0x9F], false, false, false).expect("flush");
        assert_eq!(flushed, "\u{FFFD}");
        assert!(pend.is_empty());

        let err = decode_utf8_chunk(&[0xF0, 0x9F], true, false, false);
        assert!(err.is_err());
    }

    #[test]
    fn utf16_stream_carries_odd_byte_and_flushes_replacement() {
        // 'A' (0x41, 0x00), 'B' (0x42, 0x00) in UTF-16LE
        let (p1, pend) =
            decode_utf16_chunk(&[0x41, 0x00, 0x42], true, false, false, true).expect("p1");
        assert_eq!(p1, "A");
        assert_eq!(pend, vec![0x42]);

        let mut c2 = pend;
        c2.push(0x00);
        let (p2, pend) = decode_utf16_chunk(&c2, true, false, false, true).expect("p2");
        assert_eq!(p2, "B");
        assert!(pend.is_empty());

        let (flushed, pend) =
            decode_utf16_chunk(&[0x42], true, false, false, false).expect("flush");
        assert_eq!(flushed, "\u{FFFD}");
        assert!(pend.is_empty());
        assert!(decode_utf16_chunk(&[0x42], true, true, false, false).is_err());
    }
}

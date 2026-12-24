use std::any::Any;
use std::rc::Rc;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::blob::BlobData;
use crate::js::ecmar_rt::{
    alloc_object, arg, arg_str, define_method, define_readonly_prop, dom_exception, get_prop,
    get_this_data, install_host_data_object, js_bool, js_null, js_num, js_str, js_undef,
    make_resolved_promise, range_error, set_prop, type_error,
};
use crate::js::fetch_response::{alloc_array_buffer, alloc_uint8_array};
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

fn finish_fr(vm: &mut Vm, obj: Handle, result: JsValue) -> EcmaResult<JsValue> {
    set_prop(vm, obj, "readyState", js_num(2.0))?;
    set_prop(vm, obj, "result", result)?;
    fire_fr_event(vm, obj, "onload")?;
    fire_fr_event(vm, obj, "onloadend")?;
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
    let bytes = if arg(args, 0).is_undefined() {
        Vec::new()
    } else {
        extract_bytes_from_val(vm, arg(args, 0))
            .ok_or_else(|| type_error("decode expects BufferSource"))?
    };
    let text = match enc.as_str() {
        "utf-8" => {
            let s = if !ignore_bom && bytes.starts_with(&[0xef, 0xbb, 0xbf]) {
                &bytes[3..]
            } else {
                &bytes
            };
            if fatal {
                std::str::from_utf8(s)
                    .map(str::to_owned)
                    .map_err(|_| type_error("Invalid utf-8"))?
            } else {
                String::from_utf8_lossy(s).into_owned()
            }
        }
        "windows-1252" | "iso-8859-1" => bytes.iter().map(|&b| b as char).collect(),
        "utf-16le" | "utf-16be" => {
            let le = enc == "utf-16le";
            let s = if !ignore_bom
                && ((le && bytes.starts_with(&[0xff, 0xfe]))
                    || (!le && bytes.starts_with(&[0xfe, 0xff])))
            {
                &bytes[2..]
            } else {
                &bytes
            };
            if fatal && s.len() % 2 != 0 {
                return Err(type_error("Invalid UTF-16 byte length"));
            }
            let u: Vec<u16> = s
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
            if fatal {
                String::from_utf16(&u).map_err(|_| type_error("Invalid UTF-16"))?
            } else {
                String::from_utf16_lossy(&u)
            }
        }
        _ => return Err(range_error("unsupported encoding")),
    };
    js_str(vm, &text)
}

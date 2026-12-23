//! Minimal browser-like globals, stub DOM, XHR, crypto, TextEncoder/TextDecoder, and fetch APIs
//! for isolated `document.write` iframe realms.

use std::any::Any;
use std::cell::RefCell;

use ecmar::heap::{HeapObject, JsArrayBuffer, JsTypedArray, TypedArrayKind};
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::blob::make_blob_object;
use crate::js::dom_bridge::wrap_global_window_proxy;
use crate::js::dom_extras::format_console_arg;
use crate::js::ecmar_rt::{
    alloc_object, alloc_object_with_proto, arg, arg_str, define_method, define_readonly_prop,
    get_prop, get_vm_data, js_bool, js_null, js_num, js_str, js_undef, make_rejected_promise,
    make_resolved_promise, set_prop, type_error,
};
use crate::js::iframe_lifecycle::is_callable;

use super::runner::{
    IsolatedHostData, iso_clear_timeout, iso_reject, iso_resolve, iso_set_timeout,
};

#[derive(Default)]
struct XhrData {
    listeners: RefCell<Vec<(String, JsValue)>>,
}

impl HostData for XhrData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        if let Ok(list) = self.listeners.try_borrow() {
            for &(_, cb) in list.iter() {
                visitor(cb);
            }
        }
    }
}

struct FetchRespData {
    bytes: Vec<u8>,
    text: String,
    mime: String,
}

impl HostData for FetchRespData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

pub(super) fn install_isolated_globals(vm: &mut Vm, allow_jit: bool) -> EcmaResult<()> {
    let global = match vm.get_global("globalThis").and_then(|v| v.as_handle()) {
        Some(h) => h,
        None => alloc_object(vm)?,
    };

    let perf = alloc_object(vm)?;
    define_method(vm, perf, "now", Box::new(iso_perf_now))?;

    let console = alloc_object(vm)?;
    define_method(vm, console, "log", Box::new(iso_noop))?;
    for k in ["warn", "error"] {
        define_method(vm, console, k, Box::new(iso_console_err))?;
    }

    let body = alloc_object(vm)?;
    define_method(vm, body, "appendChild", Box::new(iso_noop))?;

    let doc = alloc_object(vm)?;
    set_prop(vm, doc, "body", JsValue::from_handle(body))?;
    set_prop(vm, doc, "currentScript", js_null())?;
    let empty = js_str(vm, "")?;
    set_prop(vm, doc, "title", empty)?;
    define_method(vm, doc, "getElementById", Box::new(iso_get_by_id))?;
    define_method(vm, doc, "createElement", Box::new(iso_create_el))?;

    let top = alloc_object(vm)?;
    define_method(vm, top, "currentResolve", Box::new(iso_resolve))?;
    define_method(vm, top, "currentReject", Box::new(iso_reject))?;

    let win_proxy = wrap_global_window_proxy(vm, global)?;
    let win_val = JsValue::from_handle(win_proxy);
    set_prop(vm, global, "window", win_val)?;
    set_prop(vm, global, "self", win_val)?;
    set_prop(vm, global, "globalThis", win_val)?;

    vm.set_global("window", win_val);
    vm.set_global("self", win_val);
    vm.set_global("globalThis", win_val);
    vm.set_global("performance", JsValue::from_handle(perf));
    vm.set_global("console", JsValue::from_handle(console));
    vm.set_global("document", JsValue::from_handle(doc));
    vm.set_global("top", JsValue::from_handle(top));

    install_browser_env_globals(vm, global)?;
    crate::js::wasm::install_wasm_api(vm, global, allow_jit)?;
    vm.register_host_fn("setTimeout", Box::new(iso_set_timeout))?;
    vm.register_host_fn("clearTimeout", Box::new(iso_clear_timeout))?;
    let xhr_proto = vm.register_constructor("XMLHttpRequest", Box::new(iso_xhr_ctor))?;
    if let Some(data) = vm.host_state_mut::<IsolatedHostData>() {
        data.xhr_proto = Some(xhr_proto);
    }
    Ok(())
}

fn install_browser_env_globals(vm: &mut Vm, _window: Handle) -> EcmaResult<()> {
    let location = alloc_object(vm)?;
    for (k, v) in [
        ("href", "about:blank"),
        ("pathname", "/"),
        ("search", ""),
        ("hash", ""),
        ("origin", ""),
        ("protocol", "about:"),
    ] {
        let val = js_str(vm, v)?;
        set_prop(vm, location, k, val)?;
    }

    let navigator = alloc_object(vm)?;
    for (k, v) in [
        ("userAgent", "axp-browser"),
        ("language", "en-US"),
        ("platform", "Linux"),
    ] {
        let val = js_str(vm, v)?;
        set_prop(vm, navigator, k, val)?;
    }
    set_prop(vm, navigator, "hardwareConcurrency", js_num(1.0))?;

    let crypto = alloc_object(vm)?;
    define_method(
        vm,
        crypto,
        "getRandomValues",
        Box::new(iso_get_random_values),
    )?;

    vm.set_global("location", JsValue::from_handle(location));
    vm.set_global("navigator", JsValue::from_handle(navigator));
    vm.set_global("crypto", JsValue::from_handle(crypto));
    vm.register_host_fn("fetch", Box::new(iso_fetch))?;
    let _ = vm.register_constructor("TextDecoder", Box::new(iso_text_decoder_ctor))?;
    let _ = vm.register_constructor("TextEncoder", Box::new(iso_text_encoder_ctor))?;
    Ok(())
}

fn iso_noop(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_undef())
}

fn iso_console_err(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    if std::env::var_os("AXP_TRACE_CONSOLE").is_some() {
        let msg: Vec<String> = args.iter().map(|a| format_console_arg(vm, *a)).collect();
        eprintln!("[AXP_ISO_CONSOLE] {}", msg.join(" "));
    }
    Ok(js_undef())
}

fn iso_perf_now(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let ms = get_vm_data::<IsolatedHostData>(vm)
        .map_or(0.0, |d| d.origin.elapsed().as_secs_f64() * 1000.0);
    Ok(js_num(ms))
}

fn attach_stub_el_methods(vm: &mut Vm, el: Handle) -> EcmaResult<()> {
    define_method(vm, el, "setAttribute", Box::new(iso_noop))?;
    define_method(vm, el, "appendChild", Box::new(iso_noop))
}

fn iso_get_by_id(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let id = arg_str(vm, args, 0);
    let Some(text) =
        get_vm_data::<IsolatedHostData>(vm).and_then(|d| d.elements_by_id.get(&id).cloned())
    else {
        return Ok(js_null());
    };
    let el = alloc_object(vm)?;
    let (id_val, tv) = (js_str(vm, &id)?, js_str(vm, &text)?);
    for (k, v) in [
        ("id", id_val),
        ("textContent", tv),
        ("innerText", tv),
        ("innerHTML", tv),
    ] {
        set_prop(vm, el, k, v)?;
    }
    attach_stub_el_methods(vm, el)?;
    Ok(JsValue::from_handle(el))
}

fn iso_create_el(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let tag = arg_str(vm, args, 0).to_ascii_uppercase();
    let el = alloc_object(vm)?;
    let (tag_val, empty) = (js_str(vm, &tag)?, js_str(vm, "")?);
    for (k, v) in [
        ("tagName", tag_val),
        ("textContent", empty),
        ("innerHTML", empty),
    ] {
        set_prop(vm, el, k, v)?;
    }
    attach_stub_el_methods(vm, el)?;
    Ok(JsValue::from_handle(el))
}

fn iso_xhr_ctor(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let proto = get_vm_data::<IsolatedHostData>(vm).and_then(|d| d.xhr_proto);
    let obj = alloc_object_with_proto(vm, proto)?;
    vm.set_host_data(obj, Box::new(XhrData::default()))?;
    let empty = js_str(vm, "")?;
    set_prop(vm, obj, "readyState", js_num(0.0))?;
    set_prop(vm, obj, "status", js_num(0.0))?;
    set_prop(vm, obj, "responseType", empty)?;
    set_prop(vm, obj, "responseText", empty)?;
    for k in ["response", "onload", "onerror", "onreadystatechange"] {
        set_prop(vm, obj, k, js_null())?;
    }
    define_method(vm, obj, "open", Box::new(iso_xhr_open))?;
    define_method(vm, obj, "send", Box::new(iso_xhr_send))?;
    define_method(vm, obj, "addEventListener", Box::new(iso_xhr_on))?;
    for k in ["setRequestHeader", "abort"] {
        define_method(vm, obj, k, Box::new(iso_noop))?;
    }
    Ok(JsValue::from_handle(obj))
}

fn iso_xhr_open(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let obj = this
        .as_handle()
        .ok_or_else(|| type_error("invalid XMLHttpRequest receiver"))?;
    let url = js_str(vm, &arg_str(vm, args, 1))?;
    set_prop(vm, obj, "__axp_url", url)?;
    set_prop(vm, obj, "readyState", js_num(1.0))?;
    Ok(js_undef())
}

fn iso_xhr_on(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(obj) = this.as_handle() else {
        return Ok(js_undef());
    };
    let cb = arg(args, 1);
    if !is_callable(cb) {
        return Ok(js_undef());
    }
    let kind = arg_str(vm, args, 0).to_ascii_lowercase();
    if let Some(d) = vm.host_data::<XhrData>(obj)
        && let Ok(mut list) = d.listeners.try_borrow_mut()
    {
        list.push((kind, cb));
    }
    Ok(js_undef())
}

fn call_prop_handler(vm: &mut Vm, obj: Handle, this: JsValue, key: &str, ev: JsValue) {
    if let Ok(cb) = get_prop(vm, obj, key)
        && is_callable(cb)
    {
        let _ = vm.call_value(cb, this, &[ev]);
    }
}

fn iso_xhr_send(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(obj) = this.as_handle() else {
        return Ok(js_undef());
    };
    let url_val = get_prop(vm, obj, "__axp_url")?;
    let url = vm.format_value(url_val);
    let rtype_val = get_prop(vm, obj, "responseType")?;
    let rtype = vm.format_value(rtype_val);
    let bytes =
        get_vm_data::<IsolatedHostData>(vm).and_then(|d| d.blobs.get(&url).map(|(b, _)| b.clone()));
    set_prop(vm, obj, "readyState", js_num(4.0))?;
    let (kind, err_msg) = if let Some(raw) = bytes {
        set_prop(vm, obj, "status", js_num(200.0))?;
        if rtype.eq_ignore_ascii_case("arraybuffer") {
            let ab = vm
                .heap
                .alloc(HeapObject::ArrayBuffer(Box::new(JsArrayBuffer {
                    data: raw,
                    max_byte_length: None,
                    detached: false,
                    immutable: false,
                    dirty: false,
                    on_before_read: None,
                })))?;
            set_prop(vm, obj, "response", JsValue::from_handle(ab))?;
        } else {
            let text = js_str(vm, &String::from_utf8_lossy(&raw))?;
            set_prop(vm, obj, "responseText", text)?;
            set_prop(vm, obj, "response", text)?;
        }
        ("load", None)
    } else {
        set_prop(vm, obj, "status", js_num(404.0))?;
        let is_blob = url
            .get(..5)
            .is_some_and(|p| p.eq_ignore_ascii_case("blob:"));
        let (st, msg) = if is_blob {
            (
                "Blob URL not found",
                format!("XMLHttpRequest blob URL not found: {url}"),
            )
        } else {
            (
                "Not Found",
                format!("XMLHttpRequest resource not found: {url}"),
            )
        };
        let st_val = js_str(vm, st)?;
        set_prop(vm, obj, "statusText", st_val)?;
        ("error", Some(msg))
    };
    let ev = alloc_object(vm)?;
    let kind_val = js_str(vm, kind)?;
    define_readonly_prop(vm, ev, "type", kind_val)?;
    define_readonly_prop(vm, ev, "target", this)?;
    if let Some(msg) = err_msg {
        let msg_val = js_str(vm, &msg)?;
        define_readonly_prop(vm, ev, "message", msg_val)?;
        define_readonly_prop(vm, ev, "error", msg_val)?;
    }
    let ev_val = JsValue::from_handle(ev);
    call_prop_handler(vm, obj, this, "onreadystatechange", ev_val);
    call_prop_handler(
        vm,
        obj,
        this,
        if kind == "load" { "onload" } else { "onerror" },
        ev_val,
    );
    let listeners: Vec<JsValue> = vm
        .host_data::<XhrData>(obj)
        .and_then(|d| {
            d.listeners.try_borrow().ok().map(|l| {
                l.iter()
                    .filter(|(k, _)| k == kind)
                    .map(|(_, cb)| *cb)
                    .collect()
            })
        })
        .unwrap_or_default();
    for cb in listeners {
        let _ = vm.call_value(cb, this, &[ev_val]);
    }
    Ok(js_undef())
}

fn next_rand_byte(vm: &Vm) -> u8 {
    let Some(d) = get_vm_data::<IsolatedHostData>(vm) else {
        return 0;
    };
    let mut x = d.rng_state.get();
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    d.rng_state.set(x);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    ((x ^ (x >> 31)) & 0xff) as u8
}

fn iso_get_random_values(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let obj = target
        .as_handle()
        .ok_or_else(|| type_error("crypto.getRandomValues expects a TypedArray"))?;
    let (buf, byte_off, byte_len) = match vm.heap.get(obj) {
        Some(HeapObject::TypedArray(ta)) => (
            ta.buffer,
            ta.byte_offset,
            ta.length.saturating_mul(ta.kind.byte_width()),
        ),
        _ => return Err(type_error("crypto.getRandomValues expects a TypedArray")),
    };
    let random: Vec<u8> = (0..byte_len).map(|_| next_rand_byte(vm)).collect();
    if let Some(dst) = vm.heap.buffer_bytes_mut(buf)
        && let Some(end) = byte_off.checked_add(byte_len)
        && let Some(slice) = dst.get_mut(byte_off..end)
    {
        slice.copy_from_slice(&random);
    }
    Ok(target)
}

fn extract_buffer_bytes(vm: &Vm, val: JsValue) -> Vec<u8> {
    let Some(obj) = val.as_handle() else {
        return Vec::new();
    };
    if let Some(bytes) = vm.heap.buffer_bytes(obj) {
        return bytes.to_vec();
    }
    let (buf, off, len) = match vm.heap.get(obj) {
        Some(HeapObject::TypedArray(ta)) => (
            ta.buffer,
            ta.byte_offset,
            ta.length.saturating_mul(ta.kind.byte_width()),
        ),
        Some(HeapObject::DataView(dv)) => (dv.buffer, dv.byte_offset, dv.byte_length),
        _ => return Vec::new(),
    };
    vm.heap
        .buffer_bytes(buf)
        .and_then(|d| off.checked_add(len).and_then(|e| d.get(off..e)))
        .map(<[u8]>::to_vec)
        .unwrap_or_default()
}

fn iso_text_decoder_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let enc = if arg(args, 0).is_undefined() {
        "utf-8".to_owned()
    } else {
        arg_str(vm, args, 0).to_ascii_lowercase()
    };
    let obj = alloc_object(vm)?;
    let enc_val = js_str(vm, &enc)?;
    define_readonly_prop(vm, obj, "encoding", enc_val)?;
    define_method(vm, obj, "decode", Box::new(iso_text_decoder_decode))?;
    Ok(JsValue::from_handle(obj))
}

fn iso_text_decoder_decode(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let enc = this
        .as_handle()
        .and_then(|o| get_prop(vm, o, "encoding").ok())
        .map(|v| vm.format_value(v))
        .unwrap_or_else(|| "utf-8".to_owned());
    let bytes = extract_buffer_bytes(vm, arg(args, 0));
    let text = if enc.contains("16") {
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(&bytes).into_owned()
    };
    js_str(vm, &text)
}

fn iso_text_encoder_ctor(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let obj = alloc_object(vm)?;
    let enc_val = js_str(vm, "utf-8")?;
    define_readonly_prop(vm, obj, "encoding", enc_val)?;
    define_method(vm, obj, "encode", Box::new(iso_text_encoder_encode))?;
    Ok(JsValue::from_handle(obj))
}

fn iso_text_encoder_encode(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let input = arg_str(vm, args, 0).into_bytes();
    let length = input.len();
    let buffer = vm
        .heap
        .alloc(HeapObject::ArrayBuffer(Box::new(JsArrayBuffer {
            data: input,
            max_byte_length: None,
            detached: false,
            immutable: false,
            dirty: false,
            on_before_read: None,
        })))?;
    let arr = vm.heap.alloc(HeapObject::TypedArray(JsTypedArray {
        kind: TypedArrayKind::Uint8,
        buffer,
        byte_offset: 0,
        length,
        auto_length: false,
    }))?;
    Ok(JsValue::from_handle(arr))
}

fn iso_fetch(vm: &mut Vm, args: &[JsValue]) -> EcmaResult<JsValue> {
    let url = arg_str(vm, args, 0);
    let entry = get_vm_data::<IsolatedHostData>(vm)
        .and_then(|d| d.blobs.get(&url).map(|(b, m)| (b.clone(), m.clone())));
    let (ok, status, bytes, mime) = match entry {
        Some((raw, m)) => (true, 200.0, raw, m),
        None => (false, 404.0, Vec::new(), String::new()),
    };
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let resp = alloc_object(vm)?;
    vm.set_host_data(resp, Box::new(FetchRespData { bytes, text, mime }))?;
    define_readonly_prop(vm, resp, "ok", js_bool(ok))?;
    define_readonly_prop(vm, resp, "status", js_num(status))?;
    let url_val = js_str(vm, &url)?;
    define_readonly_prop(vm, resp, "url", url_val)?;
    define_method(vm, resp, "arrayBuffer", Box::new(iso_resp_ab))?;
    define_method(vm, resp, "text", Box::new(iso_resp_text))?;
    define_method(vm, resp, "json", Box::new(iso_resp_json))?;
    define_method(vm, resp, "blob", Box::new(iso_resp_blob))?;
    make_resolved_promise(vm, JsValue::from_handle(resp))
}

fn read_resp<T: Default>(vm: &Vm, this: JsValue, f: impl FnOnce(&FetchRespData) -> T) -> T {
    this.as_handle()
        .and_then(|o| vm.host_data::<FetchRespData>(o).map(f))
        .unwrap_or_default()
}

fn iso_resp_ab(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let bytes = read_resp(vm, this, |d| d.bytes.clone());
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

fn iso_resp_text(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let text = read_resp(vm, this, |d| d.text.clone());
    let val = js_str(vm, &text)?;
    make_resolved_promise(vm, val)
}

fn iso_resp_json(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let text = read_resp(vm, this, |d| d.text.clone());
    let raw = js_str(vm, &text)?;
    let parsed = vm
        .get_global("JSON")
        .and_then(|json| vm.get_property(json, "parse").ok().map(|f| (json, f)))
        .filter(|&(_, f)| is_callable(f))
        .map(|(json, f)| vm.call_value(f, json, &[raw]))
        .unwrap_or_else(|| Err(type_error("JSON.parse is unavailable")));
    match parsed {
        Ok(val) => make_resolved_promise(vm, val),
        Err(err) => {
            let msg = js_str(vm, &err.to_string())?;
            make_rejected_promise(vm, msg)
        }
    }
}

fn iso_resp_blob(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (bytes, mime) = read_resp(vm, this, |d| (d.bytes.clone(), d.mime.clone()));
    let blob = make_blob_object(bytes, mime, vm)?;
    make_resolved_promise(vm, JsValue::from_handle(blob))
}

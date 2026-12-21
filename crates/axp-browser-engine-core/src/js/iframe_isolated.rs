//! Isolated per-iframe `ecmar::Realm` browsing contexts for `document.write` iframe scripts.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use ecmar::heap::{HeapObject, JsArrayBuffer, JsTypedArray, TypedArrayKind};
use ecmar::value::HeapKind;
use ecmar::{EcmaResult, Handle, HostData, JsValue, Realm, Vm};

use crate::js::backend::JsLimits;
use crate::js::blob::snapshot_blobs;
use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{
    alloc_object, alloc_object_with_proto, arg, arg_str, define_method, define_readonly_prop,
    get_prop, get_vm_data, js_bool, js_null, js_num, js_str, js_undef, make_resolved_promise,
    make_vm_config, set_prop, set_vm_data, type_error,
};
use crate::js::iframe::{ensure_child_frame_doc, swap_active_doc};

#[derive(Clone, Debug)]
enum CapturedOutcome {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    Text(String),
    Json(String),
    Reject(String),
}

#[derive(Clone)]
struct PendingTimer {
    id: u64,
    callback: JsValue,
    args: Vec<JsValue>,
}

/// GC-traced timer queue attached to a rooted holder object on the isolated realm.
#[derive(Default)]
struct TimerListData(RefCell<Vec<PendingTimer>>);

impl HostData for TimerListData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        if let Ok(q) = self.0.try_borrow() {
            for t in q.iter() {
                visitor(t.callback);
                for &a in &t.args {
                    visitor(a);
                }
            }
        }
    }
}

struct IsolatedHostData {
    origin: Instant,
    blobs: HashMap<String, (Vec<u8>, String)>,
    elements_by_id: HashMap<String, String>,
    outcome: Rc<RefCell<Option<CapturedOutcome>>>,
    next_timer_id: Cell<u64>,
    rng_state: Cell<u64>,
    max_timers: usize,
    timers_holder: Handle,
    xhr_proto: Option<Handle>,
}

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
}

impl HostData for FetchRespData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

fn is_callable(val: JsValue) -> bool {
    val.as_handle().is_some_and(|h| {
        matches!(
            h.kind(),
            HeapKind::Function | HeapKind::NativeFn | HeapKind::Proxy
        )
    })
}

fn snapshot_child_context(
    vm: &Vm,
    doc_id: u32,
    generation: u32,
) -> Option<(JsLimits, HashMap<String, String>)> {
    with_bridge(vm, |state| {
        ensure_child_frame_doc(state, doc_id, generation);
        let prev = swap_active_doc(state, Some(doc_id));
        let mut elements = HashMap::new();
        for slot in state.dom.iter_slots() {
            if let Some(id) = slot.attr("id")
                && !id.is_empty()
            {
                elements.insert(id.to_owned(), state.dom.text_content(slot.slot_index));
            }
        }
        let limits = state.limits;
        let _ = swap_active_doc(state, prev);
        (limits, elements)
    })
    .ok()
}

/// Evaluate `document.write` iframe `scripts` in a fresh isolated `ecmar::Realm`.
///
/// Returns an error string when script evaluation throws without calling `top.currentReject`.
pub(crate) fn eval_written_doc_scripts_isolated(
    parent_vm: &mut Vm,
    doc_id: u32,
    generation: u32,
    scripts: &[String],
) -> Option<String> {
    let (limits, elements_by_id) = snapshot_child_context(parent_vm, doc_id, generation)?;
    let outcome: Rc<RefCell<Option<CapturedOutcome>>> = Rc::new(RefCell::new(None));
    let mut realm = Realm::with_config(make_vm_config(limits, None)).ok()?;
    if !limits.allow_jit {
        realm.set_jit_enabled(false);
    }
    let blobs = snapshot_blobs(parent_vm);
    let vm = realm.vm_mut();

    let timers_holder = alloc_object(vm).ok()?;
    vm.set_host_data(timers_holder, Box::new(TimerListData::default()))
        .ok()?;
    vm.set_global("__axp_iso_timers", JsValue::from_handle(timers_holder));

    set_vm_data(
        vm,
        IsolatedHostData {
            origin: Instant::now(),
            blobs,
            elements_by_id,
            outcome: Rc::clone(&outcome),
            next_timer_id: Cell::new(1),
            rng_state: Cell::new(0x9e37_79b9_7f4a_7c15),
            max_timers: limits.max_timers,
            timers_holder,
            xhr_proto: None,
        },
    );
    if let Err(err) = install_isolated_globals(vm, limits.allow_jit) {
        return Some(err.to_string());
    }
    let mut first_err: Option<String> = None;
    for code in scripts {
        if let Err(err) = vm.eval_source(code) {
            first_err = Some(err.to_string());
            break;
        }
    }
    let timer_err = drain_jobs_and_timers(vm, limits.max_timer_drains);
    if first_err.is_none() {
        first_err = timer_err;
    }
    if outcome.borrow().is_none()
        && let Some(ref msg) = first_err
    {
        let onerror = vm
            .get_global("onerror")
            .filter(|v| !v.is_undefined() && !v.is_null())
            .or_else(|| {
                vm.get_global("window")
                    .and_then(|v| v.as_handle())
                    .and_then(|w| get_prop(vm, w, "onerror").ok())
                    .filter(|v| !v.is_undefined() && !v.is_null())
            });
        if let Some(handler) = onerror
            && let Ok(msg_val) = js_str(vm, msg)
            && let Ok(empty) = js_str(vm, "")
        {
            let zero = js_num(0.0);
            let _ = vm.call_value(
                handler,
                vm.get_global("window").unwrap_or_else(js_undef),
                &[msg_val, empty, zero, zero, msg_val],
            );
        }
    }
    if let Some(res) = outcome.borrow().clone() {
        let reject_msg = match &res {
            CapturedOutcome::Reject(msg) => Some(format!("top.currentReject: {msg}")),
            _ => None,
        };
        bridge_outcome_to_parent(parent_vm, res);
        return reject_msg;
    }
    first_err
}

fn install_isolated_globals(vm: &mut Vm, allow_jit: bool) -> EcmaResult<()> {
    let global = match vm.get_global("globalThis").and_then(|v| v.as_handle()) {
        Some(h) => h,
        None => alloc_object(vm)?,
    };
    let global_val = JsValue::from_handle(global);

    let perf = alloc_object(vm)?;
    define_method(vm, perf, "now", Box::new(iso_perf_now))?;

    let console = alloc_object(vm)?;
    define_method(vm, console, "log", Box::new(iso_noop))?;
    define_method(vm, console, "warn", Box::new(iso_noop))?;
    define_method(vm, console, "error", Box::new(iso_noop))?;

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

    vm.set_global("window", global_val);
    vm.set_global("self", global_val);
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
    let ua = js_str(vm, "axp-browser")?;
    let lang = js_str(vm, "en-US")?;
    let plat = js_str(vm, "Linux")?;
    set_prop(vm, navigator, "userAgent", ua)?;
    set_prop(vm, navigator, "language", lang)?;
    set_prop(vm, navigator, "platform", plat)?;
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

fn drain_jobs_and_timers(vm: &mut Vm, max_drains: usize) -> Option<String> {
    let mut first_err: Option<String> = None;
    if let Err(e) = vm.drain_microtasks() {
        first_err = Some(e.to_string());
    }
    let global = vm.get_global("globalThis").unwrap_or_else(js_undef);
    for _ in 0..max_drains {
        let next = get_vm_data::<IsolatedHostData>(vm)
            .and_then(|d| vm.host_data::<TimerListData>(d.timers_holder))
            .and_then(|list| list.0.try_borrow_mut().ok())
            .and_then(|mut q| {
                if q.is_empty() {
                    None
                } else {
                    Some(q.remove(0))
                }
            });
        let Some(timer) = next else { break };
        if let Err(e) = vm.call_value(timer.callback, global, &timer.args)
            && first_err.is_none()
        {
            first_err = Some(e.to_string());
        }
        if let Err(e) = vm.drain_microtasks()
            && first_err.is_none()
        {
            first_err = Some(e.to_string());
        }
    }
    first_err
}

fn json_method(vm: &mut Vm, name: &str, arg_val: JsValue) -> Option<JsValue> {
    let json = vm.get_global("JSON")?;
    let func = vm.get_property(json, name).ok()?;
    if !is_callable(func) {
        return None;
    }
    vm.call_value(func, json, &[arg_val]).ok()
}

fn bridge_outcome_to_parent(parent: &mut Vm, outcome: CapturedOutcome) {
    let (cb_name, arg_val) = match outcome {
        CapturedOutcome::Reject(msg) => (
            "currentReject",
            js_str(parent, &msg).unwrap_or_else(|_| js_undef()),
        ),
        CapturedOutcome::Undefined => ("currentResolve", js_undef()),
        CapturedOutcome::Null => ("currentResolve", js_null()),
        CapturedOutcome::Bool(b) => ("currentResolve", js_bool(b)),
        CapturedOutcome::Number(n) => ("currentResolve", js_num(n)),
        CapturedOutcome::Text(s) => (
            "currentResolve",
            js_str(parent, &s).unwrap_or_else(|_| js_undef()),
        ),
        CapturedOutcome::Json(j) => {
            let raw = js_str(parent, &j).unwrap_or_else(|_| js_undef());
            let val = json_method(parent, "parse", raw).unwrap_or(raw);
            ("currentResolve", val)
        }
    };
    let global = parent.get_global("globalThis").unwrap_or_else(js_undef);
    if let Some(cb) = parent.get_global(cb_name).filter(|&v| is_callable(v)) {
        let _ = parent.call_value(cb, global, &[arg_val]);
        let _ = parent.drain_microtasks();
    }
}

fn capture_value(vm: &mut Vm, val: JsValue) -> CapturedOutcome {
    if val.is_undefined() {
        return CapturedOutcome::Undefined;
    }
    if val.is_null() {
        return CapturedOutcome::Null;
    }
    if let Some(b) = val.as_bool() {
        return CapturedOutcome::Bool(b);
    }
    if let Some(n) = val.as_number() {
        return CapturedOutcome::Number(n);
    }
    if !val.is_string()
        && let Some(s) = json_method(vm, "stringify", val).filter(|v| v.is_string())
    {
        return CapturedOutcome::Json(vm.format_value(s));
    }
    CapturedOutcome::Text(vm.format_value(val))
}

fn iso_noop(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_undef())
}

fn iso_perf_now(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let ms = get_vm_data::<IsolatedHostData>(vm)
        .map_or(0.0, |d| d.origin.elapsed().as_secs_f64() * 1000.0);
    Ok(js_num(ms))
}

fn iso_set_timeout(vm: &mut Vm, args: &[JsValue]) -> EcmaResult<JsValue> {
    let cb = arg(args, 0);
    if !is_callable(cb) {
        return Ok(js_num(0.0));
    }
    let cb_args: Vec<JsValue> = args.get(2..).map(<[JsValue]>::to_vec).unwrap_or_default();
    let Some((id, max_timers, holder)) = get_vm_data::<IsolatedHostData>(vm).map(|d| {
        let id = d.next_timer_id.get();
        d.next_timer_id.set(id.wrapping_add(1));
        (id, d.max_timers, d.timers_holder)
    }) else {
        return Ok(js_num(0.0));
    };
    if let Some(data) = vm.host_data::<TimerListData>(holder)
        && let Ok(mut q) = data.0.try_borrow_mut()
    {
        if q.len() >= max_timers {
            return Ok(js_num(0.0));
        }
        q.push(PendingTimer {
            id,
            callback: cb,
            args: cb_args,
        });
    }
    Ok(js_num(id as f64))
}

fn iso_clear_timeout(vm: &mut Vm, args: &[JsValue]) -> EcmaResult<JsValue> {
    let id = vm.to_number(arg(args, 0)) as u64;
    if let Some(holder) = get_vm_data::<IsolatedHostData>(vm).map(|d| d.timers_holder)
        && let Some(data) = vm.host_data::<TimerListData>(holder)
        && let Ok(mut q) = data.0.try_borrow_mut()
        && let Some(pos) = q.iter().position(|t| t.id == id)
    {
        q.remove(pos);
    }
    Ok(js_undef())
}

fn iso_resolve(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let val = capture_value(vm, arg(args, 0));
    if let Some(d) = get_vm_data::<IsolatedHostData>(vm)
        && let Ok(mut slot) = d.outcome.try_borrow_mut()
    {
        *slot = Some(val);
    }
    Ok(js_undef())
}

fn iso_reject(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let msg = arg_str(vm, args, 0);
    if let Some(d) = get_vm_data::<IsolatedHostData>(vm)
        && let Ok(mut slot) = d.outcome.try_borrow_mut()
    {
        *slot = Some(CapturedOutcome::Reject(msg));
    }
    Ok(js_undef())
}

fn iso_get_by_id(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let id = arg_str(vm, args, 0);
    let Some(text) =
        get_vm_data::<IsolatedHostData>(vm).and_then(|d| d.elements_by_id.get(&id).cloned())
    else {
        return Ok(js_null());
    };
    let el = alloc_object(vm)?;
    let id_val = js_str(vm, &id)?;
    let tv = js_str(vm, &text)?;
    set_prop(vm, el, "id", id_val)?;
    set_prop(vm, el, "textContent", tv)?;
    set_prop(vm, el, "innerText", tv)?;
    set_prop(vm, el, "innerHTML", tv)?;
    define_method(vm, el, "setAttribute", Box::new(iso_noop))?;
    define_method(vm, el, "appendChild", Box::new(iso_noop))?;
    Ok(JsValue::from_handle(el))
}

fn iso_create_el(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let tag = arg_str(vm, args, 0).to_ascii_uppercase();
    let el = alloc_object(vm)?;
    let tag_val = js_str(vm, &tag)?;
    let empty = js_str(vm, "")?;
    set_prop(vm, el, "tagName", tag_val)?;
    set_prop(vm, el, "textContent", empty)?;
    set_prop(vm, el, "innerHTML", empty)?;
    define_method(vm, el, "setAttribute", Box::new(iso_noop))?;
    define_method(vm, el, "appendChild", Box::new(iso_noop))?;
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
    set_prop(vm, obj, "response", js_null())?;
    set_prop(vm, obj, "responseText", empty)?;
    set_prop(vm, obj, "onload", js_null())?;
    set_prop(vm, obj, "onerror", js_null())?;
    set_prop(vm, obj, "onreadystatechange", js_null())?;
    define_method(vm, obj, "open", Box::new(iso_xhr_open))?;
    define_method(vm, obj, "send", Box::new(iso_xhr_send))?;
    define_method(vm, obj, "setRequestHeader", Box::new(iso_noop))?;
    define_method(vm, obj, "abort", Box::new(iso_noop))?;
    define_method(vm, obj, "addEventListener", Box::new(iso_xhr_on))?;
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
    let kind = if let Some(raw) = bytes {
        set_prop(vm, obj, "status", js_num(200.0))?;
        if rtype.eq_ignore_ascii_case("arraybuffer") {
            let ab = vm.heap.alloc(HeapObject::ArrayBuffer(JsArrayBuffer {
                data: raw,
                max_byte_length: None,
            }))?;
            set_prop(vm, obj, "response", JsValue::from_handle(ab))?;
        } else {
            let text = js_str(vm, &String::from_utf8_lossy(&raw))?;
            set_prop(vm, obj, "responseText", text)?;
            set_prop(vm, obj, "response", text)?;
        }
        "load"
    } else {
        set_prop(vm, obj, "status", js_num(404.0))?;
        "error"
    };
    let ev = alloc_object(vm)?;
    let kind_val = js_str(vm, kind)?;
    define_readonly_prop(vm, ev, "type", kind_val)?;
    define_readonly_prop(vm, ev, "target", this)?;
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
    match vm.heap.get(obj) {
        Some(HeapObject::TypedArray(ta)) => {
            let byte_len = ta.length.saturating_mul(ta.kind.byte_width());
            vm.heap
                .buffer_bytes(ta.buffer)
                .and_then(|d| {
                    ta.byte_offset
                        .checked_add(byte_len)
                        .and_then(|e| d.get(ta.byte_offset..e))
                })
                .map(<[u8]>::to_vec)
                .unwrap_or_default()
        }
        Some(HeapObject::DataView(dv)) => vm
            .heap
            .buffer_bytes(dv.buffer)
            .and_then(|d| {
                dv.byte_offset
                    .checked_add(dv.byte_length)
                    .and_then(|e| d.get(dv.byte_offset..e))
            })
            .map(<[u8]>::to_vec)
            .unwrap_or_default(),
        _ => Vec::new(),
    }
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
    let buffer = vm.heap.alloc(HeapObject::ArrayBuffer(JsArrayBuffer {
        data: input,
        max_byte_length: None,
    }))?;
    let arr = vm.heap.alloc(HeapObject::TypedArray(JsTypedArray {
        kind: TypedArrayKind::Uint8,
        buffer,
        byte_offset: 0,
        length,
    }))?;
    Ok(JsValue::from_handle(arr))
}

fn iso_fetch(vm: &mut Vm, args: &[JsValue]) -> EcmaResult<JsValue> {
    let url = arg_str(vm, args, 0);
    let entry =
        get_vm_data::<IsolatedHostData>(vm).and_then(|d| d.blobs.get(&url).map(|(b, _)| b.clone()));
    let (ok, status, bytes) = match entry {
        Some(raw) => (true, 200.0, raw),
        None => (false, 404.0, Vec::new()),
    };
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let resp = alloc_object(vm)?;
    vm.set_host_data(resp, Box::new(FetchRespData { bytes, text }))?;
    define_readonly_prop(vm, resp, "ok", js_bool(ok))?;
    define_readonly_prop(vm, resp, "status", js_num(status))?;
    let url_val = js_str(vm, &url)?;
    define_readonly_prop(vm, resp, "url", url_val)?;
    define_method(vm, resp, "arrayBuffer", Box::new(iso_resp_ab))?;
    define_method(vm, resp, "text", Box::new(iso_resp_text))?;
    make_resolved_promise(vm, JsValue::from_handle(resp))
}

fn iso_resp_ab(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let bytes = this
        .as_handle()
        .and_then(|o| vm.host_data::<FetchRespData>(o).map(|d| d.bytes.clone()))
        .unwrap_or_default();
    let ab = vm.heap.alloc(HeapObject::ArrayBuffer(JsArrayBuffer {
        data: bytes,
        max_byte_length: None,
    }))?;
    make_resolved_promise(vm, JsValue::from_handle(ab))
}

fn iso_resp_text(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let text = this
        .as_handle()
        .and_then(|o| vm.host_data::<FetchRespData>(o).map(|d| d.text.clone()))
        .unwrap_or_default();
    let val = js_str(vm, &text)?;
    make_resolved_promise(vm, val)
}

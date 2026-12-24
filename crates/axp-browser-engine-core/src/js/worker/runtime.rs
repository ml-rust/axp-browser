//! Isolated worker `ecmar::Realm`, `self` globals, `importScripts`, and message serialization.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use axp_browser_ipc::WireCredentialsMode;
use ecmar::value::HeapKind;
use ecmar::{EcmaResult, Handle, HostData, JsValue, PropertyAttributes, Realm, Vm};
use url::Url;

use crate::js::backend::{JsFetchResponse, JsLimits};
use crate::js::ecmar_rt::{
    alloc_object, arg, arg_str, define_method, define_readonly_prop, get_vm_data, js_bool, js_null,
    js_num, js_str, js_undef, make_dom_exception_obj, make_pending_promise, make_rejected_promise,
    make_resolved_promise, make_type_error_obj, make_vm_config, range_error, set_prop, set_vm_data,
    type_error,
};
use crate::js::fetch_api::{
    ParsedFetchInit, decode_data_url, extract_fetch_input, parse_fetch_init,
};
use crate::js::fetch_response::{build_fetch_response_object, reject_type_error};
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::http_cache::{FetchCacheMode, next_fetch_request_id};

pub(super) const MAX_WORKER_SCRIPT_BYTES: usize = 16 * 1024 * 1024;
pub(super) const MAX_WORKER_LISTENERS: usize = 32;
const MAX_WORKER_MESSAGES: usize = 256;
const MAX_WORKER_OUTBOX_BYTES: usize = 16 * 1024 * 1024;
const MAX_WORKER_IMPORTS: usize = 16;
const MAX_WORKER_IMPORT_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Debug)]
pub(super) enum SerializedMsg {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Json(String),
}

#[derive(Clone, Debug)]
pub(super) enum WorkerEventPayload {
    Message(SerializedMsg),
    Error(String),
}

impl WorkerEventPayload {
    fn byte_len(&self) -> usize {
        match self {
            Self::Message(SerializedMsg::String(s) | SerializedMsg::Json(s)) => s.len(),
            Self::Message(
                SerializedMsg::Undefined
                | SerializedMsg::Null
                | SerializedMsg::Bool(_)
                | SerializedMsg::Number(_),
            ) => 0,
            Self::Error(msg) => msg.len(),
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct WorkerPendingFetchRequest {
    pub(super) request_id: u64,
    pub(super) raw_url: String,
    pub(super) method: String,
    pub(super) headers: Vec<(String, String)>,
    pub(super) body: Option<Vec<u8>>,
    pub(super) credentials: WireCredentialsMode,
    pub(super) timeout_ms: Option<u32>,
    pub(super) cache_mode: FetchCacheMode,
}

#[derive(Default)]
pub(super) struct WorkerOutbox {
    pub(super) events: Vec<WorkerEventPayload>,
    pub(super) pending_fetches: Vec<WorkerPendingFetchRequest>,
    pub(super) bytes: usize,
    pub(super) closed: bool,
}

struct WorkerPendingPromiseEntry {
    request_id: u64,
    method: String,
    resolve: JsValue,
    reject: JsValue,
}

#[derive(Default)]
struct WorkerPendingPromises {
    entries: Vec<WorkerPendingPromiseEntry>,
}

impl HostData for WorkerPendingPromises {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for entry in &self.entries {
            visitor(entry.resolve);
            visitor(entry.reject);
        }
    }
}

/// GC-traced listener list attached to a rooted holder object on the worker realm.
#[derive(Default)]
pub(super) struct WorkerListenerList(pub(super) RefCell<Vec<JsValue>>);

impl HostData for WorkerListenerList {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        if let Ok(list) = self.0.try_borrow() {
            for &cb in list.iter() {
                visitor(cb);
            }
        }
    }
}

struct WorkerEnv {
    outbox: Rc<RefCell<WorkerOutbox>>,
    base_url: Option<String>,
    origin: Instant,
    max_string_bytes: usize,
    imports_used: Cell<usize>,
    import_bytes_used: Cell<usize>,
    scripts: Rc<HashMap<String, String>>,
    listeners_holder: Handle,
    fetches_holder: Handle,
}

pub(super) fn is_callable(val: JsValue) -> bool {
    val.as_handle().is_some_and(|h| {
        matches!(
            h.kind(),
            HeapKind::Function | HeapKind::NativeFn | HeapKind::Proxy
        )
    })
}

pub(super) fn build_worker_realm(
    limits: JsLimits,
    base_url: Option<String>,
    scripts: Rc<HashMap<String, String>>,
    outbox: Rc<RefCell<WorkerOutbox>>,
) -> EcmaResult<Realm> {
    let mut realm = Realm::with_config(make_vm_config(limits, None))?;
    if !limits.allow_jit {
        realm.set_jit_enabled(false);
    }
    let vm = realm.vm_mut();

    let listeners_holder = alloc_object(vm)?;
    vm.set_host_data(listeners_holder, Box::new(WorkerListenerList::default()))?;
    vm.set_global(
        "__axp_worker_listeners",
        JsValue::from_handle(listeners_holder),
    );

    let fetches_holder = alloc_object(vm)?;
    vm.set_host_data(fetches_holder, Box::new(WorkerPendingPromises::default()))?;
    vm.set_global("__axp_worker_fetches", JsValue::from_handle(fetches_holder));

    set_vm_data(
        vm,
        WorkerEnv {
            outbox,
            base_url,
            origin: Instant::now(),
            max_string_bytes: limits.max_string_bytes,
            imports_used: Cell::new(0),
            import_bytes_used: Cell::new(0),
            scripts,
            listeners_holder,
            fetches_holder,
        },
    );

    let global = match vm.get_global("globalThis").and_then(|v| v.as_handle()) {
        Some(h) => h,
        None => alloc_object(vm)?,
    };
    let global_val = JsValue::from_handle(global);
    vm.set_global("self", global_val);
    vm.set_global("onmessage", js_null());
    vm.set_global("onerror", js_null());
    set_prop(vm, global, "self", global_val)?;
    set_prop(vm, global, "onmessage", js_null())?;
    set_prop(vm, global, "onerror", js_null())?;

    vm.register_host_fn("postMessage", Box::new(worker_self_post_message))?;
    vm.register_host_fn("importScripts", Box::new(worker_self_import_scripts))?;
    vm.register_host_fn("close", Box::new(worker_self_close))?;
    vm.register_host_fn("fetch", Box::new(worker_self_fetch))?;
    vm.register_host_fn("addEventListener", Box::new(worker_self_add_event_listener))?;
    vm.register_host_fn(
        "removeEventListener",
        Box::new(worker_self_remove_event_listener),
    )?;

    let perf = alloc_object(vm)?;
    define_method(vm, perf, "now", Box::new(worker_perf_now))?;
    vm.set_global("performance", JsValue::from_handle(perf));

    let console = alloc_object(vm)?;
    define_method(vm, console, "log", Box::new(worker_console_noop))?;
    define_method(vm, console, "warn", Box::new(worker_console_noop))?;
    define_method(vm, console, "error", Box::new(worker_console_noop))?;
    vm.set_global("console", JsValue::from_handle(console));

    Ok(realm)
}

pub(super) fn serialize_js_value(vm: &mut Vm, val: JsValue) -> SerializedMsg {
    if val.is_undefined() {
        return SerializedMsg::Undefined;
    }
    if val.is_null() {
        return SerializedMsg::Null;
    }
    if let Some(b) = val.as_bool() {
        return SerializedMsg::Bool(b);
    }
    if let Some(n) = val.as_number() {
        return SerializedMsg::Number(n);
    }
    if val.is_string() {
        return SerializedMsg::String(vm.format_value(val));
    }
    if let Some(json) = vm.get_global("JSON")
        && let Ok(stringify) = vm.get_property(json, "stringify")
        && is_callable(stringify)
        && let Ok(enc) = vm.call_value(stringify, json, &[val])
        && enc.is_string()
    {
        return SerializedMsg::Json(vm.format_value(enc));
    }
    SerializedMsg::Undefined
}

pub(super) fn deserialize_js_value(vm: &mut Vm, msg: &SerializedMsg) -> JsValue {
    match msg {
        SerializedMsg::Undefined => js_undef(),
        SerializedMsg::Null => js_null(),
        SerializedMsg::Bool(b) => js_bool(*b),
        SerializedMsg::Number(n) => js_num(*n),
        SerializedMsg::String(s) => js_str(vm, s).unwrap_or_else(|_| js_undef()),
        SerializedMsg::Json(raw) => {
            let Ok(raw_val) = js_str(vm, raw) else {
                return js_undef();
            };
            if let Some(json) = vm.get_global("JSON")
                && let Ok(parse) = vm.get_property(json, "parse")
                && is_callable(parse)
                && let Ok(parsed) = vm.call_value(parse, json, &[raw_val])
            {
                parsed
            } else {
                js_undef()
            }
        }
    }
}

pub(super) fn push_outbox_event(outbox: &Rc<RefCell<WorkerOutbox>>, event: WorkerEventPayload) {
    if let Ok(mut guard) = outbox.try_borrow_mut() {
        if guard.events.len() >= MAX_WORKER_MESSAGES {
            return;
        }
        let Some(next_bytes) = guard.bytes.checked_add(event.byte_len()) else {
            return;
        };
        if next_bytes > MAX_WORKER_OUTBOX_BYTES {
            return;
        }
        guard.bytes = next_bytes;
        guard.events.push(event);
    }
}

pub(super) fn drain_outbox(outbox: &Rc<RefCell<WorkerOutbox>>) -> Vec<WorkerEventPayload> {
    outbox
        .try_borrow_mut()
        .map(|mut g| {
            g.bytes = 0;
            std::mem::take(&mut g.events)
        })
        .unwrap_or_default()
}

pub(super) fn make_message_event(vm: &mut Vm, data: JsValue) -> EcmaResult<Handle> {
    let ev = alloc_object(vm)?;
    let kind = js_str(vm, "message")?;
    define_readonly_prop(vm, ev, "type", kind)?;
    vm.define_property(ev, "data", data, PropertyAttributes::new(false, true, true))?;
    Ok(ev)
}

pub(super) fn make_error_event(vm: &mut Vm, message: &str) -> EcmaResult<Handle> {
    let ev = alloc_object(vm)?;
    let kind = js_str(vm, "error")?;
    let msg_val = js_str(vm, message)?;
    define_readonly_prop(vm, ev, "type", kind)?;
    define_readonly_prop(vm, ev, "message", msg_val)?;
    Ok(ev)
}

pub(super) fn update_listener_vec(list: &mut Vec<JsValue>, cb: JsValue, add: bool) {
    if add && is_callable(cb) && list.len() < MAX_WORKER_LISTENERS && !list.contains(&cb) {
        list.push(cb);
    } else if !add {
        list.retain(|existing| existing != &cb);
    }
}

pub(super) fn dispatch_to_worker_realm(
    realm: &mut Realm,
    msg: &SerializedMsg,
    outbox: &Rc<RefCell<WorkerOutbox>>,
) {
    let vm = realm.vm_mut();
    let payload = deserialize_js_value(vm, msg);
    let Ok(ev) = make_message_event(vm, payload) else {
        return;
    };
    let ev_val = JsValue::from_handle(ev);
    let global_val = vm.get_global("globalThis").unwrap_or_else(js_undef);
    if let Some(handler) = vm.get_global("onmessage")
        && is_callable(handler)
        && let Err(err) = vm.call_value(handler, global_val, &[ev_val])
    {
        push_outbox_event(outbox, WorkerEventPayload::Error(err.to_string()));
    }
    let listeners = get_vm_data::<WorkerEnv>(vm)
        .and_then(|env| vm.host_data::<WorkerListenerList>(env.listeners_holder))
        .and_then(|l| l.0.try_borrow().ok().map(|v| v.clone()))
        .unwrap_or_default();
    for listener in listeners {
        if let Err(err) = vm.call_value(listener, global_val, &[ev_val]) {
            push_outbox_event(outbox, WorkerEventPayload::Error(err.to_string()));
        }
    }
    if let Err(err) = vm.drain_microtasks() {
        push_outbox_event(outbox, WorkerEventPayload::Error(err.to_string()));
    }
}

fn worker_self_post_message(vm: &mut Vm, args: &[JsValue]) -> EcmaResult<JsValue> {
    let msg = serialize_js_value(vm, arg(args, 0));
    if let Some(env) = get_vm_data::<WorkerEnv>(vm) {
        push_outbox_event(&env.outbox, WorkerEventPayload::Message(msg));
    }
    Ok(js_undef())
}

fn worker_self_close(vm: &mut Vm, _args: &[JsValue]) -> EcmaResult<JsValue> {
    if let Some(env) = get_vm_data::<WorkerEnv>(vm)
        && let Ok(mut guard) = env.outbox.try_borrow_mut()
    {
        guard.closed = true;
    }
    Ok(js_undef())
}

fn worker_self_import_scripts(vm: &mut Vm, args: &[JsValue]) -> EcmaResult<JsValue> {
    let mut sources = Vec::new();
    for &arg_val in args {
        let raw_url = vm.format_value(arg_val);
        let script = {
            let env = get_vm_data::<WorkerEnv>(vm)
                .ok_or_else(|| type_error("worker env not initialized"))?;
            let used = env.imports_used.get();
            if used >= MAX_WORKER_IMPORTS {
                return Err(range_error("Worker importScripts limit exceeded"));
            }
            env.imports_used.set(used.saturating_add(1));
            lookup_worker_import_script(env, &raw_url)
        };
        let Some(code) = script else {
            return Err(type_error(&format!("importScripts failed: {raw_url}")));
        };
        let env =
            get_vm_data::<WorkerEnv>(vm).ok_or_else(|| type_error("worker env not initialized"))?;
        let next_bytes = env
            .import_bytes_used
            .get()
            .checked_add(code.len())
            .ok_or_else(|| range_error("Worker importScripts byte limit exceeded"))?;
        if next_bytes > MAX_WORKER_IMPORT_BYTES {
            return Err(range_error("Worker importScripts byte limit exceeded"));
        }
        env.import_bytes_used.set(next_bytes);
        sources.push(code);
    }
    for code in sources {
        let _ = vm.eval_source(&code)?;
    }
    Ok(js_undef())
}

fn lookup_worker_import_script(env: &WorkerEnv, raw_url: &str) -> Option<String> {
    if raw_url
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
    {
        let resp = decode_data_url(raw_url, MAX_WORKER_SCRIPT_BYTES)?;
        return Some(String::from_utf8_lossy(&resp.body_bytes).into_owned());
    }
    if let Some(code) = env.scripts.get(raw_url) {
        return Some(code.clone());
    }
    let resolved = env
        .base_url
        .as_deref()
        .and_then(|b| Url::parse(b).ok())
        .and_then(|b| b.join(raw_url).ok())
        .map(|u| u.to_string())?;
    env.scripts.get(&resolved).cloned()
}

fn update_self_listener(vm: &mut Vm, args: &[JsValue], add: bool) -> EcmaResult<JsValue> {
    if arg_str(vm, args, 0) != "message" {
        return Ok(js_undef());
    }
    let cb = arg(args, 1);
    if !is_callable(cb) {
        return Ok(js_undef());
    }
    if let Some(holder) = get_vm_data::<WorkerEnv>(vm).map(|env| env.listeners_holder)
        && let Some(data) = vm.host_data::<WorkerListenerList>(holder)
        && let Ok(mut list) = data.0.try_borrow_mut()
    {
        update_listener_vec(&mut list, cb, add);
    }
    Ok(js_undef())
}

fn worker_self_add_event_listener(vm: &mut Vm, args: &[JsValue]) -> EcmaResult<JsValue> {
    update_self_listener(vm, args, true)
}

fn worker_self_remove_event_listener(vm: &mut Vm, args: &[JsValue]) -> EcmaResult<JsValue> {
    update_self_listener(vm, args, false)
}

fn worker_perf_now(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let ms =
        get_vm_data::<WorkerEnv>(vm).map_or(0.0, |e| e.origin.elapsed().as_secs_f64() * 1000.0);
    Ok(js_num(ms))
}

fn worker_console_noop(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_undef())
}

fn worker_self_fetch(vm: &mut Vm, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (raw_url, req_obj) = extract_fetch_input(vm, arg(args, 0))?;
    let (max_bytes, outbox, fetches_holder, base_url) = {
        let Some(env) = get_vm_data::<WorkerEnv>(vm) else {
            return reject_type_error("worker environment unavailable", vm);
        };
        (
            env.max_string_bytes,
            Rc::clone(&env.outbox),
            env.fetches_holder,
            env.base_url.clone(),
        )
    };
    let ParsedFetchInit {
        method,
        headers,
        body,
        aborted,
        signal_id: _,
        credentials,
        timeout_ms,
        cache_mode,
    } = match parse_fetch_init(vm, req_obj, arg(args, 1), max_bytes)? {
        Ok(parsed) => parsed,
        Err(msg) => return reject_type_error(msg, vm),
    };
    if aborted {
        let reason = make_dom_exception_obj(vm, "AbortError", "The operation was aborted.")?;
        return make_rejected_promise(vm, reason);
    }
    if raw_url
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
    {
        return match decode_data_url(&raw_url, max_bytes) {
            Some(mut resp) => {
                if method == "HEAD" {
                    resp.clear_body();
                }
                let obj = build_fetch_response_object(resp, vm)?;
                make_resolved_promise(vm, JsValue::from_handle(obj))
            }
            None => reject_type_error("invalid data URL in fetch", vm),
        };
    }
    let resolved_url = base_url
        .as_deref()
        .and_then(|b| Url::parse(b).ok())
        .and_then(|b| b.join(&raw_url).ok())
        .map_or_else(|| raw_url.clone(), |u| u.to_string());
    let request_id = next_fetch_request_id();
    let (promise, resolve, reject) = make_pending_promise(vm)?;
    if let Some(store) = vm.host_data_mut::<WorkerPendingPromises>(fetches_holder) {
        store.entries.push(WorkerPendingPromiseEntry {
            request_id,
            method: method.clone(),
            resolve,
            reject,
        });
    }
    if let Ok(mut guard) = outbox.try_borrow_mut() {
        guard.pending_fetches.push(WorkerPendingFetchRequest {
            request_id,
            raw_url: resolved_url,
            method,
            headers,
            body,
            credentials,
            timeout_ms,
            cache_mode,
        });
    }
    Ok(JsValue::from_handle(promise))
}

pub(super) fn drain_worker_pending_fetches(
    outbox: &Rc<RefCell<WorkerOutbox>>,
) -> Vec<WorkerPendingFetchRequest> {
    outbox
        .try_borrow_mut()
        .map(|mut g| std::mem::take(&mut g.pending_fetches))
        .unwrap_or_default()
}

pub(super) fn worker_pending_fetch_ids(realm: &Realm) -> Vec<u64> {
    let vm = realm.vm();
    let Some(holder) = get_vm_data::<WorkerEnv>(vm).map(|env| env.fetches_holder) else {
        return Vec::new();
    };
    vm.host_data::<WorkerPendingPromises>(holder)
        .map(|s| s.entries.iter().map(|e| e.request_id).collect())
        .unwrap_or_default()
}

pub(super) fn settle_worker_fetch(
    realm: &mut Realm,
    request_id: u64,
    mut resp: JsFetchResponse,
    outbox: &Rc<RefCell<WorkerOutbox>>,
) {
    let vm = realm.vm_mut();
    let Some(holder) = get_vm_data::<WorkerEnv>(vm).map(|env| env.fetches_holder) else {
        return;
    };
    let entry = vm
        .host_data_mut::<WorkerPendingPromises>(holder)
        .and_then(|s| {
            s.entries
                .iter()
                .position(|e| e.request_id == request_id)
                .map(|idx| s.entries.remove(idx))
        });
    let Some(entry) = entry else {
        return;
    };
    let mark = save_gc_roots(vm);
    push_gc_root(vm, entry.resolve);
    push_gc_root(vm, entry.reject);
    let res = (|| -> EcmaResult<()> {
        if resp.timed_out {
            let reason = make_dom_exception_obj(vm, "TimeoutError", "The operation timed out.")?;
            let _ = vm.call_value(entry.reject, JsValue::undefined(), &[reason]);
        } else if resp.status == 0 {
            let reason = make_type_error_obj(vm, "fetch network error")?;
            let _ = vm.call_value(entry.reject, JsValue::undefined(), &[reason]);
        } else {
            if entry.method == "HEAD" {
                resp.clear_body();
            }
            let obj = build_fetch_response_object(resp, vm)?;
            let _ = vm.call_value(
                entry.resolve,
                JsValue::undefined(),
                &[JsValue::from_handle(obj)],
            );
        }
        vm.drain_microtasks()
    })();
    restore_gc_roots(vm, mark);
    if let Err(err) = res {
        push_outbox_event(outbox, WorkerEventPayload::Error(err.to_string()));
    }
}

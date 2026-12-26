//! Main-thread `Worker` constructor, message delivery timers, and listener management.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Realm, Vm};
use url::Url;

use crate::js::backend::JsLimits;
use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{
    alloc_object_with_proto, arg, arg_str, define_accessor, define_method, dom_exception,
    get_this_data, get_vm_data, js_null, js_undef, pin_internal_gc_root, set_prop, set_vm_data,
    type_error,
};
use crate::js::http_cache::FetchCacheMode;
use crate::js::iframe_lifecycle::{active_doc_id, call_in_doc};
use crate::js::web_apis::{TimerEntry, push_host_timer};
use crate::js::web_std::{SerializedValue, deserialize_value, serialize_for_transfer_with_ports};

use super::runtime::{
    MAX_WORKER_SCRIPT_BYTES, WorkerEventPayload, WorkerOutbox, build_worker_realm,
    dispatch_to_worker_realm, dispatch_worker_error, drain_outbox, drain_worker_pending_fetches,
    drain_worker_timers, extract_transfer_arg, is_callable, make_error_event, make_message_event,
    push_outbox_event, settle_worker_fetch, update_listener_vec, worker_pending_fetch_ids,
};
use super::stdlib::{
    ScriptResolveError, bytes_to_script, resolve_script_source, snapshot_import_scripts,
};

const MAX_WORKERS: usize = 32;

#[derive(Default)]
struct WorkerRegistry {
    entries: Vec<(Handle, Rc<RefCell<WorkerInner>>)>,
}

impl HostData for WorkerRegistry {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for (handle, _) in &self.entries {
            visitor(JsValue::from_handle(*handle));
        }
    }
}

#[derive(Default)]
struct WorkerStore {
    active_count: Rc<Cell<usize>>,
    proto: Option<Handle>,
    registry_holder: Option<Handle>,
}

struct WorkerInner {
    realm: Option<Realm>,
    outbox: Rc<RefCell<WorkerOutbox>>,
    pending_script: Option<(u64, String, JsLimits)>,
    pending_messages: Vec<SerializedValue>,
    self_closed: bool,
    terminated: bool,
    active_count: Rc<Cell<usize>>,
    slot_released: bool,
}

impl WorkerInner {
    fn release_slot(&mut self) {
        if !self.slot_released {
            self.slot_released = true;
            self.active_count
                .set(self.active_count.get().saturating_sub(1));
        }
    }
}

impl Drop for WorkerInner {
    fn drop(&mut self) {
        self.release_slot();
    }
}

struct WorkerData {
    doc_id: Option<u32>,
    inner: Rc<RefCell<WorkerInner>>,
    onmessage: RefCell<Option<JsValue>>,
    onerror: RefCell<Option<JsValue>>,
    msg_listeners: RefCell<Vec<JsValue>>,
    err_listeners: RefCell<Vec<JsValue>>,
}

impl HostData for WorkerData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        if let Ok(guard) = self.onmessage.try_borrow()
            && let Some(cb) = *guard
        {
            visitor(cb);
        }
        if let Ok(guard) = self.onerror.try_borrow()
            && let Some(cb) = *guard
        {
            visitor(cb);
        }
        if let Ok(list) = self.msg_listeners.try_borrow() {
            for &cb in list.iter() {
                visitor(cb);
            }
        }
        if let Ok(list) = self.err_listeners.try_borrow() {
            for &cb in list.iter() {
                visitor(cb);
            }
        }
    }
}

/// Register the global `Worker` constructor on `window` and global scope.
pub(crate) fn install_worker_api(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let (ctor, proto) = vm.create_constructor(Box::new(worker_ctor))?;
    crate::js::ecmar_rt::define_to_string_tag(vm, proto, "Worker")?;
    let registry_holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(registry_holder, Box::new(WorkerRegistry::default()))?;
    pin_internal_gc_root(vm, proto);
    pin_internal_gc_root(vm, registry_holder);
    set_vm_data(
        vm,
        WorkerStore {
            active_count: Rc::new(Cell::new(0)),
            proto: Some(proto),
            registry_holder: Some(registry_holder),
        },
    );
    let ctor_val = JsValue::from_handle(ctor);
    set_prop(vm, window, "Worker", ctor_val)?;
    vm.set_global("Worker", ctor_val);
    Ok(())
}

/// Forward queued worker `fetch()` requests to the host bridge and settle any worker
/// `fetch()` promises whose unique `request_id` responses have arrived.
pub(crate) fn resolve_pending_worker_fetches(vm: &mut Vm) -> EcmaResult<usize> {
    let Some(holder) = get_vm_data::<WorkerStore>(vm).and_then(|s| s.registry_holder) else {
        return Ok(0);
    };
    let active: Vec<(Handle, Rc<RefCell<WorkerInner>>)> = vm
        .host_data_mut::<WorkerRegistry>(holder)
        .map(|reg| {
            reg.entries.retain(|(_, inner)| {
                inner.try_borrow().is_ok_and(|g| {
                    !g.terminated
                        && !g.self_closed
                        && (g.realm.is_some() || g.pending_script.is_some())
                })
            });
            reg.entries.clone()
        })
        .unwrap_or_default();
    let mut settled = 0usize;
    for (worker_obj, inner_rc) in active {
        let pending_script = inner_rc
            .try_borrow()
            .ok()
            .and_then(|g| g.pending_script.clone());
        if let Some((req_id, base_url, limits)) = pending_script {
            if let Some(resp) = with_bridge(vm, |state| state.take_fetch_response_by_id(req_id))? {
                settled += 1;
                finish_pending_script(vm, worker_obj, &inner_rc, base_url, limits, resp)?;
            }
            continue;
        }
        flush_worker_pending_fetches(vm, worker_obj, &inner_rc)?;
        let pending_ids: Vec<u64> = inner_rc
            .try_borrow()
            .ok()
            .and_then(|g| g.realm.as_ref().map(worker_pending_fetch_ids))
            .unwrap_or_default();
        if pending_ids.is_empty() {
            continue;
        }
        let mut arrived = Vec::new();
        for req_id in pending_ids {
            if let Some(resp) = with_bridge(vm, |state| state.take_fetch_response_by_id(req_id))? {
                arrived.push((req_id, resp));
            }
        }
        if arrived.is_empty() {
            continue;
        }
        settled += arrived.len();
        let events = {
            let Ok(mut inner) = inner_rc.try_borrow_mut() else {
                continue;
            };
            let outbox = Rc::clone(&inner.outbox);
            if let Some(ref mut realm) = inner.realm {
                for (req_id, resp) in arrived {
                    settle_worker_fetch(realm, req_id, resp, &outbox);
                }
                drain_worker_timers(realm, &outbox);
            }
            if outbox.try_borrow().is_ok_and(|b| b.closed) {
                inner.self_closed = true;
                inner.realm = None;
                inner.release_slot();
            }
            drain_outbox(&outbox)
        };
        flush_worker_pending_fetches(vm, worker_obj, &inner_rc)?;
        schedule_deliveries(vm, worker_obj, events)?;
    }
    Ok(settled)
}

fn flush_worker_pending_fetches(
    vm: &mut Vm,
    worker_obj: Handle,
    inner_rc: &Rc<RefCell<WorkerInner>>,
) -> EcmaResult<()> {
    let queued = inner_rc
        .try_borrow()
        .ok()
        .map(|g| drain_worker_pending_fetches(&g.outbox))
        .unwrap_or_default();
    if queued.is_empty() {
        return Ok(());
    }
    let mut cache_hits = Vec::new();
    with_bridge(vm, |state| {
        let base = state.active_document_url().map(str::to_owned);
        let req_origin = crate::js::http_cache::origin_key_from_url(base.as_deref());
        for req in queued {
            if req.cache_mode == FetchCacheMode::OnlyIfCached {
                let resolved = base
                    .as_deref()
                    .and_then(|b| Url::parse(b).ok())
                    .and_then(|b| b.join(&req.raw_url).ok())
                    .map(|u| u.to_string());
                let resp = state
                    .fetch_cache
                    .lookup_http_cache(
                        &req_origin,
                        &req.method,
                        &req.raw_url,
                        resolved.as_deref(),
                        req.credentials.as_header_str(),
                        req.cache_mode,
                        &req.headers,
                    )
                    .unwrap_or_else(|| crate::js::backend::JsFetchResponse {
                        status: 0,
                        url: resolved.unwrap_or(req.raw_url),
                        headers: Vec::new(),
                        body_bytes: std::sync::Arc::new(Vec::new()),
                        timed_out: false,
                    });
                cache_hits.push((req.request_id, resp));
                continue;
            }
            let req_origin = crate::js::http_cache::origin_key_from_url(base.as_deref());
            match state.fetch_cache.resolve_or_build_pending(
                base.as_deref(),
                &req_origin,
                &req.raw_url,
                &req.method,
                req.headers,
                req.body,
                req.credentials,
                req.timeout_ms,
                req.cache_mode,
            ) {
                Ok(resp) => cache_hits.push((req.request_id, resp)),
                Err(mut pending) => {
                    pending.request_id = req.request_id;
                    state.pending_fetches.push(*pending);
                }
            }
        }
    })?;
    if !cache_hits.is_empty() {
        let events = {
            let Ok(mut inner) = inner_rc.try_borrow_mut() else {
                return Ok(());
            };
            let outbox = Rc::clone(&inner.outbox);
            if let Some(ref mut realm) = inner.realm {
                for (req_id, resp) in cache_hits {
                    settle_worker_fetch(realm, req_id, resp, &outbox);
                }
            }
            drain_outbox(&outbox)
        };
        schedule_deliveries(vm, worker_obj, events)?;
    }
    Ok(())
}

fn worker_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let raw_url = arg_str(vm, args, 0);
    let limits = with_bridge(vm, |state| state.limits)?;
    let active_count = reserve_worker_slot(vm)?;

    let outbox = Rc::new(RefCell::new(WorkerOutbox::default()));
    let (source, base_url) = match resolve_script_source(vm, &raw_url) {
        Ok(res) => res,
        Err(ScriptResolveError::Pending {
            request_id,
            resolved_url,
        }) => {
            let inner = Rc::new(RefCell::new(WorkerInner {
                realm: None,
                outbox,
                pending_script: Some((request_id, resolved_url, limits)),
                pending_messages: Vec::new(),
                self_closed: false,
                terminated: false,
                active_count,
                slot_released: false,
            }));
            let worker_obj = build_worker_object(vm, Rc::clone(&inner))?;
            if let Some(holder) = get_vm_data::<WorkerStore>(vm).and_then(|s| s.registry_holder)
                && let Some(reg) = vm.host_data_mut::<WorkerRegistry>(holder)
            {
                reg.entries.push((worker_obj, Rc::clone(&inner)));
            }
            return Ok(JsValue::from_handle(worker_obj));
        }
        Err(ScriptResolveError::NotFound) => {
            release_worker_slot(&active_count);
            return Err(dom_exception(
                "NetworkError",
                "Failed to construct 'Worker': script URL not found",
            ));
        }
        Err(ScriptResolveError::TooLarge) => {
            release_worker_slot(&active_count);
            return Err(dom_exception(
                "QuotaExceededError",
                "Failed to construct 'Worker': script exceeds 16 MiB limit",
            ));
        }
    };
    if source.len() > MAX_WORKER_SCRIPT_BYTES {
        release_worker_slot(&active_count);
        return Err(dom_exception(
            "QuotaExceededError",
            "Failed to construct 'Worker': script exceeds 16 MiB limit",
        ));
    }

    let import_scripts = snapshot_import_scripts(vm);
    let mut worker_realm =
        match build_worker_realm(limits, base_url, import_scripts, Rc::clone(&outbox)) {
            Ok(realm) => realm,
            Err(err) => {
                release_worker_slot(&active_count);
                return Err(err);
            }
        };
    eval_worker_source(&mut worker_realm, &source, &outbox);

    let self_closed = outbox.try_borrow().is_ok_and(|b| b.closed);
    let mut inner_state = WorkerInner {
        realm: (!self_closed).then_some(worker_realm),
        outbox: Rc::clone(&outbox),
        pending_script: None,
        pending_messages: Vec::new(),
        self_closed,
        terminated: false,
        active_count,
        slot_released: false,
    };
    if self_closed {
        inner_state.release_slot();
    }
    let inner = Rc::new(RefCell::new(inner_state));

    let worker_obj = build_worker_object(vm, Rc::clone(&inner))?;
    if let Some(holder) = get_vm_data::<WorkerStore>(vm).and_then(|s| s.registry_holder)
        && let Some(reg) = vm.host_data_mut::<WorkerRegistry>(holder)
    {
        reg.entries.push((worker_obj, Rc::clone(&inner)));
    }
    flush_worker_pending_fetches(vm, worker_obj, &inner)?;
    schedule_deliveries(vm, worker_obj, drain_outbox(&outbox))?;
    Ok(JsValue::from_handle(worker_obj))
}

fn reserve_worker_slot(vm: &Vm) -> EcmaResult<Rc<Cell<usize>>> {
    let store =
        get_vm_data::<WorkerStore>(vm).ok_or_else(|| type_error("worker store not initialized"))?;
    let active = store.active_count.get();
    if active >= MAX_WORKERS {
        return Err(dom_exception(
            "QuotaExceededError",
            "Maximum active workers (32) exceeded",
        ));
    }
    store.active_count.set(active.saturating_add(1));
    Ok(Rc::clone(&store.active_count))
}

fn release_worker_slot(active_count: &Cell<usize>) {
    active_count.set(active_count.get().saturating_sub(1));
}

fn eval_worker_source(realm: &mut Realm, source: &str, outbox: &Rc<RefCell<WorkerOutbox>>) {
    let err = realm
        .vm_mut()
        .eval_source(source)
        .and_then(|_| realm.vm_mut().drain_microtasks())
        .err();
    if let Some(err) = err {
        let msg = err.to_string();
        dispatch_worker_error(realm.vm_mut(), &msg);
        push_outbox_event(outbox, WorkerEventPayload::Error(msg));
    }
    drain_worker_timers(realm, outbox);
}

fn finish_pending_script(
    vm: &mut Vm,
    worker_obj: Handle,
    inner_rc: &Rc<RefCell<WorkerInner>>,
    base_url: String,
    limits: JsLimits,
    resp: crate::js::backend::JsFetchResponse,
) -> EcmaResult<()> {
    let import_scripts = snapshot_import_scripts(vm);
    let events = {
        let Ok(mut inner) = inner_rc.try_borrow_mut() else {
            return Ok(());
        };
        inner.pending_script = None;
        let outbox = Rc::clone(&inner.outbox);
        if resp.status == 0 || resp.status >= 400 {
            push_outbox_event(
                &outbox,
                WorkerEventPayload::Error(format!("Worker script fetch failed: {}", resp.status)),
            );
            inner.release_slot();
        } else if let Ok(source) = bytes_to_script(&resp.body_bytes)
            && let Ok(mut realm) =
                build_worker_realm(limits, Some(base_url), import_scripts, Rc::clone(&outbox))
        {
            eval_worker_source(&mut realm, &source, &outbox);
            let queued = std::mem::take(&mut inner.pending_messages);
            for msg in queued {
                dispatch_to_worker_realm(&mut realm, &msg, &outbox);
            }
            if outbox.try_borrow().is_ok_and(|b| b.closed) {
                inner.self_closed = true;
                inner.release_slot();
            } else {
                inner.realm = Some(realm);
            }
        }
        drain_outbox(&outbox)
    };
    flush_worker_pending_fetches(vm, worker_obj, inner_rc)?;
    schedule_deliveries(vm, worker_obj, events)
}

fn build_worker_object(vm: &mut Vm, inner: Rc<RefCell<WorkerInner>>) -> EcmaResult<Handle> {
    let doc_id = active_doc_id(vm);
    let proto = get_vm_data::<WorkerStore>(vm).and_then(|s| s.proto);
    let obj = alloc_object_with_proto(vm, proto)?;
    vm.set_host_data(
        obj,
        Box::new(WorkerData {
            doc_id,
            inner,
            onmessage: RefCell::new(None),
            onerror: RefCell::new(None),
            msg_listeners: RefCell::new(Vec::new()),
            err_listeners: RefCell::new(Vec::new()),
        }),
    )?;
    define_accessor(
        vm,
        obj,
        "onmessage",
        Some(Box::new(worker_get_onmessage)),
        Some(Box::new(worker_set_onmessage)),
    )?;
    define_accessor(
        vm,
        obj,
        "onerror",
        Some(Box::new(worker_get_onerror)),
        Some(Box::new(worker_set_onerror)),
    )?;
    define_method(vm, obj, "postMessage", Box::new(worker_post_message))?;
    define_method(vm, obj, "terminate", Box::new(worker_terminate))?;
    define_method(
        vm,
        obj,
        "addEventListener",
        Box::new(worker_add_event_listener),
    )?;
    define_method(
        vm,
        obj,
        "removeEventListener",
        Box::new(worker_remove_event_listener),
    )?;
    Ok(obj)
}

fn schedule_deliveries(
    vm: &mut Vm,
    worker_obj: Handle,
    events: Vec<WorkerEventPayload>,
) -> EcmaResult<()> {
    let doc_id = vm
        .host_data::<WorkerData>(worker_obj)
        .and_then(|d| d.doc_id);
    for event in events {
        let (id, max_timers) = with_bridge(vm, |state| {
            let next = state.next_timer_id;
            state.next_timer_id = state.next_timer_id.saturating_add(1);
            (next, state.limits.max_timers)
        })?;
        struct WorkerEventTimerData {
            worker_obj: Handle,
            payload: WorkerEventPayload,
        }
        impl HostData for WorkerEventTimerData {
            fn as_any(&self) -> &dyn Any {
                self
            }
            fn as_any_mut(&mut self) -> &mut dyn Any {
                self
            }
            fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
                visitor(JsValue::from_handle(self.worker_obj));
            }
        }
        fn run_worker_event_timer(
            vm: &mut Vm,
            callee: Handle,
            _this: JsValue,
            _args: &[JsValue],
        ) -> EcmaResult<JsValue> {
            let (worker_obj, payload) = match vm.host_data::<WorkerEventTimerData>(callee) {
                Some(d) => (d.worker_obj, d.payload.clone()),
                None => return Ok(js_undef()),
            };
            deliver_worker_event(vm, worker_obj, &payload)
        }
        let callback = vm.alloc_host_fn_with_data(
            run_worker_event_timer,
            Box::new(WorkerEventTimerData {
                worker_obj,
                payload: event,
            }),
            "",
            0,
        )?;
        let _ = push_host_timer(
            vm,
            TimerEntry {
                id,
                delay_ms: 0,
                interval_ms: None,
                nesting_level: 0,
                callback,
                doc_id,
            },
            max_timers,
        )?;
    }
    Ok(())
}

fn deliver_worker_event(
    vm: &mut Vm,
    worker_obj: Handle,
    payload: &WorkerEventPayload,
) -> EcmaResult<JsValue> {
    let (terminated, doc_id) = vm
        .host_data::<WorkerData>(worker_obj)
        .map_or((true, None), |d| {
            (
                d.inner.try_borrow().is_ok_and(|inner| inner.terminated),
                d.doc_id,
            )
        });
    if terminated {
        return Ok(js_undef());
    }
    let (handler, listeners, event_obj) = match payload {
        WorkerEventPayload::Message(msg) => {
            let val = deserialize_value(vm, msg)?;
            let ev = make_message_event(vm, val)?;
            let Some(data) = vm.host_data::<WorkerData>(worker_obj) else {
                return Ok(js_undef());
            };
            let h = data.onmessage.try_borrow().ok().and_then(|o| *o);
            let ls = data
                .msg_listeners
                .try_borrow()
                .map(|v| v.clone())
                .unwrap_or_default();
            (h, ls, ev)
        }
        WorkerEventPayload::Error(message) => {
            let ev = make_error_event(vm, message)?;
            let Some(data) = vm.host_data::<WorkerData>(worker_obj) else {
                return Ok(js_undef());
            };
            let h = data.onerror.try_borrow().ok().and_then(|o| *o);
            let ls = data
                .err_listeners
                .try_borrow()
                .map(|v| v.clone())
                .unwrap_or_default();
            (h, ls, ev)
        }
    };
    let this_val = JsValue::from_handle(worker_obj);
    let ev_val = JsValue::from_handle(event_obj);
    if let Some(cb) = handler {
        let _ = call_in_doc(vm, doc_id, cb, this_val, &[ev_val]);
    }
    for cb in listeners {
        let _ = call_in_doc(vm, doc_id, cb, this_val, &[ev_val]);
    }
    Ok(js_undef())
}

fn worker_post_message(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let worker_obj = this
        .as_handle()
        .ok_or_else(|| type_error("invalid Worker receiver"))?;
    let inner_rc = vm
        .host_data::<WorkerData>(worker_obj)
        .map(|d| Rc::clone(&d.inner))
        .ok_or_else(|| type_error("invalid Worker receiver"))?;
    let transfer = extract_transfer_arg(vm, arg(args, 1))?;
    let msg = serialize_for_transfer_with_ports(vm, arg(args, 0), transfer)?.payload;
    let pending = {
        let Ok(mut inner) = inner_rc.try_borrow_mut() else {
            return Err(type_error("Worker re-entrancy error"));
        };
        if inner.terminated || inner.self_closed {
            return Ok(js_undef());
        }
        if inner.pending_script.is_some() {
            if inner.pending_messages.len() < 256 {
                inner.pending_messages.push(msg);
            }
            return Ok(js_undef());
        }
        let outbox = Rc::clone(&inner.outbox);
        if let Some(ref mut realm) = inner.realm {
            dispatch_to_worker_realm(realm, &msg, &outbox);
        }
        let closed = outbox.try_borrow().is_ok_and(|b| b.closed);
        if closed {
            inner.self_closed = true;
            inner.realm = None;
            inner.release_slot();
        }
        drain_outbox(&outbox)
    };
    flush_worker_pending_fetches(vm, worker_obj, &inner_rc)?;
    schedule_deliveries(vm, worker_obj, pending)?;
    Ok(js_undef())
}

fn worker_terminate(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    if let Some(data) = get_this_data::<WorkerData>(vm, this)
        && let Ok(mut inner) = data.inner.try_borrow_mut()
    {
        inner.terminated = true;
        inner.realm = None;
        inner.release_slot();
    }
    Ok(js_undef())
}

fn get_worker_handler(vm: &Vm, this: JsValue, is_message: bool) -> JsValue {
    let Some(data) = get_this_data::<WorkerData>(vm, this) else {
        return js_null();
    };
    let slot = if is_message {
        &data.onmessage
    } else {
        &data.onerror
    };
    slot.try_borrow()
        .ok()
        .and_then(|o| *o)
        .unwrap_or_else(js_null)
}

fn set_worker_handler(vm: &Vm, this: JsValue, val: JsValue, is_message: bool) {
    let Some(data) = get_this_data::<WorkerData>(vm, this) else {
        return;
    };
    let slot = if is_message {
        &data.onmessage
    } else {
        &data.onerror
    };
    if let Ok(mut guard) = slot.try_borrow_mut() {
        *guard = is_callable(val).then_some(val);
    }
}

fn worker_get_onmessage(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(get_worker_handler(vm, this, true))
}

fn worker_set_onmessage(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    set_worker_handler(vm, this, arg(args, 0), true);
    Ok(js_undef())
}

fn worker_get_onerror(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(get_worker_handler(vm, this, false))
}

fn worker_set_onerror(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    set_worker_handler(vm, this, arg(args, 0), false);
    Ok(js_undef())
}

fn update_worker_listener(
    vm: &Vm,
    this: JsValue,
    args: &[JsValue],
    add: bool,
) -> EcmaResult<JsValue> {
    let Some(data) = get_this_data::<WorkerData>(vm, this) else {
        return Ok(js_undef());
    };
    let ty = arg_str(vm, args, 0);
    let cb = arg(args, 1);
    let list_cell = match ty.as_str() {
        "message" => &data.msg_listeners,
        "error" => &data.err_listeners,
        _ => return Ok(js_undef()),
    };
    if let Ok(mut list) = list_cell.try_borrow_mut() {
        update_listener_vec(&mut list, cb, add);
    }
    Ok(js_undef())
}

fn worker_add_event_listener(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    update_worker_listener(vm, this, args, true)
}

fn worker_remove_event_listener(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    update_worker_listener(vm, this, args, false)
}

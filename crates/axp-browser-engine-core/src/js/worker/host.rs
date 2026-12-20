//! Main-thread `Worker` constructor, message delivery timers, and listener management.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use boa_engine::object::{FunctionObjectBuilder, ObjectInitializer};
use boa_engine::property::Attribute;
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsValue, NativeFunction,
    Source, Trace, js_string,
};
use boa_gc::GcRefCell;
use url::Url;

use crate::js::blob::lookup_blob;
use crate::js::dom_bridge::{make_accessor_fn, with_bridge};
use crate::js::fetch_api::decode_data_url;
use crate::js::web_apis::{TimerEntry, TimerStore, make_dom_exception_error};

use super::runtime::{
    MAX_WORKER_SCRIPT_BYTES, WorkerEventPayload, WorkerOutbox, build_worker_context,
    deserialize_js_value, dispatch_to_worker_realm, drain_outbox, make_error_event,
    make_message_event, push_outbox_event, serialize_js_value, update_listener_list,
};

const MAX_WORKERS: usize = 32;
const MAX_WORKER_IMPORT_CACHE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Default, Trace, Finalize, JsData)]
struct WorkerStore {
    #[unsafe_ignore_trace]
    active_count: Rc<Cell<usize>>,
}

struct WorkerInner {
    ctx: Option<Context>,
    outbox: Rc<RefCell<WorkerOutbox>>,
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

enum ScriptResolveError {
    NotFound,
    TooLarge,
}

#[derive(Trace, Finalize, JsData)]
struct WorkerData {
    #[unsafe_ignore_trace]
    inner: Rc<RefCell<WorkerInner>>,
    onmessage: GcRefCell<Option<JsObject>>,
    onerror: GcRefCell<Option<JsObject>>,
    msg_listeners: GcRefCell<Vec<JsObject>>,
    err_listeners: GcRefCell<Vec<JsObject>>,
}

#[derive(Clone, Trace, Finalize)]
struct DeliveryCapture {
    worker_obj: JsObject,
    #[unsafe_ignore_trace]
    payload: Rc<WorkerEventPayload>,
}

/// Register the global `Worker` constructor on `window` and global scope.
pub(crate) fn install_worker_api(context: &mut Context, window_obj: &JsObject) -> JsResult<()> {
    context.insert_data(WorkerStore::default());
    let ctor =
        FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(worker_ctor))
            .name(js_string!("Worker"))
            .length(1)
            .constructor(true)
            .build();
    window_obj.set(js_string!("Worker"), ctor.clone(), false, context)?;
    context.register_global_property(js_string!("Worker"), ctor, Attribute::all())?;
    Ok(())
}

fn worker_ctor(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let raw_url = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    let limits = with_bridge(context, |state| state.limits)?;
    let active_count = reserve_worker_slot(context)?;

    let (source, base_url) = match resolve_script_source(context, &raw_url) {
        Ok(res) => res,
        Err(ScriptResolveError::NotFound) => {
            release_worker_slot(&active_count);
            return Err(make_dom_exception_error(
                context,
                "Failed to construct 'Worker': script URL not found",
                "NetworkError",
            ));
        }
        Err(ScriptResolveError::TooLarge) => {
            release_worker_slot(&active_count);
            return Err(make_dom_exception_error(
                context,
                "Failed to construct 'Worker': script exceeds 16 MiB limit",
                "QuotaExceededError",
            ));
        }
    };
    if source.len() > MAX_WORKER_SCRIPT_BYTES {
        release_worker_slot(&active_count);
        return Err(make_dom_exception_error(
            context,
            "Failed to construct 'Worker': script exceeds 16 MiB limit",
            "QuotaExceededError",
        ));
    }

    let import_scripts = snapshot_import_scripts(context);
    let outbox = Rc::new(RefCell::new(WorkerOutbox::default()));
    let mut worker_ctx =
        match build_worker_context(limits, base_url, import_scripts, Rc::clone(&outbox)) {
            Ok(ctx) => ctx,
            Err(err) => {
                release_worker_slot(&active_count);
                return Err(err);
            }
        };

    if let Err(err) = worker_ctx.eval(Source::from_bytes(source.as_str())) {
        push_outbox_event(&outbox, WorkerEventPayload::Error(err.to_string()));
    } else if let Err(err) = worker_ctx.run_jobs() {
        push_outbox_event(&outbox, WorkerEventPayload::Error(err.to_string()));
    }

    let self_closed = outbox.try_borrow().is_ok_and(|b| b.closed);
    let mut inner_state = WorkerInner {
        ctx: (!self_closed).then_some(worker_ctx),
        outbox: Rc::clone(&outbox),
        self_closed,
        terminated: false,
        active_count,
        slot_released: false,
    };
    if self_closed {
        inner_state.release_slot();
    }
    let inner = Rc::new(RefCell::new(inner_state));

    let worker_obj = build_worker_object(context, inner);
    schedule_deliveries(context, &worker_obj, drain_outbox(&outbox))?;
    Ok(worker_obj.into())
}

fn reserve_worker_slot(context: &mut Context) -> JsResult<Rc<Cell<usize>>> {
    let store = context
        .get_data::<WorkerStore>()
        .ok_or_else(|| JsNativeError::error().with_message("worker store not initialized"))?;
    let active = store.active_count.get();
    if active >= MAX_WORKERS {
        return Err(make_dom_exception_error(
            context,
            "Maximum active workers (32) exceeded",
            "QuotaExceededError",
        ));
    }
    store.active_count.set(active.saturating_add(1));
    Ok(Rc::clone(&store.active_count))
}

fn release_worker_slot(active_count: &Cell<usize>) {
    active_count.set(active_count.get().saturating_sub(1));
}

fn bytes_to_script(bytes: &[u8]) -> Result<String, ScriptResolveError> {
    if bytes.len() > MAX_WORKER_SCRIPT_BYTES {
        return Err(ScriptResolveError::TooLarge);
    }
    Ok(String::from_utf8_lossy(bytes).into_owned())
}

fn resolve_script_source(
    context: &mut Context,
    raw_url: &str,
) -> Result<(String, Option<String>), ScriptResolveError> {
    if raw_url
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case("blob:"))
    {
        let (bytes, _) = lookup_blob(context, raw_url).ok_or(ScriptResolveError::NotFound)?;
        return Ok((bytes_to_script(&bytes)?, None));
    }
    if raw_url
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
    {
        let resp = decode_data_url(raw_url, MAX_WORKER_SCRIPT_BYTES)
            .ok_or(ScriptResolveError::NotFound)?;
        return Ok((bytes_to_script(&resp.body_bytes)?, None));
    }
    with_bridge(context, |state| {
        let resolved = state
            .base_url
            .as_deref()
            .and_then(|b| Url::parse(b).ok())
            .and_then(|b| b.join(raw_url).ok())
            .map(|u| u.to_string());
        for candidate in std::iter::once(raw_url).chain(resolved.as_deref()) {
            for creds in ["same-origin", "omit", "include"] {
                let key = (
                    "GET".to_owned(),
                    candidate.to_owned(),
                    String::new(),
                    creds.to_owned(),
                );
                if let Some(resp) = state.fetch_cache.get(&key) {
                    return bytes_to_script(&resp.body_bytes)
                        .map(|text| (text, Some(candidate.to_owned())));
                }
            }
        }
        Err(ScriptResolveError::NotFound)
    })
    .unwrap_or(Err(ScriptResolveError::NotFound))
}

fn snapshot_import_scripts(context: &mut Context) -> Rc<HashMap<String, String>> {
    let map = with_bridge(context, |state| {
        let mut map = HashMap::new();
        let mut used = 0usize;
        for ((method, url, body_hash, _), resp) in &state.fetch_cache {
            if method != "GET" || !body_hash.is_empty() || resp.status == 0 || map.contains_key(url)
            {
                continue;
            }
            let next = used.saturating_add(resp.body_bytes.len());
            if next > MAX_WORKER_IMPORT_CACHE_BYTES {
                break;
            }
            used = next;
            map.insert(
                url.clone(),
                String::from_utf8_lossy(&resp.body_bytes).into_owned(),
            );
        }
        map
    })
    .unwrap_or_default();
    Rc::new(map)
}

fn build_worker_object(context: &mut Context, inner: Rc<RefCell<WorkerInner>>) -> JsObject {
    let get_msg = make_accessor_fn(context, "get onmessage", 0, worker_get_onmessage);
    let set_msg = make_accessor_fn(context, "set onmessage", 1, worker_set_onmessage);
    let get_err = make_accessor_fn(context, "get onerror", 0, worker_get_onerror);
    let set_err = make_accessor_fn(context, "set onerror", 1, worker_set_onerror);
    let attrs = Attribute::CONFIGURABLE | Attribute::ENUMERABLE;
    let data = WorkerData {
        inner,
        onmessage: GcRefCell::new(None),
        onerror: GcRefCell::new(None),
        msg_listeners: GcRefCell::new(Vec::new()),
        err_listeners: GcRefCell::new(Vec::new()),
    };
    ObjectInitializer::with_native_data(data, context)
        .accessor(js_string!("onmessage"), Some(get_msg), Some(set_msg), attrs)
        .accessor(js_string!("onerror"), Some(get_err), Some(set_err), attrs)
        .function(
            NativeFunction::from_fn_ptr(worker_post_message),
            js_string!("postMessage"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(worker_terminate),
            js_string!("terminate"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(worker_add_event_listener),
            js_string!("addEventListener"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(worker_remove_event_listener),
            js_string!("removeEventListener"),
            2,
        )
        .build()
}

fn schedule_deliveries(
    context: &mut Context,
    worker_obj: &JsObject,
    events: Vec<WorkerEventPayload>,
) -> JsResult<()> {
    for event in events {
        let (id, max_timers) = with_bridge(context, |state| {
            let next = state.next_timer_id;
            state.next_timer_id = state.next_timer_id.saturating_add(1);
            (next, state.limits.max_timers)
        })?;
        let cap = DeliveryCapture {
            worker_obj: worker_obj.clone(),
            payload: Rc::new(event),
        };
        let native = NativeFunction::from_copy_closure_with_captures(
            |_this, _args, c, ctx| deliver_worker_event(c, ctx),
            cap,
        );
        let callback: JsObject = FunctionObjectBuilder::new(context.realm(), native)
            .name(js_string!("workerMessageDispatch"))
            .length(0)
            .build()
            .into();
        let Some(store) = context.get_data::<TimerStore>() else {
            return Ok(());
        };
        let mut entries = store
            .entries
            .try_borrow_mut()
            .map_err(|_| JsNativeError::error().with_message("timer store re-entrancy error"))?;
        if entries.len() >= max_timers {
            return Ok(());
        }
        entries.push(TimerEntry {
            id,
            delay_ms: 0,
            interval_ms: None,
            callback,
        });
    }
    Ok(())
}

fn deliver_worker_event(cap: &DeliveryCapture, ctx: &mut Context) -> JsResult<JsValue> {
    let Some(data) = cap.worker_obj.downcast_ref::<WorkerData>() else {
        return Ok(JsValue::undefined());
    };
    if data.inner.try_borrow().is_ok_and(|inner| inner.terminated) {
        return Ok(JsValue::undefined());
    }
    let (handler, listeners, event_obj) = match cap.payload.as_ref() {
        WorkerEventPayload::Message(msg) => {
            let val = deserialize_js_value(msg, ctx);
            let ev = make_message_event(ctx, val);
            let h = data.onmessage.try_borrow().ok().and_then(|o| o.clone());
            let ls = data
                .msg_listeners
                .try_borrow()
                .map(|v| v.clone())
                .unwrap_or_default();
            (h, ls, ev)
        }
        WorkerEventPayload::Error(message) => {
            let ev = make_error_event(ctx, message);
            let h = data.onerror.try_borrow().ok().and_then(|o| o.clone());
            let ls = data
                .err_listeners
                .try_borrow()
                .map(|v| v.clone())
                .unwrap_or_default();
            (h, ls, ev)
        }
    };
    let this_val = JsValue::from(cap.worker_obj.clone());
    let arg = JsValue::from(event_obj);
    if let Some(cb) = handler {
        let _ = cb.call(&this_val, std::slice::from_ref(&arg), ctx);
    }
    for cb in listeners {
        let _ = cb.call(&this_val, std::slice::from_ref(&arg), ctx);
    }
    Ok(JsValue::undefined())
}

fn worker_post_message(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let worker_obj = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid Worker receiver"))?;
    let data = worker_obj
        .downcast_ref::<WorkerData>()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid Worker receiver"))?;
    let inner_rc = Rc::clone(&data.inner);
    let msg = serialize_js_value(args.get_or_undefined(0), context);
    let pending = {
        let Ok(mut inner) = inner_rc.try_borrow_mut() else {
            return Err(JsNativeError::error()
                .with_message("Worker re-entrancy error")
                .into());
        };
        if inner.terminated || inner.self_closed {
            return Ok(JsValue::undefined());
        }
        let outbox = Rc::clone(&inner.outbox);
        if let Some(ref mut wctx) = inner.ctx {
            dispatch_to_worker_realm(wctx, &msg, &outbox);
        }
        let closed = outbox.try_borrow().is_ok_and(|b| b.closed);
        if closed {
            inner.self_closed = true;
            inner.ctx = None;
            inner.release_slot();
        }
        drain_outbox(&outbox)
    };
    schedule_deliveries(context, &worker_obj, pending)?;
    Ok(JsValue::undefined())
}

fn worker_terminate(
    this: &JsValue,
    _args: &[JsValue],
    _context: &mut Context,
) -> JsResult<JsValue> {
    let Some(obj) = this.as_object() else {
        return Ok(JsValue::undefined());
    };
    let Some(data) = obj.downcast_ref::<WorkerData>() else {
        return Ok(JsValue::undefined());
    };
    if let Ok(mut inner) = data.inner.try_borrow_mut() {
        inner.terminated = true;
        inner.ctx = None;
        inner.release_slot();
    }
    Ok(JsValue::undefined())
}

fn get_worker_handler(this: &JsValue, is_message: bool) -> JsValue {
    let Some(obj) = this.as_object() else {
        return JsValue::null();
    };
    let Some(data) = obj.downcast_ref::<WorkerData>() else {
        return JsValue::null();
    };
    let slot = if is_message {
        &data.onmessage
    } else {
        &data.onerror
    };
    slot.try_borrow()
        .ok()
        .and_then(|o| o.clone())
        .map_or_else(JsValue::null, JsValue::from)
}

fn set_worker_handler(this: &JsValue, val: &JsValue, is_message: bool) {
    let Some(obj) = this.as_object() else { return };
    let Some(data) = obj.downcast_ref::<WorkerData>() else {
        return;
    };
    let slot = if is_message {
        &data.onmessage
    } else {
        &data.onerror
    };
    if let Ok(mut guard) = slot.try_borrow_mut() {
        *guard = val.as_object().filter(JsObject::is_callable);
    }
}

fn worker_get_onmessage(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    Ok(get_worker_handler(this, true))
}
fn worker_set_onmessage(this: &JsValue, args: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    set_worker_handler(this, args.get_or_undefined(0), true);
    Ok(JsValue::undefined())
}
fn worker_get_onerror(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    Ok(get_worker_handler(this, false))
}
fn worker_set_onerror(this: &JsValue, args: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    set_worker_handler(this, args.get_or_undefined(0), false);
    Ok(JsValue::undefined())
}

fn update_worker_listener(
    this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
    add: bool,
) -> JsResult<JsValue> {
    let Some(obj) = this.as_object() else {
        return Ok(JsValue::undefined());
    };
    let Some(data) = obj.downcast_ref::<WorkerData>() else {
        return Ok(JsValue::undefined());
    };
    let ty = args
        .get_or_undefined(0)
        .to_string(ctx)?
        .to_std_string_escaped();
    let Some(cb) = args.get_or_undefined(1).as_object() else {
        return Ok(JsValue::undefined());
    };
    let list = match ty.as_str() {
        "message" => &data.msg_listeners,
        "error" => &data.err_listeners,
        _ => return Ok(JsValue::undefined()),
    };
    update_listener_list(list, cb, add);
    Ok(JsValue::undefined())
}

fn worker_add_event_listener(
    this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    update_worker_listener(this, args, ctx, true)
}
fn worker_remove_event_listener(
    this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    update_worker_listener(this, args, ctx, false)
}

//! Isolated worker `boa_engine::Context`, `self` globals, `importScripts`, and message serialization.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use boa_engine::object::{FunctionObjectBuilder, ObjectInitializer};
use boa_engine::property::Attribute;
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsString, JsValue,
    NativeFunction, Source, Trace, js_string,
};
use boa_gc::GcRefCell;
use url::Url;

use crate::js::backend::{JsLimits, configure_context_limits};
use crate::js::fetch_api::decode_data_url;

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

#[derive(Default)]
pub(super) struct WorkerOutbox {
    pub(super) events: Vec<WorkerEventPayload>,
    pub(super) bytes: usize,
    pub(super) closed: bool,
}

#[derive(Trace, Finalize, JsData)]
struct WorkerEnv {
    #[unsafe_ignore_trace]
    outbox: Rc<RefCell<WorkerOutbox>>,
    #[unsafe_ignore_trace]
    base_url: Option<String>,
    #[unsafe_ignore_trace]
    origin: Instant,
    #[unsafe_ignore_trace]
    imports_used: Cell<usize>,
    #[unsafe_ignore_trace]
    import_bytes_used: Cell<usize>,
    #[unsafe_ignore_trace]
    scripts: Rc<HashMap<String, String>>,
    msg_listeners: GcRefCell<Vec<JsObject>>,
}

type NativeFn = fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>;

fn register_worker_fn(
    ctx: &mut Context,
    name: &'static str,
    len: usize,
    f: NativeFn,
) -> JsResult<()> {
    let obj = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(f))
        .name(JsString::from(name))
        .length(len)
        .build();
    ctx.register_global_property(JsString::from(name), JsValue::from(obj), Attribute::all())?;
    Ok(())
}

pub(super) fn build_worker_context(
    limits: JsLimits,
    base_url: Option<String>,
    scripts: Rc<HashMap<String, String>>,
    outbox: Rc<RefCell<WorkerOutbox>>,
) -> JsResult<Context> {
    let mut ctx = Context::default();
    configure_context_limits(&mut ctx, limits);
    ctx.insert_data(WorkerEnv {
        outbox,
        base_url,
        origin: Instant::now(),
        imports_used: Cell::new(0),
        import_bytes_used: Cell::new(0),
        scripts,
        msg_listeners: GcRefCell::new(Vec::new()),
    });

    let global = ctx.global_object();
    global.set(js_string!("self"), global.clone(), false, &mut ctx)?;
    global.set(js_string!("onmessage"), JsValue::null(), false, &mut ctx)?;
    global.set(js_string!("onerror"), JsValue::null(), false, &mut ctx)?;

    register_worker_fn(&mut ctx, "postMessage", 1, worker_self_post_message)?;
    register_worker_fn(&mut ctx, "importScripts", 1, worker_self_import_scripts)?;
    register_worker_fn(&mut ctx, "close", 0, worker_self_close)?;
    register_worker_fn(
        &mut ctx,
        "addEventListener",
        2,
        worker_self_add_event_listener,
    )?;
    register_worker_fn(
        &mut ctx,
        "removeEventListener",
        2,
        worker_self_remove_event_listener,
    )?;

    let perf = ObjectInitializer::new(&mut ctx)
        .function(
            NativeFunction::from_fn_ptr(worker_perf_now),
            js_string!("now"),
            0,
        )
        .build();
    let console = ObjectInitializer::new(&mut ctx)
        .function(
            NativeFunction::from_fn_ptr(worker_console_noop),
            js_string!("log"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(worker_console_noop),
            js_string!("warn"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(worker_console_noop),
            js_string!("error"),
            0,
        )
        .build();
    ctx.register_global_property(
        js_string!("performance"),
        JsValue::from(perf),
        Attribute::all(),
    )?;
    ctx.register_global_property(
        js_string!("console"),
        JsValue::from(console),
        Attribute::all(),
    )?;
    Ok(ctx)
}

pub(super) fn serialize_js_value(val: &JsValue, ctx: &mut Context) -> SerializedMsg {
    if val.is_undefined() {
        return SerializedMsg::Undefined;
    }
    if val.is_null() {
        return SerializedMsg::Null;
    }
    if let Some(b) = val.as_boolean() {
        return SerializedMsg::Bool(b);
    }
    if let Some(n) = val.as_number() {
        return SerializedMsg::Number(n);
    }
    if let Some(s) = val.as_string() {
        return SerializedMsg::String(s.to_std_string_escaped());
    }
    if let Ok(jv) = ctx.global_object().get(js_string!("JSON"), ctx)
        && let Some(jo) = jv.as_object()
        && let Ok(sv) = jo.get(js_string!("stringify"), ctx)
        && let Some(sf) = sv.as_object()
        && let Ok(enc) = sf.call(&jo.into(), std::slice::from_ref(val), ctx)
        && let Some(s) = enc.as_string()
    {
        return SerializedMsg::Json(s.to_std_string_escaped());
    }
    SerializedMsg::Undefined
}

pub(super) fn deserialize_js_value(msg: &SerializedMsg, ctx: &mut Context) -> JsValue {
    match msg {
        SerializedMsg::Undefined => JsValue::undefined(),
        SerializedMsg::Null => JsValue::null(),
        SerializedMsg::Bool(b) => JsValue::from(*b),
        SerializedMsg::Number(n) => JsValue::from(*n),
        SerializedMsg::String(s) => JsValue::from(JsString::from(s.as_str())),
        SerializedMsg::Json(raw) => {
            let arg = JsValue::from(JsString::from(raw.as_str()));
            if let Ok(jv) = ctx.global_object().get(js_string!("JSON"), ctx)
                && let Some(jo) = jv.as_object()
                && let Ok(pv) = jo.get(js_string!("parse"), ctx)
                && let Some(pf) = pv.as_object()
                && let Ok(parsed) = pf.call(&jo.into(), &[arg], ctx)
            {
                parsed
            } else {
                JsValue::undefined()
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

pub(super) fn make_message_event(ctx: &mut Context, data: JsValue) -> JsObject {
    let attrs = Attribute::READONLY | Attribute::ENUMERABLE;
    ObjectInitializer::new(ctx)
        .property(js_string!("type"), js_string!("message"), attrs)
        .property(js_string!("data"), data, attrs)
        .build()
}

pub(super) fn make_error_event(ctx: &mut Context, message: &str) -> JsObject {
    let attrs = Attribute::READONLY | Attribute::ENUMERABLE;
    ObjectInitializer::new(ctx)
        .property(js_string!("type"), js_string!("error"), attrs)
        .property(js_string!("message"), JsString::from(message), attrs)
        .build()
}

pub(super) fn update_listener_list(list: &GcRefCell<Vec<JsObject>>, cb: JsObject, add: bool) {
    if let Ok(mut guard) = list.try_borrow_mut() {
        if add && cb.is_callable() && guard.len() < MAX_WORKER_LISTENERS && !guard.contains(&cb) {
            guard.push(cb);
        } else if !add {
            guard.retain(|existing| existing != &cb);
        }
    }
}

pub(super) fn dispatch_to_worker_realm(
    wctx: &mut Context,
    msg: &SerializedMsg,
    outbox: &Rc<RefCell<WorkerOutbox>>,
) {
    let payload = deserialize_js_value(msg, wctx);
    let ev = make_message_event(wctx, payload);
    let global = wctx.global_object();
    let ev_val = JsValue::from(ev);
    if let Ok(hv) = global.get(js_string!("onmessage"), wctx)
        && let Some(h) = hv.as_object()
        && h.is_callable()
        && let Err(err) = h.call(&global.clone().into(), std::slice::from_ref(&ev_val), wctx)
    {
        push_outbox_event(outbox, WorkerEventPayload::Error(err.to_string()));
    }
    let listeners = wctx
        .get_data::<WorkerEnv>()
        .and_then(|env| env.msg_listeners.try_borrow().ok().map(|v| v.clone()))
        .unwrap_or_default();
    for listener in listeners {
        if let Err(err) = listener.call(&global.clone().into(), std::slice::from_ref(&ev_val), wctx)
        {
            push_outbox_event(outbox, WorkerEventPayload::Error(err.to_string()));
        }
    }
    if let Err(err) = wctx.run_jobs() {
        push_outbox_event(outbox, WorkerEventPayload::Error(err.to_string()));
    }
}

fn worker_self_post_message(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let msg = serialize_js_value(args.get_or_undefined(0), ctx);
    if let Some(env) = ctx.get_data::<WorkerEnv>() {
        push_outbox_event(&env.outbox, WorkerEventPayload::Message(msg));
    }
    Ok(JsValue::undefined())
}

fn worker_self_close(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    if let Some(env) = ctx.get_data::<WorkerEnv>()
        && let Ok(mut guard) = env.outbox.try_borrow_mut()
    {
        guard.closed = true;
    }
    Ok(JsValue::undefined())
}

fn worker_self_import_scripts(
    _: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let mut sources = Vec::new();
    for arg in args {
        let raw_url = arg.to_string(ctx)?.to_std_string_escaped();
        let script = {
            let Some(env) = ctx.get_data::<WorkerEnv>() else {
                return Err(JsNativeError::error()
                    .with_message("worker env not initialized")
                    .into());
            };
            let used = env.imports_used.get();
            if used >= MAX_WORKER_IMPORTS {
                return Err(JsNativeError::range()
                    .with_message("Worker importScripts limit exceeded")
                    .into());
            }
            env.imports_used.set(used.saturating_add(1));
            lookup_worker_import_script(env, &raw_url)
        };
        let Some(code) = script else {
            return Err(JsNativeError::error()
                .with_message(format!("importScripts failed: {raw_url}"))
                .into());
        };
        let Some(env) = ctx.get_data::<WorkerEnv>() else {
            return Err(JsNativeError::error()
                .with_message("worker env not initialized")
                .into());
        };
        let Some(next_bytes) = env.import_bytes_used.get().checked_add(code.len()) else {
            return Err(JsNativeError::range()
                .with_message("Worker importScripts byte limit exceeded")
                .into());
        };
        if next_bytes > MAX_WORKER_IMPORT_BYTES {
            return Err(JsNativeError::range()
                .with_message("Worker importScripts byte limit exceeded")
                .into());
        }
        env.import_bytes_used.set(next_bytes);
        sources.push(code);
    }
    for code in sources {
        ctx.eval(Source::from_bytes(code.as_str()))?;
    }
    Ok(JsValue::undefined())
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

fn update_self_listener(args: &[JsValue], ctx: &mut Context, add: bool) -> JsResult<JsValue> {
    if args
        .get_or_undefined(0)
        .to_string(ctx)?
        .to_std_string_escaped()
        != "message"
    {
        return Ok(JsValue::undefined());
    }
    let Some(cb) = args.get_or_undefined(1).as_object() else {
        return Ok(JsValue::undefined());
    };
    if let Some(env) = ctx.get_data::<WorkerEnv>() {
        update_listener_list(&env.msg_listeners, cb, add);
    }
    Ok(JsValue::undefined())
}

fn worker_self_add_event_listener(
    _: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    update_self_listener(args, ctx, true)
}
fn worker_self_remove_event_listener(
    _: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    update_self_listener(args, ctx, false)
}

fn worker_perf_now(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let ms = ctx
        .get_data::<WorkerEnv>()
        .map_or(0.0, |e| e.origin.elapsed().as_secs_f64() * 1000.0);
    Ok(JsValue::from(ms))
}

fn worker_console_noop(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::undefined())
}

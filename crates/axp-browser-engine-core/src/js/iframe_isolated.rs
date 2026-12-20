//! Isolated per-subtest `boa_engine::Context` for `document.write` iframe scripts.
//!
//! Large scripts wrapped in `{ ... }`, `with (...)`, or an IIFE trigger a
//! `boa_engine` 0.21.1 compiler panic, and top-level eval in the parent context
//! collides with declarations such as `class Benchmark`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use boa_engine::object::builtins::{AlignedVec, JsArrayBuffer};
use boa_engine::object::{FunctionObjectBuilder, ObjectInitializer};
use boa_engine::property::Attribute;
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsString, JsValue,
    NativeFunction, Source, Trace, js_string,
};
use boa_gc::GcRefCell;

use crate::js::backend::{JsLimits, configure_context_limits};
use crate::js::blob::snapshot_blobs;
use crate::js::dom_bridge::with_bridge;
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

#[derive(Clone, Trace, Finalize)]
struct PendingTimer {
    #[unsafe_ignore_trace]
    id: u64,
    callback: JsObject,
    args: Vec<JsValue>,
}

#[derive(Trace, Finalize, JsData)]
struct IsolatedHostData {
    #[unsafe_ignore_trace]
    origin: Instant,
    #[unsafe_ignore_trace]
    blobs: HashMap<String, (Vec<u8>, String)>,
    #[unsafe_ignore_trace]
    elements_by_id: HashMap<String, String>,
    #[unsafe_ignore_trace]
    outcome: Rc<RefCell<Option<CapturedOutcome>>>,
    #[unsafe_ignore_trace]
    next_timer_id: Cell<u64>,
    #[unsafe_ignore_trace]
    max_timers: usize,
    timers: GcRefCell<Vec<PendingTimer>>,
}

#[derive(Default, Trace, Finalize, JsData)]
struct XhrData {
    listeners: GcRefCell<Vec<(String, JsObject)>>,
}

fn snapshot_child_context(
    context: &Context,
    doc_id: u32,
    generation: u32,
) -> Option<(JsLimits, HashMap<String, String>)> {
    with_bridge(context, |state| {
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

/// Evaluate `document.write` iframe `scripts` in a fresh isolated `boa_engine::Context`.
///
/// Returns an error string when script evaluation throws without calling `top.currentReject`.
pub(crate) fn eval_written_doc_scripts_isolated(
    context: &mut Context,
    doc_id: u32,
    generation: u32,
    scripts: &[String],
) -> Option<String> {
    let (limits, elements_by_id) = snapshot_child_context(context, doc_id, generation)?;
    let outcome: Rc<RefCell<Option<CapturedOutcome>>> = Rc::new(RefCell::new(None));
    let mut sub_ctx = Context::default();
    configure_context_limits(&mut sub_ctx, limits);
    sub_ctx.insert_data(IsolatedHostData {
        origin: Instant::now(),
        blobs: snapshot_blobs(context),
        elements_by_id,
        outcome: Rc::clone(&outcome),
        next_timer_id: Cell::new(1),
        max_timers: limits.max_timers,
        timers: GcRefCell::default(),
    });
    if let Err(err) = install_isolated_globals(&mut sub_ctx) {
        return Some(err.to_string());
    }
    let mut first_err: Option<String> = None;
    for code in scripts {
        if let Err(err) = sub_ctx.eval(Source::from_bytes(code.as_str())) {
            first_err = Some(err.to_string());
            break;
        }
    }
    drain_jobs_and_timers(&mut sub_ctx, limits.max_timer_drains);
    if let Some(res) = outcome.borrow().clone() {
        bridge_outcome_to_parent(context, res);
        return None;
    }
    first_err
}

fn reg_fn(
    ctx: &mut Context,
    name: &str,
    len: usize,
    is_ctor: bool,
    f: fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>,
) -> JsResult<()> {
    let obj = FunctionObjectBuilder::new(ctx.realm(), NativeFunction::from_fn_ptr(f))
        .name(JsString::from(name))
        .length(len)
        .constructor(is_ctor)
        .build();
    ctx.register_global_property(JsString::from(name), obj, Attribute::all())
}

fn install_isolated_globals(ctx: &mut Context) -> JsResult<()> {
    let global = ctx.global_object();
    ctx.register_global_property(js_string!("window"), global.clone(), Attribute::all())?;
    ctx.register_global_property(js_string!("self"), global, Attribute::all())?;
    let perf = ObjectInitializer::new(ctx)
        .function(
            NativeFunction::from_fn_ptr(iso_perf_now),
            js_string!("now"),
            0,
        )
        .build();
    let console = ObjectInitializer::new(ctx)
        .function(NativeFunction::from_fn_ptr(iso_noop), js_string!("log"), 0)
        .function(NativeFunction::from_fn_ptr(iso_noop), js_string!("warn"), 0)
        .function(
            NativeFunction::from_fn_ptr(iso_noop),
            js_string!("error"),
            0,
        )
        .build();
    let body = ObjectInitializer::new(ctx)
        .function(
            NativeFunction::from_fn_ptr(iso_noop),
            js_string!("appendChild"),
            1,
        )
        .build();
    let doc = ObjectInitializer::new(ctx)
        .property(js_string!("body"), body, Attribute::all())
        .function(
            NativeFunction::from_fn_ptr(iso_get_by_id),
            js_string!("getElementById"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(iso_create_el),
            js_string!("createElement"),
            1,
        )
        .build();
    let top = ObjectInitializer::new(ctx)
        .function(
            NativeFunction::from_fn_ptr(iso_resolve),
            js_string!("currentResolve"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(iso_reject),
            js_string!("currentReject"),
            1,
        )
        .build();
    ctx.register_global_property(js_string!("performance"), perf, Attribute::all())?;
    ctx.register_global_property(js_string!("console"), console, Attribute::all())?;
    ctx.register_global_property(js_string!("document"), doc, Attribute::all())?;
    ctx.register_global_property(js_string!("top"), top, Attribute::all())?;
    let _ = crate::js::wasm::install_wasm_api(ctx);
    reg_fn(ctx, "setTimeout", 1, false, iso_set_timeout)?;
    reg_fn(ctx, "clearTimeout", 1, false, iso_clear_timeout)?;
    reg_fn(ctx, "XMLHttpRequest", 0, true, iso_xhr_ctor)
}

fn drain_jobs_and_timers(ctx: &mut Context, max_drains: usize) {
    let _ = ctx.run_jobs();
    let global: JsValue = ctx.global_object().into();
    for _ in 0..max_drains {
        let next = ctx
            .get_data::<IsolatedHostData>()
            .and_then(|d| d.timers.try_borrow_mut().ok())
            .and_then(|mut q| {
                if q.is_empty() {
                    None
                } else {
                    Some(q.remove(0))
                }
            });
        let Some(timer) = next else { break };
        let _ = timer.callback.call(&global, &timer.args, ctx);
        let _ = ctx.run_jobs();
    }
}

fn json_method(ctx: &mut Context, name: &str, arg: &JsValue) -> Option<JsValue> {
    let json = ctx
        .global_object()
        .get(js_string!("JSON"), ctx)
        .ok()?
        .as_object()?;
    let func = json.get(JsString::from(name), ctx).ok()?.as_object()?;
    func.call(&JsValue::undefined(), std::slice::from_ref(arg), ctx)
        .ok()
}

fn bridge_outcome_to_parent(parent: &mut Context, outcome: CapturedOutcome) {
    let (cb_name, arg) = match outcome {
        CapturedOutcome::Reject(msg) => ("currentReject", JsValue::from(JsString::from(msg))),
        CapturedOutcome::Undefined => ("currentResolve", JsValue::undefined()),
        CapturedOutcome::Null => ("currentResolve", JsValue::null()),
        CapturedOutcome::Bool(b) => ("currentResolve", JsValue::from(b)),
        CapturedOutcome::Number(n) => ("currentResolve", JsValue::from(n)),
        CapturedOutcome::Text(s) => ("currentResolve", JsValue::from(JsString::from(s))),
        CapturedOutcome::Json(j) => {
            let raw = JsValue::from(JsString::from(j.as_str()));
            let val = json_method(parent, "parse", &raw).unwrap_or(raw);
            ("currentResolve", val)
        }
    };
    let global = parent.global_object();
    if let Ok(v) = global.get(JsString::from(cb_name), parent)
        && let Some(cb) = v.as_object().filter(|o| o.is_callable())
    {
        let _ = cb.call(&global.into(), std::slice::from_ref(&arg), parent);
        let _ = parent.run_jobs();
    }
}

fn capture_value(val: &JsValue, ctx: &mut Context) -> CapturedOutcome {
    if val.is_undefined() {
        return CapturedOutcome::Undefined;
    }
    if val.is_null() {
        return CapturedOutcome::Null;
    }
    if let Some(b) = val.as_boolean() {
        return CapturedOutcome::Bool(b);
    }
    if let Some(n) = val.as_number() {
        return CapturedOutcome::Number(n);
    }
    if !val.is_string()
        && let Some(s) = json_method(ctx, "stringify", val)
            .filter(JsValue::is_string)
            .and_then(|v| v.to_string(ctx).ok())
    {
        return CapturedOutcome::Json(s.to_std_string_escaped());
    }
    val.to_string(ctx)
        .map(|s| CapturedOutcome::Text(s.to_std_string_escaped()))
        .unwrap_or(CapturedOutcome::Undefined)
}

fn iso_noop(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::undefined())
}

fn iso_perf_now(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let ms = ctx
        .get_data::<IsolatedHostData>()
        .map_or(0.0, |d| d.origin.elapsed().as_secs_f64() * 1000.0);
    Ok(JsValue::from(ms))
}

fn iso_set_timeout(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let Some(cb) = args
        .get_or_undefined(0)
        .as_object()
        .filter(|o| o.is_callable())
    else {
        return Ok(JsValue::from(0));
    };
    let cb_args: Vec<JsValue> = args.get(2..).map(<[JsValue]>::to_vec).unwrap_or_default();
    let Some(data) = ctx.get_data::<IsolatedHostData>() else {
        return Ok(JsValue::from(0));
    };
    let Ok(mut q) = data.timers.try_borrow_mut() else {
        return Ok(JsValue::from(0));
    };
    if q.len() >= data.max_timers {
        return Ok(JsValue::from(0));
    }
    let id = data.next_timer_id.get();
    data.next_timer_id.set(id.wrapping_add(1));
    q.push(PendingTimer {
        id,
        callback: cb,
        args: cb_args,
    });
    Ok(JsValue::from(id as f64))
}

fn iso_clear_timeout(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = args.get_or_undefined(0).to_number(ctx).unwrap_or(0.0) as u64;
    if let Some(d) = ctx.get_data::<IsolatedHostData>()
        && let Ok(mut q) = d.timers.try_borrow_mut()
        && let Some(pos) = q.iter().position(|t| t.id == id)
    {
        q.remove(pos);
    }
    Ok(JsValue::undefined())
}

fn iso_resolve(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let val = capture_value(args.get_or_undefined(0), ctx);
    if let Some(d) = ctx.get_data::<IsolatedHostData>()
        && let Ok(mut slot) = d.outcome.try_borrow_mut()
    {
        *slot = Some(val);
    }
    Ok(JsValue::undefined())
}

fn iso_reject(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let msg = args
        .get_or_undefined(0)
        .to_string(ctx)
        .map(|s| s.to_std_string_escaped())
        .unwrap_or_default();
    if let Some(d) = ctx.get_data::<IsolatedHostData>()
        && let Ok(mut slot) = d.outcome.try_borrow_mut()
    {
        *slot = Some(CapturedOutcome::Reject(msg));
    }
    Ok(JsValue::undefined())
}

fn iso_get_by_id(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = args
        .get_or_undefined(0)
        .to_string(ctx)?
        .to_std_string_escaped();
    let Some(text) = ctx
        .get_data::<IsolatedHostData>()
        .and_then(|d| d.elements_by_id.get(&id).cloned())
    else {
        return Ok(JsValue::null());
    };
    let tv = JsValue::from(JsString::from(text));
    Ok(ObjectInitializer::new(ctx)
        .property(js_string!("id"), JsString::from(id), Attribute::all())
        .property(js_string!("textContent"), tv.clone(), Attribute::all())
        .property(js_string!("innerText"), tv.clone(), Attribute::all())
        .property(js_string!("innerHTML"), tv, Attribute::all())
        .function(
            NativeFunction::from_fn_ptr(iso_noop),
            js_string!("setAttribute"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(iso_noop),
            js_string!("appendChild"),
            1,
        )
        .build()
        .into())
}

fn iso_create_el(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let tag = args
        .get_or_undefined(0)
        .to_string(ctx)?
        .to_std_string_escaped()
        .to_ascii_uppercase();
    Ok(ObjectInitializer::new(ctx)
        .property(js_string!("tagName"), JsString::from(tag), Attribute::all())
        .property(js_string!("textContent"), js_string!(""), Attribute::all())
        .property(js_string!("innerHTML"), js_string!(""), Attribute::all())
        .function(
            NativeFunction::from_fn_ptr(iso_noop),
            js_string!("setAttribute"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(iso_noop),
            js_string!("appendChild"),
            1,
        )
        .build()
        .into())
}

fn iso_xhr_ctor(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    Ok(ObjectInitializer::with_native_data(XhrData::default(), ctx)
        .property(js_string!("readyState"), 0, Attribute::all())
        .property(js_string!("status"), 0, Attribute::all())
        .property(js_string!("responseType"), js_string!(""), Attribute::all())
        .property(js_string!("response"), JsValue::null(), Attribute::all())
        .property(js_string!("responseText"), js_string!(""), Attribute::all())
        .property(js_string!("onload"), JsValue::null(), Attribute::all())
        .property(js_string!("onerror"), JsValue::null(), Attribute::all())
        .property(
            js_string!("onreadystatechange"),
            JsValue::null(),
            Attribute::all(),
        )
        .function(
            NativeFunction::from_fn_ptr(iso_xhr_open),
            js_string!("open"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(iso_xhr_send),
            js_string!("send"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(iso_noop),
            js_string!("setRequestHeader"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(iso_noop),
            js_string!("abort"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(iso_xhr_on),
            js_string!("addEventListener"),
            2,
        )
        .build()
        .into())
}

fn iso_xhr_open(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let Some(obj) = this.as_object() else {
        return Err(JsNativeError::typ()
            .with_message("invalid XMLHttpRequest receiver")
            .into());
    };
    let url = args
        .get_or_undefined(1)
        .to_string(ctx)?
        .to_std_string_escaped();
    obj.set(js_string!("__axp_url"), JsString::from(url), false, ctx)?;
    obj.set(js_string!("readyState"), 1, false, ctx)?;
    Ok(JsValue::undefined())
}

fn iso_xhr_on(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let Some(obj) = this.as_object() else {
        return Ok(JsValue::undefined());
    };
    let Some(cb) = args
        .get_or_undefined(1)
        .as_object()
        .filter(|o| o.is_callable())
    else {
        return Ok(JsValue::undefined());
    };
    let kind = args
        .get_or_undefined(0)
        .to_string(ctx)?
        .to_std_string_escaped()
        .to_ascii_lowercase();
    if let Some(d) = obj.downcast_ref::<XhrData>()
        && let Ok(mut list) = d.listeners.try_borrow_mut()
    {
        list.push((kind, cb));
    }
    Ok(JsValue::undefined())
}

fn call_prop_handler(obj: &JsObject, this: &JsValue, key: &str, ev: &JsValue, ctx: &mut Context) {
    if let Ok(v) = obj.get(JsString::from(key), ctx)
        && let Some(cb) = v.as_object().filter(|o| o.is_callable())
    {
        let _ = cb.call(this, std::slice::from_ref(ev), ctx);
    }
}

fn iso_xhr_send(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let Some(obj) = this.as_object() else {
        return Ok(JsValue::undefined());
    };
    let url = obj
        .get(js_string!("__axp_url"), ctx)?
        .to_string(ctx)?
        .to_std_string_escaped();
    let rtype = obj
        .get(js_string!("responseType"), ctx)?
        .to_string(ctx)?
        .to_std_string_escaped();
    let bytes = ctx
        .get_data::<IsolatedHostData>()
        .and_then(|d| d.blobs.get(&url).map(|(b, _)| b.clone()));
    obj.set(js_string!("readyState"), 4, false, ctx)?;
    let kind = if let Some(raw) = bytes {
        obj.set(js_string!("status"), 200, false, ctx)?;
        if rtype.eq_ignore_ascii_case("arraybuffer") {
            let ab = JsArrayBuffer::from_byte_block(AlignedVec::from_iter(0, raw), ctx)?;
            obj.set(js_string!("response"), ab, false, ctx)?;
        } else {
            let text = JsString::from(String::from_utf8_lossy(&raw).into_owned());
            obj.set(js_string!("responseText"), text.clone(), false, ctx)?;
            obj.set(js_string!("response"), text, false, ctx)?;
        }
        "load"
    } else {
        obj.set(js_string!("status"), 404, false, ctx)?;
        "error"
    };
    let ev: JsValue = ObjectInitializer::new(ctx)
        .property(
            js_string!("type"),
            JsString::from(kind),
            Attribute::READONLY,
        )
        .property(js_string!("target"), this.clone(), Attribute::READONLY)
        .build()
        .into();
    call_prop_handler(&obj, this, "onreadystatechange", &ev, ctx);
    call_prop_handler(
        &obj,
        this,
        if kind == "load" { "onload" } else { "onerror" },
        &ev,
        ctx,
    );
    let listeners: Vec<JsObject> = obj
        .downcast_ref::<XhrData>()
        .and_then(|d| {
            d.listeners.try_borrow().ok().map(|l| {
                l.iter()
                    .filter(|(k, _)| k == kind)
                    .map(|(_, cb)| cb.clone())
                    .collect()
            })
        })
        .unwrap_or_default();
    for cb in listeners {
        let _ = cb.call(this, std::slice::from_ref(&ev), ctx);
    }
    Ok(JsValue::undefined())
}

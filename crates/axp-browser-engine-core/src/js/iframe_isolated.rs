//! Isolated per-subtest `boa_engine::Context` for `document.write` iframe scripts.
//!
//! Large scripts wrapped in `{ ... }`, `with (...)`, or an IIFE trigger a
//! `boa_engine` 0.21.1 compiler panic, and top-level eval in the parent context
//! collides with declarations such as `class Benchmark`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use boa_engine::object::builtins::{
    AlignedVec, JsArrayBuffer, JsPromise, JsTypedArray, JsUint8Array,
};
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
    rng_state: Cell<u64>,
    #[unsafe_ignore_trace]
    max_timers: usize,
    timers: GcRefCell<Vec<PendingTimer>>,
}

#[derive(Default, Trace, Finalize, JsData)]
struct XhrData {
    listeners: GcRefCell<Vec<(String, JsObject)>>,
}

#[derive(Trace, Finalize, JsData)]
struct FetchRespData {
    #[unsafe_ignore_trace]
    bytes: Vec<u8>,
    #[unsafe_ignore_trace]
    text: String,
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
        rng_state: Cell::new(0x9e37_79b9_7f4a_7c15),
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
    let timer_err = drain_jobs_and_timers(&mut sub_ctx, limits.max_timer_drains);
    if first_err.is_none() {
        first_err = timer_err;
    }
    if let Some(res) = outcome.borrow().clone() {
        let reject_msg = match &res {
            CapturedOutcome::Reject(msg) => Some(format!("top.currentReject: {msg}")),
            _ => None,
        };
        bridge_outcome_to_parent(context, res);
        return reject_msg;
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
    let (a, nf, global) = (
        Attribute::all(),
        NativeFunction::from_fn_ptr,
        ctx.global_object(),
    );
    let perf = ObjectInitializer::new(ctx)
        .function(nf(iso_perf_now), js_string!("now"), 0)
        .build();
    let console = ObjectInitializer::new(ctx)
        .function(nf(iso_noop), js_string!("log"), 0)
        .function(nf(iso_noop), js_string!("warn"), 0)
        .function(nf(iso_noop), js_string!("error"), 0)
        .build();
    let body = ObjectInitializer::new(ctx)
        .function(nf(iso_noop), js_string!("appendChild"), 1)
        .build();
    let doc = ObjectInitializer::new(ctx)
        .property(js_string!("body"), body, a)
        .property(js_string!("currentScript"), JsValue::null(), a)
        .property(js_string!("title"), js_string!(""), a)
        .function(nf(iso_get_by_id), js_string!("getElementById"), 1)
        .function(nf(iso_create_el), js_string!("createElement"), 1)
        .build();
    let top = ObjectInitializer::new(ctx)
        .function(nf(iso_resolve), js_string!("currentResolve"), 1)
        .function(nf(iso_reject), js_string!("currentReject"), 1)
        .build();
    for (k, v) in [
        ("window", JsValue::from(global.clone())),
        ("self", global.into()),
        ("performance", perf.into()),
        ("console", console.into()),
        ("document", doc.into()),
        ("top", top.into()),
    ] {
        ctx.register_global_property(JsString::from(k), v, a)?;
    }
    install_browser_env_globals(ctx)?;
    crate::js::wasm::install_wasm_api(ctx)?;
    reg_fn(ctx, "setTimeout", 1, false, iso_set_timeout)?;
    reg_fn(ctx, "clearTimeout", 1, false, iso_clear_timeout)?;
    reg_fn(ctx, "XMLHttpRequest", 0, true, iso_xhr_ctor)
}

fn install_browser_env_globals(ctx: &mut Context) -> JsResult<()> {
    let a = Attribute::all();
    let location = ObjectInitializer::new(ctx)
        .property(js_string!("href"), js_string!("about:blank"), a)
        .property(js_string!("pathname"), js_string!("/"), a)
        .property(js_string!("search"), js_string!(""), a)
        .property(js_string!("hash"), js_string!(""), a)
        .property(js_string!("origin"), js_string!(""), a)
        .property(js_string!("protocol"), js_string!("about:"), a)
        .build();
    let navigator = ObjectInitializer::new(ctx)
        .property(js_string!("userAgent"), js_string!("axp-browser"), a)
        .property(js_string!("language"), js_string!("en-US"), a)
        .property(js_string!("platform"), js_string!("Linux"), a)
        .property(js_string!("hardwareConcurrency"), 1, a)
        .build();
    let crypto = ObjectInitializer::new(ctx)
        .function(
            NativeFunction::from_fn_ptr(iso_get_random_values),
            js_string!("getRandomValues"),
            1,
        )
        .build();
    ctx.register_global_property(js_string!("location"), location, a)?;
    ctx.register_global_property(js_string!("navigator"), navigator, a)?;
    ctx.register_global_property(js_string!("crypto"), crypto, a)?;
    reg_fn(ctx, "fetch", 1, false, iso_fetch)?;
    reg_fn(ctx, "TextDecoder", 1, true, iso_text_decoder_ctor)?;
    reg_fn(ctx, "TextEncoder", 0, true, iso_text_encoder_ctor)
}

fn drain_jobs_and_timers(ctx: &mut Context, max_drains: usize) -> Option<String> {
    let mut first_err: Option<String> = None;
    if let Err(e) = ctx.run_jobs() {
        first_err = Some(e.to_string());
    }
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
        if let Err(e) = timer.callback.call(&global, &timer.args, ctx)
            && first_err.is_none()
        {
            first_err = Some(e.to_string());
        }
        if let Err(e) = ctx.run_jobs()
            && first_err.is_none()
        {
            first_err = Some(e.to_string());
        }
    }
    first_err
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

fn next_rand_byte(ctx: &Context) -> u8 {
    let Some(d) = ctx.get_data::<IsolatedHostData>() else {
        return 0;
    };
    let mut x = d.rng_state.get();
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    d.rng_state.set(x);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    ((x ^ (x >> 31)) & 0xff) as u8
}

fn iso_get_random_values(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let target = args.get_or_undefined(0);
    let Some(obj) = target.as_object() else {
        return Err(JsNativeError::typ()
            .with_message("crypto.getRandomValues expects a TypedArray")
            .into());
    };
    let typed = JsTypedArray::from_object(obj)?;
    let byte_len = typed.byte_length(ctx)?;
    let byte_off = typed.byte_offset(ctx)?;
    let buf_obj = typed
        .buffer(ctx)?
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("TypedArray buffer missing"))?;
    let ab = JsArrayBuffer::from_object(buf_obj)?;
    let random: Vec<u8> = (0..byte_len).map(|_| next_rand_byte(ctx)).collect();
    if let Some(mut dst) = ab.data_mut()
        && let Some(end) = byte_off.checked_add(byte_len)
        && let Some(slice) = dst.get_mut(byte_off..end)
    {
        slice.copy_from_slice(&random);
    }
    Ok(target.clone())
}

fn extract_buffer_bytes(val: &JsValue, ctx: &mut Context) -> JsResult<Vec<u8>> {
    let Some(obj) = val.as_object() else {
        return Ok(Vec::new());
    };
    if let Ok(ab) = JsArrayBuffer::from_object(obj.clone()) {
        return Ok(ab.data().map(|d| d.to_vec()).unwrap_or_default());
    }
    let typed = JsTypedArray::from_object(obj)?;
    let byte_len = typed.byte_length(ctx)?;
    let byte_off = typed.byte_offset(ctx)?;
    let Some(buf_obj) = typed.buffer(ctx)?.as_object() else {
        return Ok(Vec::new());
    };
    let ab = JsArrayBuffer::from_object(buf_obj)?;
    let Some(data) = ab.data() else {
        return Ok(Vec::new());
    };
    Ok(byte_off
        .checked_add(byte_len)
        .and_then(|end| data.get(byte_off..end))
        .map(<[u8]>::to_vec)
        .unwrap_or_default())
}

fn iso_text_decoder_ctor(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let enc = if args.get_or_undefined(0).is_undefined() {
        "utf-8".to_owned()
    } else {
        args.get_or_undefined(0)
            .to_string(ctx)?
            .to_std_string_escaped()
            .to_ascii_lowercase()
    };
    Ok(ObjectInitializer::new(ctx)
        .property(
            js_string!("encoding"),
            JsString::from(enc),
            Attribute::READONLY,
        )
        .function(
            NativeFunction::from_fn_ptr(iso_text_decoder_decode),
            js_string!("decode"),
            1,
        )
        .build()
        .into())
}

fn iso_text_decoder_decode(
    this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let enc = this
        .as_object()
        .and_then(|o| o.get(js_string!("encoding"), ctx).ok())
        .and_then(|v| v.to_string(ctx).ok())
        .map(|s| s.to_std_string_escaped())
        .unwrap_or_else(|| "utf-8".to_owned());
    let bytes = extract_buffer_bytes(args.get_or_undefined(0), ctx)?;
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
    Ok(JsValue::from(JsString::from(text)))
}

fn iso_text_encoder_ctor(_: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    Ok(ObjectInitializer::new(ctx)
        .property(
            js_string!("encoding"),
            js_string!("utf-8"),
            Attribute::READONLY,
        )
        .function(
            NativeFunction::from_fn_ptr(iso_text_encoder_encode),
            js_string!("encode"),
            1,
        )
        .build()
        .into())
}

fn iso_text_encoder_encode(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let input = args
        .get_or_undefined(0)
        .to_string(ctx)?
        .to_std_string_escaped();
    let ab = JsArrayBuffer::from_byte_block(AlignedVec::from_iter(0, input.into_bytes()), ctx)?;
    let arr = JsUint8Array::from_array_buffer(ab, ctx)?;
    Ok(arr.into())
}

fn iso_fetch(_: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let url = args
        .get_or_undefined(0)
        .to_string(ctx)?
        .to_std_string_escaped();
    let entry = ctx
        .get_data::<IsolatedHostData>()
        .and_then(|d| d.blobs.get(&url).map(|(b, _)| b.clone()));
    let (ok, status, bytes) = match entry {
        Some(raw) => (true, 200, raw),
        None => (false, 404, Vec::new()),
    };
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let resp = ObjectInitializer::with_native_data(FetchRespData { bytes, text }, ctx)
        .property(js_string!("ok"), ok, Attribute::READONLY)
        .property(js_string!("status"), status, Attribute::READONLY)
        .property(js_string!("url"), JsString::from(url), Attribute::READONLY)
        .function(
            NativeFunction::from_fn_ptr(iso_resp_ab),
            js_string!("arrayBuffer"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(iso_resp_text),
            js_string!("text"),
            0,
        )
        .build();
    Ok(JsPromise::resolve(resp, ctx).into())
}

fn iso_resp_ab(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let bytes = this
        .as_object()
        .and_then(|o| o.downcast_ref::<FetchRespData>().map(|d| d.bytes.clone()))
        .unwrap_or_default();
    let ab = JsArrayBuffer::from_byte_block(AlignedVec::from_iter(0, bytes), ctx)?;
    Ok(JsPromise::resolve(ab, ctx).into())
}

fn iso_resp_text(this: &JsValue, _: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let text = this
        .as_object()
        .and_then(|o| o.downcast_ref::<FetchRespData>().map(|d| d.text.clone()))
        .unwrap_or_default();
    Ok(JsPromise::resolve(JsString::from(text), ctx).into())
}

//! `AbortController`/`AbortSignal`, `queueMicrotask`, and bounded `requestAnimationFrame`.

use std::cell::RefCell;

use boa_engine::object::{FunctionObjectBuilder, ObjectInitializer};
use boa_engine::property::Attribute;
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsError, JsNativeError, JsObject, JsResult, JsValue,
    NativeFunction, Trace, js_string,
};
use boa_gc::GcRefCell;

use crate::error::CoreEngineError;
use crate::js::backend::{RafMode, WatchdogTimer};
use crate::js::dom_bridge::with_bridge;
use crate::js::observer::drain_mutation_observers;

use super::channel::{global_structured_clone, install_message_channel};
use super::helpers::{make_fn, read_str_arg, register_ctor, register_fn};

const MAX_ABORT_CONTROLLERS: usize = 256;
const MAX_ABORT_LISTENERS: usize = 32;
const MAX_MICROTASKS: usize = 256;
const MAX_RAF_CALLBACKS: usize = 64;
const RAF_TICK_MS: f64 = 16.0;
const MIN_ABORT_TIMEOUT_MS: f64 = 1.0;
const MAX_ABORT_TIMEOUT_MS: f64 = 30_000.0;

#[derive(Clone, Trace, Finalize)]
struct AbortSignalEntry {
    #[unsafe_ignore_trace]
    id: u64,
    #[unsafe_ignore_trace]
    aborted: bool,
    reason: JsValue,
    onabort: Option<JsObject>,
    listeners: Vec<JsObject>,
}

#[derive(Default, Trace, Finalize, JsData)]
struct AbortSignalStore {
    entries: GcRefCell<Vec<AbortSignalEntry>>,
    #[unsafe_ignore_trace]
    next_id: RefCell<u64>,
}

#[derive(Clone, Trace, Finalize, JsData)]
struct AbortHandle {
    #[unsafe_ignore_trace]
    id: u64,
}

#[derive(Default, Trace, Finalize, JsData)]
struct MicrotaskStore {
    entries: GcRefCell<Vec<JsObject>>,
}

#[derive(Clone, Trace, Finalize)]
struct RafEntry {
    #[unsafe_ignore_trace]
    id: u64,
    callback: JsObject,
}

#[derive(Default, Trace, Finalize, JsData)]
struct RafStore {
    entries: GcRefCell<Vec<RafEntry>>,
    #[unsafe_ignore_trace]
    next_id: RefCell<u64>,
}

pub(super) fn install_abort_and_sched(
    context: &mut Context,
    window_obj: &JsObject,
) -> JsResult<()> {
    context.insert_data(AbortSignalStore::default());
    context.insert_data(MicrotaskStore::default());
    context.insert_data(RafStore::default());

    register_ctor(
        context,
        window_obj,
        "AbortController",
        0,
        abort_controller_ctor,
    )?;
    let signal_ctor: JsObject = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_fn_ptr(abort_signal_illegal_ctor),
    )
    .name(js_string!("AbortSignal"))
    .length(0)
    .constructor(true)
    .build()
    .into();
    let static_abort = make_fn(context, "abort", 1, abort_signal_static_abort);
    signal_ctor.set(js_string!("abort"), static_abort, false, context)?;
    let static_timeout = make_fn(context, "timeout", 1, abort_signal_static_timeout);
    signal_ctor.set(js_string!("timeout"), static_timeout, false, context)?;
    window_obj.set(
        js_string!("AbortSignal"),
        signal_ctor.clone(),
        false,
        context,
    )?;
    context.register_global_property(js_string!("AbortSignal"), signal_ctor, Attribute::all())?;
    register_fn(
        context,
        window_obj,
        "queueMicrotask",
        1,
        global_queue_microtask,
    )?;
    register_fn(
        context,
        window_obj,
        "requestAnimationFrame",
        1,
        global_request_animation_frame,
    )?;
    register_fn(
        context,
        window_obj,
        "cancelAnimationFrame",
        1,
        global_cancel_animation_frame,
    )?;
    install_message_channel(context, window_obj)?;
    register_fn(
        context,
        window_obj,
        "structuredClone",
        1,
        global_structured_clone,
    )?;
    Ok(())
}

/// Drain queued `queueMicrotask` callbacks in FIFO order up to [`MAX_MICROTASKS`].
pub(crate) fn drain_microtasks(
    context: &mut Context,
    watchdog: Option<&WatchdogTimer>,
) -> Result<(), CoreEngineError> {
    for _ in 0..MAX_MICROTASKS {
        if let Some(wd) = watchdog {
            wd.check()?;
        }
        let next_cb = {
            let Some(store) = context.get_data::<MicrotaskStore>() else {
                return Ok(());
            };
            let mut entries = store.entries.try_borrow_mut().map_err(|_| {
                CoreEngineError::Script("microtask queue re-entrancy error".to_owned())
            })?;
            if entries.is_empty() {
                return Ok(());
            }
            entries.remove(0)
        };
        next_cb
            .call(&JsValue::undefined(), &[], context)
            .map_err(|e| CoreEngineError::Script(e.to_string()))?;
    }
    Ok(())
}

/// Drain `requestAnimationFrame` callbacks using the active `JsLimits::raf_mode`
/// and monotonic realm elapsed timestamps in milliseconds.
pub(crate) fn drain_animation_frames(
    context: &mut Context,
    watchdog: Option<&WatchdogTimer>,
) -> Result<(), CoreEngineError> {
    let raf_mode = with_bridge(context, |state| state.limits.raf_mode).unwrap_or_default();
    drain_animation_frames_with_mode(context, raf_mode, watchdog)
}

/// Return the number of currently queued `requestAnimationFrame` callbacks.
pub(crate) fn pending_raf_count(context: &Context) -> u32 {
    let Some(store) = context.get_data::<RafStore>() else {
        return 0;
    };
    let Ok(entries) = store.entries.try_borrow() else {
        return 0;
    };
    u32::try_from(entries.len()).unwrap_or(u32::MAX)
}

/// Fire exactly one wave of queued `requestAnimationFrame` callbacks with `timestamp_ms`.
pub(crate) fn drain_one_raf_wave(
    context: &mut Context,
    timestamp_ms: f64,
    watchdog: Option<&WatchdogTimer>,
) -> Result<(), CoreEngineError> {
    if let Some(wd) = watchdog {
        wd.check()?;
    }
    let batch: Vec<JsObject> = {
        let Some(store) = context.get_data::<RafStore>() else {
            return Ok(());
        };
        let mut entries = store
            .entries
            .try_borrow_mut()
            .map_err(|_| CoreEngineError::Script("rAF store re-entrancy error".to_owned()))?;
        entries.drain(..).map(|e| e.callback.clone()).collect()
    };
    if batch.is_empty() {
        return Ok(());
    }
    let ts = JsValue::from(timestamp_ms);
    for cb in batch {
        if let Some(wd) = watchdog {
            wd.check()?;
        }
        cb.call(&JsValue::undefined(), std::slice::from_ref(&ts), context)
            .map_err(|e| CoreEngineError::Script(e.to_string()))?;
        drain_microtasks(context, watchdog)?;
    }
    drain_mutation_observers(context, watchdog)?;
    Ok(())
}

/// Drain `requestAnimationFrame` callbacks according to `raf_mode` with monotonic timestamps.
pub(crate) fn drain_animation_frames_with_mode(
    context: &mut Context,
    raf_mode: RafMode,
    watchdog: Option<&WatchdogTimer>,
) -> Result<(), CoreEngineError> {
    let max_batches = match raf_mode {
        RafMode::Suspended => return Ok(()),
        RafMode::Efficient => 1,
        RafMode::Faithful => MAX_RAF_CALLBACKS,
    };
    for _ in 0..max_batches {
        if let Some(wd) = watchdog {
            wd.check()?;
        }
        let batch: Vec<JsObject> = {
            let Some(store) = context.get_data::<RafStore>() else {
                return Ok(());
            };
            let mut entries = store
                .entries
                .try_borrow_mut()
                .map_err(|_| CoreEngineError::Script("rAF store re-entrancy error".to_owned()))?;
            entries.drain(..).map(|e| e.callback.clone()).collect()
        };
        if batch.is_empty() {
            return Ok(());
        }
        let ts_ms = with_bridge(context, |state| state.elapsed_ms()).unwrap_or(RAF_TICK_MS);
        let ts = JsValue::from(ts_ms);
        for cb in batch {
            if let Some(wd) = watchdog {
                wd.check()?;
            }
            cb.call(&JsValue::undefined(), std::slice::from_ref(&ts), context)
                .map_err(|e| CoreEngineError::Script(e.to_string()))?;
            drain_microtasks(context, watchdog)?;
        }
        drain_mutation_observers(context, watchdog)?;
    }
    Ok(())
}

fn alloc_abort_entry(aborted: bool, reason: JsValue, ctx: &Context) -> JsResult<u64> {
    let store = ctx
        .get_data::<AbortSignalStore>()
        .ok_or_else(|| JsNativeError::error().with_message("AbortSignal store not initialized"))?;
    let mut entries = store
        .entries
        .try_borrow_mut()
        .map_err(|_| JsNativeError::error().with_message("AbortSignal store re-entrancy error"))?;
    if entries.len() >= MAX_ABORT_CONTROLLERS {
        return Err(JsNativeError::range()
            .with_message("maximum AbortController instances exceeded")
            .into());
    }
    let mut next_id = store
        .next_id
        .try_borrow_mut()
        .map_err(|_| JsNativeError::error().with_message("AbortSignal id re-entrancy error"))?;
    *next_id = next_id.saturating_add(1);
    let id = *next_id;
    entries.push(AbortSignalEntry {
        id,
        aborted,
        reason,
        onabort: None,
        listeners: Vec::new(),
    });
    Ok(id)
}

fn default_abort_reason(ctx: &mut Context) -> JsValue {
    ObjectInitializer::new(ctx)
        .property(
            js_string!("name"),
            js_string!("AbortError"),
            Attribute::READONLY | Attribute::ENUMERABLE,
        )
        .property(
            js_string!("message"),
            js_string!("The operation was aborted."),
            Attribute::READONLY | Attribute::ENUMERABLE,
        )
        .build()
        .into()
}

fn build_abort_signal_object(id: u64, ctx: &mut Context) -> JsObject {
    let attrs = Attribute::CONFIGURABLE | Attribute::ENUMERABLE;
    let (aborted_g, reason_g) = (
        make_fn(ctx, "get aborted", 0, signal_get_aborted),
        make_fn(ctx, "get reason", 0, signal_get_reason),
    );
    let (onabort_g, onabort_s) = (
        make_fn(ctx, "get onabort", 0, signal_get_onabort),
        make_fn(ctx, "set onabort", 1, signal_set_onabort),
    );
    ObjectInitializer::with_native_data(AbortHandle { id }, ctx)
        .accessor(js_string!("aborted"), Some(aborted_g), None, attrs)
        .accessor(js_string!("reason"), Some(reason_g), None, attrs)
        .accessor(
            js_string!("onabort"),
            Some(onabort_g),
            Some(onabort_s),
            attrs,
        )
        .function(
            NativeFunction::from_fn_ptr(signal_add_event_listener),
            js_string!("addEventListener"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(signal_throw_if_aborted),
            js_string!("throwIfAborted"),
            0,
        )
        .build()
}

fn abort_controller_ctor(
    _this: &JsValue,
    _args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let id = alloc_abort_entry(false, JsValue::undefined(), ctx)?;
    let signal = build_abort_signal_object(id, ctx);
    Ok(ObjectInitializer::with_native_data(AbortHandle { id }, ctx)
        .property(
            js_string!("signal"),
            signal,
            Attribute::READONLY | Attribute::ENUMERABLE,
        )
        .function(
            NativeFunction::from_fn_ptr(controller_abort),
            js_string!("abort"),
            1,
        )
        .build()
        .into())
}

fn abort_signal_illegal_ctor(
    _this: &JsValue,
    _args: &[JsValue],
    _ctx: &mut Context,
) -> JsResult<JsValue> {
    Err(JsNativeError::typ()
        .with_message("Illegal constructor: use AbortController or AbortSignal.abort()")
        .into())
}

fn abort_signal_static_abort(
    _this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let reason = match args.first() {
        Some(v) if !v.is_undefined() => v.clone(),
        _ => default_abort_reason(ctx),
    };
    let id = alloc_abort_entry(true, reason, ctx)?;
    Ok(build_abort_signal_object(id, ctx).into())
}

fn abort_signal_static_timeout(
    _this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let raw = args.get_or_undefined(0).to_number(ctx)?;
    if !raw.is_finite() || raw < 0.0 {
        return Err(JsNativeError::typ()
            .with_message("AbortSignal.timeout requires a non-negative finite number")
            .into());
    }
    let ms = raw.clamp(MIN_ABORT_TIMEOUT_MS, MAX_ABORT_TIMEOUT_MS) as u32;
    let id = alloc_abort_entry(false, JsValue::undefined(), ctx)?;
    let sig = build_abort_signal_object(id, ctx);
    sig.set(
        js_string!("__axp_timeout_ms"),
        JsValue::from(ms),
        false,
        ctx,
    )?;
    Ok(sig.into())
}

fn read_abort_id(this: &JsValue) -> JsResult<u64> {
    let obj = this
        .as_object()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid AbortController/Signal"))?;
    let handle = obj
        .downcast_ref::<AbortHandle>()
        .ok_or_else(|| JsNativeError::typ().with_message("invalid AbortController/Signal"))?;
    Ok(handle.id)
}

fn controller_abort(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = read_abort_id(this)?;
    let reason = match args.first() {
        Some(v) if !v.is_undefined() => v.clone(),
        _ => default_abort_reason(ctx),
    };
    let callbacks: Vec<JsObject> = {
        let store = ctx
            .get_data::<AbortSignalStore>()
            .ok_or_else(|| JsNativeError::error().with_message("AbortSignal store missing"))?;
        let mut entries = store.entries.try_borrow_mut().map_err(|_| {
            JsNativeError::error().with_message("AbortSignal store re-entrancy error")
        })?;
        let Some(entry) = entries.iter_mut().find(|e| e.id == id) else {
            return Ok(JsValue::undefined());
        };
        if entry.aborted {
            return Ok(JsValue::undefined());
        }
        entry.aborted = true;
        entry.reason = reason;
        let mut cbs = Vec::new();
        if let Some(cb) = &entry.onabort {
            cbs.push(cb.clone());
        }
        cbs.extend(entry.listeners.iter().cloned());
        cbs
    };
    let signal_val: JsValue = match this.as_object() {
        Some(ctrl) => {
            let s = ctrl.get(js_string!("signal"), ctx)?;
            if s.is_object() {
                s
            } else {
                build_abort_signal_object(id, ctx).into()
            }
        }
        None => build_abort_signal_object(id, ctx).into(),
    };
    let event_val: JsValue = ObjectInitializer::new(ctx)
        .property(
            js_string!("type"),
            js_string!("abort"),
            Attribute::READONLY | Attribute::ENUMERABLE,
        )
        .property(
            js_string!("target"),
            signal_val.clone(),
            Attribute::READONLY | Attribute::ENUMERABLE,
        )
        .build()
        .into();
    for cb in callbacks {
        cb.call(&signal_val, std::slice::from_ref(&event_val), ctx)?;
    }
    Ok(JsValue::undefined())
}

fn signal_get_aborted(this: &JsValue, _args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = read_abort_id(this)?;
    let store = ctx
        .get_data::<AbortSignalStore>()
        .ok_or_else(|| JsNativeError::error().with_message("AbortSignal store missing"))?;
    let entries = store
        .entries
        .try_borrow()
        .map_err(|_| JsNativeError::error().with_message("AbortSignal store re-entrancy error"))?;
    let aborted = entries
        .iter()
        .find(|e| e.id == id)
        .is_some_and(|e| e.aborted);
    Ok(JsValue::from(aborted))
}

fn signal_get_reason(this: &JsValue, _args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = read_abort_id(this)?;
    let store = ctx
        .get_data::<AbortSignalStore>()
        .ok_or_else(|| JsNativeError::error().with_message("AbortSignal store missing"))?;
    let entries = store
        .entries
        .try_borrow()
        .map_err(|_| JsNativeError::error().with_message("AbortSignal store re-entrancy error"))?;
    let reason = entries
        .iter()
        .find(|e| e.id == id)
        .map_or_else(JsValue::undefined, |e| e.reason.clone());
    Ok(reason)
}

fn signal_get_onabort(this: &JsValue, _args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = read_abort_id(this)?;
    let store = ctx
        .get_data::<AbortSignalStore>()
        .ok_or_else(|| JsNativeError::error().with_message("AbortSignal store missing"))?;
    let entries = store
        .entries
        .try_borrow()
        .map_err(|_| JsNativeError::error().with_message("AbortSignal store re-entrancy error"))?;
    let val = entries
        .iter()
        .find(|e| e.id == id)
        .and_then(|e| e.onabort.clone())
        .map_or_else(JsValue::null, JsValue::from);
    Ok(val)
}

fn signal_set_onabort(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let id = read_abort_id(this)?;
    let cb = args
        .get_or_undefined(0)
        .as_object()
        .filter(|o| o.is_callable());
    let store = ctx
        .get_data::<AbortSignalStore>()
        .ok_or_else(|| JsNativeError::error().with_message("AbortSignal store missing"))?;
    let mut entries = store
        .entries
        .try_borrow_mut()
        .map_err(|_| JsNativeError::error().with_message("AbortSignal store re-entrancy error"))?;
    if let Some(entry) = entries.iter_mut().find(|e| e.id == id) {
        entry.onabort = cb;
    }
    Ok(JsValue::undefined())
}

fn signal_add_event_listener(
    this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let id = read_abort_id(this)?;
    let event_type = read_str_arg(args, 0, "event type", ctx)?.to_ascii_lowercase();
    if event_type != "abort" {
        return Ok(JsValue::undefined());
    }
    let cb = args
        .get_or_undefined(1)
        .as_object()
        .filter(|o| o.is_callable())
        .ok_or_else(|| {
            JsNativeError::typ().with_message("addEventListener requires a callable listener")
        })?;
    let store = ctx
        .get_data::<AbortSignalStore>()
        .ok_or_else(|| JsNativeError::error().with_message("AbortSignal store missing"))?;
    let mut entries = store
        .entries
        .try_borrow_mut()
        .map_err(|_| JsNativeError::error().with_message("AbortSignal store re-entrancy error"))?;
    if let Some(entry) = entries.iter_mut().find(|e| e.id == id) {
        if entry.listeners.len() >= MAX_ABORT_LISTENERS {
            return Err(JsNativeError::range()
                .with_message("maximum AbortSignal listeners exceeded")
                .into());
        }
        entry.listeners.push(cb);
    }
    Ok(JsValue::undefined())
}

fn signal_throw_if_aborted(
    this: &JsValue,
    _args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let id = read_abort_id(this)?;
    let reason = {
        let store = ctx
            .get_data::<AbortSignalStore>()
            .ok_or_else(|| JsNativeError::error().with_message("AbortSignal store missing"))?;
        let entries = store.entries.try_borrow().map_err(|_| {
            JsNativeError::error().with_message("AbortSignal store re-entrancy error")
        })?;
        entries
            .iter()
            .find(|e| e.id == id && e.aborted)
            .map(|e| e.reason.clone())
    };
    if let Some(err_val) = reason {
        return Err(JsError::from_opaque(err_val));
    }
    Ok(JsValue::undefined())
}

/// Queue a callback onto the realm's microtask store.
pub(crate) fn enqueue_microtask(context: &Context, cb: JsObject) -> JsResult<()> {
    let store = context
        .get_data::<MicrotaskStore>()
        .ok_or_else(|| JsNativeError::error().with_message("microtask store not initialized"))?;
    let mut entries = store
        .entries
        .try_borrow_mut()
        .map_err(|_| JsNativeError::error().with_message("microtask queue re-entrancy error"))?;
    if entries.len() >= MAX_MICROTASKS {
        return Err(JsNativeError::range()
            .with_message("maximum queued microtasks exceeded")
            .into());
    }
    entries.push(cb);
    Ok(())
}

fn global_queue_microtask(
    _this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let cb = args
        .get_or_undefined(0)
        .as_object()
        .filter(|o| o.is_callable())
        .ok_or_else(|| JsNativeError::typ().with_message("queueMicrotask requires a callable"))?;
    enqueue_microtask(ctx, cb)?;
    Ok(JsValue::undefined())
}

fn global_request_animation_frame(
    _this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let cb = args
        .get_or_undefined(0)
        .as_object()
        .filter(|o| o.is_callable())
        .ok_or_else(|| {
            JsNativeError::typ().with_message("requestAnimationFrame requires a callable")
        })?;
    let store = ctx
        .get_data::<RafStore>()
        .ok_or_else(|| JsNativeError::error().with_message("rAF store not initialized"))?;
    let mut entries = store
        .entries
        .try_borrow_mut()
        .map_err(|_| JsNativeError::error().with_message("rAF store re-entrancy error"))?;
    if entries.len() >= MAX_RAF_CALLBACKS {
        return Err(JsNativeError::range()
            .with_message("maximum requestAnimationFrame callbacks exceeded")
            .into());
    }
    let mut next_id = store
        .next_id
        .try_borrow_mut()
        .map_err(|_| JsNativeError::error().with_message("rAF id re-entrancy error"))?;
    *next_id = next_id.saturating_add(1);
    let id = *next_id;
    entries.push(RafEntry { id, callback: cb });
    Ok(JsValue::from(id as f64))
}

fn global_cancel_animation_frame(
    _this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let raw_id = args.get_or_undefined(0).to_number(ctx)?;
    if !raw_id.is_finite() || raw_id <= 0.0 {
        return Ok(JsValue::undefined());
    }
    let target = raw_id as u64;
    if let Some(store) = ctx.get_data::<RafStore>() {
        let mut entries = store
            .entries
            .try_borrow_mut()
            .map_err(|_| JsNativeError::error().with_message("rAF store re-entrancy error"))?;
        entries.retain(|e| e.id != target);
    }
    Ok(JsValue::undefined())
}

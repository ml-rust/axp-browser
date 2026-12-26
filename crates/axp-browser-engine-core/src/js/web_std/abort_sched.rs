//! `AbortController`/`AbortSignal`, `queueMicrotask`, and bounded `requestAnimationFrame` for `ecmar`.

use std::any::Any;

use ecmar::{EcmaError, EcmaResult, Handle, HostData, JsValue, Vm};

use crate::error::CoreEngineError;
use crate::js::backend::{RafMode, WatchdogTimer};
use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{
    alloc_object, arg, arg_f64, define_accessor, define_method, define_readonly_prop, get_prop,
    get_this_data, get_vm_data, install_host_data_object, js_bool, js_null, js_num, js_str,
    js_undef, pin_internal_gc_root, range_error, set_prop, set_vm_data, type_error,
};
use crate::js::gc_roots::{push_gc_root, push_gc_roots, restore_gc_roots, save_gc_roots};
use crate::js::iframe_lifecycle::{active_doc_id, call_in_doc};
use crate::js::observer::drain_mutation_observers;

use super::channel::{global_structured_clone, install_message_channel};
use super::helpers::{is_callable, read_str_arg, register_ctor, register_fn};

const MAX_ABORT_CONTROLLERS: usize = 65_536;
const MAX_ABORT_LISTENERS: usize = 32;
const MAX_MICROTASKS: usize = 256;
const MAX_RAF_CALLBACKS: usize = 64;
const RAF_TICK_MS: f64 = 16.0;
const MIN_ABORT_TIMEOUT_MS: f64 = 1.0;
const MAX_ABORT_TIMEOUT_MS: f64 = 30_000.0;

#[derive(Clone, Copy)]
struct AbortSignalStoreRoot(Handle);

#[derive(Clone, Copy)]
struct MicrotaskStoreRoot(Handle);

#[derive(Clone, Copy)]
struct RafStoreRoot(Handle);

#[derive(Clone)]
struct AbortSignalEntry {
    id: u64,
    doc_id: Option<u32>,
    aborted: bool,
    reason: JsValue,
    onabort: Option<JsValue>,
    listeners: Vec<JsValue>,
}

#[derive(Default)]
struct AbortSignalStore {
    entries: Vec<AbortSignalEntry>,
    next_id: u64,
}

impl HostData for AbortSignalStore {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for entry in &self.entries {
            visitor(entry.reason);
            if let Some(cb) = entry.onabort {
                visitor(cb);
            }
            for &listener in &entry.listeners {
                visitor(listener);
            }
        }
    }
}

#[derive(Clone)]
struct AbortHandle {
    id: u64,
}

impl HostData for AbortHandle {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[derive(Clone)]
struct MicrotaskEntry {
    doc_id: Option<u32>,
    callback: JsValue,
}

#[derive(Default)]
struct MicrotaskStore {
    entries: Vec<MicrotaskEntry>,
}

impl HostData for MicrotaskStore {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for entry in &self.entries {
            visitor(entry.callback);
        }
    }
}

#[derive(Clone)]
struct RafEntry {
    id: u64,
    doc_id: Option<u32>,
    callback: JsValue,
}

#[derive(Default)]
struct RafStore {
    entries: Vec<RafEntry>,
    next_id: u64,
}

impl HostData for RafStore {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for entry in &self.entries {
            visitor(entry.callback);
        }
    }
}

fn ensure_abort_signal_store(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<AbortSignalStoreRoot>(vm) {
        return Ok(root.0);
    }
    let holder = install_host_data_object(vm, None, AbortSignalStore::default())?;
    pin_internal_gc_root(vm, holder);
    set_vm_data(vm, AbortSignalStoreRoot(holder));
    Ok(holder)
}

fn ensure_microtask_store(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<MicrotaskStoreRoot>(vm) {
        return Ok(root.0);
    }
    let holder = install_host_data_object(vm, None, MicrotaskStore::default())?;
    pin_internal_gc_root(vm, holder);
    set_vm_data(vm, MicrotaskStoreRoot(holder));
    Ok(holder)
}

fn ensure_raf_store(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<RafStoreRoot>(vm) {
        return Ok(root.0);
    }
    let holder = install_host_data_object(vm, None, RafStore::default())?;
    pin_internal_gc_root(vm, holder);
    set_vm_data(vm, RafStoreRoot(holder));
    Ok(holder)
}

fn abort_signal_store(vm: &Vm) -> Option<&AbortSignalStore> {
    let root = get_vm_data::<AbortSignalStoreRoot>(vm)?;
    vm.host_data::<AbortSignalStore>(root.0)
}

fn abort_signal_store_mut(vm: &mut Vm) -> Option<&mut AbortSignalStore> {
    let root = get_vm_data::<AbortSignalStoreRoot>(vm).map(|r| r.0)?;
    vm.host_data_mut::<AbortSignalStore>(root)
}

fn microtask_store_mut(vm: &mut Vm) -> Option<&mut MicrotaskStore> {
    let root = get_vm_data::<MicrotaskStoreRoot>(vm).map(|r| r.0)?;
    vm.host_data_mut::<MicrotaskStore>(root)
}

fn raf_store(vm: &Vm) -> Option<&RafStore> {
    let root = get_vm_data::<RafStoreRoot>(vm)?;
    vm.host_data::<RafStore>(root.0)
}

fn raf_store_mut(vm: &mut Vm) -> Option<&mut RafStore> {
    let root = get_vm_data::<RafStoreRoot>(vm).map(|r| r.0)?;
    vm.host_data_mut::<RafStore>(root)
}

pub(super) fn install_abort_and_sched(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let _ = ensure_abort_signal_store(vm)?;
    let _ = ensure_microtask_store(vm)?;
    let _ = ensure_raf_store(vm)?;

    register_ctor(
        vm,
        window,
        "AbortController",
        Box::new(abort_controller_ctor),
    )?;
    let (signal_ctor, _proto) = register_ctor(
        vm,
        window,
        "AbortSignal",
        Box::new(abort_signal_illegal_ctor),
    )?;
    define_method(
        vm,
        signal_ctor,
        "abort",
        Box::new(abort_signal_static_abort),
    )?;
    define_method(
        vm,
        signal_ctor,
        "timeout",
        Box::new(abort_signal_static_timeout),
    )?;
    register_fn(
        vm,
        window,
        "queueMicrotask",
        Box::new(global_queue_microtask),
    )?;
    register_fn(
        vm,
        window,
        "requestAnimationFrame",
        Box::new(global_request_animation_frame),
    )?;
    register_fn(
        vm,
        window,
        "cancelAnimationFrame",
        Box::new(global_cancel_animation_frame),
    )?;
    install_message_channel(vm, window)?;
    register_fn(
        vm,
        window,
        "structuredClone",
        Box::new(global_structured_clone),
    )?;
    Ok(())
}

/// Drain queued `queueMicrotask` callbacks in FIFO order up to [`MAX_MICROTASKS`].
pub(crate) fn drain_microtasks(
    vm: &mut Vm,
    watchdog: Option<&WatchdogTimer>,
) -> Result<(), CoreEngineError> {
    for _ in 0..MAX_MICROTASKS {
        if let Some(wd) = watchdog {
            wd.check()?;
        }
        let next = match microtask_store_mut(vm) {
            Some(store) if !store.entries.is_empty() => store.entries.remove(0),
            _ => return Ok(()),
        };
        let mark = save_gc_roots(vm);
        push_gc_root(vm, next.callback);
        let call_res = call_in_doc(vm, next.doc_id, next.callback, js_undef(), &[]);
        restore_gc_roots(vm, mark);
        let _ = call_res.map_err(|e| CoreEngineError::Script(e.to_string()))?;
    }
    Ok(())
}

/// Drain `requestAnimationFrame` callbacks using the active `JsLimits::raf_mode`
/// and monotonic realm elapsed timestamps in milliseconds.
pub(crate) fn drain_animation_frames(
    vm: &mut Vm,
    watchdog: Option<&WatchdogTimer>,
) -> Result<(), CoreEngineError> {
    let raf_mode = with_bridge(vm, |state| state.limits.raf_mode).unwrap_or_default();
    drain_animation_frames_with_mode(vm, raf_mode, watchdog)
}

/// Cancel every queued `requestAnimationFrame`, `queueMicrotask`, and `AbortSignal` entry for `doc_id`.
pub(crate) fn cancel_doc_raf_and_microtasks(vm: &mut Vm, doc_id: u32) {
    if let Some(store) = raf_store_mut(vm) {
        store.entries.retain(|e| e.doc_id != Some(doc_id));
    }
    if let Some(store) = microtask_store_mut(vm) {
        store.entries.retain(|e| e.doc_id != Some(doc_id));
    }
    if let Some(store) = abort_signal_store_mut(vm) {
        store.entries.retain(|e| e.doc_id != Some(doc_id));
    }
}

/// Return the number of currently queued `requestAnimationFrame` and XR frame callbacks.
#[must_use]
pub(crate) fn pending_raf_count(vm: &Vm) -> u32 {
    let dom_raf = raf_store(vm)
        .and_then(|s| u32::try_from(s.entries.len()).ok())
        .unwrap_or(0);
    dom_raf.saturating_add(crate::js::web_xr::pending_xr_raf_count(vm))
}

fn invoke_raf_callback(vm: &mut Vm, entry: &RafEntry, ts: JsValue) -> Result<(), CoreEngineError> {
    let _ = call_in_doc(vm, entry.doc_id, entry.callback, js_undef(), &[ts])
        .map_err(|e| CoreEngineError::Script(e.to_string()))?;
    Ok(())
}

fn drain_raf_batch(
    vm: &mut Vm,
    batch: Vec<RafEntry>,
    ts: JsValue,
    watchdog: Option<&WatchdogTimer>,
) -> Result<(), CoreEngineError> {
    let mark = save_gc_roots(vm);
    for entry in &batch {
        push_gc_root(vm, entry.callback);
    }
    let res = (|| -> Result<(), CoreEngineError> {
        for entry in batch {
            if let Some(wd) = watchdog {
                wd.check()?;
            }
            invoke_raf_callback(vm, &entry, ts)?;
            drain_microtasks(vm, watchdog)?;
        }
        drain_mutation_observers(vm, watchdog)
    })();
    restore_gc_roots(vm, mark);
    res
}

/// Fire exactly one wave of queued `requestAnimationFrame` and XR frame callbacks with `ts_ms`.
pub(crate) fn drain_one_raf_wave(
    vm: &mut Vm,
    ts_ms: f64,
    watchdog: Option<&WatchdogTimer>,
) -> Result<(), CoreEngineError> {
    if let Some(wd) = watchdog {
        wd.check()?;
    }
    let batch: Vec<RafEntry> = match raf_store_mut(vm) {
        Some(store) => std::mem::take(&mut store.entries),
        None => Vec::new(),
    };
    if !batch.is_empty() {
        drain_raf_batch(vm, batch, js_num(ts_ms), watchdog)?;
    }
    crate::js::web_xr::drain_xr_raf_wave(vm, ts_ms, watchdog)?;
    drain_microtasks(vm, watchdog)?;
    drain_mutation_observers(vm, watchdog)
}

/// Drain `requestAnimationFrame` and XR frame callbacks according to `mode` with monotonic timestamps.
pub(crate) fn drain_animation_frames_with_mode(
    vm: &mut Vm,
    mode: RafMode,
    watchdog: Option<&WatchdogTimer>,
) -> Result<(), CoreEngineError> {
    let max_batches = match mode {
        RafMode::Suspended => return Ok(()),
        RafMode::Efficient => 1,
        RafMode::Faithful => MAX_RAF_CALLBACKS,
    };
    for _ in 0..max_batches {
        if let Some(wd) = watchdog {
            wd.check()?;
        }
        let batch: Vec<RafEntry> = match raf_store_mut(vm) {
            Some(store) => std::mem::take(&mut store.entries),
            None => Vec::new(),
        };
        let has_xr = crate::js::web_xr::pending_xr_raf_count(vm) > 0;
        if batch.is_empty() && !has_xr {
            return Ok(());
        }
        let ts_ms = with_bridge(vm, |state| state.elapsed_ms()).unwrap_or(RAF_TICK_MS);
        if !batch.is_empty() {
            drain_raf_batch(vm, batch, js_num(ts_ms), watchdog)?;
        }
        if has_xr {
            crate::js::web_xr::drain_xr_raf_wave(vm, ts_ms, watchdog)?;
            drain_microtasks(vm, watchdog)?;
            drain_mutation_observers(vm, watchdog)?;
        }
    }
    Ok(())
}

fn alloc_abort_entry(vm: &mut Vm, aborted: bool, reason: JsValue) -> EcmaResult<u64> {
    let doc_id = with_bridge(vm, |s| s.active_doc).ok().flatten();
    let store = abort_signal_store_mut(vm)
        .ok_or_else(|| type_error("AbortSignal store not initialized"))?;
    if store.entries.len() >= MAX_ABORT_CONTROLLERS {
        return Err(range_error("maximum AbortController instances exceeded"));
    }
    store.next_id = store.next_id.saturating_add(1);
    let id = store.next_id;
    store.entries.push(AbortSignalEntry {
        id,
        doc_id,
        aborted,
        reason,
        onabort: None,
        listeners: Vec::new(),
    });
    Ok(id)
}

fn default_abort_reason(vm: &mut Vm) -> EcmaResult<JsValue> {
    let obj = alloc_object(vm)?;
    let name = js_str(vm, "AbortError")?;
    let msg = js_str(vm, "The operation was aborted.")?;
    define_readonly_prop(vm, obj, "name", name)?;
    define_readonly_prop(vm, obj, "message", msg)?;
    Ok(JsValue::from_handle(obj))
}

fn build_abort_signal_object(vm: &mut Vm, id: u64) -> EcmaResult<Handle> {
    let obj = install_host_data_object(vm, vm.object_proto(), AbortHandle { id })?;
    define_accessor(vm, obj, "aborted", Some(Box::new(signal_get_aborted)), None)?;
    define_accessor(vm, obj, "reason", Some(Box::new(signal_get_reason)), None)?;
    define_accessor(
        vm,
        obj,
        "onabort",
        Some(Box::new(signal_get_onabort)),
        Some(Box::new(signal_set_onabort)),
    )?;
    define_method(
        vm,
        obj,
        "addEventListener",
        Box::new(signal_add_event_listener),
    )?;
    define_method(
        vm,
        obj,
        "removeEventListener",
        Box::new(signal_remove_event_listener),
    )?;
    define_method(vm, obj, "dispatchEvent", Box::new(signal_dispatch_event))?;
    define_method(vm, obj, "throwIfAborted", Box::new(signal_throw_if_aborted))?;
    Ok(obj)
}

fn abort_controller_ctor(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let id = alloc_abort_entry(vm, false, js_undef())?;
    let signal = build_abort_signal_object(vm, id)?;
    let ctrl = install_host_data_object(vm, vm.object_proto(), AbortHandle { id })?;
    define_readonly_prop(vm, ctrl, "signal", JsValue::from_handle(signal))?;
    define_method(vm, ctrl, "abort", Box::new(controller_abort))?;
    Ok(JsValue::from_handle(ctrl))
}

fn abort_signal_illegal_ctor(
    _vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    Err(type_error(
        "Illegal constructor: use AbortController or AbortSignal.abort()",
    ))
}

fn abort_signal_static_abort(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let reason = if !arg(args, 0).is_undefined() {
        arg(args, 0)
    } else {
        default_abort_reason(vm)?
    };
    let id = alloc_abort_entry(vm, true, reason)?;
    let sig = build_abort_signal_object(vm, id)?;
    Ok(JsValue::from_handle(sig))
}

fn abort_signal_static_timeout(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let raw = arg_f64(vm, args, 0).unwrap_or(f64::NAN);
    if !raw.is_finite() || raw < 0.0 {
        return Err(type_error(
            "AbortSignal.timeout requires a non-negative finite number",
        ));
    }
    let ms = raw.clamp(MIN_ABORT_TIMEOUT_MS, MAX_ABORT_TIMEOUT_MS);
    let id = alloc_abort_entry(vm, false, js_undef())?;
    let sig = build_abort_signal_object(vm, id)?;
    set_prop(vm, sig, "__axp_timeout_ms", js_num(ms))?;
    Ok(JsValue::from_handle(sig))
}

/// Return the internal `AbortSignal` identifier for `signal`, if `signal` is an `AbortSignal`.
pub(crate) fn read_abort_signal_id(vm: &Vm, signal: JsValue) -> Option<u64> {
    get_this_data::<AbortHandle>(vm, signal).map(|h| h.id)
}

fn read_abort_id(vm: &Vm, this: JsValue) -> EcmaResult<u64> {
    get_this_data::<AbortHandle>(vm, this)
        .map(|h| h.id)
        .ok_or_else(|| type_error("invalid AbortController/Signal"))
}

fn controller_abort(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let id = read_abort_id(vm, this)?;
    let reason = if !arg(args, 0).is_undefined() {
        arg(args, 0)
    } else {
        default_abort_reason(vm)?
    };
    let (doc_id, callbacks): (Option<u32>, Vec<JsValue>) = {
        let store =
            abort_signal_store_mut(vm).ok_or_else(|| type_error("AbortSignal store missing"))?;
        let Some(entry) = store.entries.iter_mut().find(|e| e.id == id) else {
            return Ok(js_undef());
        };
        if entry.aborted {
            return Ok(js_undef());
        }
        entry.aborted = true;
        entry.reason = reason;
        let mut cbs = Vec::new();
        if let Some(cb) = entry.onabort {
            cbs.push(cb);
        }
        cbs.extend(entry.listeners.iter().copied());
        (entry.doc_id, cbs)
    };
    let mark = save_gc_roots(vm);
    push_gc_root(vm, reason);
    push_gc_roots(vm, &callbacks);
    let _ = crate::js::fetch_api::abort_pending_fetches_for_signal(vm, id, reason);
    let res = (|| -> EcmaResult<()> {
        let signal_val = match this.as_handle() {
            Some(ctrl) => {
                let s = get_prop(vm, ctrl, "signal")?;
                if s.as_handle()
                    .is_some_and(|h| h.kind() == ecmar::HeapKind::Object)
                {
                    s
                } else {
                    JsValue::from_handle(build_abort_signal_object(vm, id)?)
                }
            }
            None => JsValue::from_handle(build_abort_signal_object(vm, id)?),
        };
        push_gc_root(vm, signal_val);
        let ev = alloc_object(vm)?;
        let event_val = JsValue::from_handle(ev);
        push_gc_root(vm, event_val);
        let type_val = js_str(vm, "abort")?;
        define_readonly_prop(vm, ev, "type", type_val)?;
        define_readonly_prop(vm, ev, "target", signal_val)?;
        for cb in callbacks {
            if crate::js::events::is_valid_listener(cb) {
                crate::js::events::invoke_event_listener_in_doc(
                    vm, doc_id, cb, signal_val, event_val,
                )?;
            }
        }
        Ok(())
    })();
    restore_gc_roots(vm, mark);
    res?;
    Ok(js_undef())
}

fn signal_get_aborted(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let id = read_abort_id(vm, this)?;
    let aborted =
        abort_signal_store(vm).is_some_and(|s| s.entries.iter().any(|e| e.id == id && e.aborted));
    Ok(js_bool(aborted))
}

fn signal_get_reason(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let id = read_abort_id(vm, this)?;
    let reason = abort_signal_store(vm)
        .and_then(|s| s.entries.iter().find(|e| e.id == id).map(|e| e.reason))
        .unwrap_or_else(js_undef);
    Ok(reason)
}

fn signal_get_onabort(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let id = read_abort_id(vm, this)?;
    let cb = abort_signal_store(vm)
        .and_then(|s| {
            s.entries
                .iter()
                .find(|e| e.id == id)
                .and_then(|e| e.onabort)
        })
        .unwrap_or_else(js_null);
    Ok(cb)
}

fn signal_set_onabort(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let id = read_abort_id(vm, this)?;
    let raw = arg(args, 0);
    let cb = is_callable(vm, raw).then_some(raw);
    if let Some(store) = abort_signal_store_mut(vm)
        && let Some(entry) = store.entries.iter_mut().find(|e| e.id == id)
    {
        entry.onabort = cb;
    }
    Ok(js_undef())
}

fn signal_add_event_listener(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let id = read_abort_id(vm, this)?;
    let event_type = read_str_arg(vm, args, 0, "event type")?.to_ascii_lowercase();
    if event_type != "abort" {
        return Ok(js_undef());
    }
    let cb = arg(args, 1);
    if cb.is_nullish() {
        return Ok(js_undef());
    }
    if !crate::js::events::is_valid_listener(cb) {
        return Err(type_error("addEventListener requires a callable listener"));
    }
    let store =
        abort_signal_store_mut(vm).ok_or_else(|| type_error("AbortSignal store missing"))?;
    if let Some(entry) = store.entries.iter_mut().find(|e| e.id == id) {
        if entry.listeners.len() >= MAX_ABORT_LISTENERS {
            return Err(range_error("maximum AbortSignal listeners exceeded"));
        }
        entry.listeners.push(cb);
    }
    Ok(js_undef())
}

fn signal_remove_event_listener(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let id = read_abort_id(vm, this)?;
    let event_type = read_str_arg(vm, args, 0, "event type")?.to_ascii_lowercase();
    if event_type != "abort" {
        return Ok(js_undef());
    }
    let cb = arg(args, 1);
    if let Some(store) = abort_signal_store_mut(vm)
        && let Some(entry) = store.entries.iter_mut().find(|e| e.id == id)
        && let Some(pos) = entry.listeners.iter().position(|&l| l == cb)
    {
        entry.listeners.remove(pos);
    }
    Ok(js_undef())
}

fn signal_dispatch_event(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let id = read_abort_id(vm, this)?;
    let ev = arg(args, 0);
    let Some(ev_h) = ev.as_handle() else {
        return Err(type_error("dispatchEvent requires an Event object"));
    };
    let ev_type = get_prop(vm, ev_h, "type")
        .map(|v| vm.format_value(v))
        .unwrap_or_default()
        .to_ascii_lowercase();
    if ev_type != "abort" {
        return Ok(js_bool(true));
    }
    let (doc_id, callbacks): (Option<u32>, Vec<JsValue>) = match abort_signal_store(vm) {
        Some(store) => match store.entries.iter().find(|e| e.id == id) {
            Some(entry) => {
                let mut cbs = Vec::new();
                if let Some(cb) = entry.onabort {
                    cbs.push(cb);
                }
                cbs.extend(entry.listeners.iter().copied());
                (entry.doc_id, cbs)
            }
            None => return Ok(js_bool(true)),
        },
        None => return Ok(js_bool(true)),
    };
    let mark = save_gc_roots(vm);
    push_gc_root(vm, this);
    push_gc_root(vm, ev);
    push_gc_roots(vm, &callbacks);
    let res = (|| -> EcmaResult<()> {
        for cb in callbacks {
            if crate::js::events::is_valid_listener(cb) {
                crate::js::events::invoke_event_listener_in_doc(vm, doc_id, cb, this, ev)?;
            }
        }
        Ok(())
    })();
    restore_gc_roots(vm, mark);
    res?;
    Ok(js_bool(true))
}

fn signal_throw_if_aborted(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let id = read_abort_id(vm, this)?;
    let reason = abort_signal_store(vm).and_then(|s| {
        s.entries
            .iter()
            .find(|e| e.id == id && e.aborted)
            .map(|e| e.reason)
    });
    if let Some(err_val) = reason {
        return Err(EcmaError::Thrown(vm.format_value(err_val)));
    }
    Ok(js_undef())
}

/// Queue a callback onto the realm's microtask store.
pub(crate) fn enqueue_microtask(vm: &mut Vm, cb: JsValue) -> EcmaResult<()> {
    let doc_id = active_doc_id(vm);
    let store =
        microtask_store_mut(vm).ok_or_else(|| type_error("microtask store not initialized"))?;
    if store.entries.len() >= MAX_MICROTASKS {
        return Err(range_error("maximum queued microtasks exceeded"));
    }
    store.entries.push(MicrotaskEntry {
        doc_id,
        callback: cb,
    });
    Ok(())
}

fn global_queue_microtask(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let cb = arg(args, 0);
    if !is_callable(vm, cb) {
        return Err(type_error("queueMicrotask requires a callable"));
    }
    enqueue_microtask(vm, cb)?;
    Ok(js_undef())
}

fn global_request_animation_frame(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let cb = arg(args, 0);
    if !is_callable(vm, cb) {
        return Err(type_error("requestAnimationFrame requires a callable"));
    }
    let doc_id = active_doc_id(vm);
    let store = raf_store_mut(vm).ok_or_else(|| type_error("rAF store not initialized"))?;
    if store.entries.len() >= MAX_RAF_CALLBACKS {
        return Err(range_error(
            "maximum requestAnimationFrame callbacks exceeded",
        ));
    }
    store.next_id = store.next_id.saturating_add(1);
    let id = store.next_id;
    store.entries.push(RafEntry {
        id,
        doc_id,
        callback: cb,
    });
    Ok(js_num(id as f64))
}

fn global_cancel_animation_frame(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let raw_id = arg_f64(vm, args, 0).unwrap_or(0.0);
    if !raw_id.is_finite() || raw_id <= 0.0 {
        return Ok(js_undef());
    }
    let target = raw_id as u64;
    if let Some(store) = raf_store_mut(vm) {
        store.entries.retain(|e| e.id != target);
    }
    Ok(js_undef())
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};

    #[test]
    fn abort_signal_remove_event_listener_prevents_invocation() {
        let mut dom =
            parse_html_chunked(r#"<!doctype html><html><body><div id="out"></div></body></html>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var log = [];
                var c = new AbortController();
                function removed() { log.push("removed"); }
                function kept() { log.push("kept"); }
                c.signal.addEventListener("abort", removed);
                c.signal.addEventListener("abort", kept);
                c.signal.removeEventListener("abort", removed);
                c.signal.removeEventListener("abort", function() {});
                c.abort();
                document.getElementById("out").textContent = log.join(",");
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval AbortSignal removeEventListener");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(dom.text_content(out_slot.slot_index), "kept");
    }

    #[test]
    fn abort_controller_allows_more_than_300_instances() {
        let mut dom =
            parse_html_chunked(r#"<!doctype html><html><body><div id="out"></div></body></html>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var list = [];
                for (var i = 0; i < 320; i++) {
                    list.push(new AbortController());
                }
                list[319].abort();
                document.getElementById("out").textContent =
                    list.length + "|" + list[0].signal.aborted + "|" + list[319].signal.aborted;
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval >300 AbortController instances");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(dom.text_content(out_slot.slot_index), "320|false|true");
    }
}

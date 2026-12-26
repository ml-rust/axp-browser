//! Global DOM `Event` constructors, `document.createEvent`, and `Event` object state.

use std::any::Any;
use std::cell::{Cell, RefCell};

use ecmar::{EcmaResult, Handle, HostData, JsValue, PropertyAttributes, Vm};

use crate::js::ecmar_rt::{
    alloc_array, arg, arg_bool, arg_str, define_readonly_prop, define_stateless_accessor,
    define_stateless_method, get_prop, get_this_data, get_vm_data, install_host_data_object,
    js_bool, js_null, js_num, js_str, js_undef, pin_internal_gc_root, set_prop, set_vm_data,
};

pub(crate) const EVENT_PHASE_NONE: u8 = 0;

const EVENT_INIT_FIELDS: &[&str] = &[
    "composed",
    "detail",
    "key",
    "code",
    "keyCode",
    "which",
    "clientX",
    "clientY",
    "screenX",
    "screenY",
    "button",
    "buttons",
    "ctrlKey",
    "shiftKey",
    "altKey",
    "metaKey",
    "deltaX",
    "deltaY",
    "deltaZ",
    "deltaMode",
    "data",
    "inputType",
    "relatedTarget",
    "pointerId",
    "pointerType",
    "pressure",
    "tiltX",
    "tiltY",
    "width",
    "height",
    "isPrimary",
    "submitter",
    "oldURL",
    "newURL",
    "state",
    "oldVersion",
    "newVersion",
    "dataTransfer",
];

const EVENT_PROTECTED_KEYS: &[&str] = &[
    "type",
    "bubbles",
    "cancelable",
    "target",
    "currentTarget",
    "eventPhase",
    "defaultPrevented",
    "stopPropagation",
    "stopImmediatePropagation",
    "preventDefault",
    "composedPath",
    "initEvent",
    "initCustomEvent",
    "initUIEvent",
];

const EVENT_CTORS: &[&str] = &[
    "Event",
    "CustomEvent",
    "UIEvent",
    "KeyboardEvent",
    "MouseEvent",
    "InputEvent",
    "WheelEvent",
    "FocusEvent",
    "PointerEvent",
    "SubmitEvent",
    "HashChangeEvent",
    "PopStateEvent",
    "IDBVersionChangeEvent",
    "DragEvent",
];

struct EventProtosRoot(Handle);

struct EventProtos {
    protos: [Option<Handle>; EVENT_CTORS.len()],
}

impl HostData for EventProtos {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for proto in self.protos.into_iter().flatten() {
            visitor(JsValue::from_handle(proto));
        }
    }
}

/// One entry in an active DOM event propagation path.
#[derive(Clone, Copy)]
pub(crate) struct EventPathEntry {
    /// JS target object returned by `Event.prototype.composedPath()`.
    pub(crate) target: JsValue,
    /// Number of enclosing `mode: "closed"` shadow roots containing `target`.
    pub(crate) closed_depth: usize,
}

struct EventDispatchState {
    cancelable: Cell<bool>,
    stop_propagation: Cell<bool>,
    stop_immediate_propagation: Cell<bool>,
    default_prevented: Cell<bool>,
    event_phase: Cell<u8>,
    current_target: RefCell<JsValue>,
    dispatching: Cell<bool>,
    in_passive_listener: Cell<bool>,
    composed_path: RefCell<Vec<EventPathEntry>>,
}

impl HostData for EventDispatchState {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        if let Ok(val) = self.current_target.try_borrow() {
            visitor(*val);
        }
        if let Ok(path) = self.composed_path.try_borrow() {
            for entry in path.iter() {
                visitor(entry.target);
            }
        }
    }
}

fn install_event_proto_members(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    define_stateless_accessor(
        vm,
        proto,
        "defaultPrevented",
        Some(event_get_default_prevented),
        None,
    )?;
    define_stateless_accessor(vm, proto, "eventPhase", Some(event_get_phase), None)?;
    define_stateless_accessor(
        vm,
        proto,
        "currentTarget",
        Some(event_get_current_target),
        None,
    )?;
    define_stateless_method(vm, proto, "stopPropagation", event_stop_propagation)?;
    define_stateless_method(
        vm,
        proto,
        "stopImmediatePropagation",
        event_stop_immediate_propagation,
    )?;
    define_stateless_method(vm, proto, "preventDefault", event_prevent_default)?;
    define_stateless_method(vm, proto, "composedPath", event_composed_path)?;
    define_stateless_method(vm, proto, "initEvent", event_init_event)?;
    define_stateless_method(vm, proto, "initCustomEvent", event_init_custom_event)?;
    define_stateless_method(vm, proto, "initUIEvent", event_init_ui_event)?;
    Ok(())
}

/// Register global `Event` and standard DOM event subclass constructors
/// inheriting from `Event.prototype`.
pub(crate) fn install_event_constructors(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let mut event_proto: Option<Handle> = None;
    let mut protos = [None; EVENT_CTORS.len()];
    for (idx, &name) in EVENT_CTORS.iter().enumerate() {
        let (ctor_handle, proto) = vm.create_constructor(Box::new(move |vm, this, args| {
            let proto_opt = this
                .as_handle()
                .and_then(|h| vm.heap.obj(h))
                .and_then(|o| o.proto());
            construct_event(vm, name, idx, proto_opt, args)
        }))?;
        let ctor_val = JsValue::from_handle(ctor_handle);
        crate::js::ecmar_rt::define_ctor_meta(vm, ctor_handle, name, 1)?;
        crate::js::ecmar_rt::define_to_string_tag(vm, proto, name)?;
        let _ = set_prop(vm, proto, "constructor", ctor_val);
        let _ = set_prop(vm, ctor_handle, "prototype", JsValue::from_handle(proto));
        if let Some(base_proto) = event_proto {
            if let Some(mut obj) = vm.heap.obj_mut(proto) {
                obj.set_proto(Some(base_proto));
            }
        } else {
            install_event_proto_members(vm, proto)?;
            event_proto = Some(proto);
        }
        protos[idx] = Some(proto);
        set_prop(vm, window, name, ctor_val)?;
        vm.set_global(name, ctor_val);
    }
    let holder = install_host_data_object(vm, None, EventProtos { protos })?;
    pin_internal_gc_root(vm, holder);
    set_vm_data(vm, EventProtosRoot(holder));
    Ok(())
}

/// Return the cached `Event.prototype` handle, if installed.
pub(crate) fn event_base_proto(vm: &Vm) -> Option<Handle> {
    lookup_cached_proto(vm, 0)
}

/// Return the cached `IDBVersionChangeEvent.prototype` handle, if installed.
pub(crate) fn version_change_event_proto(vm: &Vm) -> Option<Handle> {
    let idx = EVENT_CTORS
        .iter()
        .position(|&n| n == "IDBVersionChangeEvent")?;
    lookup_cached_proto(vm, idx)
}

fn lookup_cached_proto(vm: &Vm, idx: usize) -> Option<Handle> {
    let root = get_vm_data::<EventProtosRoot>(vm)?;
    vm.host_data::<EventProtos>(root.0)?
        .protos
        .get(idx)
        .copied()
        .flatten()
}

fn lookup_event_proto(vm: &mut Vm, ctor_name: &str) -> Option<Handle> {
    if let Some(idx) = EVENT_CTORS.iter().position(|&n| n == ctor_name)
        && let Some(h) = lookup_cached_proto(vm, idx)
    {
        return Some(h);
    }
    vm.get_global(ctor_name)
        .and_then(|v| v.as_handle())
        .and_then(|ctor| get_prop(vm, ctor, "prototype").ok())
        .and_then(|v| v.as_handle())
        .filter(|h| vm.heap.obj(*h).is_some())
}

fn construct_event(
    vm: &mut Vm,
    ctor_name: &str,
    ctor_idx: usize,
    proto_opt: Option<Handle>,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let event_type = arg_str(vm, args, 0);
    let init_handle = arg(args, 1).as_handle();
    let (bubbles, cancelable) = match init_handle {
        Some(obj) => {
            let b = get_prop(vm, obj, "bubbles").is_ok_and(|v| vm.is_truthy(v));
            let c = get_prop(vm, obj, "cancelable").is_ok_and(|v| vm.is_truthy(v));
            (b, c)
        }
        None => (false, false),
    };
    let proto = proto_opt
        .or_else(|| lookup_cached_proto(vm, ctor_idx))
        .or_else(|| lookup_event_proto(vm, ctor_name))
        .or_else(|| vm.object_proto());
    let ev = build_event_object_with_proto(
        vm,
        proto,
        &event_type,
        bubbles,
        cancelable,
        None,
        js_null(),
    )?;
    apply_subclass_defaults(vm, ev, ctor_name)?;
    if let Some(obj) = init_handle {
        for &field in EVENT_INIT_FIELDS {
            if let Some(val) = vm.heap.get_own_property(obj, field, &vm.shapes) {
                set_prop(vm, ev, field, val)?;
            }
        }
    }
    Ok(JsValue::from_handle(ev))
}

fn apply_subclass_defaults(vm: &mut Vm, ev: Handle, ctor_name: &str) -> EcmaResult<()> {
    match ctor_name {
        "FocusEvent" => set_prop(vm, ev, "relatedTarget", js_null()),
        "PointerEvent" => {
            let empty = js_str(vm, "")?;
            set_prop(vm, ev, "pointerId", js_num(0.0))?;
            set_prop(vm, ev, "pointerType", empty)?;
            set_prop(vm, ev, "pressure", js_num(0.0))?;
            set_prop(vm, ev, "clientX", js_num(0.0))?;
            set_prop(vm, ev, "clientY", js_num(0.0))?;
            set_prop(vm, ev, "width", js_num(1.0))?;
            set_prop(vm, ev, "height", js_num(1.0))?;
            set_prop(vm, ev, "tiltX", js_num(0.0))?;
            set_prop(vm, ev, "tiltY", js_num(0.0))?;
            set_prop(vm, ev, "isPrimary", js_bool(false))
        }
        "SubmitEvent" => set_prop(vm, ev, "submitter", js_null()),
        "HashChangeEvent" => {
            let empty = js_str(vm, "")?;
            set_prop(vm, ev, "oldURL", empty)?;
            set_prop(vm, ev, "newURL", empty)
        }
        "PopStateEvent" => set_prop(vm, ev, "state", js_null()),
        "IDBVersionChangeEvent" => {
            set_prop(vm, ev, "oldVersion", js_num(0.0))?;
            set_prop(vm, ev, "newVersion", js_null())
        }
        "DragEvent" => set_prop(vm, ev, "dataTransfer", js_null()),
        _ => Ok(()),
    }
}

/// Native `document.createEvent(type)` returning a mutable Event object with `initEvent`.
pub(crate) fn document_create_event(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let kind = arg_str(vm, args, 0);
    let lower = kind.to_ascii_lowercase();
    let proto_name = match lower.as_str() {
        "uievent" | "uievents" => Some("UIEvent"),
        "customevent" => Some("CustomEvent"),
        "mouseevent" | "mouseevents" => Some("MouseEvent"),
        "keyboardevent" | "keyevents" => Some("KeyboardEvent"),
        _ => None,
    };
    let ev = if let Some(name) = proto_name {
        let proto = lookup_event_proto(vm, name).or_else(|| vm.object_proto());
        build_event_object_with_proto(vm, proto, &kind, false, false, None, js_null())?
    } else {
        build_event_object(vm, &kind, false, false, None, js_null())?
    };
    Ok(JsValue::from_handle(ev))
}

fn event_is_dispatching(vm: &Vm, obj: Handle) -> bool {
    vm.host_data::<EventDispatchState>(obj)
        .is_some_and(|s| s.dispatching.get())
}

fn event_init_ui_event(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(obj) = this.as_handle() else {
        return Ok(js_undef());
    };
    if event_is_dispatching(vm, obj) {
        return Ok(js_undef());
    }
    event_init_event(vm, this, args)?;
    let view = args.get(3).copied().unwrap_or_else(js_null);
    let detail = args
        .get(4)
        .copied()
        .map(|v| vm.to_number(v))
        .filter(|n| n.is_finite())
        .unwrap_or(0.0);
    let ro = PropertyAttributes::new(false, true, true);
    let _ = vm.define_property(obj, "view", view, ro);
    let _ = vm.define_property(obj, "detail", js_num(detail), ro);
    Ok(js_undef())
}

fn event_init_event(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(obj) = this.as_handle() else {
        return Ok(js_undef());
    };
    if event_is_dispatching(vm, obj) {
        return Ok(js_undef());
    }
    let ev_type = arg_str(vm, args, 0);
    let bubbles = arg_bool(vm, args, 1);
    let cancelable = arg_bool(vm, args, 2);
    if let Some(state) = vm.host_data::<EventDispatchState>(obj) {
        state.cancelable.set(cancelable);
    }
    let type_val = js_str(vm, &ev_type)?;
    let ro = PropertyAttributes::new(false, true, true);
    let _ = vm.define_property(obj, "type", type_val, ro);
    let _ = vm.define_property(obj, "bubbles", js_bool(bubbles), ro);
    let _ = vm.define_property(obj, "cancelable", js_bool(cancelable), ro);
    Ok(js_undef())
}

fn event_init_custom_event(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(obj) = this.as_handle() else {
        return Ok(js_undef());
    };
    if event_is_dispatching(vm, obj) {
        return Ok(js_undef());
    }
    event_init_event(vm, this, args)?;
    let detail = args.get(3).copied().unwrap_or_else(js_null);
    let ro = PropertyAttributes::new(false, true, true);
    let _ = vm.define_property(obj, "detail", detail, ro);
    Ok(js_undef())
}

/// Copy non-protected own properties from a caller-provided event object onto the dispatch clone.
pub(crate) fn copy_custom_event_props(
    vm: &mut Vm,
    source: Handle,
    target: Handle,
) -> EcmaResult<()> {
    let keys: Vec<String> = match vm.heap.obj(source) {
        Some(obj) => vm
            .shapes
            .keys(obj.shape())
            .iter()
            .filter(|k| !k.is_private())
            .map(|k| vm.shapes.key_name(*k).into_owned())
            .collect(),
        None => return Ok(()),
    };
    for key in keys {
        if EVENT_PROTECTED_KEYS.contains(&key.as_str()) {
            continue;
        }
        let val = get_prop(vm, source, &key)?;
        let _ = set_prop(vm, target, &key, val);
    }
    Ok(())
}

fn event_stop_propagation(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    if let Some(state) = get_this_data::<EventDispatchState>(vm, this) {
        state.stop_propagation.set(true);
    }
    Ok(js_undef())
}

fn event_stop_immediate_propagation(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    if let Some(state) = get_this_data::<EventDispatchState>(vm, this) {
        state.stop_propagation.set(true);
        state.stop_immediate_propagation.set(true);
    }
    Ok(js_undef())
}

fn event_prevent_default(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    if let Some(state) = get_this_data::<EventDispatchState>(vm, this)
        && state.cancelable.get()
        && !state.in_passive_listener.get()
    {
        state.default_prevented.set(true);
    }
    Ok(js_undef())
}

fn event_get_default_prevented(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let prevented =
        get_this_data::<EventDispatchState>(vm, this).is_some_and(|s| s.default_prevented.get());
    Ok(js_bool(prevented))
}

fn event_get_phase(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let phase = get_this_data::<EventDispatchState>(vm, this)
        .map_or(EVENT_PHASE_NONE, |s| s.event_phase.get());
    Ok(js_num(f64::from(phase)))
}

fn event_composed_path(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let values = get_this_data::<EventDispatchState>(vm, this)
        .map(|state| {
            let Ok(path) = state.composed_path.try_borrow() else {
                return Vec::new();
            };
            if path.is_empty() {
                return Vec::new();
            }
            let current = state
                .current_target
                .try_borrow()
                .ok()
                .map(|v| *v)
                .unwrap_or_else(js_null);
            let max_depth = path
                .iter()
                .find(|entry| entry.target == current)
                .map_or(0, |entry| entry.closed_depth);
            path.iter()
                .filter(|entry| entry.closed_depth <= max_depth)
                .map(|entry| entry.target)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let arr = alloc_array(vm, values)?;
    Ok(JsValue::from_handle(arr))
}

fn event_get_current_target(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let current = get_this_data::<EventDispatchState>(vm, this)
        .and_then(|s| s.current_target.try_borrow().ok().map(|v| *v))
        .unwrap_or_else(js_null);
    Ok(current)
}

/// Build a JS DOM `Event` object backed by native dispatch state.
pub(crate) fn build_event_object(
    vm: &mut Vm,
    event_type: &str,
    bubbles: bool,
    cancelable: bool,
    key: Option<&str>,
    target_obj: JsValue,
) -> EcmaResult<Handle> {
    let proto = lookup_cached_proto(vm, 0)
        .or_else(|| lookup_event_proto(vm, "Event"))
        .or_else(|| vm.object_proto());
    build_event_object_with_proto(vm, proto, event_type, bubbles, cancelable, key, target_obj)
}

/// Build a JS DOM `Event` object with an explicit prototype handle.
pub(crate) fn build_event_object_with_proto(
    vm: &mut Vm,
    proto: Option<Handle>,
    event_type: &str,
    bubbles: bool,
    cancelable: bool,
    key: Option<&str>,
    target_obj: JsValue,
) -> EcmaResult<Handle> {
    let state = EventDispatchState {
        cancelable: Cell::new(cancelable),
        stop_propagation: Cell::new(false),
        stop_immediate_propagation: Cell::new(false),
        default_prevented: Cell::new(false),
        event_phase: Cell::new(EVENT_PHASE_NONE),
        current_target: RefCell::new(js_null()),
        dispatching: Cell::new(false),
        in_passive_listener: Cell::new(false),
        composed_path: RefCell::new(Vec::new()),
    };
    let ev = install_host_data_object(vm, proto, state)?;
    let type_val = js_str(vm, event_type)?;
    define_readonly_prop(vm, ev, "type", type_val)?;
    define_readonly_prop(vm, ev, "bubbles", js_bool(bubbles))?;
    define_readonly_prop(vm, ev, "cancelable", js_bool(cancelable))?;
    define_readonly_prop(vm, ev, "target", target_obj)?;
    if let Some(key_name) = key {
        let key_val = js_str(vm, key_name)?;
        define_readonly_prop(vm, ev, "key", key_val)?;
    }
    Ok(ev)
}

/// Return `true` when `obj` already carries native `EventDispatchState`.
#[must_use]
pub(crate) fn has_event_state(vm: &Vm, obj: Handle) -> bool {
    vm.host_data::<EventDispatchState>(obj).is_some()
}

/// Reset transient dispatch fields and set `target` for in-place dispatch on `event_obj`.
pub(crate) fn prepare_in_place_event(
    vm: &mut Vm,
    event_obj: Handle,
    target_obj: JsValue,
    cancelable: bool,
) {
    if let Some(state) = vm.host_data_mut::<EventDispatchState>(event_obj) {
        state.cancelable.set(cancelable);
        state.stop_propagation.set(false);
        state.stop_immediate_propagation.set(false);
        state.event_phase.set(EVENT_PHASE_NONE);
        state.dispatching.set(true);
        state.in_passive_listener.set(false);
        if let Ok(mut slot) = state.current_target.try_borrow_mut() {
            *slot = js_null();
        }
        if let Ok(mut path) = state.composed_path.try_borrow_mut() {
            path.clear();
        }
    }
    let ro = PropertyAttributes::new(false, true, true);
    let _ = vm.define_property(event_obj, "target", target_obj, ro);
}

/// Reset transient dispatch fields after in-place dispatch finishes.
pub(crate) fn finalize_in_place_event(vm: &mut Vm, event_obj: Handle) {
    if let Some(state) = vm.host_data_mut::<EventDispatchState>(event_obj) {
        state.stop_propagation.set(false);
        state.stop_immediate_propagation.set(false);
        state.event_phase.set(EVENT_PHASE_NONE);
        state.dispatching.set(false);
        state.in_passive_listener.set(false);
        if let Ok(mut slot) = state.current_target.try_borrow_mut() {
            *slot = js_null();
        }
        if let Ok(mut path) = state.composed_path.try_borrow_mut() {
            path.clear();
        }
    }
}

/// Replace the active `composedPath()` backing list on `event_obj`.
pub(crate) fn set_event_composed_path(vm: &mut Vm, event_obj: Handle, path: Vec<EventPathEntry>) {
    if let Some(state) = vm.host_data_mut::<EventDispatchState>(event_obj)
        && let Ok(mut slot) = state.composed_path.try_borrow_mut()
    {
        *slot = path;
    }
}

/// Clear the active `composedPath()` backing list on `event_obj`.
pub(crate) fn clear_event_composed_path(vm: &mut Vm, event_obj: Handle) {
    if let Some(state) = vm.host_data_mut::<EventDispatchState>(event_obj)
        && let Ok(mut slot) = state.composed_path.try_borrow_mut()
    {
        slot.clear();
    }
}

/// Set or clear the DOM dispatch flag on `event_obj`.
pub(crate) fn set_event_dispatching(vm: &mut Vm, event_obj: Handle, active: bool) {
    if let Some(state) = vm.host_data_mut::<EventDispatchState>(event_obj) {
        state.dispatching.set(active);
    }
}

/// Set the DOM in-passive-listener flag on `event_obj`, returning the previous value.
pub(crate) fn set_event_in_passive_listener(vm: &mut Vm, event_obj: Handle, active: bool) -> bool {
    if let Some(state) = vm.host_data_mut::<EventDispatchState>(event_obj) {
        let prev = state.in_passive_listener.get();
        state.in_passive_listener.set(active);
        return prev;
    }
    false
}

/// Build a fresh dispatch event object (preserving non-Object custom prototype and own properties).
pub(crate) fn build_dispatched_event_object(
    vm: &mut Vm,
    event_type: &str,
    bubbles: bool,
    cancelable: bool,
    key: Option<&str>,
    target_obj: JsValue,
    source_obj: Option<Handle>,
) -> EcmaResult<Handle> {
    let custom_proto = source_obj
        .and_then(|s| vm.heap.obj(s))
        .and_then(|o| o.proto())
        .filter(|&p| Some(p) != vm.object_proto());
    let event_obj = if let Some(p) = custom_proto {
        build_event_object_with_proto(
            vm,
            Some(p),
            event_type,
            bubbles,
            cancelable,
            key,
            target_obj,
        )
    } else {
        build_event_object(vm, event_type, bubbles, cancelable, key, target_obj)
    }?;
    if let Some(src) = source_obj {
        copy_custom_event_props(vm, src, event_obj)?;
    }
    Ok(event_obj)
}

/// Update `eventPhase` and `currentTarget` on a native-backed `Event` object.
pub(crate) fn set_event_cursor(vm: &mut Vm, event_obj: Handle, phase: u8, current: JsValue) {
    if let Some(state) = vm.host_data_mut::<EventDispatchState>(event_obj) {
        state.event_phase.set(phase);
        if let Ok(mut slot) = state.current_target.try_borrow_mut() {
            *slot = current;
        }
    }
}

/// Copy final dispatch outcome (`defaultPrevented`, `eventPhase`, `currentTarget`, `target`) back.
pub(crate) fn sync_source_event(
    vm: &mut Vm,
    source_obj: Option<Handle>,
    event_obj: Handle,
    target_obj: JsValue,
) {
    let Some(src) = source_obj else {
        return;
    };
    let (_, _, default_prevented) = event_flags(vm, event_obj);
    if let Some(state) = vm.host_data_mut::<EventDispatchState>(src) {
        if default_prevented && state.cancelable.get() {
            state.default_prevented.set(true);
        }
        state.event_phase.set(EVENT_PHASE_NONE);
        if let Ok(mut slot) = state.current_target.try_borrow_mut() {
            *slot = js_null();
        }
    } else {
        let _ = set_prop(vm, src, "defaultPrevented", js_bool(default_prevented));
        let _ = set_prop(vm, src, "eventPhase", js_num(f64::from(EVENT_PHASE_NONE)));
        let _ = set_prop(vm, src, "currentTarget", js_null());
    }
    let ro = PropertyAttributes::new(false, true, true);
    let _ = vm.define_property(src, "target", target_obj, ro);
}

/// Read `(stop_propagation, stop_immediate_propagation, default_prevented)`.
#[must_use]
pub(crate) fn event_flags(vm: &Vm, event_obj: Handle) -> (bool, bool, bool) {
    vm.host_data::<EventDispatchState>(event_obj)
        .map_or((false, false, false), |s| {
            (
                s.stop_propagation.get(),
                s.stop_immediate_propagation.get(),
                s.default_prevented.get(),
            )
        })
}

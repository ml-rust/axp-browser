//! Global DOM `Event` constructors, `document.createEvent`, and `Event` object state.

use std::any::Any;
use std::cell::{Cell, RefCell};

use ecmar::{EcmaResult, Handle, HostData, JsValue, PropertyAttributes, Vm};

use crate::js::ecmar_rt::{
    arg, arg_bool, arg_str, define_accessor, define_method, define_readonly_prop, get_prop,
    get_this_data, install_host_data_object, js_bool, js_null, js_num, js_str, js_undef, set_prop,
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
    "initEvent",
];

const EVENT_CTORS: &[&str] = &[
    "Event",
    "CustomEvent",
    "KeyboardEvent",
    "MouseEvent",
    "InputEvent",
    "WheelEvent",
];

struct EventDispatchState {
    cancelable: Cell<bool>,
    stop_propagation: Cell<bool>,
    stop_immediate_propagation: Cell<bool>,
    default_prevented: Cell<bool>,
    event_phase: Cell<u8>,
    current_target: RefCell<JsValue>,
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
    }
}

/// Register global `Event`, `CustomEvent`, `KeyboardEvent`, `MouseEvent`,
/// `InputEvent`, and `WheelEvent` constructors.
pub(crate) fn install_event_constructors(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    for &name in EVENT_CTORS {
        let (ctor_handle, _proto) = vm.create_constructor(Box::new(event_ctor))?;
        let ctor_val = JsValue::from_handle(ctor_handle);
        set_prop(vm, window, name, ctor_val)?;
        vm.set_global(name, ctor_val);
    }
    Ok(())
}

fn event_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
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
    let ev = build_event_object(vm, &event_type, bubbles, cancelable, None, js_null())?;
    if let Some(obj) = init_handle {
        for &field in EVENT_INIT_FIELDS {
            if let Some(val) = vm.heap.get_own_property(obj, field, &vm.shapes) {
                set_prop(vm, ev, field, val)?;
            }
        }
    }
    Ok(JsValue::from_handle(ev))
}

/// Native `document.createEvent(type)` returning a mutable Event object with `initEvent`.
pub(crate) fn document_create_event(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let kind = arg_str(vm, args, 0);
    let ev = build_event_object(vm, &kind, false, false, None, js_null())?;
    Ok(JsValue::from_handle(ev))
}

fn event_init_event(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(obj) = this.as_handle() else {
        return Ok(js_undef());
    };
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

/// Copy non-protected own properties from a caller-provided event object onto the dispatch clone.
pub(crate) fn copy_custom_event_props(
    vm: &mut Vm,
    source: Handle,
    target: Handle,
) -> EcmaResult<()> {
    let keys: Vec<String> = match vm.heap.get(source) {
        Some(ecmar::HeapObject::Object(obj)) => vm
            .shapes
            .get(obj.shape)
            .map(|s| s.keys().to_vec())
            .unwrap_or_default(),
        _ => return Ok(()),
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
    let state = EventDispatchState {
        cancelable: Cell::new(cancelable),
        stop_propagation: Cell::new(false),
        stop_immediate_propagation: Cell::new(false),
        default_prevented: Cell::new(false),
        event_phase: Cell::new(EVENT_PHASE_NONE),
        current_target: RefCell::new(js_null()),
    };
    let ev = install_host_data_object(vm, vm.object_proto(), state)?;
    let type_val = js_str(vm, event_type)?;
    define_readonly_prop(vm, ev, "type", type_val)?;
    define_readonly_prop(vm, ev, "bubbles", js_bool(bubbles))?;
    define_readonly_prop(vm, ev, "cancelable", js_bool(cancelable))?;
    define_readonly_prop(vm, ev, "target", target_obj)?;
    if let Some(key_name) = key {
        let key_val = js_str(vm, key_name)?;
        define_readonly_prop(vm, ev, "key", key_val)?;
    }
    define_accessor(
        vm,
        ev,
        "defaultPrevented",
        Some(Box::new(event_get_default_prevented)),
        None,
    )?;
    define_accessor(vm, ev, "eventPhase", Some(Box::new(event_get_phase)), None)?;
    define_accessor(
        vm,
        ev,
        "currentTarget",
        Some(Box::new(event_get_current_target)),
        None,
    )?;
    define_method(vm, ev, "stopPropagation", Box::new(event_stop_propagation))?;
    define_method(
        vm,
        ev,
        "stopImmediatePropagation",
        Box::new(event_stop_immediate_propagation),
    )?;
    define_method(vm, ev, "preventDefault", Box::new(event_prevent_default))?;
    define_method(vm, ev, "initEvent", Box::new(event_init_event))?;
    Ok(ev)
}

/// Update `eventPhase` and `currentTarget` on a native-backed `Event` object.
pub(crate) fn set_event_cursor(vm: &mut Vm, event_obj: Handle, phase: u8, current: JsValue) {
    if let Some(state) = vm.host_data::<EventDispatchState>(event_obj) {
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
    if let Some(state) = vm.host_data::<EventDispatchState>(src) {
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

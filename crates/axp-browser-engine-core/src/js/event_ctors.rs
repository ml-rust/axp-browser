//! Global DOM `Event` constructors, `document.createEvent`, and `Event` object state.

use std::cell::Cell;

use boa_engine::object::{FunctionObjectBuilder, ObjectInitializer};
use boa_engine::property::Attribute;
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsObject, JsResult, JsString, JsValue, NativeFunction,
    Trace, js_string,
};
use boa_gc::GcRefCell;

use crate::js::dom_bridge::make_accessor_fn;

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

#[derive(Clone, Trace, Finalize, JsData)]
struct EventDispatchState {
    #[unsafe_ignore_trace]
    cancelable: Cell<bool>,
    #[unsafe_ignore_trace]
    stop_propagation: Cell<bool>,
    #[unsafe_ignore_trace]
    stop_immediate_propagation: Cell<bool>,
    #[unsafe_ignore_trace]
    default_prevented: Cell<bool>,
    #[unsafe_ignore_trace]
    event_phase: Cell<u8>,
    current_target: GcRefCell<JsValue>,
}

/// Register global `Event`, `CustomEvent`, `KeyboardEvent`, `MouseEvent`,
/// `InputEvent`, and `WheelEvent` constructors.
pub(crate) fn install_event_constructors(
    context: &mut Context,
    window_obj: &JsObject,
) -> JsResult<()> {
    for name in [
        "Event",
        "CustomEvent",
        "KeyboardEvent",
        "MouseEvent",
        "InputEvent",
        "WheelEvent",
    ] {
        let ctor =
            FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(event_ctor))
                .name(JsString::from(name))
                .length(1)
                .constructor(true)
                .build();
        window_obj.set(JsString::from(name), ctor.clone(), false, context)?;
        context.register_global_property(JsString::from(name), ctor, Attribute::all())?;
    }
    Ok(())
}

fn event_ctor(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let event_type = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    let init_obj = args.get_or_undefined(1).as_object();
    let (bubbles, cancelable) = match &init_obj {
        Some(obj) => (
            obj.get(js_string!("bubbles"), context)?.to_boolean(),
            obj.get(js_string!("cancelable"), context)?.to_boolean(),
        ),
        None => (false, false),
    };
    let ev = build_event_object(
        &event_type,
        bubbles,
        cancelable,
        None,
        &JsValue::null(),
        context,
    );
    if let Some(obj) = init_obj {
        for &field in EVENT_INIT_FIELDS {
            let key = JsString::from(field);
            if obj.has_own_property(key.clone(), context)? {
                let val = obj.get(key.clone(), context)?;
                ev.create_data_property_or_throw(key, val, context)?;
            }
        }
    }
    Ok(ev.into())
}

/// Native `document.createEvent(type)` returning a mutable Event object with `initEvent`.
pub(crate) fn document_create_event(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let kind = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    Ok(build_event_object(&kind, false, false, None, &JsValue::null(), context).into())
}

fn event_init_event(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let Some(obj) = this.as_object() else {
        return Ok(JsValue::undefined());
    };
    let ev_type = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    let bubbles = args.get_or_undefined(1).to_boolean();
    let cancelable = args.get_or_undefined(2).to_boolean();
    if let Some(state) = obj.downcast_ref::<EventDispatchState>() {
        state.cancelable.set(cancelable);
    }
    for (k, v) in [
        (js_string!("type"), JsValue::from(JsString::from(ev_type))),
        (js_string!("bubbles"), JsValue::from(bubbles)),
        (js_string!("cancelable"), JsValue::from(cancelable)),
    ] {
        let desc = boa_engine::property::PropertyDescriptor::builder()
            .value(v)
            .writable(false)
            .enumerable(true)
            .configurable(true)
            .build();
        let _ = obj.define_property_or_throw(k, desc, context);
    }
    Ok(JsValue::undefined())
}

/// Copy non-protected own properties from a caller-provided event object onto the dispatch clone.
pub(crate) fn copy_custom_event_props(
    source: &JsObject,
    target: &JsObject,
    context: &mut Context,
) -> JsResult<()> {
    for key in source.own_property_keys(context)? {
        let name = key.to_string();
        if EVENT_PROTECTED_KEYS.contains(&name.as_str()) {
            continue;
        }
        let val = source.get(key.clone(), context)?;
        let _ = target.create_data_property_or_throw(key, val, context);
    }
    Ok(())
}

fn event_stop_propagation(
    this: &JsValue,
    _args: &[JsValue],
    _context: &mut Context,
) -> JsResult<JsValue> {
    if let Some(obj) = this.as_object()
        && let Some(state) = obj.downcast_ref::<EventDispatchState>()
    {
        state.stop_propagation.set(true);
    }
    Ok(JsValue::undefined())
}

fn event_stop_immediate_propagation(
    this: &JsValue,
    _args: &[JsValue],
    _context: &mut Context,
) -> JsResult<JsValue> {
    if let Some(obj) = this.as_object()
        && let Some(state) = obj.downcast_ref::<EventDispatchState>()
    {
        state.stop_propagation.set(true);
        state.stop_immediate_propagation.set(true);
    }
    Ok(JsValue::undefined())
}

fn event_prevent_default(
    this: &JsValue,
    _args: &[JsValue],
    _context: &mut Context,
) -> JsResult<JsValue> {
    if let Some(obj) = this.as_object()
        && let Some(state) = obj.downcast_ref::<EventDispatchState>()
        && state.cancelable.get()
    {
        state.default_prevented.set(true);
    }
    Ok(JsValue::undefined())
}

fn event_get_default_prevented(
    this: &JsValue,
    _args: &[JsValue],
    _context: &mut Context,
) -> JsResult<JsValue> {
    let prevented = this
        .as_object()
        .and_then(|obj| {
            obj.downcast_ref::<EventDispatchState>()
                .map(|s| s.default_prevented.get())
        })
        .unwrap_or(false);
    Ok(JsValue::from(prevented))
}

fn event_get_phase(this: &JsValue, _args: &[JsValue], _context: &mut Context) -> JsResult<JsValue> {
    let phase = this
        .as_object()
        .and_then(|obj| {
            obj.downcast_ref::<EventDispatchState>()
                .map(|s| i32::from(s.event_phase.get()))
        })
        .unwrap_or(i32::from(EVENT_PHASE_NONE));
    Ok(JsValue::from(phase))
}

fn event_get_current_target(
    this: &JsValue,
    _args: &[JsValue],
    _context: &mut Context,
) -> JsResult<JsValue> {
    let current = this
        .as_object()
        .and_then(|obj| {
            obj.downcast_ref::<EventDispatchState>()
                .and_then(|s| s.current_target.try_borrow().ok().map(|v| v.clone()))
        })
        .unwrap_or_else(JsValue::null);
    Ok(current)
}

/// Build a JS DOM `Event` object backed by native dispatch state.
pub(crate) fn build_event_object(
    event_type: &str,
    bubbles: bool,
    cancelable: bool,
    key: Option<&str>,
    target_obj: &JsValue,
    context: &mut Context,
) -> JsObject {
    let default_prevented_get = make_accessor_fn(
        context,
        "get defaultPrevented",
        0,
        event_get_default_prevented,
    );
    let phase_get = make_accessor_fn(context, "get eventPhase", 0, event_get_phase);
    let current_target_get =
        make_accessor_fn(context, "get currentTarget", 0, event_get_current_target);
    let attrs = Attribute::READONLY | Attribute::ENUMERABLE | Attribute::CONFIGURABLE;
    let acc_attrs = Attribute::CONFIGURABLE | Attribute::ENUMERABLE;
    let state = EventDispatchState {
        cancelable: Cell::new(cancelable),
        stop_propagation: Cell::new(false),
        stop_immediate_propagation: Cell::new(false),
        default_prevented: Cell::new(false),
        event_phase: Cell::new(EVENT_PHASE_NONE),
        current_target: GcRefCell::new(JsValue::null()),
    };
    let mut init = ObjectInitializer::with_native_data(state, context);
    init.property(js_string!("type"), JsString::from(event_type), attrs)
        .property(js_string!("bubbles"), JsValue::from(bubbles), attrs)
        .property(js_string!("cancelable"), JsValue::from(cancelable), attrs)
        .property(js_string!("target"), target_obj.clone(), attrs);
    if let Some(key_name) = key {
        init.property(js_string!("key"), JsString::from(key_name), attrs);
    }
    init.accessor(
        js_string!("defaultPrevented"),
        Some(default_prevented_get),
        None,
        acc_attrs,
    )
    .accessor(js_string!("eventPhase"), Some(phase_get), None, acc_attrs)
    .accessor(
        js_string!("currentTarget"),
        Some(current_target_get),
        None,
        acc_attrs,
    )
    .function(
        NativeFunction::from_fn_ptr(event_stop_propagation),
        js_string!("stopPropagation"),
        0,
    )
    .function(
        NativeFunction::from_fn_ptr(event_stop_immediate_propagation),
        js_string!("stopImmediatePropagation"),
        0,
    )
    .function(
        NativeFunction::from_fn_ptr(event_prevent_default),
        js_string!("preventDefault"),
        0,
    )
    .function(
        NativeFunction::from_fn_ptr(event_init_event),
        js_string!("initEvent"),
        3,
    )
    .build()
}

/// Update `eventPhase` and `currentTarget` on a native-backed `Event` object.
pub(crate) fn set_event_cursor(event_obj: &JsObject, phase: u8, current: JsValue) {
    if let Some(state) = event_obj.downcast_ref::<EventDispatchState>() {
        state.event_phase.set(phase);
        if let Ok(mut slot) = state.current_target.try_borrow_mut() {
            *slot = current;
        }
    }
}

/// Copy final dispatch outcome (`defaultPrevented`, `eventPhase`, `currentTarget`, `target`) back.
pub(crate) fn sync_source_event(
    source_obj: Option<&JsObject>,
    event_obj: &JsObject,
    target_obj: &JsValue,
    context: &mut Context,
) {
    let Some(src) = source_obj else {
        return;
    };
    let (_, _, default_prevented) = event_flags(event_obj);
    if let Some(state) = src.downcast_ref::<EventDispatchState>() {
        if default_prevented && state.cancelable.get() {
            state.default_prevented.set(true);
        }
        state.event_phase.set(EVENT_PHASE_NONE);
        if let Ok(mut slot) = state.current_target.try_borrow_mut() {
            *slot = JsValue::null();
        }
    } else {
        let _ = src.set(
            js_string!("defaultPrevented"),
            JsValue::from(default_prevented),
            false,
            context,
        );
        let _ = src.set(
            js_string!("eventPhase"),
            JsValue::from(i32::from(EVENT_PHASE_NONE)),
            false,
            context,
        );
        let _ = src.set(js_string!("currentTarget"), JsValue::null(), false, context);
    }
    let desc = boa_engine::property::PropertyDescriptor::builder()
        .value(target_obj.clone())
        .writable(false)
        .enumerable(true)
        .configurable(true)
        .build();
    let _ = src.define_property_or_throw(js_string!("target"), desc, context);
}

/// Read `(stop_propagation, stop_immediate_propagation, default_prevented)`.
pub(crate) fn event_flags(event_obj: &JsObject) -> (bool, bool, bool) {
    event_obj
        .downcast_ref::<EventDispatchState>()
        .map_or((false, false, false), |s| {
            (
                s.stop_propagation.get(),
                s.stop_immediate_propagation.get(),
                s.default_prevented.get(),
            )
        })
}

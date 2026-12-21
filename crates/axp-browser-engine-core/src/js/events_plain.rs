//! Event listener storage and dispatch for plain (non-DOM) `EventTarget` JS objects.

use std::any::Any;

use ecmar::{EcmaResult, Handle, HeapKind, HostData, JsValue, Vm};

use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{arg, arg_str, js_bool, js_null, js_undef, range_error, type_error};
use crate::js::event_ctors::{EVENT_PHASE_NONE, event_flags, set_event_cursor, sync_source_event};
use crate::js::events::{
    EVENT_PHASE_AT_TARGET, build_dispatched_event_object, enter_dispatch, exit_dispatch,
    is_valid_listener, parse_dispatch_event_args, parse_listener_options,
};

#[derive(Default)]
struct PlainEventTargetListeners {
    entries: Vec<(String, bool, bool, JsValue)>,
}

impl HostData for PlainEventTargetListeners {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for &(_, _, _, cb) in &self.entries {
            visitor(cb);
        }
    }
}

fn plain_target_handle(this: JsValue) -> Option<Handle> {
    this.as_handle().filter(|h| h.kind() == HeapKind::Object)
}

pub(crate) fn plain_add_event_listener(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let target =
        plain_target_handle(this).ok_or_else(|| type_error("invalid EventTarget object"))?;
    let event_type = arg_str(vm, args, 0);
    let (max_string, max_per_el) = with_bridge(vm, |state| {
        (
            state.limits.max_string_bytes,
            state.limits.max_event_listeners_per_element,
        )
    })?;
    check_string_limit(&event_type, max_string, "event type")?;
    let callback = arg(args, 1);
    if callback.is_nullish() {
        return Ok(js_undef());
    }
    if !is_valid_listener(callback) {
        return Err(type_error("addEventListener requires a callable listener"));
    }
    let (capture, once) = parse_listener_options(vm, arg(args, 2));
    if vm
        .host_data_mut::<PlainEventTargetListeners>(target)
        .is_none()
    {
        vm.set_host_data(target, Box::new(PlainEventTargetListeners::default()))?;
    }
    let Some(data) = vm.host_data_mut::<PlainEventTargetListeners>(target) else {
        return Err(type_error("invalid EventTarget listener store"));
    };
    if data.entries.len() >= max_per_el {
        return Err(range_error("maximum event listeners per element exceeded"));
    }
    data.entries.push((event_type, capture, once, callback));
    Ok(js_undef())
}

pub(crate) fn plain_remove_event_listener(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let target =
        plain_target_handle(this).ok_or_else(|| type_error("invalid EventTarget object"))?;
    let event_type = arg_str(vm, args, 0);
    let callback = arg(args, 1);
    if callback.as_handle().is_none() {
        return Ok(js_undef());
    }
    let (capture, _) = parse_listener_options(vm, arg(args, 2));
    if let Some(data) = vm.host_data_mut::<PlainEventTargetListeners>(target)
        && let Some(pos) = data
            .entries
            .iter()
            .position(|(t, c, _, cb)| *t == event_type && *c == capture && *cb == callback)
    {
        data.entries.remove(pos);
    }
    Ok(js_undef())
}

pub(crate) fn plain_dispatch_event(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let target =
        plain_target_handle(this).ok_or_else(|| type_error("invalid EventTarget object"))?;
    let (event_type, bubbles, cancelable, _composed, source_obj) =
        parse_dispatch_event_args(vm, args)?;
    let listeners: Vec<(bool, bool, JsValue)> = vm
        .host_data_mut::<PlainEventTargetListeners>(target)
        .map(|data| {
            data.entries
                .iter()
                .filter(|(t, _, _, _)| *t == event_type)
                .map(|(_, capture, once, cb)| (*capture, *once, *cb))
                .collect()
        })
        .unwrap_or_default();
    let event_obj = build_dispatched_event_object(
        vm,
        &event_type,
        bubbles,
        cancelable,
        None,
        this,
        source_obj,
    )?;
    enter_dispatch(vm)?;
    let event_val = JsValue::from_handle(event_obj);
    set_event_cursor(vm, event_obj, EVENT_PHASE_AT_TARGET, this);
    let mut call_result = Ok(());
    for (capture, once, callback) in listeners {
        if event_flags(vm, event_obj).1 {
            break;
        }
        if once
            && let Some(data) = vm.host_data_mut::<PlainEventTargetListeners>(target)
            && let Some(pos) = data.entries.iter().position(|(t, c, o, cb)| {
                *t == event_type && *c == capture && *o && *cb == callback
            })
        {
            data.entries.remove(pos);
        }
        if let Err(err) = vm.call_value(callback, this, &[event_val]) {
            call_result = Err(err);
            break;
        }
    }
    let prevented = event_flags(vm, event_obj).2;
    set_event_cursor(vm, event_obj, EVENT_PHASE_NONE, js_null());
    sync_source_event(vm, source_obj, event_obj, this);
    exit_dispatch(vm);
    call_result?;
    Ok(js_bool(!prevented))
}

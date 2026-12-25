//! Three-phase propagation runner and `element.dispatchEvent` extracted from [`super::events`].

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::js::ecmar_rt::js_bool;
use crate::js::element::{ElementHandle, read_element_handle, require_live_handle};
use crate::js::event_ctors::event_flags;
use crate::js::events_plain::plain_dispatch_event;

use super::events::{
    EVENT_PHASE_AT_TARGET, EVENT_PHASE_BUBBLING, EVENT_PHASE_CAPTURING,
    dispatch_event_with_options, dispatch_three_phase, enter_dispatch, event_on_prop,
    exit_dispatch, invoke_node_listeners, parse_dispatch_event_args,
};

pub(super) fn run_three_phases(
    vm: &mut Vm,
    ancestors: &[ElementHandle],
    handle: &ElementHandle,
    event_type: &str,
    bubbles: bool,
    event_obj: Handle,
) -> EcmaResult<bool> {
    let on_prop = event_on_prop(event_type);
    for anc in ancestors {
        invoke_node_listeners(
            anc,
            event_type,
            &on_prop,
            EVENT_PHASE_CAPTURING,
            Some(true),
            event_obj,
            vm,
        )?;
        let (stopped, _, prevented) = event_flags(vm, event_obj);
        if stopped {
            return Ok(prevented);
        }
    }
    invoke_node_listeners(
        handle,
        event_type,
        &on_prop,
        EVENT_PHASE_AT_TARGET,
        None,
        event_obj,
        vm,
    )?;
    if bubbles && !event_flags(vm, event_obj).0 {
        for anc in ancestors.iter().rev() {
            invoke_node_listeners(
                anc,
                event_type,
                &on_prop,
                EVENT_PHASE_BUBBLING,
                Some(false),
                event_obj,
                vm,
            )?;
            if event_flags(vm, event_obj).0 {
                break;
            }
        }
    }
    Ok(event_flags(vm, event_obj).2)
}

/// Dispatch a bubbling, cancelable event on `handle` (used by `click()` / `submit()`).
pub(crate) fn dispatch_event_on_handle(
    handle: ElementHandle,
    event_type: &str,
    vm: &mut Vm,
) -> EcmaResult<JsValue> {
    dispatch_event_with_options(handle, event_type, true, true, vm)
}

/// Native `element.dispatchEvent(eventOrType)` implementation.
pub(crate) fn element_dispatch_event(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    if read_element_handle(vm, this).is_none() {
        return plain_dispatch_event(vm, this, args);
    }
    let handle = require_live_handle(vm, this)?;
    let (event_type, bubbles, cancelable, composed, source_obj) =
        parse_dispatch_event_args(vm, args)?;
    enter_dispatch(vm)?;
    let result = dispatch_three_phase(
        handle,
        &event_type,
        bubbles,
        cancelable,
        composed,
        None,
        source_obj,
        vm,
    );
    exit_dispatch(vm);
    Ok(js_bool(!result?))
}

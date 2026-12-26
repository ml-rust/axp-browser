//! W3C 3-phase DOM event propagation (capture -> target -> bubble).

use std::borrow::Cow;

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::dom::NO_NODE;
use crate::js::dom_bridge::{get_cached_element_wrapper, with_bridge};
use crate::js::ecmar_rt::{get_prop, get_vm_data, js_bool, js_null};
use crate::js::element::{
    ElementHandle, make_element_object, read_element_handle, require_live_handle,
};
use crate::js::event_ctors::{
    EVENT_PHASE_NONE, build_dispatched_event_object, event_flags, finalize_in_place_event,
    has_event_state, prepare_in_place_event, set_event_cursor, set_event_dispatching,
    set_event_in_passive_listener, sync_source_event,
};
use crate::js::events_plain::plain_dispatch_event;
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::iframe::{get_or_create_child_document, get_or_create_child_window, with_doc_dom};
use crate::js::iframe_lifecycle::{restore_window_globals, swap_window_globals};
use crate::js::iframe_nav::wrap_frame_window_proxy;

use super::events::{
    EVENT_PHASE_AT_TARGET, ListenerStore, enter_dispatch, exit_dispatch, handle_key,
    invoke_event_listener, is_callable, parse_dispatch_event_args, remove_listener_by_id,
};

const MAX_PARENT_HOPS: usize = 512;
const EVENT_PHASE_CAPTURING: u8 = 1;
const EVENT_PHASE_BUBBLING: u8 = 3;

fn collect_ancestors_root_to_parent(
    handle: ElementHandle,
    bubbles: bool,
    composed: bool,
    vm: &Vm,
) -> EcmaResult<Vec<ElementHandle>> {
    if get_vm_data::<ListenerStore>(vm)
        .is_none_or(|store| store.total_count == 0 || (!bubbles && store.capture_count == 0))
    {
        return Ok(Vec::new());
    }
    let next_parent = |parent: u32, shadow_host: Option<u32>| {
        if parent != NO_NODE {
            parent
        } else if composed {
            shadow_host.unwrap_or(NO_NODE)
        } else {
            NO_NODE
        }
    };
    with_doc_dom(vm, handle.doc_id, |state| {
        let mut ancestors = Vec::new();
        let mut cur = state
            .dom
            .get_checked(handle.slot, handle.generation)
            .map_or(NO_NODE, |node| next_parent(node.parent, node.shadow_host));
        let mut hops = 0usize;
        while cur != NO_NODE && hops < MAX_PARENT_HOPS {
            let Some(node) = state.dom.get(cur) else {
                break;
            };
            ancestors.push(ElementHandle {
                slot: node.slot_index,
                generation: node.generation,
                doc_id: handle.doc_id,
            });
            cur = next_parent(node.parent, node.shadow_host);
            hops = hops.saturating_add(1);
        }
        ancestors.reverse();
        ancestors
    })
}

enum ListenerSnapshot {
    Empty,
    One((u64, bool, bool, JsValue)),
    Many(Vec<(u64, bool, bool, JsValue)>),
}

impl ListenerSnapshot {
    fn is_empty(&self) -> bool {
        matches!(self, Self::Empty)
    }
}

fn event_on_prop(event_type: &str) -> Cow<'static, str> {
    match event_type {
        "click" => Cow::Borrowed("onclick"),
        "input" => Cow::Borrowed("oninput"),
        "change" => Cow::Borrowed("onchange"),
        "keydown" => Cow::Borrowed("onkeydown"),
        "keyup" => Cow::Borrowed("onkeyup"),
        "keypress" => Cow::Borrowed("onkeypress"),
        "mousedown" => Cow::Borrowed("onmousedown"),
        "mouseup" => Cow::Borrowed("onmouseup"),
        "mousemove" => Cow::Borrowed("onmousemove"),
        "focus" => Cow::Borrowed("onfocus"),
        "blur" => Cow::Borrowed("onblur"),
        "submit" => Cow::Borrowed("onsubmit"),
        "dblclick" => Cow::Borrowed("ondblclick"),
        "load" => Cow::Borrowed("onload"),
        "error" => Cow::Borrowed("onerror"),
        _ => Cow::Owned(format!("on{event_type}")),
    }
}

fn snapshot_listeners(
    handle: &ElementHandle,
    event_type: &str,
    capture_filter: Option<bool>,
    vm: &Vm,
) -> ListenerSnapshot {
    let Some(store) = get_vm_data::<ListenerStore>(vm) else {
        return ListenerSnapshot::Empty;
    };
    let Some(list) = store.by_handle.get(&handle_key(handle)) else {
        return ListenerSnapshot::Empty;
    };
    let mut out = ListenerSnapshot::Empty;
    for entry in list {
        if entry.event_type != event_type || capture_filter.is_some_and(|c| entry.capture != c) {
            continue;
        }
        let item = (entry.id, entry.once, entry.passive, entry.callback);
        out = match out {
            ListenerSnapshot::Empty => ListenerSnapshot::One(item),
            ListenerSnapshot::One(first) => ListenerSnapshot::Many(vec![first, item]),
            ListenerSnapshot::Many(mut vec) => {
                vec.push(item);
                ListenerSnapshot::Many(vec)
            }
        };
    }
    out
}

fn invoke_snapshot_entry(
    entry: (u64, bool, bool, JsValue),
    current_target: JsValue,
    event_obj: Handle,
    event_val: JsValue,
    vm: &mut Vm,
) -> EcmaResult<bool> {
    let (id, once, passive, callback) = entry;
    let (_, stop_immediate, _) = event_flags(vm, event_obj);
    if stop_immediate {
        return Ok(false);
    }
    if once {
        remove_listener_by_id(id, vm);
    }
    let prev_passive = if passive {
        set_event_in_passive_listener(vm, event_obj, true)
    } else {
        false
    };
    let res = invoke_event_listener(vm, callback, current_target, event_val);
    if passive {
        let _ = set_event_in_passive_listener(vm, event_obj, prev_passive);
    }
    res?;
    Ok(true)
}

fn invoke_node_listeners(
    node_handle: &ElementHandle,
    event_type: &str,
    on_prop: &str,
    phase: u8,
    capture_filter: Option<bool>,
    event_obj: Handle,
    vm: &mut Vm,
) -> EcmaResult<()> {
    let listeners = snapshot_listeners(node_handle, event_type, capture_filter, vm);
    let mut inline_handler = if capture_filter != Some(true)
        && let Some(cached) = get_cached_element_wrapper(
            vm,
            node_handle.doc_id,
            node_handle.slot,
            node_handle.generation,
        ) {
        get_prop(vm, cached, on_prop)
            .ok()
            .filter(|v| is_callable(*v))
    } else {
        None
    };
    if inline_handler.is_some()
        && matches!(event_type, "load" | "error")
        && with_doc_dom(vm, node_handle.doc_id, |state| {
            state
                .dom
                .get_checked(node_handle.slot, node_handle.generation)
                .is_some_and(|node| node.tag().is_some_and(|t| t.eq_ignore_ascii_case("iframe")))
        })
        .unwrap_or(false)
    {
        inline_handler = None;
    }
    if listeners.is_empty() && inline_handler.is_none() {
        return Ok(());
    }
    let mark = save_gc_roots(vm);
    let event_val = JsValue::from_handle(event_obj);
    push_gc_root(vm, event_val);
    match &listeners {
        ListenerSnapshot::Empty => {}
        ListenerSnapshot::One((_, _, _, cb)) => push_gc_root(vm, *cb),
        ListenerSnapshot::Many(list) => {
            for &(_, _, _, cb) in list {
                push_gc_root(vm, cb);
            }
        }
    }
    if let Some(handler) = inline_handler {
        push_gc_root(vm, handler);
    }
    let res = (|| -> EcmaResult<()> {
        let current_target = JsValue::from_handle(make_element_object(node_handle.clone(), vm)?);
        push_gc_root(vm, current_target);
        set_event_cursor(vm, event_obj, phase, current_target);
        match listeners {
            ListenerSnapshot::Empty => {}
            ListenerSnapshot::One(entry) => {
                let _ = invoke_snapshot_entry(entry, current_target, event_obj, event_val, vm)?;
            }
            ListenerSnapshot::Many(list) => {
                for entry in list {
                    if !invoke_snapshot_entry(entry, current_target, event_obj, event_val, vm)? {
                        break;
                    }
                }
            }
        }
        if let Some(handler) = inline_handler {
            let (_, stop_immediate, _) = event_flags(vm, event_obj);
            if !stop_immediate {
                let ret = vm.call_value(handler, current_target, &[event_val])?;
                if ret.as_bool() == Some(false)
                    && let Ok(pd) = get_prop(vm, event_obj, "preventDefault")
                    && is_callable(pd)
                {
                    let _ = vm.call_value(pd, event_val, &[]);
                }
            }
        }
        Ok(())
    })();
    restore_gc_roots(vm, mark);
    res
}

/// Dispatch an event on `handle` with full W3C 3-phase propagation and optional `event.key`.
///
/// Returns `Ok(true)` if any listener called `preventDefault()` on a cancelable event.
pub(crate) fn dispatch_event_with_key(
    handle: ElementHandle,
    event_type: &str,
    bubbles: bool,
    cancelable: bool,
    key: Option<&str>,
    vm: &mut Vm,
) -> EcmaResult<bool> {
    enter_dispatch(vm)?;
    let result = dispatch_three_phase(handle, event_type, bubbles, cancelable, true, key, None, vm);
    exit_dispatch(vm);
    result
}

/// Dispatch an event on `handle` with full W3C 3-phase propagation (capture -> target -> bubble).
pub(crate) fn dispatch_event_with_options(
    handle: ElementHandle,
    event_type: &str,
    bubbles: bool,
    cancelable: bool,
    vm: &mut Vm,
) -> EcmaResult<JsValue> {
    let default_prevented =
        dispatch_event_with_key(handle, event_type, bubbles, cancelable, None, vm)?;
    Ok(js_bool(!default_prevented))
}

#[allow(clippy::too_many_arguments)]
fn dispatch_three_phase(
    handle: ElementHandle,
    event_type: &str,
    bubbles: bool,
    cancelable: bool,
    composed: bool,
    key: Option<&str>,
    source_obj: Option<Handle>,
    vm: &mut Vm,
) -> EcmaResult<bool> {
    let ancestors = collect_ancestors_root_to_parent(handle.clone(), bubbles, composed, vm)?;
    let target_obj = JsValue::from_handle(make_element_object(handle.clone(), vm)?);
    let (event_obj, in_place) = match source_obj.filter(|&s| has_event_state(vm, s)) {
        Some(src) => {
            prepare_in_place_event(vm, src, target_obj, cancelable);
            (src, true)
        }
        None => (
            build_dispatched_event_object(
                vm, event_type, bubbles, cancelable, key, target_obj, source_obj,
            )?,
            false,
        ),
    };

    let mark = save_gc_roots(vm);
    push_gc_root(vm, target_obj);
    push_gc_root(vm, JsValue::from_handle(event_obj));
    if let Some(src) = source_obj {
        push_gc_root(vm, JsValue::from_handle(src));
    }
    let result = (|| -> EcmaResult<bool> {
        let current_active_doc = with_bridge(vm, |s| s.active_doc)?;
        let saved = if current_active_doc == handle.doc_id {
            None
        } else if let Some(doc_id) = handle.doc_id {
            let frame_gen = with_bridge(vm, |s| s.child_frames.get(&doc_id).map(|c| c.generation))?
                .unwrap_or(0);
            let child_win = get_or_create_child_window(vm, doc_id, frame_gen)?;
            let child_doc = get_or_create_child_document(vm, doc_id, frame_gen)?;
            let child_loc = vm
                .host_data::<crate::js::iframe::ChildWindowHandle>(child_win)
                .and_then(|h| h.location)
                .map_or_else(JsValue::undefined, JsValue::from_handle);
            let child_win_proxy = wrap_frame_window_proxy(vm, child_win, Some(doc_id))?;
            Some(swap_window_globals(
                vm,
                Some(doc_id),
                child_win_proxy,
                JsValue::from_handle(child_doc),
                child_loc,
            )?)
        } else if let Some((p_win, p_doc, p_loc)) =
            crate::js::iframe_globals::parent_window_handles(vm)
        {
            Some(swap_window_globals(vm, None, p_win, p_doc, p_loc)?)
        } else {
            None
        };

        if !in_place {
            set_event_dispatching(vm, event_obj, true);
        }
        let result = run_three_phases(vm, &ancestors, &handle, event_type, bubbles, event_obj);
        if let Some(prev) = saved {
            restore_window_globals(vm, prev);
        }
        if in_place {
            finalize_in_place_event(vm, event_obj);
        } else {
            set_event_dispatching(vm, event_obj, false);
            set_event_cursor(vm, event_obj, EVENT_PHASE_NONE, js_null());
            sync_source_event(vm, source_obj, event_obj, target_obj);
        }
        result
    })();
    restore_gc_roots(vm, mark);
    result
}

fn run_three_phases(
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

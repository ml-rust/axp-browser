//! Event listener storage and dispatch for plain (non-DOM) `EventTarget` JS objects.

use std::any::Any;

use ecmar::{EcmaResult, Handle, HeapKind, HostData, JsValue, Vm};

use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{arg, js_bool, js_null, js_undef, range_error, type_error};
use crate::js::event_ctors::{
    EVENT_PHASE_NONE, EventPathEntry, build_dispatched_event_object, clear_event_composed_path,
    event_flags, finalize_in_place_event, has_event_state, prepare_in_place_event,
    set_event_composed_path, set_event_cursor, set_event_dispatching,
    set_event_in_passive_listener, sync_source_event,
};
use crate::js::events::{
    EVENT_PHASE_AT_TARGET, enter_dispatch, exit_dispatch, invoke_event_listener_in_doc,
    is_valid_listener, parse_dispatch_event_args, parse_listener_options,
    parse_listener_options_full,
};
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::iframe_lifecycle::active_doc_id;
use crate::js::web_apis::arg_str_cow;

#[derive(Default)]
struct PlainEventTargetListeners {
    entries: Vec<(String, bool, bool, bool, Option<u32>, JsValue)>,
}

impl HostData for PlainEventTargetListeners {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for &(_, _, _, _, _, cb) in &self.entries {
            visitor(cb);
        }
    }
}

fn plain_target_handle(this: JsValue) -> Option<Handle> {
    this.as_handle().filter(|h| h.kind() == HeapKind::Object)
}

enum PlainListenerSnapshot {
    Empty,
    One((bool, bool, bool, Option<u32>, JsValue)),
    Many(Vec<(bool, bool, bool, Option<u32>, JsValue)>),
}

fn snapshot_plain_listeners(vm: &Vm, target: Handle, event_type: &str) -> PlainListenerSnapshot {
    let Some(data) = vm.host_data::<PlainEventTargetListeners>(target) else {
        return PlainListenerSnapshot::Empty;
    };
    let mut out = PlainListenerSnapshot::Empty;
    for (t, capture, once, passive, doc_id, cb) in &data.entries {
        if t != event_type {
            continue;
        }
        let item = (*capture, *once, *passive, *doc_id, *cb);
        out = match out {
            PlainListenerSnapshot::Empty => PlainListenerSnapshot::One(item),
            PlainListenerSnapshot::One(first) => PlainListenerSnapshot::Many(vec![first, item]),
            PlainListenerSnapshot::Many(mut vec) => {
                vec.push(item);
                PlainListenerSnapshot::Many(vec)
            }
        };
    }
    out
}

pub(crate) fn plain_add_event_listener(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let target =
        plain_target_handle(this).ok_or_else(|| type_error("invalid EventTarget object"))?;
    if crate::js::xhr::is_xhr_handle(vm, target) {
        return crate::js::xhr::xhr_add_event_listener(vm, this, args);
    }
    let (max_string, max_per_el) = with_bridge(vm, |state| {
        (
            state.limits.max_string_bytes,
            state.limits.max_event_listeners_per_element,
        )
    })?;
    let event_type = arg_str_cow(vm, args, 0);
    check_string_limit(&event_type, max_string, "event type")?;
    let callback = arg(args, 1);
    if callback.is_nullish() {
        return Ok(js_undef());
    }
    if !is_valid_listener(callback) {
        return Err(type_error("addEventListener requires a callable listener"));
    }
    let event_type = event_type.into_owned();
    let (capture, once, passive_opt) = parse_listener_options_full(vm, arg(args, 2));
    let passive = passive_opt.unwrap_or(false);
    if vm
        .host_data_mut::<PlainEventTargetListeners>(target)
        .is_none()
    {
        vm.set_host_data(target, Box::new(PlainEventTargetListeners::default()))?;
    }
    let doc_id = active_doc_id(vm);
    let Some(data) = vm.host_data_mut::<PlainEventTargetListeners>(target) else {
        return Err(type_error("invalid EventTarget listener store"));
    };
    if data.entries.len() >= max_per_el {
        return Err(range_error("maximum event listeners per element exceeded"));
    }
    data.entries
        .push((event_type, capture, once, passive, doc_id, callback));
    Ok(js_undef())
}

pub(crate) fn plain_remove_event_listener(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let target =
        plain_target_handle(this).ok_or_else(|| type_error("invalid EventTarget object"))?;
    if crate::js::xhr::is_xhr_handle(vm, target) {
        return crate::js::xhr::xhr_remove_event_listener(vm, this, args);
    }
    let callback = arg(args, 1);
    if callback.as_handle().is_none() {
        return Ok(js_undef());
    }
    let (capture, _) = parse_listener_options(vm, arg(args, 2));
    let pos = {
        let event_type = arg_str_cow(vm, args, 0);
        vm.host_data::<PlainEventTargetListeners>(target)
            .and_then(|data| {
                data.entries.iter().position(|(t, c, _, _, _, cb)| {
                    t == event_type.as_ref() && *c == capture && *cb == callback
                })
            })
    };
    if let Some(pos) = pos
        && let Some(data) = vm.host_data_mut::<PlainEventTargetListeners>(target)
        && pos < data.entries.len()
    {
        data.entries.remove(pos);
    }
    Ok(js_undef())
}

fn invoke_plain_entry(
    vm: &mut Vm,
    target: Handle,
    this: JsValue,
    event_type: &str,
    event_obj: Handle,
    event_val: JsValue,
    entry: (bool, bool, bool, Option<u32>, JsValue),
) -> EcmaResult<bool> {
    if event_flags(vm, event_obj).1 {
        return Ok(false);
    }
    let (capture, once, passive, doc_id, callback) = entry;
    if once
        && let Some(data) = vm.host_data_mut::<PlainEventTargetListeners>(target)
        && let Some(pos) = data.entries.iter().position(|(t, c, o, _, _, cb)| {
            *t == event_type && *c == capture && *o && *cb == callback
        })
    {
        data.entries.remove(pos);
    }
    let prev_passive = if passive {
        set_event_in_passive_listener(vm, event_obj, true)
    } else {
        false
    };
    let res = invoke_event_listener_in_doc(vm, doc_id, callback, this, event_val);
    if passive {
        let _ = set_event_in_passive_listener(vm, event_obj, prev_passive);
    }
    res?;
    Ok(true)
}

pub(crate) fn has_plain_listeners(vm: &Vm, target: Handle, event_type: &str) -> bool {
    vm.host_data::<PlainEventTargetListeners>(target)
        .is_some_and(|data| {
            data.entries
                .iter()
                .any(|(t, _, _, _, _, _)| t == event_type)
        })
}

pub(crate) fn dispatch_plain_listeners(
    vm: &mut Vm,
    target: Handle,
    event_type: &str,
    event_obj: Handle,
) -> EcmaResult<()> {
    let listeners = snapshot_plain_listeners(vm, target, event_type);
    let receiver = JsValue::from_handle(target);
    let event_val = JsValue::from_handle(event_obj);
    let mark = save_gc_roots(vm);
    push_gc_root(vm, receiver);
    push_gc_root(vm, event_val);
    match &listeners {
        PlainListenerSnapshot::Empty => {}
        PlainListenerSnapshot::One((_, _, _, _, cb)) => push_gc_root(vm, *cb),
        PlainListenerSnapshot::Many(list) => {
            for &(_, _, _, _, cb) in list {
                push_gc_root(vm, cb);
            }
        }
    }
    let res = (|| -> EcmaResult<()> {
        enter_dispatch(vm)?;
        set_event_dispatching(vm, event_obj, true);
        set_event_cursor(vm, event_obj, EVENT_PHASE_AT_TARGET, receiver);
        let call_result = match listeners {
            PlainListenerSnapshot::Empty => Ok(()),
            PlainListenerSnapshot::One(entry) => invoke_plain_entry(
                vm, target, receiver, event_type, event_obj, event_val, entry,
            )
            .map(|_| ()),
            PlainListenerSnapshot::Many(list) => {
                let mut res = Ok(());
                for entry in list {
                    match invoke_plain_entry(
                        vm, target, receiver, event_type, event_obj, event_val, entry,
                    ) {
                        Ok(true) => {}
                        Ok(false) => break,
                        Err(err) => {
                            res = Err(err);
                            break;
                        }
                    }
                }
                res
            }
        };
        set_event_dispatching(vm, event_obj, false);
        set_event_cursor(vm, event_obj, EVENT_PHASE_NONE, js_null());
        exit_dispatch(vm);
        call_result
    })();
    restore_gc_roots(vm, mark);
    res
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
    let listeners = snapshot_plain_listeners(vm, target, &event_type);
    let mark = save_gc_roots(vm);
    push_gc_root(vm, this);
    if let Some(src) = source_obj {
        push_gc_root(vm, JsValue::from_handle(src));
    }
    match &listeners {
        PlainListenerSnapshot::Empty => {}
        PlainListenerSnapshot::One((_, _, _, _, cb)) => push_gc_root(vm, *cb),
        PlainListenerSnapshot::Many(list) => {
            for &(_, _, _, _, cb) in list {
                push_gc_root(vm, cb);
            }
        }
    }
    let dispatch_res = (|| -> EcmaResult<bool> {
        let (event_obj, in_place) = match source_obj.filter(|&s| has_event_state(vm, s)) {
            Some(src) => {
                prepare_in_place_event(vm, src, this, cancelable);
                (src, true)
            }
            None => (
                build_dispatched_event_object(
                    vm,
                    &event_type,
                    bubbles,
                    cancelable,
                    None,
                    this,
                    source_obj,
                )?,
                false,
            ),
        };
        let event_val = JsValue::from_handle(event_obj);
        push_gc_root(vm, event_val);
        enter_dispatch(vm)?;
        if !in_place {
            set_event_dispatching(vm, event_obj, true);
        }
        set_event_composed_path(
            vm,
            event_obj,
            vec![EventPathEntry {
                target: this,
                closed_depth: 0,
            }],
        );
        set_event_cursor(vm, event_obj, EVENT_PHASE_AT_TARGET, this);
        let call_result = match listeners {
            PlainListenerSnapshot::Empty => Ok(()),
            PlainListenerSnapshot::One(entry) => {
                invoke_plain_entry(vm, target, this, &event_type, event_obj, event_val, entry)
                    .map(|_| ())
            }
            PlainListenerSnapshot::Many(list) => {
                let mut res = Ok(());
                for entry in list {
                    match invoke_plain_entry(
                        vm,
                        target,
                        this,
                        &event_type,
                        event_obj,
                        event_val,
                        entry,
                    ) {
                        Ok(true) => {}
                        Ok(false) => break,
                        Err(err) => {
                            res = Err(err);
                            break;
                        }
                    }
                }
                res
            }
        };
        let prevented = event_flags(vm, event_obj).2;
        if in_place {
            finalize_in_place_event(vm, event_obj);
        } else {
            clear_event_composed_path(vm, event_obj);
            set_event_dispatching(vm, event_obj, false);
            set_event_cursor(vm, event_obj, EVENT_PHASE_NONE, js_null());
            sync_source_event(vm, source_obj, event_obj, this);
        }
        exit_dispatch(vm);
        call_result?;
        Ok(prevented)
    })();
    restore_gc_roots(vm, mark);
    Ok(js_bool(!dispatch_res?))
}

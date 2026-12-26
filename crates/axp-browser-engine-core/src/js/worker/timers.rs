//! Timer queue, event-listener list, error dispatch, and utility globals for worker realms.

use std::any::Any;
use std::cell::RefCell;
use std::rc::Rc;

use ecmar::{EcmaResult, HostData, JsValue, Realm, Vm};

use super::runtime::{
    MAX_WORKER_LISTENERS, WorkerEnv, WorkerEventPayload, WorkerOutbox, is_callable,
    make_error_event, push_outbox_event,
};
use crate::js::ecmar_rt::{arg, arg_str, get_vm_data, js_num, js_undef};

const MAX_WORKER_TIMERS: usize = 256;
const MAX_WORKER_TIMER_WAVE: usize = 64;

/// GC-traced listener list attached to a rooted holder object on the worker realm.
#[derive(Default)]
pub(super) struct WorkerListenerList(pub(super) RefCell<Vec<JsValue>>);

impl HostData for WorkerListenerList {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        if let Ok(list) = self.0.try_borrow() {
            for &cb in list.iter() {
                visitor(cb);
            }
        }
    }
}

struct WorkerTimerEntry {
    id: u32,
    callback: JsValue,
    args: Vec<JsValue>,
    interval: bool,
}

#[derive(Default)]
pub(super) struct WorkerTimers {
    next_id: u32,
    entries: Vec<WorkerTimerEntry>,
}

impl HostData for WorkerTimers {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for entry in &self.entries {
            visitor(entry.callback);
            for &a in &entry.args {
                visitor(a);
            }
        }
    }
}

pub(super) fn update_listener_vec(list: &mut Vec<JsValue>, cb: JsValue, add: bool) {
    if add && is_callable(cb) && list.len() < MAX_WORKER_LISTENERS && !list.contains(&cb) {
        list.push(cb);
    } else if !add {
        list.retain(|existing| existing != &cb);
    }
}

pub(super) fn dispatch_worker_error(vm: &mut Vm, message: &str) {
    let Ok(ev) = make_error_event(vm, message) else {
        return;
    };
    let ev_val = JsValue::from_handle(ev);
    let global_val = vm.get_global("globalThis").unwrap_or_else(js_undef);
    if let Some(handler) = vm.get_global("onerror")
        && is_callable(handler)
    {
        let _ = vm.call_value(handler, global_val, &[ev_val]);
    }
    let listeners = get_vm_data::<WorkerEnv>(vm)
        .and_then(|env| vm.host_data::<WorkerListenerList>(env.err_listeners_holder))
        .and_then(|l| l.0.try_borrow().ok().map(|v| v.clone()))
        .unwrap_or_default();
    for listener in listeners {
        let _ = vm.call_value(listener, global_val, &[ev_val]);
    }
}

pub(super) fn drain_worker_timers(realm: &mut Realm, outbox: &Rc<RefCell<WorkerOutbox>>) {
    let vm = realm.vm_mut();
    let Some(holder) = get_vm_data::<WorkerEnv>(vm).map(|env| env.timers_holder) else {
        return;
    };
    let mut fired = 0usize;
    while fired < MAX_WORKER_TIMER_WAVE {
        let next = vm.host_data_mut::<WorkerTimers>(holder).and_then(|t| {
            if t.entries.is_empty() {
                return None;
            }
            let entry = t.entries.remove(0);
            let cb = entry.callback;
            let args = entry.args.clone();
            if entry.interval {
                t.entries.push(entry);
            }
            Some((cb, args))
        });
        let Some((cb, args)) = next else {
            break;
        };
        fired += 1;
        let global_val = vm.get_global("globalThis").unwrap_or_else(js_undef);
        if let Err(err) = vm.call_value(cb, global_val, &args) {
            let msg = err.to_string();
            dispatch_worker_error(vm, &msg);
            push_outbox_event(outbox, WorkerEventPayload::Error(msg));
        }
        if let Err(err) = vm.drain_microtasks() {
            let msg = err.to_string();
            dispatch_worker_error(vm, &msg);
            push_outbox_event(outbox, WorkerEventPayload::Error(msg));
        }
        if outbox.try_borrow().is_ok_and(|b| b.closed) {
            break;
        }
    }
}

fn update_self_listener(vm: &mut Vm, args: &[JsValue], add: bool) -> EcmaResult<JsValue> {
    let holder = match (arg_str(vm, args, 0).as_str(), get_vm_data::<WorkerEnv>(vm)) {
        ("message", Some(env)) => env.listeners_holder,
        ("error", Some(env)) => env.err_listeners_holder,
        _ => return Ok(js_undef()),
    };
    let cb = arg(args, 1);
    if is_callable(cb)
        && let Some(data) = vm.host_data::<WorkerListenerList>(holder)
        && let Ok(mut list) = data.0.try_borrow_mut()
    {
        update_listener_vec(&mut list, cb, add);
    }
    Ok(js_undef())
}

pub(super) fn worker_set_timer(
    vm: &mut Vm,
    args: &[JsValue],
    interval: bool,
) -> EcmaResult<JsValue> {
    let callback = arg(args, 0);
    if !is_callable(callback) {
        return Ok(js_num(0.0));
    }
    let extra = if args.len() > 2 {
        args[2..].to_vec()
    } else {
        Vec::new()
    };
    let Some(holder) = get_vm_data::<WorkerEnv>(vm).map(|e| e.timers_holder) else {
        return Ok(js_num(0.0));
    };
    let id = vm.host_data_mut::<WorkerTimers>(holder).map_or(0, |t| {
        if t.entries.len() >= MAX_WORKER_TIMERS {
            return 0;
        }
        t.next_id = t.next_id.saturating_add(1);
        let id = t.next_id;
        t.entries.push(WorkerTimerEntry {
            id,
            callback,
            args: extra,
            interval,
        });
        id
    });
    Ok(js_num(f64::from(id)))
}

pub(super) fn worker_clear_timer(vm: &mut Vm, args: &[JsValue]) -> EcmaResult<JsValue> {
    let id = vm.to_number(arg(args, 0)) as u32;
    if id != 0
        && let Some(holder) = get_vm_data::<WorkerEnv>(vm).map(|e| e.timers_holder)
        && let Some(t) = vm.host_data_mut::<WorkerTimers>(holder)
    {
        t.entries.retain(|e| e.id != id);
    }
    Ok(js_undef())
}

pub(super) fn worker_self_add_event_listener(vm: &mut Vm, args: &[JsValue]) -> EcmaResult<JsValue> {
    update_self_listener(vm, args, true)
}

pub(super) fn worker_self_remove_event_listener(
    vm: &mut Vm,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    update_self_listener(vm, args, false)
}

pub(super) fn worker_perf_now(
    vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let ms =
        get_vm_data::<WorkerEnv>(vm).map_or(0.0, |e| e.origin.elapsed().as_secs_f64() * 1000.0);
    Ok(js_num(ms))
}

pub(super) fn worker_console_noop(
    _vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    Ok(js_undef())
}

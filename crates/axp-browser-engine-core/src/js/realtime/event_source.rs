//! `EventSource` constructor, accessors, and SSE event delivery.

use std::any::Any;

use ecmar::{EcmaResult, HostData, JsValue, Vm};

use crate::js::ecmar_rt::{
    arg, arg_str, define_accessor, define_method, define_readonly_prop, get_this_data,
    get_this_data_mut, install_host_data_object, js_bool, js_null, js_num, js_str, js_undef,
    set_prop, throw_dom_exception,
};

use crate::js::iframe_lifecycle::active_doc_id;
use crate::js::web_apis::{TimerEntry, push_host_timer};

use super::queue::{
    MAX_REALTIME_SESSIONS, RealtimeCommand, SimpleListener, attach_event_target_methods,
    deliver_error, fire_event, lookup_handle, make_basic_event, make_message_event, origin_of,
    queue_mut, remove_handle, validate_url,
};

pub(super) const ES_CONNECTING: i32 = 0;
pub(super) const ES_OPEN: i32 = 1;
pub(super) const ES_CLOSED: i32 = 2;

pub(super) struct EventSourceData {
    id: u64,
    pub(super) doc_id: Option<u32>,
    url: String,
    with_credentials: bool,
    ready_state: i32,
    last_event_id: String,
    pub(super) listeners: Vec<SimpleListener>,
}

impl HostData for EventSourceData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for l in &self.listeners {
            visitor(l.callback);
        }
    }
}

pub(super) fn deliver_sse_opened(vm: &mut Vm, id: u64) -> EcmaResult<()> {
    let Some(h) = lookup_handle(vm, id, false) else {
        return Ok(());
    };
    let listeners = {
        let Some(d) = vm.host_data_mut::<EventSourceData>(h) else {
            return Ok(());
        };
        d.ready_state = ES_OPEN;
        d.listeners.clone()
    };
    let ev = make_basic_event(vm, "open", h)?;
    fire_event(vm, h, "open", ev, &listeners)
}

pub(super) fn deliver_sse_event(
    vm: &mut Vm,
    id: u64,
    event_type: String,
    payload: String,
    last_event_id: Option<String>,
) -> EcmaResult<()> {
    let Some(h) = lookup_handle(vm, id, false) else {
        return Ok(());
    };
    let (origin, eff_id, listeners) = {
        let Some(d) = vm.host_data_mut::<EventSourceData>(h) else {
            return Ok(());
        };
        if let Some(new_id) = last_event_id {
            d.last_event_id = new_id;
        }
        (
            origin_of(&d.url),
            d.last_event_id.clone(),
            d.listeners.clone(),
        )
    };
    let kind = if event_type.is_empty() {
        "message".to_owned()
    } else {
        event_type.to_ascii_lowercase()
    };
    let data_val = js_str(vm, &payload)?;
    let ev = make_message_event(vm, &kind, data_val, &origin, Some(&eff_id), h)?;
    fire_event(vm, h, &kind, ev, &listeners)
}

pub(super) fn event_source_ctor(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let url = validate_url(vm, &arg_str(vm, args, 0), &["http", "https"], "EventSource")?;
    let with_credentials = arg(args, 1)
        .as_handle()
        .and_then(|h| {
            vm.get_property(JsValue::from_handle(h), "withCredentials")
                .ok()
        })
        .is_some_and(|v| vm.is_truthy(v));
    let id = {
        let q = queue_mut(vm)?;
        if q.sse_handles.len() >= MAX_REALTIME_SESSIONS {
            return Err(throw_dom_exception(
                vm,
                "InvalidStateError",
                "Failed to construct 'EventSource': session limit reached",
            ));
        }
        q.alloc_id()
    };
    let doc_id = active_doc_id(vm);
    let data = EventSourceData {
        id,
        doc_id,
        url: url.clone(),
        with_credentials,
        ready_state: ES_CONNECTING,
        last_event_id: String::new(),
        listeners: Vec::new(),
    };
    let obj = install_host_data_object(vm, vm.object_proto(), data)?;
    define_readonly_prop(vm, obj, "CONNECTING", js_num(ES_CONNECTING as f64))?;
    define_readonly_prop(vm, obj, "OPEN", js_num(ES_OPEN as f64))?;
    define_readonly_prop(vm, obj, "CLOSED", js_num(ES_CLOSED as f64))?;
    define_accessor(
        vm,
        obj,
        "readyState",
        Some(Box::new(|vm, this, _| {
            Ok(js_num(
                get_this_data::<EventSourceData>(vm, this).map_or(ES_CLOSED, |d| d.ready_state)
                    as f64,
            ))
        })),
        None,
    )?;
    define_accessor(
        vm,
        obj,
        "url",
        Some(Box::new(|vm, this, _| {
            let u = get_this_data::<EventSourceData>(vm, this)
                .map(|d| d.url.clone())
                .unwrap_or_default();
            js_str(vm, &u)
        })),
        None,
    )?;
    define_accessor(
        vm,
        obj,
        "withCredentials",
        Some(Box::new(|vm, this, _| {
            Ok(js_bool(
                get_this_data::<EventSourceData>(vm, this).is_some_and(|d| d.with_credentials),
            ))
        })),
        None,
    )?;
    for prop in ["onopen", "onmessage", "onerror"] {
        set_prop(vm, obj, prop, js_null())?;
    }
    define_method(vm, obj, "close", Box::new(es_close))?;
    attach_event_target_methods(vm, obj, false)?;
    let q = queue_mut(vm)?;
    q.sse_handles.insert(id, obj);
    q.push_command(RealtimeCommand::SseOpen {
        id,
        url,
        with_credentials,
    })?;
    schedule_es_connect_fallback(vm, id, doc_id)?;
    Ok(JsValue::from_handle(obj))
}

fn schedule_es_connect_fallback(vm: &mut Vm, id: u64, doc_id: Option<u32>) -> EcmaResult<()> {
    if let Ok((timer_id, max_timers)) = crate::js::dom_bridge::with_bridge(vm, |state| {
        let next = state.next_timer_id;
        state.next_timer_id = state.next_timer_id.saturating_add(1);
        (next, state.limits.max_timers)
    }) {
        struct EsFallbackData(u64);
        impl HostData for EsFallbackData {
            fn as_any(&self) -> &dyn Any {
                self
            }
            fn as_any_mut(&mut self) -> &mut dyn Any {
                self
            }
        }
        fn run_es_fallback(
            vm: &mut Vm,
            callee: ecmar::Handle,
            _this: JsValue,
            _args: &[JsValue],
        ) -> EcmaResult<JsValue> {
            let Some(id) = vm.host_data::<EsFallbackData>(callee).map(|d| d.0) else {
                return Ok(js_undef());
            };
            let still_connecting = lookup_handle(vm, id, false)
                .and_then(|h| vm.host_data::<EventSourceData>(h))
                .is_some_and(|d| d.ready_state == ES_CONNECTING);
            if still_connecting {
                let _ = deliver_error(vm, id, false, "EventSource connection failed".to_owned());
            }
            Ok(js_undef())
        }
        let cb =
            vm.alloc_host_fn_with_data(run_es_fallback, Box::new(EsFallbackData(id)), "", 0)?;
        let _ = push_host_timer(
            vm,
            TimerEntry {
                id: timer_id,
                delay_ms: 50,
                interval_ms: None,
                nesting_level: 0,
                doc_id,
                callback: cb,
            },
            max_timers,
        );
    }
    Ok(())
}

fn es_close(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let id = {
        let Some(d) = get_this_data_mut::<EventSourceData>(vm, this) else {
            return Ok(js_undef());
        };
        if d.ready_state == ES_CLOSED {
            return Ok(js_undef());
        }
        d.ready_state = ES_CLOSED;
        d.id
    };
    remove_handle(vm, id, false);
    queue_mut(vm)?.push_command(RealtimeCommand::SseClose { id })?;
    Ok(js_undef())
}

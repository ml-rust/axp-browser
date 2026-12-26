//! Worker-realm `ProgressEvent` and `XMLHttpRequest` bindings.

use std::any::Any;
use std::rc::Rc;
use std::sync::Arc;

use axp_browser_ipc::WireCredentialsMode;
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};
use url::Url;

use crate::js::backend::JsFetchResponse;
use crate::js::dom_bridge::check_string_limit;
use crate::js::ecmar_rt::{
    alloc_object, arg, arg_str, define_method, define_readonly_prop, get_prop, get_vm_data,
    install_host_data_object, js_bool, js_null, js_num, js_str, js_undef, set_prop,
    throw_dom_exception, type_error,
};
use crate::js::fetch_api::{decode_data_url, parse_fetch_method, validate_fetch_header_name};
use crate::js::http_cache::{FetchCacheMode, next_fetch_request_id};

use super::runtime::{
    MAX_WORKER_LISTENERS, WorkerEnv, WorkerPendingFetchRequest, WorkerPendingPromises, is_callable,
};

pub(super) struct WorkerPendingXhrEntry {
    pub(super) request_id: u64,
    pub(super) xhr: Handle,
}

#[derive(Default)]
struct WorkerXhrData {
    method: String,
    url: String,
    ready_state: u8,
    request_headers: Vec<(String, String)>,
    response_headers: Vec<(String, String)>,
    response_text: String,
    override_mime: Option<String>,
    listeners: Vec<(String, JsValue)>,
}

impl HostData for WorkerXhrData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for (_, cb) in &self.listeners {
            visitor(*cb);
        }
    }
}

pub(super) fn install_worker_progress_event(vm: &mut Vm, global: Handle) -> EcmaResult<()> {
    let (ctor, proto) = vm.create_constructor(Box::new(|vm, _this, args| {
        let (ev_type, init, ev) = (arg_str(vm, args, 0), arg(args, 1), alloc_object(vm)?);
        let init_h = init.as_handle();
        let tv = js_str(vm, &ev_type)?;
        define_readonly_prop(vm, ev, "type", tv)?;
        for key in ["lengthComputable", "bubbles", "cancelable", "composed"] {
            let b = init_h
                .and_then(|h| get_prop(vm, h, key).ok())
                .is_some_and(|v| vm.is_truthy(v));
            define_readonly_prop(vm, ev, key, js_bool(b))?;
        }
        for key in ["loaded", "total"] {
            let n = init_h
                .and_then(|h| get_prop(vm, h, key).ok())
                .map_or(0.0, |v| {
                    let x = vm.to_number(v);
                    if x.is_finite() && x >= 0.0 { x } else { 0.0 }
                });
            define_readonly_prop(vm, ev, key, js_num(n))?;
        }
        define_readonly_prop(vm, ev, "target", js_null())?;
        define_readonly_prop(vm, ev, "currentTarget", js_null())?;
        Ok(JsValue::from_handle(ev))
    }))?;
    crate::js::ecmar_rt::define_to_string_tag(vm, proto, "ProgressEvent")?;
    let val = JsValue::from_handle(ctor);
    set_prop(vm, global, "ProgressEvent", val)?;
    vm.set_global("ProgressEvent", val);
    Ok(())
}

pub(super) fn install_worker_xhr(vm: &mut Vm, global: Handle) -> EcmaResult<()> {
    let (ctor, proto) = vm.create_constructor(Box::new(|vm, _this, _args| {
        let obj = install_host_data_object(vm, vm.object_proto(), WorkerXhrData::default())?;
        let empty = js_str(vm, "")?;
        for (k, v) in [
            ("readyState", js_num(0.0)),
            ("status", js_num(0.0)),
            ("timeout", js_num(0.0)),
            ("withCredentials", js_bool(false)),
        ] {
            set_prop(vm, obj, k, v)?;
        }
        for k in [
            "statusText",
            "responseURL",
            "responseText",
            "response",
            "responseType",
        ] {
            set_prop(vm, obj, k, empty)?;
        }
        for k in [
            "onreadystatechange",
            "onload",
            "onerror",
            "onabort",
            "onloadend",
            "onprogress",
        ] {
            set_prop(vm, obj, k, js_null())?;
        }
        for (k, f) in [
            (
                "open",
                wxhr_open as fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>,
            ),
            ("setRequestHeader", wxhr_set_header),
            ("overrideMimeType", wxhr_override_mime),
            ("send", wxhr_send),
            ("abort", wxhr_abort),
            ("getResponseHeader", wxhr_get_header),
            ("getAllResponseHeaders", wxhr_get_all_headers),
            ("addEventListener", |vm, this, args| {
                wxhr_update_listener(vm, this, args, true)
            }),
            ("removeEventListener", |vm, this, args| {
                wxhr_update_listener(vm, this, args, false)
            }),
        ] {
            define_method(vm, obj, k, Box::new(f))?;
        }
        Ok(JsValue::from_handle(obj))
    }))?;
    for (name, v) in [
        ("UNSENT", 0.0),
        ("OPENED", 1.0),
        ("HEADERS_RECEIVED", 2.0),
        ("LOADING", 3.0),
        ("DONE", 4.0),
    ] {
        set_prop(vm, ctor, name, js_num(v))?;
        set_prop(vm, proto, name, js_num(v))?;
    }
    let val = JsValue::from_handle(ctor);
    crate::js::ecmar_rt::define_to_string_tag(vm, proto, "XMLHttpRequest")?;
    set_prop(vm, global, "XMLHttpRequest", val)?;
    vm.set_global("XMLHttpRequest", val);
    Ok(())
}

fn wxhr_dispatch(vm: &mut Vm, xhr: Handle, on_prop: &str, ev_type: &str) -> EcmaResult<()> {
    let (ev, tv, xhr_val) = (
        alloc_object(vm)?,
        js_str(vm, ev_type)?,
        JsValue::from_handle(xhr),
    );
    define_readonly_prop(vm, ev, "type", tv)?;
    define_readonly_prop(vm, ev, "target", xhr_val)?;
    let ev_val = JsValue::from_handle(ev);
    if let Ok(handler) = get_prop(vm, xhr, on_prop)
        && is_callable(handler)
    {
        let _ = vm.call_value(handler, xhr_val, &[ev_val]);
    }
    let cbs: Vec<JsValue> = vm
        .host_data::<WorkerXhrData>(xhr)
        .map(|d| {
            d.listeners
                .iter()
                .filter(|(t, _)| t == ev_type)
                .map(|(_, c)| *c)
                .collect()
        })
        .unwrap_or_default();
    for cb in cbs {
        let _ = vm.call_value(cb, xhr_val, &[ev_val]);
    }
    Ok(())
}

fn wxhr_open(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(h) = this.as_handle() else {
        return Err(type_error("invalid XMLHttpRequest receiver"));
    };
    let max_bytes = get_vm_data::<WorkerEnv>(vm).map_or(65_536, |e| e.max_string_bytes);
    let (raw_method, raw_url) = (arg_str(vm, args, 0), arg_str(vm, args, 1));
    check_string_limit(&raw_method, max_bytes, "XMLHttpRequest method")?;
    check_string_limit(&raw_url, max_bytes, "XMLHttpRequest URL")?;
    let method = parse_fetch_method(&raw_method)
        .map_err(|msg| throw_dom_exception(vm, "SyntaxError", msg))?;
    let url = get_vm_data::<WorkerEnv>(vm)
        .and_then(|e| e.base_url.as_deref())
        .and_then(|b| Url::parse(b).ok())
        .and_then(|b| b.join(&raw_url).ok())
        .map_or(raw_url, |u| u.to_string());
    let Some(data) = vm.host_data_mut::<WorkerXhrData>(h) else {
        return Err(type_error("invalid XMLHttpRequest receiver"));
    };
    (data.method, data.url, data.ready_state) = (method, url, 1);
    data.request_headers.clear();
    data.response_headers.clear();
    data.response_text.clear();
    set_prop(vm, h, "readyState", js_num(1.0))?;
    set_prop(vm, h, "status", js_num(0.0))?;
    wxhr_dispatch(vm, h, "onreadystatechange", "readystatechange")?;
    Ok(js_undef())
}

fn wxhr_set_header(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(h) = this.as_handle() else {
        return Err(type_error("invalid XMLHttpRequest receiver"));
    };
    let (name, value) = (arg_str(vm, args, 0), arg_str(vm, args, 1));
    if let Err(msg) = validate_fetch_header_name(&name) {
        return Err(throw_dom_exception(vm, "SyntaxError", msg));
    }
    let Some(data) = vm.host_data_mut::<WorkerXhrData>(h) else {
        return Err(type_error("invalid XMLHttpRequest receiver"));
    };
    if data.ready_state != 1 {
        return Err(throw_dom_exception(
            vm,
            "InvalidStateError",
            "XMLHttpRequest must be OPENED",
        ));
    }
    data.request_headers.push((name, value));
    Ok(js_undef())
}

fn wxhr_override_mime(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(h) = this.as_handle() else {
        return Err(type_error("invalid XMLHttpRequest receiver"));
    };
    let mime = arg_str(vm, args, 0);
    let Some(data) = vm.host_data_mut::<WorkerXhrData>(h) else {
        return Err(type_error("invalid XMLHttpRequest receiver"));
    };
    if matches!(data.ready_state, 3 | 4) {
        return Err(throw_dom_exception(
            vm,
            "InvalidStateError",
            "Cannot override MIME type",
        ));
    }
    data.override_mime = Some(mime);
    Ok(js_undef())
}

pub(super) fn finish_worker_xhr(
    vm: &mut Vm,
    xhr: Handle,
    resp: &JsFetchResponse,
) -> EcmaResult<()> {
    let text = String::from_utf8_lossy(&resp.body_bytes).into_owned();
    if let Some(data) = vm.host_data_mut::<WorkerXhrData>(xhr) {
        data.ready_state = 4;
        data.response_headers = resp.headers.clone();
        data.response_text = text.clone();
    }
    let (tv, uv) = (js_str(vm, &text)?, js_str(vm, &resp.url)?);
    set_prop(vm, xhr, "readyState", js_num(4.0))?;
    set_prop(vm, xhr, "status", js_num(f64::from(resp.status)))?;
    set_prop(vm, xhr, "responseURL", uv)?;
    set_prop(vm, xhr, "responseText", tv)?;
    set_prop(vm, xhr, "response", tv)?;
    wxhr_dispatch(vm, xhr, "onreadystatechange", "readystatechange")?;
    wxhr_dispatch(
        vm,
        xhr,
        if resp.status == 0 {
            "onerror"
        } else {
            "onload"
        },
        if resp.status == 0 { "error" } else { "load" },
    )?;
    wxhr_dispatch(vm, xhr, "onloadend", "loadend")
}

fn wxhr_send(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(h) = this.as_handle() else {
        return Err(type_error("invalid XMLHttpRequest receiver"));
    };
    let body = (!arg(args, 0).is_nullish()).then(|| arg_str(vm, args, 0).into_bytes());
    let (method, url, headers) = {
        let Some(data) = vm.host_data::<WorkerXhrData>(h) else {
            return Err(type_error("invalid XMLHttpRequest receiver"));
        };
        if data.ready_state != 1 {
            return Err(throw_dom_exception(
                vm,
                "InvalidStateError",
                "XMLHttpRequest must be OPENED",
            ));
        }
        (
            data.method.clone(),
            data.url.clone(),
            data.request_headers.clone(),
        )
    };
    let Some(env) = get_vm_data::<WorkerEnv>(vm) else {
        return Err(type_error("worker env unavailable"));
    };
    let (max_bytes, outbox, fetches_holder) = (
        env.max_string_bytes,
        Rc::clone(&env.outbox),
        env.fetches_holder,
    );
    if url
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
    {
        let resp = decode_data_url(&url, max_bytes).unwrap_or_else(|| JsFetchResponse {
            status: 0,
            url,
            headers: Vec::new(),
            body_bytes: Arc::new(Vec::new()),
            timed_out: false,
        });
        finish_worker_xhr(vm, h, &resp)?;
        return Ok(js_undef());
    }
    let request_id = next_fetch_request_id();
    if let Some(store) = vm.host_data_mut::<WorkerPendingPromises>(fetches_holder) {
        store
            .xhrs
            .push(WorkerPendingXhrEntry { request_id, xhr: h });
    }
    if let Ok(mut guard) = outbox.try_borrow_mut() {
        guard.pending_fetches.push(WorkerPendingFetchRequest {
            request_id,
            raw_url: url,
            method,
            headers,
            body,
            credentials: WireCredentialsMode::SameOrigin,
            timeout_ms: None,
            cache_mode: FetchCacheMode::Default,
        });
    }
    Ok(js_undef())
}

fn wxhr_abort(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(h) = this.as_handle() else {
        return Ok(js_undef());
    };
    if let Some(data) = vm.host_data_mut::<WorkerXhrData>(h) {
        data.ready_state = 0;
        data.response_headers.clear();
        data.response_text.clear();
    }
    set_prop(vm, h, "readyState", js_num(0.0))?;
    set_prop(vm, h, "status", js_num(0.0))?;
    wxhr_dispatch(vm, h, "onabort", "abort")?;
    wxhr_dispatch(vm, h, "onloadend", "loadend")?;
    Ok(js_undef())
}

fn wxhr_get_header(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let name = arg_str(vm, args, 0);
    let val = this
        .as_handle()
        .and_then(|h| vm.host_data::<WorkerXhrData>(h))
        .and_then(|d| {
            let m: Vec<&str> = d
                .response_headers
                .iter()
                .filter(|(k, _)| k.eq_ignore_ascii_case(&name))
                .map(|(_, v)| v.as_str())
                .collect();
            (!m.is_empty()).then(|| m.join(", "))
        });
    match val {
        Some(s) => js_str(vm, &s),
        None => Ok(js_null()),
    }
}

fn wxhr_get_all_headers(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let out = this
        .as_handle()
        .and_then(|h| vm.host_data::<WorkerXhrData>(h))
        .map_or_else(String::new, |d| {
            d.response_headers
                .iter()
                .map(|(k, v)| format!("{}: {}\r\n", k.to_ascii_lowercase(), v))
                .collect()
        });
    js_str(vm, &out)
}

fn wxhr_update_listener(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
    add: bool,
) -> EcmaResult<JsValue> {
    let (Some(h), ev, cb) = (this.as_handle(), arg_str(vm, args, 0), arg(args, 1)) else {
        return Ok(js_undef());
    };
    if let Some(d) = vm.host_data_mut::<WorkerXhrData>(h) {
        if add {
            if is_callable(cb) && d.listeners.len() < MAX_WORKER_LISTENERS {
                d.listeners.push((ev, cb));
            }
        } else {
            d.listeners.retain(|(t, c)| !(t == &ev && c == &cb));
        }
    }
    Ok(js_undef())
}

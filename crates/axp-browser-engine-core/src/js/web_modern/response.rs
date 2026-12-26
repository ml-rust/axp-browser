//! Global `Response` constructor and static helpers (`json`, `error`, `redirect`).

use std::any::Any;
use std::sync::Arc;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::backend::JsFetchResponse;
use crate::js::ecmar_rt::{
    arg, arg_str, define_method, get_prop, get_vm_data, pin_internal_gc_root, set_prop, set_vm_data,
};
use crate::js::fetch_response::{FetchHeadersData, build_fetch_response_object};

struct ResponseCtorProto {
    proto: Handle,
}

impl HostData for ResponseCtorProto {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        visitor(JsValue::from_handle(self.proto));
    }
}

/// Return the stored `Response.prototype` handle if installed on `vm`.
pub(crate) fn response_proto(vm: &Vm) -> Option<Handle> {
    get_vm_data::<ResponseCtorProto>(vm).map_or_else(|| vm.object_proto(), |p| Some(p.proto))
}

/// Register the global `Response` constructor and static helpers (`json`, `error`, `redirect`).
pub(crate) fn install_response_ctor(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let (ctor, proto) = vm.create_constructor(Box::new(response_ctor))?;
    crate::js::ecmar_rt::define_to_string_tag(vm, proto, "Response")?;
    pin_internal_gc_root(vm, proto);
    set_vm_data(vm, ResponseCtorProto { proto });
    define_method(vm, ctor, "json", Box::new(response_static_json))?;
    define_method(vm, ctor, "error", Box::new(response_static_error))?;
    define_method(vm, ctor, "redirect", Box::new(response_static_redirect))?;
    let val = JsValue::from_handle(ctor);
    set_prop(vm, window, "Response", val)?;
    vm.set_global("Response", val);
    Ok(())
}

fn parse_response_init(vm: &mut Vm, init: Option<Handle>) -> (u16, Vec<(String, String)>) {
    let status = init
        .and_then(|o| get_prop(vm, o, "status").ok())
        .map(|v| vm.to_number(v))
        .filter(|n| n.is_finite() && (100.0..=599.0).contains(n))
        .map_or(200, |n| n as u16);
    let mut headers = Vec::new();
    if let Some(hdr_h) = init
        .and_then(|o| get_prop(vm, o, "headers").ok())
        .and_then(|v| v.as_handle())
    {
        if let Some(existing) = vm.host_data::<FetchHeadersData>(hdr_h) {
            headers = existing.headers.clone();
        } else if let Some(existing) = crate::js::web_std::extract_headers_entries(vm, hdr_h) {
            headers = existing;
        } else {
            let max_bytes = crate::js::dom_bridge::with_bridge(vm, |s| s.limits.max_string_bytes)
                .unwrap_or(1024 * 1024);
            let mut raw = Vec::new();
            if crate::js::web_std::collect_pairs_from_object(vm, hdr_h, &mut raw, max_bytes).is_ok()
            {
                headers = raw
                    .into_iter()
                    .map(|(k, v)| (k.to_ascii_lowercase(), v.trim().to_owned()))
                    .collect();
            }
        }
    }
    (status, headers)
}

fn response_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let body_val = arg(args, 0);
    let body_bytes = if body_val.is_nullish() {
        Vec::new()
    } else {
        vm.format_value(body_val).into_bytes()
    };
    let (status, headers) = parse_response_init(vm, arg(args, 1).as_handle());
    let obj = build_fetch_response_object(
        JsFetchResponse {
            status,
            url: String::new(),
            headers,
            body_bytes: Arc::new(body_bytes),
            timed_out: false,
        },
        vm,
    )?;
    Ok(JsValue::from_handle(obj))
}

fn response_static_json(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let json_text = match vm.get_global("JSON").and_then(|v| v.as_handle()) {
        Some(json_obj) => {
            let stringify = get_prop(vm, json_obj, "stringify")?;
            let res = vm.call_value(stringify, JsValue::from_handle(json_obj), &[arg(args, 0)])?;
            vm.format_value(res)
        }
        None => vm.format_value(arg(args, 0)),
    };
    let (status, mut headers) = parse_response_init(vm, arg(args, 1).as_handle());
    if !headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("content-type"))
    {
        headers.push(("content-type".to_owned(), "application/json".to_owned()));
    }
    let obj = build_fetch_response_object(
        JsFetchResponse {
            status,
            url: String::new(),
            headers,
            body_bytes: Arc::new(json_text.into_bytes()),
            timed_out: false,
        },
        vm,
    )?;
    Ok(JsValue::from_handle(obj))
}

fn response_static_error(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let obj = build_fetch_response_object(
        JsFetchResponse {
            status: 0,
            url: String::new(),
            headers: Vec::new(),
            body_bytes: Arc::new(Vec::new()),
            timed_out: false,
        },
        vm,
    )?;
    Ok(JsValue::from_handle(obj))
}

fn response_static_redirect(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let loc = arg_str(vm, args, 0);
    let status = args
        .get(1)
        .map(|&v| vm.to_number(v))
        .filter(|n| n.is_finite() && matches!(*n as u16, 301 | 302 | 303 | 307 | 308))
        .map_or(302, |n| n as u16);
    let obj = build_fetch_response_object(
        JsFetchResponse {
            status,
            url: String::new(),
            headers: vec![("location".to_owned(), loc)],
            body_bytes: Arc::new(Vec::new()),
            timed_out: false,
        },
        vm,
    )?;
    Ok(JsValue::from_handle(obj))
}

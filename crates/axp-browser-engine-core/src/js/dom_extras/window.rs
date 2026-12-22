//! Window and Document extras (`matchMedia`, `getComputedStyle`, viewport metrics,
//! `screen`, `console` methods, `documentElement`, and `createElementNS`).

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::dom::NodeKind;
use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{
    alloc_object, arg_str, define_method, define_readonly_prop, get_prop, js_null, js_num,
    js_undef, set_prop,
};
use crate::js::element::{ElementHandle, make_element_object};
use crate::js::iframe::{read_doc_id, with_doc_dom};

use super::computed_style::window_get_computed_style;
pub(super) use super::media_query::{DEFAULT_VIEWPORT_HEIGHT, DEFAULT_VIEWPORT_WIDTH};
use super::media_query::{ensure_mql_store, window_match_media};

/// Register `matchMedia`, `getComputedStyle`, viewport metrics, and `screen` on `window`.
pub(crate) fn install_window_extras(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    ensure_mql_store(vm);
    define_method(vm, window, "matchMedia", Box::new(window_match_media))?;
    define_method(
        vm,
        window,
        "getComputedStyle",
        Box::new(window_get_computed_style),
    )?;
    vm.register_host_fn(
        "matchMedia",
        Box::new(|vm, args| window_match_media(vm, js_undef(), args)),
    )?;
    vm.register_host_fn(
        "getComputedStyle",
        Box::new(|vm, args| window_get_computed_style(vm, js_undef(), args)),
    )?;
    for name in ["scrollTo", "scrollBy", "scroll"] {
        if get_prop(vm, window, name).is_ok_and(|v| v.is_undefined()) {
            define_method(vm, window, name, Box::new(console_noop))?;
        }
        if vm.get_global(name).is_none_or(|v| v.is_undefined()) {
            vm.register_host_fn(name, Box::new(|_vm, _args| Ok(js_undef())))?;
        }
    }

    let w = js_num(DEFAULT_VIEWPORT_WIDTH);
    let h = js_num(DEFAULT_VIEWPORT_HEIGHT);
    let dpr = js_num(1.0);
    for (name, val) in [
        ("innerWidth", w),
        ("innerHeight", h),
        ("outerWidth", w),
        ("outerHeight", h),
        ("devicePixelRatio", dpr),
    ] {
        if get_prop(vm, window, name).is_ok_and(|v| v.is_undefined()) {
            set_prop(vm, window, name, val)?;
        }
    }

    if get_prop(vm, window, "screen").is_ok_and(|v| v.is_undefined()) {
        let screen = alloc_object(vm)?;
        define_readonly_prop(vm, screen, "width", w)?;
        define_readonly_prop(vm, screen, "height", h)?;
        define_readonly_prop(vm, screen, "availWidth", w)?;
        define_readonly_prop(vm, screen, "availHeight", h)?;
        define_readonly_prop(vm, screen, "colorDepth", js_num(24.0))?;
        define_readonly_prop(vm, screen, "pixelDepth", js_num(24.0))?;
        set_prop(vm, window, "screen", JsValue::from_handle(screen))?;
    }
    Ok(())
}

/// Attach `error`, `warn`, `info`, `debug`, and `assert` onto `console_obj`.
pub(crate) fn install_console_extras(vm: &mut Vm, console_obj: Handle) -> EcmaResult<()> {
    define_method(vm, console_obj, "error", Box::new(console_error))?;
    define_method(vm, console_obj, "warn", Box::new(console_warn))?;
    for name in ["info", "debug"] {
        define_method(vm, console_obj, name, Box::new(console_noop))?;
    }
    define_method(vm, console_obj, "assert", Box::new(console_assert))?;
    Ok(())
}

fn console_error(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    record_console_entry(vm, "error", args)
}

fn console_warn(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    record_console_entry(vm, "warn", args)
}

pub(crate) fn format_console_arg(vm: &mut Vm, val: JsValue) -> String {
    if let Some(h) = val.as_handle()
        && let Ok(msg) = crate::js::ecmar_rt::get_prop(vm, h, "message")
        && !msg.is_nullish()
    {
        let name = crate::js::ecmar_rt::get_prop(vm, h, "name")
            .ok()
            .filter(|v| !v.is_nullish())
            .map_or_else(|| "Error".to_owned(), |v| vm.format_value(v));
        let stack = crate::js::ecmar_rt::get_prop(vm, h, "stack")
            .ok()
            .filter(|v| !v.is_nullish())
            .map(|v| vm.format_value(v));
        let mut out = format!("{name}: {}", vm.format_value(msg));
        if let Some(st) = stack {
            out.push_str(" | ");
            out.push_str(&st);
        }
        return out;
    }
    vm.format_value(val)
}

fn record_console_entry(vm: &mut Vm, level: &str, args: &[JsValue]) -> EcmaResult<JsValue> {
    let max_string_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let mut parts = Vec::with_capacity(args.len());
    let mut total_bytes = level.len().saturating_add(3);
    for arg in args {
        let part = format_console_arg(vm, *arg);
        total_bytes = total_bytes.saturating_add(part.len()).saturating_add(1);
        if total_bytes > max_string_bytes {
            break;
        }
        parts.push(part);
    }
    let line = format!("[{level}] {}", parts.join(" "));
    if std::env::var_os("AXP_TRACE_CONSOLE").is_some() {
        eprintln!("[AXP_CONSOLE] {line}");
    }
    with_bridge(vm, |state| {
        if state.console_logs.len() < state.limits.max_console_logs {
            state.console_logs.push(line);
        }
    })?;
    Ok(js_undef())
}

fn console_noop(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_undef())
}

fn console_assert(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_undef())
}

/// Property getter for `document.documentElement`.
pub(crate) fn document_get_document_element(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let handle = with_doc_dom(vm, doc_id, |state| {
        let doc_slot = state.dom.document_slot();
        let doc = state.dom.get(doc_slot)?;
        for &child in &doc.children {
            let node = state.dom.get(child)?;
            if node.tag().is_some_and(|t| t.eq_ignore_ascii_case("html")) {
                return Some(ElementHandle {
                    slot: node.slot_index,
                    generation: node.generation,
                    doc_id,
                });
            }
        }
        doc.children.iter().find_map(|&child| {
            let node = state.dom.get(child)?;
            matches!(node.kind, NodeKind::Element { .. }).then_some(ElementHandle {
                slot: node.slot_index,
                generation: node.generation,
                doc_id,
            })
        })
    })?;
    match handle {
        Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
        None => Ok(js_null()),
    }
}

/// Implementation of `document.createElementNS(namespace, qualifiedName)`.
pub(crate) fn document_create_element_ns(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let raw_tag = arg_str(vm, args, 1);
    check_string_limit(&raw_tag, max_bytes, "tagName")?;
    let local_name = raw_tag
        .split_once(':')
        .map_or(raw_tag.as_str(), |(_, local)| local);
    let handle = with_doc_dom(vm, doc_id, |state| {
        let slot = state.dom.alloc_slot(
            NodeKind::Element {
                tag: local_name.to_ascii_lowercase(),
            },
            Vec::new(),
        );
        let generation = state.dom.get(slot).map_or(0, |n| n.generation);
        state.dom_mutated = true;
        ElementHandle {
            slot,
            generation,
            doc_id,
        }
    })?;
    Ok(JsValue::from_handle(make_element_object(handle, vm)?))
}

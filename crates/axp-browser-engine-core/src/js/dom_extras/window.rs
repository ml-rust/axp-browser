//! Window and Document extras (`matchMedia`, `getComputedStyle`, viewport metrics,
//! `screen`, `console` methods, `documentElement`, and `createElementNS`).

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::dom::NodeKind;
use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{
    alloc_object, arg, arg_str, define_method, define_readonly_prop, get_prop, js_bool, js_null,
    js_num, js_str, js_undef, set_prop,
};
use crate::js::element::{ElementHandle, make_element_object, read_handle_from_value};
use crate::js::iframe::{read_doc_id, with_doc_dom};

use super::style::build_element_style_proxy;

pub(super) const DEFAULT_VIEWPORT_WIDTH: f64 = 1280.0;
pub(super) const DEFAULT_VIEWPORT_HEIGHT: f64 = 720.0;

/// Register `matchMedia`, `getComputedStyle`, viewport metrics, and `screen` on `window`.
pub(crate) fn install_window_extras(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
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
    for name in ["error", "warn", "info", "debug"] {
        define_method(vm, console_obj, name, Box::new(console_noop))?;
    }
    define_method(vm, console_obj, "assert", Box::new(console_assert))?;
    Ok(())
}

fn console_noop(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_undef())
}

fn console_assert(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_undef())
}

/// Evaluate a minimal CSS media query against the default desktop viewport.
fn eval_media_query(query: &str, width: f64, height: f64) -> bool {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() || q == "all" || q == "screen" {
        return true;
    }
    let parts: Vec<&str> = q.split(" and ").map(str::trim).collect();
    for part in parts {
        let inner = part.trim_start_matches('(').trim_end_matches(')').trim();
        let Some((feature, raw_val)) = inner.split_once(':') else {
            continue;
        };
        let feature = feature.trim();
        let val = raw_val.trim();
        let matched = match feature {
            "orientation" => {
                if val == "landscape" {
                    width >= height
                } else if val == "portrait" {
                    height > width
                } else {
                    false
                }
            }
            "max-width" | "max-device-width" => parse_px(val).is_some_and(|limit| width <= limit),
            "min-width" | "min-device-width" => parse_px(val).is_some_and(|limit| width >= limit),
            "max-height" | "max-device-height" => {
                parse_px(val).is_some_and(|limit| height <= limit)
            }
            "min-height" | "min-device-height" => {
                parse_px(val).is_some_and(|limit| height >= limit)
            }
            "prefers-reduced-motion" => val == "no-preference",
            "prefers-color-scheme" => val == "light",
            _ => false,
        };
        if !matched {
            return false;
        }
    }
    true
}

fn parse_px(raw: &str) -> Option<f64> {
    let trimmed = raw.trim().trim_end_matches("px").trim();
    trimmed.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn noop_listener(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_undef())
}

fn window_match_media(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let media = arg_str(vm, args, 0);
    let matches = eval_media_query(&media, DEFAULT_VIEWPORT_WIDTH, DEFAULT_VIEWPORT_HEIGHT);
    let media_val = js_str(vm, &media)?;
    let mql = alloc_object(vm)?;
    define_readonly_prop(vm, mql, "media", media_val)?;
    define_readonly_prop(vm, mql, "matches", js_bool(matches))?;
    define_readonly_prop(vm, mql, "onchange", js_null())?;
    define_method(vm, mql, "addListener", Box::new(noop_listener))?;
    define_method(vm, mql, "removeListener", Box::new(noop_listener))?;
    define_method(vm, mql, "addEventListener", Box::new(noop_listener))?;
    define_method(vm, mql, "removeEventListener", Box::new(noop_listener))?;
    Ok(JsValue::from_handle(mql))
}

fn window_get_computed_style(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let style_obj = match read_handle_from_value(vm, target) {
        Some(h) => build_element_style_proxy(vm, h)?,
        None => {
            let empty = alloc_object(vm)?;
            define_readonly_prop(vm, empty, "length", js_num(0.0))?;
            define_method(
                vm,
                empty,
                "getPropertyValue",
                Box::new(empty_get_property_value),
            )?;
            define_method(vm, empty, "item", Box::new(empty_item))?;
            empty
        }
    };
    Ok(JsValue::from_handle(style_obj))
}

fn empty_get_property_value(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    js_str(vm, "")
}

fn empty_item(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    js_str(vm, "")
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

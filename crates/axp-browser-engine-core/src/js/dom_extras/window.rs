//! Window and Document extras (`matchMedia`, `getComputedStyle`, viewport metrics,
//! `screen`, `console` methods, `documentElement`, and `createElementNS`).

use boa_engine::object::ObjectInitializer;
use boa_engine::property::Attribute;
use boa_engine::{
    Context, JsArgs, JsObject, JsResult, JsString, JsValue, NativeFunction, js_string,
};

use crate::dom::NodeKind;
use crate::js::dom_bridge::{check_string_limit, make_accessor_fn, with_bridge};
use crate::js::element::{ElementHandle, make_element_object, read_handle_from_value};
use crate::js::iframe::{read_doc_id, with_doc_dom};

use super::style::build_element_style_proxy;

pub(super) const DEFAULT_VIEWPORT_WIDTH: f64 = 1280.0;
pub(super) const DEFAULT_VIEWPORT_HEIGHT: f64 = 720.0;

/// Register `matchMedia`, `getComputedStyle`, viewport metrics, and `screen` on `window`.
pub(crate) fn install_window_extras(context: &mut Context, window_obj: &JsObject) -> JsResult<()> {
    let match_media = make_accessor_fn(context, "matchMedia", 1, window_match_media);
    let computed_style =
        make_accessor_fn(context, "getComputedStyle", 2, window_get_computed_style);
    window_obj.set(js_string!("matchMedia"), match_media, false, context)?;
    window_obj.set(
        js_string!("getComputedStyle"),
        computed_style,
        false,
        context,
    )?;

    let w = JsValue::from(DEFAULT_VIEWPORT_WIDTH);
    let h = JsValue::from(DEFAULT_VIEWPORT_HEIGHT);
    let dpr = JsValue::from(1.0_f64);
    for (name, val) in [
        ("innerWidth", w.clone()),
        ("innerHeight", h.clone()),
        ("outerWidth", w.clone()),
        ("outerHeight", h.clone()),
        ("devicePixelRatio", dpr),
    ] {
        let key = JsString::from(name);
        if window_obj
            .get(key.clone(), context)
            .is_ok_and(|v| v.is_undefined())
        {
            window_obj.set(key, val, false, context)?;
        }
    }

    let screen_key = js_string!("screen");
    if window_obj
        .get(screen_key.clone(), context)
        .is_ok_and(|v| v.is_undefined())
    {
        let screen = ObjectInitializer::new(context)
            .property(js_string!("width"), w.clone(), Attribute::all())
            .property(js_string!("height"), h.clone(), Attribute::all())
            .property(js_string!("availWidth"), w, Attribute::all())
            .property(js_string!("availHeight"), h, Attribute::all())
            .property(js_string!("colorDepth"), 24, Attribute::all())
            .property(js_string!("pixelDepth"), 24, Attribute::all())
            .build();
        window_obj.set(screen_key, screen, false, context)?;
    }
    Ok(())
}

/// Attach `error`, `warn`, `info`, `debug`, and `assert` onto `console_obj`.
pub(crate) fn install_console_extras(
    context: &mut Context,
    console_obj: &JsObject,
) -> JsResult<()> {
    for (name, func) in [
        (
            "error",
            console_noop as fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>,
        ),
        ("warn", console_noop),
        ("info", console_noop),
        ("debug", console_noop),
        ("assert", console_assert),
    ] {
        let f = make_accessor_fn(context, name, 0, func);
        console_obj.set(JsString::from(name), f, false, context)?;
    }
    Ok(())
}

fn console_noop(_this: &JsValue, _args: &[JsValue], _context: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::undefined())
}

fn console_assert(_this: &JsValue, _args: &[JsValue], _context: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::undefined())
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

fn noop_listener(_this: &JsValue, _args: &[JsValue], _context: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::undefined())
}

fn window_match_media(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let media = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    let matches = eval_media_query(&media, DEFAULT_VIEWPORT_WIDTH, DEFAULT_VIEWPORT_HEIGHT);
    let mql = ObjectInitializer::new(context)
        .property(js_string!("media"), JsString::from(media), Attribute::all())
        .property(js_string!("matches"), matches, Attribute::all())
        .property(js_string!("onchange"), JsValue::null(), Attribute::all())
        .function(
            NativeFunction::from_fn_ptr(noop_listener),
            js_string!("addListener"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(noop_listener),
            js_string!("removeListener"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(noop_listener),
            js_string!("addEventListener"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(noop_listener),
            js_string!("removeEventListener"),
            2,
        )
        .build();
    Ok(mql.into())
}

fn window_get_computed_style(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let target = args.get_or_undefined(0);
    let handle = read_handle_from_value(target);
    let style_obj = match handle {
        Some(h) => build_element_style_proxy(h, context),
        None => ObjectInitializer::new(context)
            .property(js_string!("length"), 0, Attribute::all())
            .function(
                NativeFunction::from_fn_ptr(empty_get_property_value),
                js_string!("getPropertyValue"),
                1,
            )
            .function(
                NativeFunction::from_fn_ptr(empty_item),
                js_string!("item"),
                1,
            )
            .build(),
    };
    Ok(style_obj.into())
}

fn empty_get_property_value(
    _this: &JsValue,
    _args: &[JsValue],
    _context: &mut Context,
) -> JsResult<JsValue> {
    Ok(JsString::from("").into())
}

fn empty_item(_this: &JsValue, _args: &[JsValue], _context: &mut Context) -> JsResult<JsValue> {
    Ok(JsString::from("").into())
}

/// Property getter for `document.documentElement`.
pub(crate) fn document_get_document_element(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let doc_id = read_doc_id(this);
    let handle = with_doc_dom(context, doc_id, |state| {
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
    Ok(match handle {
        Some(h) => make_element_object(h, context).into(),
        None => JsValue::null(),
    })
}

/// Implementation of `document.createElementNS(namespace, qualifiedName)`.
pub(crate) fn document_create_element_ns(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let doc_id = read_doc_id(this);
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    let raw_tag = args
        .get_or_undefined(1)
        .to_string(context)?
        .to_std_string_escaped();
    check_string_limit(&raw_tag, max_bytes, "tagName")?;
    let local_name = raw_tag
        .split_once(':')
        .map_or(raw_tag.as_str(), |(_, local)| local);
    let handle = with_doc_dom(context, doc_id, |state| {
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
    Ok(make_element_object(handle, context).into())
}

//! Live `CSSStyleDeclaration` proxy backed by an element's inline `style` attribute.

use boa_engine::object::ObjectInitializer;
use boa_engine::object::builtins::JsProxy;
use boa_engine::property::Attribute;
use boa_engine::{
    Context, JsArgs, JsObject, JsResult, JsString, JsValue, NativeFunction, js_string,
};

use crate::js::element::{ElementHandle, read_handle_from_value, require_live_handle};
use crate::js::iframe::with_doc_dom;

/// Property getter for `el.style`.
pub(crate) fn element_get_style(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    Ok(build_element_style_proxy(handle, context).into())
}

pub(super) fn build_element_style_proxy(handle: ElementHandle, context: &mut Context) -> JsObject {
    let target = ObjectInitializer::with_native_data(handle, context)
        .property(js_string!("length"), 0, Attribute::all())
        .function(
            NativeFunction::from_fn_ptr(style_get_property_value),
            js_string!("getPropertyValue"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(style_set_property),
            js_string!("setProperty"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(style_remove_property),
            js_string!("removeProperty"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(style_item),
            js_string!("item"),
            1,
        )
        .build();

    let proxy = JsProxy::builder(target)
        .get(style_proxy_get)
        .set(style_proxy_set)
        .build(context);
    JsObject::from(proxy)
}

fn style_proxy_get(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let target = args.get_or_undefined(0);
    let prop = args.get_or_undefined(1);
    let Some(target_obj) = target.as_object() else {
        return Ok(JsValue::undefined());
    };
    let prop_str = prop.to_string(context)?.to_std_string_escaped();
    if matches!(
        prop_str.as_str(),
        "getPropertyValue" | "setProperty" | "removeProperty" | "item" | "length"
    ) {
        return target_obj.get(JsString::from(prop_str), context);
    }
    let Some(handle) = read_handle_from_value(target) else {
        return Ok(JsValue::undefined());
    };
    if prop_str == "cssText" {
        let css = read_style_attr(&handle, context);
        return Ok(JsString::from(css).into());
    }
    let kebab = camel_to_kebab(&prop_str);
    let val = get_style_prop(&handle, &kebab, context);
    let val = if val.is_empty() && kebab.starts_with("padding") {
        "0px".to_owned()
    } else {
        val
    };
    Ok(JsString::from(val).into())
}

fn style_proxy_set(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let target = args.get_or_undefined(0);
    let prop = args.get_or_undefined(1);
    let val = args.get_or_undefined(2);
    let Some(handle) = read_handle_from_value(target) else {
        return Ok(JsValue::from(false));
    };
    let prop_str = prop.to_string(context)?.to_std_string_escaped();
    let val_str = val.to_string(context)?.to_std_string_escaped();
    if prop_str == "cssText" {
        write_style_attr(&handle, val_str, context);
        return Ok(JsValue::from(true));
    }
    let kebab = camel_to_kebab(&prop_str);
    set_style_prop(&handle, &kebab, &val_str, context);
    Ok(JsValue::from(true))
}

fn style_get_property_value(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let Some(handle) = read_handle_from_value(this) else {
        return Ok(JsString::from("").into());
    };
    let name = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    Ok(JsString::from(get_style_prop(&handle, &name, context)).into())
}

fn style_set_property(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let Some(handle) = read_handle_from_value(this) else {
        return Ok(JsValue::undefined());
    };
    let name = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    let value = args
        .get_or_undefined(1)
        .to_string(context)?
        .to_std_string_escaped();
    set_style_prop(&handle, &name, &value, context);
    Ok(JsValue::undefined())
}

fn style_remove_property(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let Some(handle) = read_handle_from_value(this) else {
        return Ok(JsString::from("").into());
    };
    let name = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    let old = get_style_prop(&handle, &name, context);
    set_style_prop(&handle, &name, "", context);
    Ok(JsString::from(old).into())
}

fn style_item(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let Some(handle) = read_handle_from_value(this) else {
        return Ok(JsString::from("").into());
    };
    let index = args.get_or_undefined(0).to_u32(context).unwrap_or(u32::MAX) as usize;
    let css = read_style_attr(&handle, context);
    let key = parse_declarations(&css)
        .into_iter()
        .nth(index)
        .map(|(k, _)| k)
        .unwrap_or_default();
    Ok(JsString::from(key).into())
}

fn read_style_attr(handle: &ElementHandle, context: &Context) -> String {
    with_doc_dom(context, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|n| n.attr("style"))
            .unwrap_or("")
            .to_owned()
    })
    .unwrap_or_default()
}

fn write_style_attr(handle: &ElementHandle, css: String, context: &Context) {
    let _ = with_doc_dom(context, handle.doc_id, |state| {
        if let Some(node) = state.dom.get_mut(handle.slot)
            && node.generation == handle.generation
        {
            node.set_attr("style", css);
            state.dom_mutated = true;
        }
    });
}

fn parse_declarations(css: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for part in css.split(';') {
        let trimmed = part.trim();
        let Some((k, v)) = trimmed.split_once(':') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim().to_owned();
        if !key.is_empty() && !val.is_empty() {
            out.push((key, val));
        }
    }
    out
}

fn get_style_prop(handle: &ElementHandle, name: &str, context: &Context) -> String {
    let key = name.trim().to_ascii_lowercase();
    let css = read_style_attr(handle, context);
    parse_declarations(&css)
        .into_iter()
        .rev()
        .find(|(k, _)| k == &key)
        .map(|(_, v)| v)
        .unwrap_or_default()
}

fn set_style_prop(handle: &ElementHandle, name: &str, value: &str, context: &Context) {
    let key = name.trim().to_ascii_lowercase();
    let css = read_style_attr(handle, context);
    let mut decls: Vec<(String, String)> = parse_declarations(&css)
        .into_iter()
        .filter(|(k, _)| k != &key)
        .collect();
    if !value.trim().is_empty() {
        decls.push((key, value.trim().to_owned()));
    }
    let next = decls
        .into_iter()
        .map(|(k, v)| format!("{k}: {v}"))
        .collect::<Vec<_>>()
        .join("; ");
    write_style_attr(handle, next, context);
}

fn camel_to_kebab(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for ch in name.chars() {
        if ch.is_ascii_uppercase() {
            out.push('-');
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

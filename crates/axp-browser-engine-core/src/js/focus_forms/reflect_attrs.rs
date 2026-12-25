//! Reflected HTML URL, boolean, enumerated, numeric, and `DOMTokenList` attributes.

use std::collections::{HashMap, HashSet};

use ecmar::{EcmaResult, Handle, JsValue, Vm};
use url::Url;

use crate::dom::NodeKind;
use crate::js::class_list::element_get_token_list;
use crate::js::dom_bridge::{DomBridgeState, check_string_limit, with_bridge};
use crate::js::ecmar_rt::{
    arg, arg_bool, arg_str, define_accessor, define_stateless_accessor, get_vm_data_mut, js_bool,
    js_null, js_num, js_str, js_undef, set_vm_data,
};
use crate::js::element::{ElementHandle, require_live_handle};
use crate::js::iframe::with_doc_dom;

type ElementKey = (Option<u32>, u32, u32);

/// Per-VM dirty reflection state for properties that diverge from content attributes.
#[derive(Default)]
struct ReflectState {
    dirty_checked: HashMap<ElementKey, bool>,
    dirty_selected: HashMap<ElementKey, bool>,
    script_async_forced: HashSet<ElementKey>,
}

fn key_of(h: &ElementHandle) -> ElementKey {
    (h.doc_id, h.slot, h.generation)
}

/// Record that a `<script>` was created dynamically (`script.async` defaults to `true`).
pub(crate) fn mark_script_force_async(vm: &mut Vm, handle: &ElementHandle) {
    if let Some(st) = get_vm_data_mut::<ReflectState>(vm) {
        st.script_async_forced.insert(key_of(handle));
    }
}

/// Resolve an HTML URL content attribute against the document base URL.
///
/// Missing attributes return the document base URL only when `missing_resolves_to_base`
/// is `true` (e.g. `base.href`, `form.action`, `button.formAction`, `input.formAction`).
/// Empty attribute values (`""`) resolve against the document base URL.
#[must_use]
pub(crate) fn resolve_url_attr(
    state: &DomBridgeState,
    handle: &ElementHandle,
    attr: &str,
    missing_resolves_to_base: bool,
) -> String {
    let raw = state
        .dom
        .get_checked(handle.slot, handle.generation)
        .and_then(|node| node.attr(attr));
    let base = state.document_base_url_for(handle.doc_id);
    let Some(raw) = raw else {
        if !missing_resolves_to_base {
            return String::new();
        }
        return base
            .and_then(|b| {
                Url::parse(b)
                    .ok()
                    .map(|u| u.to_string())
                    .or_else(|| Some(b.to_owned()))
            })
            .unwrap_or_default();
    };
    let trimmed = raw.trim();
    if let Ok(parsed) = Url::parse(trimmed) {
        return parsed.to_string();
    }
    if let Some(base_str) = base
        && let Ok(base_url) = Url::parse(base_str)
        && let Ok(resolved) = base_url.join(trimmed)
    {
        return resolved.to_string();
    }
    raw.to_owned()
}

/// Install reflected URL, boolean, enumerated, numeric, and `DOMTokenList` accessors.
pub(crate) fn install_reflected_attrs(vm: &mut Vm, el_proto: Handle) -> EcmaResult<()> {
    set_vm_data(vm, ReflectState::default());
    install_url_attrs(vm, el_proto)?;
    install_bool_attrs(vm, el_proto)?;
    install_enum_attrs(vm, el_proto)?;
    install_numeric_attrs(vm, el_proto)?;
    define_stateless_accessor(vm, el_proto, "rel", Some(el_get_rel), Some(el_set_rel))?;
    define_stateless_accessor(vm, el_proto, "relList", Some(el_get_rel_list), None)?;
    define_stateless_accessor(vm, el_proto, "sandbox", Some(el_get_sandbox), None)?;
    for (prop, attr) in [("lang", "lang"), ("accessKey", "accesskey")] {
        define_accessor(
            vm,
            el_proto,
            prop,
            Some(Box::new(move |vm, this, _| {
                get_plain_string_attr(vm, this, attr)
            })),
            Some(Box::new(move |vm, this, args| {
                set_string_attr(vm, this, args, attr)
            })),
        )?;
    }
    Ok(())
}

fn install_url_attrs(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    for (prop, attr, missing_base) in [
        ("action", "action", true),
        ("formAction", "formaction", true),
        ("poster", "poster", false),
        ("cite", "cite", false),
    ] {
        define_accessor(
            vm,
            proto,
            prop,
            Some(Box::new(move |vm, this, _| {
                get_url_attr(vm, this, attr, missing_base)
            })),
            Some(Box::new(move |vm, this, args| {
                set_string_attr(vm, this, args, attr)
            })),
        )?;
    }
    define_stateless_accessor(
        vm,
        proto,
        "data",
        Some(el_get_data_or_node_value),
        Some(el_set_data_or_node_value),
    )?;
    Ok(())
}

fn get_url_attr(
    vm: &mut Vm,
    this: JsValue,
    attr: &str,
    missing_resolves_to_base: bool,
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let out = with_doc_dom(vm, handle.doc_id, |state| {
        resolve_url_attr(state, &handle, attr, missing_resolves_to_base)
    })?;
    js_str(vm, &out)
}

fn set_string_attr(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
    attr: &str,
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let value = crate::js::ecmar_rt::to_dom_string(vm, arg(args, 0))?;
    check_string_limit(&value, max_bytes, attr)?;
    with_doc_dom(vm, handle.doc_id, |state| {
        if let Some(node) = state.dom.get_mut(handle.slot)
            && node.generation == handle.generation
        {
            node.set_attr(attr, value);
            state.dom.bump_mutation_epoch();
            state.dom_mutated = true;
        }
    })?;
    Ok(js_undef())
}

fn is_object_el(state: &DomBridgeState, handle: &ElementHandle) -> bool {
    state
        .dom
        .get_checked(handle.slot, handle.generation)
        .and_then(|n| n.tag())
        .is_some_and(|t| t.eq_ignore_ascii_case("object"))
}

fn el_get_data_or_node_value(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let val = with_doc_dom(vm, handle.doc_id, |state| {
        if is_object_el(state, &handle) {
            return Some(resolve_url_attr(state, &handle, "data", false));
        }
        let node = state.dom.get_checked(handle.slot, handle.generation)?;
        match &node.kind {
            NodeKind::Text(s)
            | NodeKind::CDataSection(s)
            | NodeKind::Comment(s)
            | NodeKind::ProcessingInstruction { data: s, .. } => Some(s.clone()),
            _ => None,
        }
    })?;
    match val {
        Some(s) => js_str(vm, &s),
        None => Ok(js_null()),
    }
}

fn el_set_data_or_node_value(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let val = arg_str(vm, args, 0);
    check_string_limit(&val, max_bytes, "data")?;
    with_doc_dom(vm, handle.doc_id, |state| {
        if is_object_el(state, &handle) {
            if let Some(node) = state.dom.get_mut(handle.slot)
                && node.generation == handle.generation
            {
                node.set_attr("data", val);
                state.dom.bump_mutation_epoch();
                state.dom_mutated = true;
            }
            return;
        }
        if let Some(node) = state.dom.get_mut(handle.slot)
            && node.generation == handle.generation
        {
            match &mut node.kind {
                NodeKind::Text(s)
                | NodeKind::CDataSection(s)
                | NodeKind::Comment(s)
                | NodeKind::ProcessingInstruction { data: s, .. } => {
                    *s = val;
                    state.dom_mutated = true;
                }
                _ => {}
            }
        }
    })?;
    Ok(js_undef())
}

fn install_bool_attrs(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    for (prop, attr) in [
        ("readOnly", "readonly"),
        ("required", "required"),
        ("multiple", "multiple"),
        ("open", "open"),
        ("autofocus", "autofocus"),
        ("autoplay", "autoplay"),
        ("controls", "controls"),
        ("loop", "loop"),
        ("noValidate", "novalidate"),
        ("formNoValidate", "formnovalidate"),
        ("defer", "defer"),
        ("noModule", "nomodule"),
        ("reversed", "reversed"),
        ("isMap", "ismap"),
        ("inert", "inert"),
        ("allowFullscreen", "allowfullscreen"),
        ("defaultChecked", "checked"),
        ("defaultSelected", "selected"),
        ("defaultMuted", "muted"),
    ] {
        define_accessor(
            vm,
            proto,
            prop,
            Some(Box::new(move |vm, this, _| {
                get_bool_attr_any(vm, this, attr)
            })),
            Some(Box::new(move |vm, this, args| {
                set_bool_attr_any(vm, this, args, attr)
            })),
        )?;
    }
    define_stateless_accessor(
        vm,
        proto,
        "checked",
        Some(el_get_dirty_checked),
        Some(el_set_dirty_checked),
    )?;
    define_stateless_accessor(
        vm,
        proto,
        "selected",
        Some(el_get_dirty_selected),
        Some(el_set_dirty_selected),
    )?;
    define_stateless_accessor(
        vm,
        proto,
        "async",
        Some(el_get_script_async),
        Some(el_set_script_async),
    )?;
    Ok(())
}

fn get_bool_attr_any(vm: &mut Vm, this: JsValue, attr: &str) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let on = with_doc_dom(vm, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .is_some_and(|n| n.attr(attr).is_some())
    })?;
    Ok(js_bool(on))
}

fn set_bool_attr_any(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
    attr: &str,
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let on = arg_bool(vm, args, 0);
    with_doc_dom(vm, handle.doc_id, |state| {
        if let Some(node) = state.dom.get_mut(handle.slot)
            && node.generation == handle.generation
        {
            if on {
                node.set_attr(attr, String::new());
            } else {
                let _ = node.remove_attr(attr);
            }
            state.dom.bump_mutation_epoch();
            state.dom_mutated = true;
        }
    })?;
    Ok(js_undef())
}

fn el_get_dirty_checked(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let key = key_of(&handle);
    if let Some(&val) =
        crate::js::ecmar_rt::get_vm_data::<ReflectState>(vm).and_then(|s| s.dirty_checked.get(&key))
    {
        return Ok(js_bool(val));
    }
    get_bool_attr_any(vm, this, "checked")
}

fn el_set_dirty_checked(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let val = arg_bool(vm, args, 0);
    if let Some(st) = get_vm_data_mut::<ReflectState>(vm) {
        st.dirty_checked.insert(key_of(&handle), val);
    }
    Ok(js_undef())
}

fn el_get_dirty_selected(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let key = key_of(&handle);
    if let Some(&val) = crate::js::ecmar_rt::get_vm_data::<ReflectState>(vm)
        .and_then(|s| s.dirty_selected.get(&key))
    {
        return Ok(js_bool(val));
    }
    get_bool_attr_any(vm, this, "selected")
}

fn el_set_dirty_selected(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let val = arg_bool(vm, args, 0);
    if let Some(st) = get_vm_data_mut::<ReflectState>(vm) {
        st.dirty_selected.insert(key_of(&handle), val);
    }
    Ok(js_undef())
}

fn el_get_script_async(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let forced = crate::js::ecmar_rt::get_vm_data::<ReflectState>(vm)
        .is_some_and(|s| s.script_async_forced.contains(&key_of(&handle)));
    if forced {
        return Ok(js_bool(true));
    }
    get_bool_attr_any(vm, this, "async")
}

fn el_set_script_async(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let on = arg_bool(vm, args, 0);
    if let Some(st) = get_vm_data_mut::<ReflectState>(vm) {
        st.script_async_forced.remove(&key_of(&handle));
    }
    set_bool_attr_any(vm, this, &[JsValue::from_bool(on)], "async")
}

fn install_enum_attrs(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    for (prop, attr, norm) in [
        (
            "method",
            "method",
            norm_form_method as fn(Option<&str>) -> &'static str,
        ),
        ("formMethod", "formmethod", norm_form_method_btn),
        ("enctype", "enctype", norm_enctype),
        ("loading", "loading", norm_loading),
        ("decoding", "decoding", norm_decoding),
        ("dir", "dir", norm_dir),
        ("autocapitalize", "autocapitalize", norm_autocapitalize),
    ] {
        define_accessor(
            vm,
            proto,
            prop,
            Some(Box::new(move |vm, this, _| {
                get_enum_attr(vm, this, attr, norm)
            })),
            Some(Box::new(move |vm, this, args| {
                set_string_attr(vm, this, args, attr)
            })),
        )?;
    }
    define_stateless_accessor(
        vm,
        proto,
        "crossOrigin",
        Some(el_get_cross_origin),
        Some(el_set_cross_origin),
    )?;
    Ok(())
}

fn get_enum_attr(
    vm: &mut Vm,
    this: JsValue,
    attr: &str,
    norm: fn(Option<&str>) -> &'static str,
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let val = with_doc_dom(vm, handle.doc_id, |state| {
        let raw = state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|n| n.attr(attr));
        norm(raw)
    })?;
    js_str(vm, val)
}

fn norm_form_method(raw: Option<&str>) -> &'static str {
    let Some(v) = raw else {
        return "get";
    };
    match v.to_ascii_lowercase().as_str() {
        "post" => "post",
        "dialog" => "dialog",
        _ => "get",
    }
}

fn norm_form_method_btn(raw: Option<&str>) -> &'static str {
    let Some(v) = raw else {
        return "";
    };
    match v.to_ascii_lowercase().as_str() {
        "post" => "post",
        "dialog" => "dialog",
        _ => "get",
    }
}

fn norm_enctype(raw: Option<&str>) -> &'static str {
    let Some(v) = raw else {
        return "application/x-www-form-urlencoded";
    };
    match v.to_ascii_lowercase().as_str() {
        "multipart/form-data" => "multipart/form-data",
        "text/plain" => "text/plain",
        _ => "application/x-www-form-urlencoded",
    }
}

fn norm_loading(raw: Option<&str>) -> &'static str {
    let Some(v) = raw else {
        return "auto";
    };
    match v.to_ascii_lowercase().as_str() {
        "lazy" => "lazy",
        "eager" => "eager",
        _ => "auto",
    }
}

fn norm_decoding(raw: Option<&str>) -> &'static str {
    let Some(v) = raw else {
        return "auto";
    };
    match v.to_ascii_lowercase().as_str() {
        "sync" => "sync",
        "async" => "async",
        _ => "auto",
    }
}

fn norm_dir(raw: Option<&str>) -> &'static str {
    let Some(v) = raw else {
        return "";
    };
    match v.to_ascii_lowercase().as_str() {
        "ltr" => "ltr",
        "rtl" => "rtl",
        "auto" => "auto",
        _ => "",
    }
}

fn norm_autocapitalize(raw: Option<&str>) -> &'static str {
    let Some(v) = raw else {
        return "";
    };
    if v.is_empty() {
        return "";
    }
    match v.to_ascii_lowercase().as_str() {
        "none" | "off" => "none",
        "sentences" | "on" => "sentences",
        "words" => "words",
        "characters" => "characters",
        _ => "sentences",
    }
}

fn el_get_cross_origin(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let val = with_doc_dom(vm, handle.doc_id, |state| {
        let raw = state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|n| n.attr("crossorigin"))?;
        if raw.eq_ignore_ascii_case("use-credentials") {
            Some("use-credentials")
        } else {
            Some("anonymous")
        }
    })?;
    match val {
        Some(s) => js_str(vm, s),
        None => Ok(js_null()),
    }
}

fn el_set_cross_origin(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let val = arg(args, 0);
    if val.is_null() || val.is_undefined() {
        let handle = require_live_handle(vm, this)?;
        with_doc_dom(vm, handle.doc_id, |state| {
            if let Some(node) = state.dom.get_mut(handle.slot)
                && node.generation == handle.generation
            {
                let _ = node.remove_attr("crossorigin");
                state.dom.bump_mutation_epoch();
                state.dom_mutated = true;
            }
        })?;
        return Ok(js_undef());
    }
    set_string_attr(vm, this, args, "crossorigin")
}

fn install_numeric_attrs(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    define_stateless_accessor(
        vm,
        proto,
        "tabIndex",
        Some(el_get_tab_index),
        Some(|vm, this, args| set_signed_int_attr(vm, this, args, "tabindex")),
    )?;
    define_accessor(
        vm,
        proto,
        "rows",
        Some(Box::new(|vm, this, args| {
            let handle = require_live_handle(vm, this)?;
            let is_table = with_doc_dom(vm, handle.doc_id, |state| {
                state
                    .dom
                    .get_checked(handle.slot, handle.generation)
                    .is_some_and(|n| {
                        matches!(
                            &n.kind,
                            NodeKind::Element { tag }
                                if matches!(tag.as_str(), "table" | "thead" | "tbody" | "tfoot")
                        )
                    })
            })?;
            if is_table {
                return super::html_tables::table_get_rows(vm, this, args);
            }
            get_clamped_int_attr(vm, this, "rows", 2, 1, i64::MAX)
        })),
        Some(Box::new(|vm, this, args| {
            set_signed_int_attr(vm, this, args, "rows")
        })),
    )?;
    for (prop, attr, default, min, max) in [
        ("maxLength", "maxlength", -1i64, 0i64, i64::MAX),
        ("minLength", "minlength", -1, 0, i64::MAX),
        ("size", "size", 20, 1, i64::MAX),
        ("cols", "cols", 20, 1, i64::MAX),
        ("colSpan", "colspan", 1, 1, 1000),
        ("rowSpan", "rowspan", 1, 0, 65534),
        ("start", "start", 1, i64::MIN, i64::MAX),
    ] {
        define_accessor(
            vm,
            proto,
            prop,
            Some(Box::new(move |vm, this, _| {
                get_clamped_int_attr(vm, this, attr, default, min, max)
            })),
            Some(Box::new(move |vm, this, args| {
                set_signed_int_attr(vm, this, args, attr)
            })),
        )?;
    }
    Ok(())
}

fn parse_html_int(raw: &str) -> Option<i64> {
    let s = raw.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let (neg, rest) = if let Some(r) = s.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = s.strip_prefix('+') {
        (false, r)
    } else {
        (false, s)
    };
    let digits_end = rest
        .bytes()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(rest.len());
    if digits_end == 0 {
        return None;
    }
    let abs = rest[..digits_end].parse::<i64>().ok()?;
    Some(if neg { -abs } else { abs })
}

fn get_clamped_int_attr(
    vm: &mut Vm,
    this: JsValue,
    attr: &str,
    default: i64,
    min: i64,
    max: i64,
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let val = with_doc_dom(vm, handle.doc_id, |state| {
        let Some(raw) = state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|n| n.attr(attr))
        else {
            return default;
        };
        let Some(parsed) = parse_html_int(raw) else {
            return default;
        };
        if parsed < min {
            return default;
        }
        parsed.min(max)
    })?;
    Ok(js_num(val as f64))
}

fn set_signed_int_attr(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
    attr: &str,
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let num = vm.to_number(arg(args, 0));
    let n = if num.is_finite() {
        num.trunc() as i64
    } else {
        0
    };
    with_doc_dom(vm, handle.doc_id, |state| {
        if let Some(node) = state.dom.get_mut(handle.slot)
            && node.generation == handle.generation
        {
            node.set_attr(attr, n.to_string());
            state.dom.bump_mutation_epoch();
            state.dom_mutated = true;
        }
    })?;
    Ok(js_undef())
}

fn el_get_tab_index(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let val = with_doc_dom(vm, handle.doc_id, |state| {
        let Some(node) = state.dom.get_checked(handle.slot, handle.generation) else {
            return -1i64;
        };
        if let Some(raw) = node.attr("tabindex")
            && let Some(parsed) = parse_html_int(raw)
        {
            return parsed;
        }
        let default_focusable = node.tag().is_some_and(|t| {
            matches!(
                t.to_ascii_lowercase().as_str(),
                "a" | "area" | "button" | "input" | "select" | "textarea" | "iframe"
            )
        });
        if default_focusable { 0 } else { -1 }
    })?;
    Ok(js_num(val as f64))
}

fn get_plain_string_attr(vm: &mut Vm, this: JsValue, attr: &str) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let out = with_doc_dom(vm, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|n| n.attr(attr))
            .unwrap_or("")
            .to_owned()
    })?;
    js_str(vm, &out)
}

fn el_get_rel(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    get_plain_string_attr(vm, this, "rel")
}

fn el_set_rel(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    set_string_attr(vm, this, args, "rel")
}

fn el_get_rel_list(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    element_get_token_list(vm, this, "rel")
}

fn el_get_sandbox(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    element_get_token_list(vm, this, "sandbox")
}

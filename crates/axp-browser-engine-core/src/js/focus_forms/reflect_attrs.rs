//! Reflected HTML attributes wired from the declarative `REFLECT_TABLE` plus stateful/dual-role accessors.

use std::collections::{HashMap, HashSet};

use ecmar::{EcmaResult, Handle, JsValue, Vm};
use url::Url;

use super::reflect_table::{
    REFLECT_TABLE, ReflectKind, ReflectSpec, lookup_reflect_spec, normalize_enum,
    parse_html_double, parse_html_int, parse_html_nonneg,
};
use crate::dom::NodeKind;
use crate::js::class_list::element_get_token_list;
use crate::js::dom_bridge::{DomBridgeState, check_string_limit, with_bridge};
use crate::js::ecmar_rt::{
    arg, arg_bool, define_accessor, define_stateless_accessor, get_vm_data_mut, js_bool, js_null,
    js_num, js_str, js_undef, set_vm_data, throw_dom_exception, to_dom_string,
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

/// Install table-driven HTML reflected attributes and stateful/dual-role accessors onto their
/// owning interface prototypes (`HTMLElement.prototype` only for global HTML attributes).
pub(crate) fn install_reflected_attrs(vm: &mut Vm, el_proto: Handle) -> EcmaResult<()> {
    use crate::js::dom_constructors::html_proto_for_ctor;

    set_vm_data(vm, ReflectState::default());
    install_all_table_accessors(vm, el_proto, &["data", "rows"])?;
    if let Some(proto) = html_proto_for_ctor(vm, "HTMLObjectElement") {
        define_stateless_accessor(
            vm,
            proto,
            "data",
            Some(el_get_data_or_node_value),
            Some(el_set_data_or_node_value),
        )?;
    }
    for ctor in [
        "HTMLTableElement",
        "HTMLTableSectionElement",
        "HTMLTextAreaElement",
        "HTMLFrameSetElement",
    ] {
        if let Some(proto) = html_proto_for_ctor(vm, ctor) {
            define_stateless_accessor(vm, proto, "rows", Some(el_get_rows), Some(el_set_rows))?;
        }
    }
    if let Some(proto) = html_proto_for_ctor(vm, "HTMLInputElement") {
        define_stateless_accessor(
            vm,
            proto,
            "checked",
            Some(el_get_dirty_checked),
            Some(el_set_dirty_checked),
        )?;
    }
    if let Some(proto) = html_proto_for_ctor(vm, "HTMLOptionElement") {
        define_stateless_accessor(
            vm,
            proto,
            "selected",
            Some(el_get_dirty_selected),
            Some(el_set_dirty_selected),
        )?;
    }
    if let Some(proto) = html_proto_for_ctor(vm, "HTMLScriptElement") {
        define_stateless_accessor(
            vm,
            proto,
            "async",
            Some(el_get_script_async),
            Some(el_set_script_async),
        )?;
    }
    define_stateless_accessor(
        vm,
        el_proto,
        "tabIndex",
        Some(el_get_tab_index),
        Some(el_set_tab_index),
    )?;
    for ctor in ["HTMLAnchorElement", "HTMLAreaElement", "HTMLLinkElement"] {
        if let Some(proto) = html_proto_for_ctor(vm, ctor) {
            define_stateless_accessor(vm, proto, "relList", Some(el_get_rel_list), None)?;
        }
    }
    if let Some(proto) = html_proto_for_ctor(vm, "HTMLIFrameElement") {
        define_stateless_accessor(vm, proto, "sandbox", Some(el_get_sandbox), None)?;
    }
    Ok(())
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
    let val = to_dom_string(vm, arg(args, 0))?;
    check_string_limit(&val, max_bytes, "data")?;
    let new_len = val.encode_utf16().count();
    let old_len = with_doc_dom(vm, handle.doc_id, |state| {
        if is_object_el(state, &handle) {
            if let Some(node) = state.dom.get_mut(handle.slot)
                && node.generation == handle.generation
            {
                node.set_attr("data", val);
                state.dom.bump_mutation_epoch();
                state.dom_mutated = true;
            }
            return None;
        }
        if let Some(node) = state.dom.get_mut(handle.slot)
            && node.generation == handle.generation
        {
            match &mut node.kind {
                NodeKind::Text(s)
                | NodeKind::CDataSection(s)
                | NodeKind::Comment(s)
                | NodeKind::ProcessingInstruction { data: s, .. } => {
                    let prev = s.encode_utf16().count();
                    *s = val;
                    state.dom_mutated = true;
                    return Some(prev);
                }
                _ => {}
            }
        }
        None
    })?;
    if let Some(old_count) = old_len {
        super::notify_ranges_replace_data(vm, handle.doc_id, handle.slot, 0, old_count, new_len);
    }
    Ok(js_undef())
}

fn el_get_rows(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let tag = with_doc_dom(vm, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|n| match &n.kind {
                NodeKind::Element { tag } => Some(tag.clone()),
                _ => None,
            })
    })?;
    if tag.as_deref().is_some_and(|t| {
        matches!(
            t.to_ascii_lowercase().as_str(),
            "table" | "thead" | "tbody" | "tfoot"
        )
    }) {
        return super::html_tables::table_get_rows(vm, this, args);
    }
    let Some(spec) = lookup_reflect_spec("rows", tag.as_deref()) else {
        return Err(crate::js::ecmar_rt::type_error("Illegal invocation"));
    };
    get_by_spec(vm, &handle, spec)
}

fn el_set_rows(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let tag = with_doc_dom(vm, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|n| match &n.kind {
                NodeKind::Element { tag } => Some(tag.clone()),
                _ => None,
            })
    })?;
    let Some(spec) = lookup_reflect_spec("rows", tag.as_deref()) else {
        return Err(crate::js::ecmar_rt::type_error("Illegal invocation"));
    };
    set_by_spec(vm, this, &handle, args, spec)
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

fn require_tag(vm: &Vm, handle: &ElementHandle, expected: &str) -> EcmaResult<()> {
    let ok = with_doc_dom(vm, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|n| n.tag())
            .is_some_and(|t| t.eq_ignore_ascii_case(expected))
    })?;
    if !ok {
        return Err(crate::js::ecmar_rt::type_error("Illegal invocation"));
    }
    Ok(())
}

pub(crate) fn read_dirty_checked(vm: &Vm, handle: &ElementHandle) -> Option<bool> {
    let key = key_of(handle);
    crate::js::ecmar_rt::get_vm_data::<ReflectState>(vm)
        .and_then(|s| s.dirty_checked.get(&key).copied())
}

pub(crate) fn set_dirty_checked(vm: &mut Vm, handle: &ElementHandle, val: bool) {
    if let Some(st) = get_vm_data_mut::<ReflectState>(vm) {
        st.dirty_checked.insert(key_of(handle), val);
    }
}

fn el_get_dirty_checked(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    require_tag(vm, &handle, "input")?;
    if let Some(val) = read_dirty_checked(vm, &handle) {
        return Ok(js_bool(val));
    }
    get_bool_attr_any(vm, this, "checked")
}

fn el_set_dirty_checked(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    require_tag(vm, &handle, "input")?;
    let val = arg_bool(vm, args, 0);
    set_dirty_checked(vm, &handle, val);
    Ok(js_undef())
}

/// Read the dirty `selected` flag for an `<option>` element, if JS has written it.
pub(crate) fn read_dirty_selected(vm: &Vm, handle: &ElementHandle) -> Option<bool> {
    let key = key_of(handle);
    crate::js::ecmar_rt::get_vm_data::<ReflectState>(vm)
        .and_then(|s| s.dirty_selected.get(&key).copied())
}

/// Write the dirty `selected` flag for an `<option>` element without mutating its attribute.
pub(crate) fn set_dirty_selected(vm: &mut Vm, handle: &ElementHandle, val: bool) {
    if let Some(st) = get_vm_data_mut::<ReflectState>(vm) {
        st.dirty_selected.insert(key_of(handle), val);
    }
}

fn el_get_dirty_selected(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    require_tag(vm, &handle, "option")?;
    if let Some(val) = read_dirty_selected(vm, &handle) {
        return Ok(js_bool(val));
    }
    get_bool_attr_any(vm, this, "selected")
}

fn el_set_dirty_selected(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    require_tag(vm, &handle, "option")?;
    let val = arg_bool(vm, args, 0);
    set_dirty_selected(vm, &handle, val);
    crate::js::select_proxy::sync_option_selected_attr_change(vm, &handle, val);
    Ok(js_undef())
}

fn el_get_script_async(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    require_tag(vm, &handle, "script")?;
    let forced = crate::js::ecmar_rt::get_vm_data::<ReflectState>(vm)
        .is_some_and(|s| s.script_async_forced.contains(&key_of(&handle)));
    if forced {
        return Ok(js_bool(true));
    }
    get_bool_attr_any(vm, this, "async")
}

fn el_set_script_async(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    require_tag(vm, &handle, "script")?;
    let on = arg_bool(vm, args, 0);
    if let Some(st) = get_vm_data_mut::<ReflectState>(vm) {
        st.script_async_forced.remove(&key_of(&handle));
    }
    set_bool_attr_any(vm, this, &[JsValue::from_bool(on)], "async")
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

fn el_set_tab_index(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let num = vm.to_number(arg(args, 0));
    let n = if num.is_finite() {
        num.trunc() as i32
    } else {
        0
    };
    with_doc_dom(vm, handle.doc_id, |state| {
        if let Some(node) = state.dom.get_mut(handle.slot)
            && node.generation == handle.generation
        {
            node.set_attr("tabindex", n.to_string());
            state.dom.bump_mutation_epoch();
            state.dom_mutated = true;
        }
    })?;
    Ok(js_undef())
}

fn el_get_rel_list(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    element_get_token_list(vm, this, "rel")
}

fn el_get_sandbox(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    element_get_token_list(vm, this, "sandbox")
}

fn js_to_i32(vm: &Vm, val: JsValue) -> i32 {
    let n = vm.to_number(val);
    if !n.is_finite() || n == 0.0 {
        return 0;
    }
    let trunc = n.trunc().rem_euclid(4_294_967_296.0);
    if trunc >= 2_147_483_648.0 {
        (trunc - 4_294_967_296.0) as i32
    } else {
        trunc as i32
    }
}

fn js_to_u32(vm: &Vm, val: JsValue) -> u32 {
    let n = vm.to_number(val);
    if !n.is_finite() || n == 0.0 {
        return 0;
    }
    n.trunc().rem_euclid(4_294_967_296.0) as u32
}

fn get_by_spec(vm: &mut Vm, handle: &ElementHandle, spec: &ReflectSpec) -> EcmaResult<JsValue> {
    let (raw, resolved_url) = with_doc_dom(vm, handle.doc_id, |state| {
        if let ReflectKind::Url { missing_is_base } = spec.kind {
            return (
                None,
                Some(resolve_url_attr(state, handle, spec.attr, missing_is_base)),
            );
        }
        let r = state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|n| n.attr(spec.attr))
            .map(str::to_owned);
        (r, None)
    })?;
    let raw_ref = raw.as_deref();
    match spec.kind {
        ReflectKind::Url { .. } => js_str(vm, resolved_url.as_deref().unwrap_or("")),
        ReflectKind::String | ReflectKind::StringTreatNullAsEmpty => {
            js_str(vm, raw_ref.unwrap_or(""))
        }
        ReflectKind::Boolean => Ok(js_bool(raw_ref.is_some())),
        ReflectKind::Enum {
            keywords,
            invalid_default,
            missing_default,
            nullable,
            non_canon,
        } => match normalize_enum(
            keywords,
            invalid_default,
            missing_default,
            nullable,
            non_canon,
            raw_ref,
        ) {
            Some(s) => js_str(vm, s),
            None => Ok(js_null()),
        },
        ReflectKind::Long { default } => Ok(js_num(
            raw_ref
                .and_then(parse_html_int)
                .filter(|&n| n >= i64::from(i32::MIN) && n <= i64::from(i32::MAX))
                .map_or(f64::from(default), |n| n as f64),
        )),
        ReflectKind::NonNegativeLong { default } => Ok(js_num(
            raw_ref
                .and_then(parse_html_nonneg)
                .filter(|&n| n <= i64::from(i32::MAX))
                .map_or(f64::from(default), |n| n as f64),
        )),
        ReflectKind::UnsignedLong { default } => Ok(js_num(
            raw_ref
                .and_then(parse_html_nonneg)
                .filter(|&n| n <= i64::from(i32::MAX))
                .map_or(f64::from(default), |n| n as f64),
        )),
        ReflectKind::LimitedUnsignedLong { default }
        | ReflectKind::LimitedUnsignedLongFallback { default } => Ok(js_num(
            raw_ref
                .and_then(parse_html_nonneg)
                .filter(|&n| (1..=i64::from(i32::MAX)).contains(&n))
                .map_or(f64::from(default), |n| n as f64),
        )),
        ReflectKind::ClampedUnsignedLong { default, min, max } => Ok(js_num(f64::from(
            raw_ref
                .and_then(parse_html_nonneg)
                .map_or(default, |n| n.clamp(i64::from(min), i64::from(max)) as u32),
        ))),
        ReflectKind::Double { default } => Ok(js_num(
            raw_ref.and_then(parse_html_double).unwrap_or(default),
        )),
        ReflectKind::PositiveDouble { default } => Ok(js_num(
            raw_ref
                .and_then(parse_html_double)
                .filter(|&n| n > 0.0)
                .unwrap_or(default),
        )),
    }
}

fn set_by_spec(
    vm: &mut Vm,
    this: JsValue,
    handle: &ElementHandle,
    args: &[JsValue],
    spec: &ReflectSpec,
) -> EcmaResult<JsValue> {
    let val = arg(args, 0);
    let next: Option<String> = match spec.kind {
        ReflectKind::String | ReflectKind::Url { .. } => Some(to_dom_string(vm, val)?),
        ReflectKind::StringTreatNullAsEmpty => {
            if val.is_null() {
                Some(String::new())
            } else {
                Some(to_dom_string(vm, val)?)
            }
        }
        ReflectKind::Boolean => arg_bool(vm, args, 0).then(String::new),
        ReflectKind::Enum { nullable, .. } => {
            if nullable && (val.is_null() || val.is_undefined()) {
                None
            } else {
                Some(to_dom_string(vm, val)?)
            }
        }
        ReflectKind::Long { .. } => Some(js_to_i32(vm, val).to_string()),
        ReflectKind::NonNegativeLong { .. } => {
            let n = js_to_i32(vm, val);
            if n < 0 {
                return Err(throw_dom_exception(
                    vm,
                    "IndexSizeError",
                    "The value provided is negative.",
                ));
            }
            Some(n.to_string())
        }
        ReflectKind::UnsignedLong { .. } | ReflectKind::ClampedUnsignedLong { .. } => {
            Some(js_to_u32(vm, val).to_string())
        }
        ReflectKind::LimitedUnsignedLong { .. } => {
            let n = js_to_u32(vm, val);
            if n == 0 {
                return Err(throw_dom_exception(
                    vm,
                    "IndexSizeError",
                    "The value provided is 0, which is an invalid value.",
                ));
            }
            Some(n.to_string())
        }
        ReflectKind::LimitedUnsignedLongFallback { default } => {
            let n = js_to_u32(vm, val);
            let out = if (1..=i32::MAX as u32).contains(&n) {
                n
            } else {
                default
            };
            Some(out.to_string())
        }
        ReflectKind::Double { .. } => {
            let n = vm.to_number(val);
            if !n.is_finite() {
                return Ok(js_undef());
            }
            Some(format!("{}", if n == 0.0 { 0.0 } else { n }))
        }
        ReflectKind::PositiveDouble { .. } => {
            let n = vm.to_number(val);
            if !n.is_finite() || n <= 0.0 {
                return Ok(js_undef());
            }
            Some(format!("{n}"))
        }
    };
    if let Some(ref s) = next {
        let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
        check_string_limit(s, max_bytes, spec.attr)?;
    }
    let img_src_for_load = (spec.attr == "src").then(|| next.clone()).flatten();
    with_doc_dom(vm, handle.doc_id, |state| {
        if let Some(node) = state.dom.get_mut(handle.slot)
            && node.generation == handle.generation
        {
            match next {
                Some(v) => node.set_attr(spec.attr, v),
                None => {
                    let _ = node.remove_attr(spec.attr);
                }
            }
            state.dom.bump_mutation_epoch();
            if is_form_named_attr(spec.attr) {
                state.dom.bump_form_named_epoch();
            }
            state.dom_mutated = true;
        }
    })?;
    if let Some(ref url) = img_src_for_load
        && read_element_tag(vm, handle)
            .ok()
            .flatten()
            .is_some_and(|t| t.eq_ignore_ascii_case("img"))
    {
        super::image_data::schedule_image_data_url_load(vm, this, handle, url)?;
    }
    Ok(js_undef())
}

fn is_form_named_attr(attr: &str) -> bool {
    attr.eq_ignore_ascii_case("id")
        || attr.eq_ignore_ascii_case("name")
        || attr.eq_ignore_ascii_case("form")
}

fn read_element_tag(vm: &Vm, handle: &ElementHandle) -> EcmaResult<Option<String>> {
    with_doc_dom(vm, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|n| match &n.kind {
                NodeKind::Element { tag } => Some(tag.clone()),
                _ => None,
            })
    })
}

fn install_table_accessor(vm: &mut Vm, proto: Handle, prop: &'static str) -> EcmaResult<()> {
    define_accessor(
        vm,
        proto,
        prop,
        Some(Box::new(move |vm, this, _| {
            let handle = require_live_handle(vm, this)?;
            let tag = read_element_tag(vm, &handle)?;
            let Some(spec) = lookup_reflect_spec(prop, tag.as_deref()) else {
                return Err(crate::js::ecmar_rt::type_error("Illegal invocation"));
            };
            get_by_spec(vm, &handle, spec)
        })),
        Some(Box::new(move |vm, this, args| {
            let handle = require_live_handle(vm, this)?;
            let tag = read_element_tag(vm, &handle)?;
            let Some(spec) = lookup_reflect_spec(prop, tag.as_deref()) else {
                return Err(crate::js::ecmar_rt::type_error("Illegal invocation"));
            };
            set_by_spec(vm, this, &handle, args, spec)
        })),
    )
}

fn install_all_table_accessors(vm: &mut Vm, proto: Handle, skip: &[&str]) -> EcmaResult<()> {
    use crate::js::dom_constructors::{html_ctor_name_for_tag, html_proto_for_ctor};

    let mut installed: HashSet<(&'static str, &'static str)> = HashSet::new();
    for spec in REFLECT_TABLE {
        if skip.contains(&spec.prop) {
            continue;
        }
        if spec.elements.is_empty() {
            if installed.insert(("HTMLElement", spec.prop)) {
                install_table_accessor(vm, proto, spec.prop)?;
            }
            continue;
        }
        let has_video = spec.elements.contains(&"video");
        let has_audio = spec.elements.contains(&"audio");
        if has_video
            && has_audio
            && installed.insert(("HTMLMediaElement", spec.prop))
            && let Some(target) = html_proto_for_ctor(vm, "HTMLMediaElement")
        {
            install_table_accessor(vm, target, spec.prop)?;
        }
        for &tag in spec.elements {
            if has_video && has_audio && (tag == "video" || tag == "audio") {
                continue;
            }
            let ctor = html_ctor_name_for_tag(tag);
            if installed.insert((ctor, spec.prop))
                && let Some(target) = html_proto_for_ctor(vm, ctor)
            {
                install_table_accessor(vm, target, spec.prop)?;
            }
        }
    }
    Ok(())
}

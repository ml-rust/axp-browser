//! HTML Form & Control DOM APIs (`type`, `name`, `title`, `label.htmlFor`,
//! `select.add`/`select.remove`, `form.elements`, and `control.form`).

use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use super::html_tables::{has_tag, make_handle};
use crate::dom::{NO_NODE, SlabDom};
use crate::js::ecmar_rt::{
    arg, arg_f64, arg_str, define_stateless_accessor, define_stateless_method, get_prop, js_null,
    js_str, js_undef, set_prop, type_error,
};
use crate::js::element::{
    ElementHandle, element_remove, make_element_object, read_handle_from_value, require_live_handle,
};
use crate::js::iframe::{with_doc_dom, with_target_dom};

/// Install HTML form and control DOM APIs onto their owning interface prototypes.
pub(crate) fn install_html_form_control_apis(vm: &mut Vm, el_proto: Handle) -> EcmaResult<()> {
    use crate::js::dom_constructors::html_proto_for_ctor;

    define_stateless_accessor(
        vm,
        el_proto,
        "hidden",
        Some(element_get_hidden),
        Some(element_set_hidden),
    )?;
    for ctor in [
        "HTMLInputElement",
        "HTMLButtonElement",
        "HTMLSelectElement",
        "HTMLTextAreaElement",
        "HTMLFieldSetElement",
        "HTMLOutputElement",
        "HTMLScriptElement",
        "HTMLLinkElement",
        "HTMLStyleElement",
        "HTMLAnchorElement",
        "HTMLAreaElement",
        "HTMLObjectElement",
        "HTMLSourceElement",
        "HTMLOListElement",
        "HTMLUListElement",
        "HTMLLIElement",
        "HTMLEmbedElement",
        "HTMLParamElement",
    ] {
        if let Some(proto) = html_proto_for_ctor(vm, ctor) {
            define_stateless_accessor(
                vm,
                proto,
                "type",
                Some(element_get_type),
                Some(element_set_type),
            )?;
        }
    }
    for ctor in ["HTMLLabelElement", "HTMLOutputElement", "HTMLScriptElement"] {
        if let Some(proto) = html_proto_for_ctor(vm, ctor) {
            define_stateless_accessor(
                vm,
                proto,
                "htmlFor",
                Some(label_get_html_for),
                Some(label_set_html_for),
            )?;
        }
    }
    if let Some(proto) = html_proto_for_ctor(vm, "HTMLSelectElement") {
        define_stateless_method(vm, proto, "add", select_add)?;
        define_stateless_method(vm, proto, "remove", select_or_element_remove)?;
        if let Some(sym_key) = crate::js::live_collections::collection_sym_iterator_key(vm)
            && let Some(iter_fn) = crate::js::live_collections::collection_array_values(vm)
        {
            vm.define_property(
                proto,
                &sym_key,
                iter_fn,
                ecmar::PropertyAttributes::new(true, false, true),
            )?;
        }
    }
    if let Some(proto) = html_proto_for_ctor(vm, "HTMLFormElement") {
        define_stateless_accessor(vm, proto, "elements", Some(form_get_elements), None)?;
    }
    for ctor in [
        "HTMLInputElement",
        "HTMLButtonElement",
        "HTMLSelectElement",
        "HTMLTextAreaElement",
        "HTMLFieldSetElement",
        "HTMLOutputElement",
        "HTMLOptionElement",
        "HTMLLabelElement",
        "HTMLObjectElement",
        "HTMLLegendElement",
    ] {
        if let Some(proto) = html_proto_for_ctor(vm, ctor) {
            define_stateless_accessor(vm, proto, "form", Some(control_get_form), None)?;
        }
    }
    Ok(())
}

fn normalize_input_type(raw: Option<&str>) -> &'static str {
    let Some(t) = raw else {
        return "text";
    };
    match t.to_ascii_lowercase().as_str() {
        "hidden" => "hidden",
        "text" => "text",
        "search" => "search",
        "tel" => "tel",
        "url" => "url",
        "email" => "email",
        "password" => "password",
        "date" => "date",
        "month" => "month",
        "week" => "week",
        "time" => "time",
        "datetime-local" => "datetime-local",
        "number" => "number",
        "range" => "range",
        "color" => "color",
        "checkbox" => "checkbox",
        "radio" => "radio",
        "file" => "file",
        "submit" => "submit",
        "image" => "image",
        "reset" => "reset",
        "button" => "button",
        _ => "text",
    }
}

fn normalize_button_type(raw: Option<&str>) -> &'static str {
    let Some(t) = raw else {
        return "submit";
    };
    match t.to_ascii_lowercase().as_str() {
        "reset" => "reset",
        "button" => "button",
        "submit" => "submit",
        _ => "submit",
    }
}

fn element_get_type(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let val = with_doc_dom(vm, handle.doc_id, |state| {
        let Some(node) = state.dom.get_checked(handle.slot, handle.generation) else {
            return String::new();
        };
        let Some(tag) = node.tag() else {
            return String::new();
        };
        match tag.to_ascii_lowercase().as_str() {
            "input" => normalize_input_type(node.attr("type")).to_owned(),
            "button" => normalize_button_type(node.attr("type")).to_owned(),
            "select" => {
                if node.attr("multiple").is_some() {
                    "select-multiple".to_owned()
                } else {
                    "select-one".to_owned()
                }
            }
            "textarea" => "textarea".to_owned(),
            "fieldset" => "fieldset".to_owned(),
            _ => node.attr("type").unwrap_or_default().to_owned(),
        }
    })?;
    js_str(vm, &val)
}

fn element_set_type(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let val = crate::js::ecmar_rt::to_dom_string(vm, arg(args, 0))?;
    with_doc_dom(vm, handle.doc_id, |state| {
        let Some(node) = state.dom.get_mut(handle.slot) else {
            return;
        };
        let is_readonly = node.tag().is_some_and(|t| {
            t.eq_ignore_ascii_case("select") || t.eq_ignore_ascii_case("textarea")
        });
        if !is_readonly {
            node.set_attr("type", val);
            state.dom_mutated = true;
        }
    })?;
    Ok(js_undef())
}

fn get_reflected_attr(vm: &mut Vm, this: JsValue, attr: &str) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let val = with_doc_dom(vm, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|n| n.attr(attr))
            .unwrap_or_default()
            .to_owned()
    })?;
    js_str(vm, &val)
}

fn set_reflected_attr(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
    attr: &str,
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let val = crate::js::ecmar_rt::to_dom_string(vm, arg(args, 0))?;
    with_doc_dom(vm, handle.doc_id, |state| {
        if let Some(node) = state.dom.get_mut(handle.slot) {
            node.set_attr(attr, val);
            state.dom_mutated = true;
        }
    })?;
    Ok(js_undef())
}

fn label_get_html_for(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let is_output = with_doc_dom(vm, handle.doc_id, |state| {
        has_tag(&state.dom, handle.slot, "output")
    })?;
    if is_output {
        return crate::js::class_list::element_get_token_list(vm, this, "for");
    }
    get_reflected_attr(vm, this, "for")
}
fn label_set_html_for(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    set_reflected_attr(vm, this, args, "for")
}

fn collect_select_options(dom: &SlabDom, root: u32, doc_id: Option<u32>) -> Vec<ElementHandle> {
    let mut out = Vec::new();
    let Some(start) = dom.get(root) else {
        return out;
    };
    let mut stack: Vec<u32> = start.children.iter().rev().copied().collect();
    while let Some(slot) = stack.pop() {
        let Some(node) = dom.get(slot) else {
            continue;
        };
        if node.tag().is_some_and(|t| t.eq_ignore_ascii_case("option")) {
            out.push(make_handle(dom, slot, doc_id));
        }
        stack.extend(node.children.iter().rev().copied());
    }
    out
}

fn select_add(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let Some(elem) = read_handle_from_value(vm, arg(args, 0)) else {
        return Err(type_error("expected element argument"));
    };
    let before_val = arg(args, 1);
    let before_handle = read_handle_from_value(vm, before_val);
    let before_index = before_val
        .as_number()
        .filter(|n| n.is_finite())
        .map(|n| n.trunc() as isize);
    crate::js::select_proxy::capture_select_selected_before_mutation(vm, &handle);
    let ok = with_doc_dom(vm, handle.doc_id, |state| {
        if !has_tag(&state.dom, handle.slot, "select") {
            return false;
        }
        if elem.doc_id != handle.doc_id {
            return true;
        }
        if let Some(bh) = before_handle {
            let parent = state.dom.get(bh.slot).map(|n| n.parent).unwrap_or(NO_NODE);
            if parent != NO_NODE
                && (parent == handle.slot || has_tag(&state.dom, parent, "optgroup"))
            {
                state.dom.insert_before(parent, elem.slot, bh.slot);
                state.dom_mutated = true;
                return true;
            }
        } else if let Some(idx) = before_index {
            let opts = collect_select_options(&state.dom, handle.slot, handle.doc_id);
            if idx >= 0 && (idx as usize) < opts.len() {
                let ref_slot = opts[idx as usize].slot;
                let parent = state
                    .dom
                    .get(ref_slot)
                    .map(|n| n.parent)
                    .unwrap_or(handle.slot);
                state.dom.insert_before(parent, elem.slot, ref_slot);
                state.dom_mutated = true;
                return true;
            }
        }
        state.dom.append_child(handle.slot, elem.slot);
        state.dom_mutated = true;
        true
    })?;
    if !ok {
        return Err(type_error("Illegal invocation"));
    }
    crate::js::select_proxy::maybe_select_inserted_option(vm, &handle, &elem);
    Ok(js_undef())
}

fn select_or_element_remove(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    if args.is_empty() || args[0].is_undefined() {
        return element_remove(vm, this, args);
    }
    let handle = require_live_handle(vm, this)?;
    let is_select = with_doc_dom(vm, handle.doc_id, |state| {
        has_tag(&state.dom, handle.slot, "select")
    })?;
    if !is_select {
        return element_remove(vm, this, args);
    }
    let idx =
        arg_f64(vm, args, 0).map_or(0, |n| if n.is_finite() { n.trunc() as isize } else { 0 });
    crate::js::select_proxy::capture_select_selected_before_mutation(vm, &handle);
    let removed = with_doc_dom(vm, handle.doc_id, |state| {
        let opts = collect_select_options(&state.dom, handle.slot, handle.doc_id);
        if idx >= 0 && (idx as usize) < opts.len() {
            let slot = opts[idx as usize].slot;
            state.dom.detach(slot);
            state.dom_mutated = true;
            return Some(slot);
        }
        None
    })?;
    if let Some(slot) = removed {
        crate::js::select_proxy::clear_select_selected_if_matches(vm, &handle, slot);
    }
    Ok(js_undef())
}

fn is_listed_form_control(dom: &SlabDom, slot: u32) -> bool {
    let Some(node) = dom.get(slot) else {
        return false;
    };
    let Some(tag) = node.tag() else {
        return false;
    };
    match tag.to_ascii_lowercase().as_str() {
        "input" => !node
            .attr("type")
            .is_some_and(|t| t.eq_ignore_ascii_case("image")),
        "button" | "fieldset" | "object" | "output" | "select" | "textarea" => true,
        _ => false,
    }
}

fn is_form_associated_tag(dom: &SlabDom, slot: u32) -> bool {
    let Some(tag) = dom.get(slot).and_then(|n| n.tag()) else {
        return false;
    };
    tag.contains('-')
        || matches!(
            tag.to_ascii_lowercase().as_str(),
            "button" | "fieldset" | "input" | "object" | "output" | "select" | "textarea" | "img"
        )
}

pub(crate) fn is_form_named_element(dom: &SlabDom, slot: u32) -> bool {
    is_listed_form_control(dom, slot)
        || dom
            .get(slot)
            .and_then(|n| n.tag())
            .is_some_and(|t| t.eq_ignore_ascii_case("img"))
}

fn tree_root_slot(dom: &SlabDom, slot: u32) -> u32 {
    let mut cur = slot;
    for _ in 0..512 {
        let Some(parent) = dom.get(cur).map(|n| n.parent) else {
            return cur;
        };
        if parent == NO_NODE {
            return cur;
        }
        cur = parent;
    }
    cur
}

fn find_element_by_id_in_tree(dom: &SlabDom, root_slot: u32, id: &str) -> Option<u32> {
    let mut stack = vec![root_slot];
    while let Some(slot) = stack.pop() {
        let Some(node) = dom.get(slot) else {
            continue;
        };
        if node.attr("id") == Some(id) {
            return Some(slot);
        }
        stack.extend(node.children.iter().rev().copied());
    }
    None
}

/// Resolve the owning `<form>` slot for a form-associated element per HTML §4.10.18.3.
///
/// Honors `form="<id>"` attributes (in the same tree root), overriding ancestor `<form>` lookup.
pub(crate) fn find_form_owner_slot(dom: &SlabDom, slot: u32) -> Option<u32> {
    let node = dom.get(slot)?;
    if let Some(form_attr) = node.attr("form")
        && is_form_associated_tag(dom, slot)
    {
        if form_attr.is_empty() {
            return None;
        }
        let root = tree_root_slot(dom, slot);
        let target = find_element_by_id_in_tree(dom, root, form_attr)?;
        return has_tag(dom, target, "form").then_some(target);
    }
    let mut cur = node.parent;
    let mut hops = 0usize;
    while cur != NO_NODE && hops < 512 {
        if has_tag(dom, cur, "form") {
            return Some(cur);
        }
        cur = dom.get(cur).map(|n| n.parent).unwrap_or(NO_NODE);
        hops += 1;
    }
    None
}

fn collect_form_elements_matching(
    dom: &SlabDom,
    form_slot: u32,
    doc_id: Option<u32>,
    pred: fn(&SlabDom, u32) -> bool,
) -> Vec<(ElementHandle, Option<String>, Option<String>)> {
    let mut out = Vec::new();
    let Some(form_node) = dom.get(form_slot) else {
        return out;
    };
    let has_id = form_node.attr("id").is_some_and(|s| !s.is_empty());
    let start_root = if has_id {
        tree_root_slot(dom, form_slot)
    } else {
        form_slot
    };
    let Some(root) = dom.get(start_root) else {
        return out;
    };
    let mut stack: Vec<u32> = root.children.iter().rev().copied().collect();
    while let Some(slot) = stack.pop() {
        let Some(node) = dom.get(slot) else {
            continue;
        };
        if pred(dom, slot) && find_form_owner_slot(dom, slot) == Some(form_slot) {
            let name = node
                .attr("name")
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let id = node.attr("id").filter(|s| !s.is_empty()).map(str::to_owned);
            out.push((make_handle(dom, slot, doc_id), name, id));
        }
        stack.extend(node.children.iter().rev().copied());
    }
    out
}

pub(crate) fn collect_listed_form_controls(
    dom: &SlabDom,
    form_slot: u32,
    doc_id: Option<u32>,
) -> Vec<(ElementHandle, Option<String>, Option<String>)> {
    collect_form_elements_matching(dom, form_slot, doc_id, is_listed_form_control)
}

/// Collect all listed controls and `<img>` elements associated with `form_slot` in tree order.
pub(crate) fn collect_form_named_elements(
    dom: &SlabDom,
    form_slot: u32,
    doc_id: Option<u32>,
) -> Vec<(ElementHandle, Option<String>, Option<String>)> {
    collect_form_elements_matching(dom, form_slot, doc_id, is_form_named_element)
}

fn form_get_elements(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let is_form = with_doc_dom(vm, handle.doc_id, |state| {
        has_tag(&state.dom, handle.slot, "form")
    })?;
    if !is_form {
        return Err(type_error("Illegal invocation"));
    }
    crate::js::live_collections::get_element_collection_cached(
        vm,
        this,
        crate::js::live_collections::LiveCollectionSlot::FormElements,
        crate::js::live_collections::LiveCollectionKind::FormElements,
    )
}

fn control_get_form(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let found = with_doc_dom(vm, handle.doc_id, |state| {
        find_form_owner_slot(&state.dom, handle.slot)
            .map(|slot| make_handle(&state.dom, slot, handle.doc_id))
    })?;
    match found {
        Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
        None => Ok(js_null()),
    }
}

fn element_get_hidden(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let attr = with_doc_dom(vm, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|node| node.attr("hidden"))
            .map(str::to_owned)
    })?;
    match attr {
        None => Ok(JsValue::from_bool(false)),
        Some(val) if val.eq_ignore_ascii_case("until-found") => js_str(vm, "until-found"),
        Some(_) => Ok(JsValue::from_bool(true)),
    }
}

fn element_set_hidden(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let val = arg(args, 0);
    let next_attr: Option<&'static str> = if val.is_undefined() || val.is_null() {
        None
    } else if let Some(b) = val.as_bool() {
        b.then_some("")
    } else if let Some(n) = val.as_number() {
        (n != 0.0 && !n.is_nan()).then_some("")
    } else {
        let s = arg_str(vm, args, 0);
        if s.is_empty() {
            None
        } else if s.eq_ignore_ascii_case("until-found") {
            Some("until-found")
        } else {
            Some("")
        }
    };
    with_doc_dom(vm, handle.doc_id, |state| {
        if let Some(node) = state.dom.get_mut(handle.slot)
            && node.generation == handle.generation
        {
            match next_attr {
                Some(v) => node.set_attr("hidden", v.to_owned()),
                None => {
                    let _ = node.remove_attr("hidden");
                }
            }
            state.dom.bump_mutation_epoch();
            state.dom_mutated = true;
        }
    })?;
    Ok(js_undef())
}

/// Expose named `form`/`embed`/`applet`/`img`/`object`/`iframe` elements on `document`.
pub(crate) fn install_document_named_access(
    vm: &mut Vm,
    doc_obj: Handle,
    doc_id: Option<u32>,
) -> EcmaResult<()> {
    let entries = with_target_dom(vm, doc_id, |dom, _, _| {
        let mut by_name: HashMap<String, Vec<(ElementHandle, bool)>> = HashMap::new();
        let mut order = Vec::new();
        for node in dom.iter_slots() {
            let Some(t) = node.tag() else { continue };
            if !["form", "embed", "applet", "img", "object", "iframe"]
                .iter()
                .any(|k| t.eq_ignore_ascii_case(k))
            {
                continue;
            }
            let h = ElementHandle {
                slot: node.slot_index,
                generation: node.generation,
                doc_id,
            };
            for key in [node.attr("name"), node.attr("id")]
                .into_iter()
                .flatten()
                .filter(|k| !k.is_empty() && !k.starts_with("__axp_"))
            {
                let e = by_name.entry(key.to_owned()).or_insert_with(|| {
                    order.push(key.to_owned());
                    Vec::new()
                });
                if !e.iter().any(|(x, _)| x.slot == h.slot) {
                    e.push((h.clone(), t.eq_ignore_ascii_case("form")));
                }
            }
        }
        order
            .into_iter()
            .filter_map(|k| by_name.remove(&k).map(|v| (k, v)))
            .collect::<Vec<_>>()
    })?;
    for (name, handles) in entries {
        if matches!(name.as_str(), "adoptedStyleSheets" | "fonts")
            || vm
                .heap
                .get_property_descriptor(doc_obj, &name, &vm.shapes)
                .is_some()
            || !get_prop(vm, doc_obj, &name)?.is_undefined()
        {
            continue;
        }
        let mut vals = Vec::with_capacity(handles.len());
        for (h, _is_form) in handles {
            let el = make_element_object(h, vm)?;
            vals.push(JsValue::from_handle(el));
        }
        let val = if vals.len() == 1 {
            vals[0]
        } else {
            JsValue::from_handle(crate::js::class_list::alloc_html_collection(vm, vals)?)
        };
        set_prop(vm, doc_obj, &name, val)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::rc::Rc;

    use ecmar::Realm;

    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::dom_bridge::{DomBridgeState, install_dom_globals};

    fn run_form_test(html: &str, script: &str) -> String {
        let dom = parse_html_chunked(html);
        let state = Rc::new(RefCell::new(DomBridgeState::new(
            dom,
            JsLimits::default(),
            Some("http://127.0.0.1:8080/index.html".to_owned()),
            crate::js::FetchCacheMap::default(),
            HashMap::new(),
            HashMap::new(),
        )));
        let mut realm = Realm::new().unwrap();
        let vm = realm.vm_mut();
        let _window = install_dom_globals(vm, Rc::clone(&state)).unwrap();
        let val = vm.eval_source(script).unwrap();
        vm.format_value(val)
    }

    #[test]
    fn form_control_properties_select_and_elements() {
        let out = run_form_test(
            r#"<!doctype html><html><body>
                <form id="f">
                    <input id="h" type="HIDDEN" name="secret" title="t1"/>
                    <input id="u" type="bogus"/>
                    <input id="img" type="image" name="pic"/>
                    <button id="b">Go</button>
                    <label id="l" for="h">Label</label>
                    <select id="s"><option value="a">A</option></select>
                </form>
            </body></html>"#,
            r#"
            var f = document.getElementById("f");
            var h = document.getElementById("h");
            var u = document.getElementById("u");
            var b = document.getElementById("b");
            var l = document.getElementById("l");
            var s = document.getElementById("s");
            var opt = document.createElement("option");
            opt.setAttribute("value", "b");
            s.add(opt, s.options[0]);
            var optsBefore = s.options.length;
            var firstVal = s.options[0].getAttribute("value");
            s.remove(1);
            var optsAfter = s.options.length;
            var els = f.elements;
            var byName = els.secret === h && f.secret === h;
            var formBack = h.form === f;
            l.htmlFor = "u";
            [
                h.type,
                u.type,
                b.type,
                h.name,
                h.title,
                l.htmlFor,
                optsBefore,
                firstVal,
                optsAfter,
                els.length,
                byName,
                formBack
            ].join("|");
            "#,
        );
        assert_eq!(out, "hidden|text|submit|secret|t1|u|2|b|1|4|true|true");
    }

    #[test]
    fn html_element_hidden_reflects_attribute_and_until_found() {
        let out = run_form_test(
            r#"<!doctype html><html><body><div id="d"></div><div id="out"></div></body></html>"#,
            r#"
            var d = document.getElementById("d");
            var r0 = d.hidden;
            d.hidden = true;
            var r1 = d.hidden + ":" + d.hasAttribute("hidden");
            d.hidden = false;
            var r2 = d.hidden + ":" + d.hasAttribute("hidden");
            d.hidden = "until-found";
            var r3 = d.hidden + ":" + d.getAttribute("hidden");
            d.hidden = "";
            var r4 = d.hidden + ":" + d.hasAttribute("hidden");
            [r0, r1, r2, r3, r4].join("|");
            "#,
        );
        assert_eq!(
            out,
            "false|true:true|false:false|until-found:until-found|false:false"
        );
    }
}

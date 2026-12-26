//! HTML Form & Control DOM APIs (`type`, `name`, `title`, `label.htmlFor`,
//! `select.add`/`select.remove`, `form.elements`, and `control.form`).

use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use super::html_tables::{has_tag, make_handle};
use crate::dom::{NO_NODE, NodeSlot, SlabDom};
use crate::js::ecmar_rt::{
    alloc_array, arg, arg_f64, arg_str, define_stateless_accessor, define_stateless_method,
    get_prop, js_null, js_str, js_undef, set_prop, type_error,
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
    with_doc_dom(vm, handle.doc_id, |state| {
        if !has_tag(&state.dom, handle.slot, "select") || elem.doc_id != handle.doc_id {
            return;
        }
        if let Some(bh) = before_handle {
            let parent = state.dom.get(bh.slot).map(|n| n.parent).unwrap_or(NO_NODE);
            if parent != NO_NODE
                && (parent == handle.slot || has_tag(&state.dom, parent, "optgroup"))
            {
                state.dom.insert_before(parent, elem.slot, bh.slot);
                state.dom_mutated = true;
                return;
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
                return;
            }
        }
        state.dom.append_child(handle.slot, elem.slot);
        state.dom_mutated = true;
    })?;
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
    with_doc_dom(vm, handle.doc_id, |state| {
        let opts = collect_select_options(&state.dom, handle.slot, handle.doc_id);
        if idx >= 0 && (idx as usize) < opts.len() {
            state.dom.detach(opts[idx as usize].slot);
            state.dom_mutated = true;
        }
    })?;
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

pub(crate) fn collect_listed_form_controls(
    dom: &SlabDom,
    form_slot: u32,
    doc_id: Option<u32>,
) -> Vec<(ElementHandle, Option<String>, Option<String>)> {
    let mut out = Vec::new();
    let Some(root) = dom.get(form_slot) else {
        return out;
    };
    let mut stack: Vec<u32> = root.children.iter().rev().copied().collect();
    while let Some(slot) = stack.pop() {
        let Some(node) = dom.get(slot) else {
            continue;
        };
        if is_listed_form_control(dom, slot) {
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

fn form_get_elements(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let controls = with_doc_dom(vm, handle.doc_id, |state| {
        if !has_tag(&state.dom, handle.slot, "form") {
            return Vec::new();
        }
        collect_listed_form_controls(&state.dom, handle.slot, handle.doc_id)
    })?;
    let mut vals = Vec::with_capacity(controls.len());
    let mut named: HashMap<String, Vec<JsValue>> = HashMap::new();
    let mut named_order: Vec<String> = Vec::new();
    for (ctrl_h, name, id) in controls {
        let js_el = JsValue::from_handle(make_element_object(ctrl_h, vm)?);
        vals.push(js_el);
        for key in [name, id].into_iter().flatten() {
            let entry = named.entry(key.clone()).or_insert_with(|| {
                named_order.push(key);
                Vec::new()
            });
            entry.push(js_el);
        }
    }
    let arr = alloc_array(vm, vals)?;
    let form_handle = this.as_handle();
    for key in named_order {
        let Some(group) = named.remove(&key) else {
            continue;
        };
        let prop_val = if group.len() == 1 {
            group[0]
        } else {
            JsValue::from_handle(alloc_array(vm, group)?)
        };
        set_prop(vm, arr, &key, prop_val)?;
        if let Some(fh) = form_handle
            && vm
                .get_property(JsValue::from_handle(fh), &key)?
                .is_undefined()
        {
            set_prop(vm, fh, &key, prop_val)?;
        }
    }
    Ok(JsValue::from_handle(arr))
}

fn control_get_form(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let found = with_doc_dom(vm, handle.doc_id, |state| {
        let mut cur = state
            .dom
            .get(handle.slot)
            .map(|n| n.parent)
            .unwrap_or(NO_NODE);
        let mut hops = 0usize;
        while cur != NO_NODE && hops < 512 {
            if has_tag(&state.dom, cur, "form") {
                return Some(make_handle(&state.dom, cur, handle.doc_id));
            }
            cur = state.dom.get(cur).map(|n| n.parent).unwrap_or(NO_NODE);
            hops += 1;
        }
        None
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

fn is_listed_form_ctrl(node: &NodeSlot) -> bool {
    let Some(t) = node.tag() else { return false };
    (t.eq_ignore_ascii_case("input")
        && !node
            .attr("type")
            .is_some_and(|v| v.eq_ignore_ascii_case("image")))
        || [
            "button", "fieldset", "object", "output", "select", "textarea",
        ]
        .iter()
        .any(|k| t.eq_ignore_ascii_case(k))
}

fn sync_form_controls(vm: &mut Vm, form_obj: Handle, fh: ElementHandle) -> EcmaResult<()> {
    let ctrls = with_target_dom(vm, fh.doc_id, |dom, _, _| {
        let mut out = Vec::new();
        let Some(root) = dom.get(fh.slot) else {
            return out;
        };
        let mut stack: Vec<u32> = root.children.iter().rev().copied().collect();
        while let Some(slot) = stack.pop() {
            let Some(n) = dom.get(slot) else { continue };
            if is_listed_form_ctrl(n) {
                let name = n.attr("name").filter(|s| !s.is_empty()).map(str::to_owned);
                let id = n.attr("id").filter(|s| !s.is_empty()).map(str::to_owned);
                out.push((
                    ElementHandle {
                        slot,
                        generation: n.generation,
                        doc_id: fh.doc_id,
                    },
                    name,
                    id,
                ));
            }
            stack.extend(n.children.iter().rev().copied());
        }
        out
    })?;
    let mut named: HashMap<String, Vec<JsValue>> = HashMap::new();
    let mut order = Vec::new();
    for (ch, name, id) in ctrls {
        let el = JsValue::from_handle(make_element_object(ch, vm)?);
        for key in [name, id].into_iter().flatten() {
            named
                .entry(key.clone())
                .or_insert_with(|| {
                    order.push(key);
                    Vec::new()
                })
                .push(el);
        }
    }
    for key in order {
        if let Some(g) = named.remove(&key)
            && get_prop(vm, form_obj, &key)?.is_undefined()
        {
            let v = if g.len() == 1 {
                g[0]
            } else {
                JsValue::from_handle(alloc_array(vm, g)?)
            };
            set_prop(vm, form_obj, &key, v)?;
        }
    }
    Ok(())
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
        for (h, is_form) in handles {
            let el = make_element_object(h.clone(), vm)?;
            if is_form {
                sync_form_controls(vm, el, h)?;
            }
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

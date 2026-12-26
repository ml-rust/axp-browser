//! Standard `Element.prototype` members:
//! `slot`, `scrollTop`/`scrollLeft`, `*AttributeNS`, `*AttributeNode`,
//! `getElementsByTagNameNS`, `insertAdjacentElement`, `getHTML`, and `checkVisibility`.

use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::dom::{NO_NODE, NodeKind, ShadowMode};
use crate::js::class_list::alloc_html_collection;
use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::dom_extras::computed_style::resolve_computed_style_data;
use crate::js::dom_extras::node_std::{alloc_detached_attr, inferred_element_ns, is_real_element};
use crate::js::dom_extras::outer_html::serialize_node;
use crate::js::ecmar_rt::{
    StatelessMethodFn, arg, arg_str, define_stateless_accessor, define_stateless_method, get_prop,
    get_vm_data, get_vm_data_mut, js_bool, js_null, js_num, js_str, js_undef, set_prop,
    set_vm_data, throw_dom_exception, type_error,
};
use crate::js::element::{
    ElementHandle, is_ancestor_or_too_deep, make_element_object, read_handle_from_value,
    require_live_handle,
};
use crate::js::iframe::with_doc_dom;
use crate::js::web_apis::arg_str_cow;

const MAX_COLLECTION_RESULTS: usize = 16_384;
const MAX_ANCESTOR_HOPS: usize = 512;

type NodeKey = (Option<u32>, u32, u32);

#[derive(Default)]
struct ScrollOffsetState {
    offsets: HashMap<NodeKey, (f64, f64)>,
}

fn node_key(h: &ElementHandle) -> NodeKey {
    (h.doc_id, h.slot, h.generation)
}

/// Install standard `Element.prototype` members.
pub(super) fn install_element_std_members(vm: &mut Vm, el_proto: Handle) -> EcmaResult<()> {
    set_vm_data(vm, ScrollOffsetState::default());
    define_stateless_accessor(vm, el_proto, "slot", Some(el_get_slot), Some(el_set_slot))?;
    define_stateless_accessor(
        vm,
        el_proto,
        "assignedSlot",
        Some(el_get_assigned_slot),
        None,
    )?;
    define_stateless_accessor(
        vm,
        el_proto,
        "scrollTop",
        Some(el_get_scroll_top),
        Some(el_set_scroll_top),
    )?;
    define_stateless_accessor(
        vm,
        el_proto,
        "scrollLeft",
        Some(el_get_scroll_left),
        Some(el_set_scroll_left),
    )?;
    let methods: [(&str, StatelessMethodFn); 9] = [
        ("getAttributeNS", el_get_attribute_ns),
        ("removeAttributeNS", el_remove_attribute_ns),
        ("hasAttributeNS", el_has_attribute_ns),
        ("getAttributeNode", el_get_attribute_node),
        ("setAttributeNode", el_set_attribute_node),
        ("getElementsByTagNameNS", el_get_elements_by_tag_name_ns),
        ("insertAdjacentElement", el_insert_adjacent_element),
        ("getHTML", el_get_html),
        ("checkVisibility", el_check_visibility),
    ];
    for (name, f) in methods {
        define_stateless_method(vm, el_proto, name, f)?;
    }
    Ok(())
}

fn el_get_assigned_slot(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let found = with_doc_dom(vm, h.doc_id, |state| {
        let node = state.dom.get_checked(h.slot, h.generation)?;
        if node.parent == NO_NODE {
            return None;
        }
        let target_name = node.attr("slot").unwrap_or("");
        let sr_slot = state.dom.get(node.parent)?.shadow_root?;
        let mut stack = vec![sr_slot];
        while let Some(idx) = stack.pop() {
            let Some(s) = state.dom.get(idx) else {
                continue;
            };
            if s.tag().is_some_and(|t| t.eq_ignore_ascii_case("slot")) {
                let slot_name = s.attr("name").unwrap_or("");
                if slot_name == target_name {
                    return Some(ElementHandle {
                        slot: s.slot_index,
                        generation: s.generation,
                        doc_id: h.doc_id,
                    });
                }
            }
            stack.extend(s.children.iter().rev().copied());
        }
        None
    })?;
    match found {
        Some(sh) => Ok(JsValue::from_handle(make_element_object(sh, vm)?)),
        None => Ok(js_null()),
    }
}

fn el_get_slot(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let val = with_doc_dom(vm, h.doc_id, |state| {
        state
            .dom
            .get_checked(h.slot, h.generation)
            .and_then(|n| n.attr("slot"))
            .unwrap_or("")
            .to_owned()
    })?;
    js_str(vm, &val)
}

fn el_set_slot(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let val = arg_str_cow(vm, args, 0);
    check_string_limit(&val, max_bytes, "slot")?;
    with_doc_dom(vm, h.doc_id, |state| {
        if let Some(n) = state.dom.get_mut(h.slot)
            && n.generation == h.generation
        {
            n.set_attr("slot", val.into_owned());
            state.dom_mutated = true;
        }
    })?;
    Ok(js_undef())
}

fn read_scroll_offset(vm: &Vm, h: &ElementHandle) -> (f64, f64) {
    get_vm_data::<ScrollOffsetState>(vm)
        .and_then(|st| st.offsets.get(&node_key(h)).copied())
        .unwrap_or((0.0, 0.0))
}

fn write_scroll_offset(vm: &mut Vm, h: &ElementHandle, x: f64, y: f64) {
    let cx = if x.is_finite() { x.max(0.0) } else { 0.0 };
    let cy = if y.is_finite() { y.max(0.0) } else { 0.0 };
    if let Some(st) = get_vm_data_mut::<ScrollOffsetState>(vm) {
        st.offsets.insert(node_key(h), (cx, cy));
    }
}

fn el_get_scroll_top(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    Ok(js_num(read_scroll_offset(vm, &h).1))
}

fn el_set_scroll_top(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let cur = read_scroll_offset(vm, &h);
    let y = vm.to_number(arg(args, 0));
    write_scroll_offset(vm, &h, cur.0, y);
    Ok(js_undef())
}

fn el_get_scroll_left(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    Ok(js_num(read_scroll_offset(vm, &h).0))
}

fn el_set_scroll_left(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let cur = read_scroll_offset(vm, &h);
    let x = vm.to_number(arg(args, 0));
    write_scroll_offset(vm, &h, x, cur.1);
    Ok(js_undef())
}

fn normalize_ns_arg(vm: &mut Vm, val: JsValue) -> Option<String> {
    if val.is_nullish() {
        return None;
    }
    let s = vm.format_value(val);
    (!s.is_empty()).then_some(s)
}

fn match_attr_ns(
    vm: &Vm,
    owner: &ElementHandle,
    attrs: &[(String, String)],
    ns_filter: Option<&str>,
    local_name: &str,
) -> Option<usize> {
    attrs.iter().position(|(k, _)| {
        let k_local = k.split_once(':').map_or(k.as_str(), |(_, l)| l);
        if k != local_name && k_local != local_name {
            return false;
        }
        let stored_ns = crate::js::dom_extras::attributes::lookup_attr_ns(vm, owner, k);
        stored_ns.as_deref() == ns_filter
    })
}

fn el_get_attribute_ns(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let ns_filter = normalize_ns_arg(vm, arg(args, 0));
    let local_name = arg_str_cow(vm, args, 1);
    let found = with_doc_dom(vm, h.doc_id, |state| {
        let node = state.dom.get_checked(h.slot, h.generation)?;
        let idx = match_attr_ns(vm, &h, &node.attrs, ns_filter.as_deref(), &local_name)?;
        node.attrs.get(idx).map(|(_, v)| v.clone())
    })?;
    match found {
        Some(v) => js_str(vm, &v),
        None => Ok(js_null()),
    }
}

fn el_has_attribute_ns(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let ns_filter = normalize_ns_arg(vm, arg(args, 0));
    let local_name = arg_str_cow(vm, args, 1);
    let has = with_doc_dom(vm, h.doc_id, |state| {
        state
            .dom
            .get_checked(h.slot, h.generation)
            .is_some_and(|n| {
                match_attr_ns(vm, &h, &n.attrs, ns_filter.as_deref(), &local_name).is_some()
            })
    })?;
    Ok(js_bool(has))
}

fn el_remove_attribute_ns(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let ns_filter = normalize_ns_arg(vm, arg(args, 0));
    let local_name = arg_str_cow(vm, args, 1);
    let removed_key = with_doc_dom(vm, h.doc_id, |state| {
        let node = state.dom.get_checked(h.slot, h.generation)?;
        let idx = match_attr_ns(vm, &h, &node.attrs, ns_filter.as_deref(), &local_name)?;
        let (k, old) = node.attrs.get(idx)?.clone();
        let node_mut = state.dom.get_mut(h.slot)?;
        node_mut.attrs.remove(idx);
        state
            .dom
            .note_index_attr_change(h.slot, &k, Some(old), None);
        state.dom_mutated = true;
        Some(k)
    })?;
    if let Some(k) = removed_key {
        crate::js::dom_extras::attributes::record_attr_ns(vm, &h, &k, None);
        crate::js::observer::record_attribute_mutation(vm, h, &k);
    }
    Ok(js_undef())
}

fn el_get_attribute_node(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let raw_name = arg_str(vm, args, 0);
    let is_xml = with_bridge(vm, |state| state.xml_docs.contains(&h.doc_id))?;
    let name = if is_xml {
        raw_name
    } else {
        raw_name.to_ascii_lowercase()
    };
    let found = with_doc_dom(vm, h.doc_id, |state| {
        let node = state.dom.get_checked(h.slot, h.generation)?;
        node.attrs
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(&name))
            .map(|(k, _)| k.clone())
    })?;
    let Some(attr_name) = found else {
        return Ok(js_null());
    };
    crate::js::dom_extras::attributes::get_or_alloc_owned_attr(vm, &h, this, &attr_name)
}

fn el_set_attribute_node(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let attr_val = arg(args, 0);
    let attr_obj = attr_val
        .as_handle()
        .ok_or_else(|| type_error("setAttributeNode requires an Attr object"))?;
    let cur_owner = get_prop(vm, attr_obj, "ownerElement")?;
    if !cur_owner.is_nullish()
        && let Some(owner_h) = read_handle_from_value(vm, cur_owner)
        && (owner_h.doc_id != h.doc_id
            || owner_h.slot != h.slot
            || owner_h.generation != h.generation)
    {
        return Err(throw_dom_exception(
            vm,
            "InUseAttributeError",
            "The node is in use elsewhere.",
        ));
    }
    let name_val = get_prop(vm, attr_obj, "name")?;
    let val_val = get_prop(vm, attr_obj, "value")?;
    let name = vm.format_value(name_val);
    let value = vm.format_value(val_val);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&name, max_bytes, "attribute name")?;
    check_string_limit(&value, max_bytes, "attribute value")?;
    let old = with_doc_dom(vm, h.doc_id, |state| {
        let node = state.dom.get_checked(h.slot, h.generation)?;
        let prev = node.attr(&name).map(str::to_owned);
        let node_mut = state.dom.get_mut(h.slot)?;
        node_mut.set_attr(&name, value.clone());
        state
            .dom
            .note_index_attr_change(h.slot, &name, prev.clone(), Some(value));
        state.dom_mutated = true;
        Some(prev)
    })?
    .flatten();
    set_prop(vm, attr_obj, "ownerElement", this)?;
    crate::js::dom_extras::attributes::cache_owned_attr(vm, &h, &name, attr_obj)?;
    crate::js::observer::record_attribute_mutation(vm, h, &name);
    match old {
        Some(prev) => {
            let prev_js = alloc_detached_attr(vm, None, None, &name, &name)?;
            if let Some(prev_obj) = prev_js.as_handle() {
                let pv = js_str(vm, &prev)?;
                set_prop(vm, prev_obj, "value", pv)?;
                set_prop(vm, prev_obj, "nodeValue", pv)?;
                set_prop(vm, prev_obj, "textContent", pv)?;
                set_prop(vm, prev_obj, "ownerElement", js_null())?;
            }
            Ok(prev_js)
        }
        None => Ok(js_null()),
    }
}

fn el_get_elements_by_tag_name_ns(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let ns_arg = arg(args, 0);
    let ns_filter: Option<String> = if ns_arg.is_nullish() {
        None
    } else {
        let s = vm.format_value(ns_arg);
        check_string_limit(&s, max_bytes, "namespaceURI")?;
        (!s.is_empty()).then_some(s)
    };
    let local_name = arg_str_cow(vm, args, 1);
    check_string_limit(&local_name, max_bytes, "localName")?;
    let ns_star = ns_filter.as_deref() == Some("*");
    let local_star = local_name == "*";
    let handles = with_doc_dom(vm, h.doc_id, |state| {
        let mut out = Vec::new();
        let Some(root) = state.dom.get_checked(h.slot, h.generation) else {
            return out;
        };
        let mut stack: Vec<u32> = root.children.iter().rev().copied().collect();
        while let Some(slot) = stack.pop() {
            if out.len() >= MAX_COLLECTION_RESULTS {
                break;
            }
            let Some(node) = state.dom.get(slot) else {
                continue;
            };
            if is_real_element(node)
                && let Some(tag) = node.tag()
            {
                let el_local = tag.split_once(':').map_or(tag, |(_, l)| l);
                if local_star || el_local == local_name.as_ref() {
                    let ns_ok = if ns_star {
                        true
                    } else {
                        let el_ns = inferred_element_ns(
                            &state.dom,
                            &state.element_namespaces,
                            h.doc_id,
                            slot,
                        );
                        el_ns.as_deref() == ns_filter.as_deref()
                    };
                    if ns_ok {
                        out.push(ElementHandle {
                            slot,
                            generation: node.generation,
                            doc_id: h.doc_id,
                        });
                    }
                }
            }
            stack.extend(node.children.iter().rev().copied());
        }
        out
    })?;
    let mut vals = Vec::with_capacity(handles.len());
    for item in handles {
        vals.push(JsValue::from_handle(make_element_object(item, vm)?));
    }
    Ok(JsValue::from_handle(alloc_html_collection(vm, vals)?))
}

fn el_insert_adjacent_element(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = require_live_handle(vm, this)?;
    let pos = arg_str(vm, args, 0).to_ascii_lowercase();
    if !matches!(
        pos.as_str(),
        "beforebegin" | "afterbegin" | "beforeend" | "afterend"
    ) {
        return Err(throw_dom_exception(
            vm,
            "SyntaxError",
            "The value provided is not one of 'beforeBegin', 'afterBegin', 'beforeEnd', or 'afterEnd'.",
        ));
    }
    let elem_val = arg(args, 1);
    let Some(elem) = read_handle_from_value(vm, elem_val) else {
        return Err(type_error("insertAdjacentElement requires an Element node"));
    };
    if elem.doc_id != target.doc_id {
        return Err(throw_dom_exception(
            vm,
            "HierarchyRequestError",
            "Element belongs to a different document.",
        ));
    }
    let inserted = with_doc_dom(vm, target.doc_id, |state| {
        if state
            .dom
            .get_checked(target.slot, target.generation)
            .is_none()
            || state.dom.get_checked(elem.slot, elem.generation).is_none()
        {
            return false;
        }
        match pos.as_str() {
            "beforebegin" | "afterend" => {
                let parent = state.dom.get(target.slot).map_or(NO_NODE, |n| n.parent);
                if parent == NO_NODE || is_ancestor_or_too_deep(&state.dom, elem.slot, parent) {
                    return false;
                }
                state.dom.detach(elem.slot);
                if pos == "beforebegin" {
                    let _ = state.dom.insert_before(parent, elem.slot, target.slot);
                } else {
                    let next_ref = state.dom.get(parent).and_then(|p| {
                        let idx = p.children.iter().position(|&c| c == target.slot)?;
                        p.children.get(idx + 1).copied()
                    });
                    match next_ref {
                        Some(r) => {
                            let _ = state.dom.insert_before(parent, elem.slot, r);
                        }
                        None => state.dom.append_child(parent, elem.slot),
                    }
                }
                state.dom_mutated = true;
                true
            }
            "afterbegin" => {
                if is_ancestor_or_too_deep(&state.dom, elem.slot, target.slot) {
                    return false;
                }
                state.dom.detach(elem.slot);
                let first = state
                    .dom
                    .get(target.slot)
                    .and_then(|n| n.children.first().copied());
                match first {
                    Some(f) => {
                        let _ = state.dom.insert_before(target.slot, elem.slot, f);
                    }
                    None => state.dom.append_child(target.slot, elem.slot),
                }
                state.dom_mutated = true;
                true
            }
            _ => {
                if is_ancestor_or_too_deep(&state.dom, elem.slot, target.slot) {
                    return false;
                }
                state.dom.detach(elem.slot);
                state.dom.append_child(target.slot, elem.slot);
                state.dom_mutated = true;
                true
            }
        }
    })?;
    Ok(if inserted { elem_val } else { js_null() })
}

fn el_get_html(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let serializable_shadow_roots = arg(args, 0)
        .as_handle()
        .and_then(|opts| get_prop(vm, opts, "serializableShadowRoots").ok())
        .is_some_and(|v| vm.is_truthy(v));
    let html = with_doc_dom(vm, h.doc_id, |state| {
        let mut out = String::new();
        if let Some((sr_slot, mode)) = state.dom.shadow_root(h.slot)
            && serializable_shadow_roots
            && mode == ShadowMode::Open
        {
            out.push_str("<template shadowrootmode=\"open\">");
            if let Some(sr_node) = state.dom.get(sr_slot) {
                for &child in &sr_node.children {
                    serialize_node(&state.dom, child, &mut out, 0);
                }
            }
            out.push_str("</template>");
        }
        if let Some(node) = state.dom.get_checked(h.slot, h.generation) {
            for &child in &node.children {
                serialize_node(&state.dom, child, &mut out, 0);
            }
        }
        out
    })?;
    js_str(vm, &html)
}

fn el_check_visibility(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let opts = arg(args, 0).as_handle();
    let check_vis = opts
        .and_then(|o| get_prop(vm, o, "visibilityProperty").ok())
        .is_some_and(|v| vm.is_truthy(v));
    let check_op = opts
        .and_then(|o| get_prop(vm, o, "opacityProperty").ok())
        .is_some_and(|v| vm.is_truthy(v));
    let connected = with_doc_dom(vm, h.doc_id, |state| {
        let doc_slot = state.dom.document_slot();
        let mut cur = h.slot;
        for _ in 0..MAX_ANCESTOR_HOPS {
            if cur == doc_slot {
                return true;
            }
            let Some(node) = state.dom.get(cur) else {
                return false;
            };
            if matches!(node.kind, NodeKind::ShadowRoot(_)) {
                return true;
            }
            if node.parent == NO_NODE {
                return false;
            }
            cur = node.parent;
        }
        false
    })?;
    if !connected {
        return Ok(js_bool(false));
    }
    let data = resolve_computed_style_data(vm, &h);
    if data
        .props
        .get("display")
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("none"))
    {
        return Ok(js_bool(false));
    }
    if check_vis
        && data.props.get("visibility").is_some_and(|v| {
            let t = v.trim();
            t.eq_ignore_ascii_case("hidden") || t.eq_ignore_ascii_case("collapse")
        })
    {
        return Ok(js_bool(false));
    }
    if check_op
        && data
            .props
            .get("opacity")
            .and_then(|v| v.trim().parse::<f64>().ok())
            .is_some_and(|op| op <= 0.0)
    {
        return Ok(js_bool(false));
    }
    Ok(js_bool(true))
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::realm::FrameJsRealm;

    fn run(html: &str, script: &str) -> String {
        let mut dom = parse_html_chunked(html);
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                script,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .expect("eval element_std test");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        dom.text_content(out_slot.slot_index)
    }

    #[test]
    fn element_and_html_element_standard_members() {
        let res = run(
            r#"<!doctype html><html><body>
                <div id="host" slot="header"><span>hi</span><svg><circle></circle></svg></div>
                <div id="hid" style="display:none"></div>
                <div id="pop" popover></div>
                <img id="img" src="a.png">
                <div id="out"></div>
            </body></html>"#,
            r##"
            var host = document.getElementById("host");
            host.setAttributeNS("http://www.w3.org/1999/xlink", "xlink:href", "#x");
            var nsVal = host.getAttributeNS("http://www.w3.org/1999/xlink", "href");
            var nsHas = host.hasAttributeNS("http://www.w3.org/1999/xlink", "href");
            host.removeAttributeNS("http://www.w3.org/1999/xlink", "href");
            var nsRemoved = !host.hasAttributeNS("http://www.w3.org/1999/xlink", "href");
            var attr = document.createAttribute("data-k");
            attr.value = "v1";
            host.setAttributeNode(attr);
            var attrOk = host.getAttributeNode("data-k").value === "v1";
            var circles = host.getElementsByTagNameNS("http://www.w3.org/2000/svg", "circle").length;
            var p = document.createElement("p");
            host.insertAdjacentElement("beforeend", p);
            var badPos = false;
            try { host.insertAdjacentElement("nope", p); } catch (e) { badPos = e.name === "SyntaxError"; }
            var sr = host.attachShadow({ mode: "open" });
            sr.innerHTML = "<b>s</b>";
            var ghtml = host.getHTML({ serializableShadowRoots: true }).indexOf("shadowrootmode=\"open\"") !== -1;
            host.scrollLeft = 42;
            host.scrollTop = 17;
            var vis = host.checkVisibility() && !document.getElementById("hid").checkVisibility() && !document.createElement("div").checkVisibility();
            var drag = document.getElementById("img").draggable && !host.draggable;
            var spell = host.spellcheck;
            host.spellcheck = false;
            var pop = document.getElementById("pop");
            var events = [];
            pop.addEventListener("beforetoggle", function(e) { events.push("b:" + e.oldState + "->" + e.newState); });
            pop.addEventListener("toggle", function(e) { events.push("t:" + e.oldState + "->" + e.newState); });
            pop.showPopover();
            pop.togglePopover(false);
            var popNo = false;
            try { host.showPopover(); } catch (e) { popNo = e.name === "NotSupportedError"; }
            var customHost = document.createElement("my-host");
            var internals = customHost.attachInternals();
            internals.states.add("active");
            var intDup = false;
            try { customHost.attachInternals(); } catch (e) { intDup = e.name === "NotSupportedError"; }
            var intNonCustom = false;
            try { host.attachInternals(); } catch (e) { intNonCustom = e.name === "NotSupportedError"; }
            document.getElementById("out").textContent = [
                host.slot, nsVal, nsHas, nsRemoved, attrOk, circles, badPos, ghtml,
                host.scrollLeft, host.scrollTop, vis, drag, spell, host.spellcheck,
                pop.popover, events.join(","), popNo,
                internals.shadowRoot === null, internals.states.has("active"), intDup && intNonCustom
            ].join("|");
            "##,
        );
        assert_eq!(
            res,
            "header|#x|true|true|true|1|true|true|42|17|true|true|true|false|auto|b:closed->open,t:closed->open,b:open->closed,t:open->closed|true|true|true|true"
        );
    }
}

//! DOM element traversal, form, table, dataset, and focus/scroll helpers.

use std::borrow::Cow;

use ecmar::heap::{HeapObject, JsProxy};
use ecmar::{EcmaResult, JsValue, Vm};

use crate::css::selector_list_matches;
use crate::dom::{NO_NODE, NodeKind, NodeSlot, ShadowMode, SlabDom};
use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, arg_bool, arg_str, define_method, dom_exception,
    install_host_data_object, js_bool, js_null, js_num, js_str, js_undef, type_error,
};
use crate::js::element::{
    ElementHandle, is_ancestor_or_too_deep, make_element_object, read_handle_from_value,
    require_live_handle,
};
use crate::js::iframe::{get_or_create_child_document, with_doc_dom};
use crate::js::web_apis::{
    arg_str_cow, classify_simple_selector, parse_selector_cached, simple_selector_matches,
};

const MAX_DESCENDANT_VISITS: usize = 65_536;
const MAX_DESCENDANT_RESULTS: usize = 4_096;
const MAX_ANCESTOR_HOPS: usize = 512;
fn tag_ns(tag: &str) -> Option<&'static str> {
    if tag.eq_ignore_ascii_case("math") {
        return Some("http://www.w3.org/1998/Math/MathML");
    }
    let mut buf = [0u8; 16];
    let bytes = tag.as_bytes();
    if bytes.len() > buf.len() {
        return None;
    }
    for (dst, &src) in buf.iter_mut().zip(bytes) {
        *dst = src.to_ascii_lowercase();
    }
    match &buf[..bytes.len()] {
        b"svg" | b"g" | b"path" | b"rect" | b"circle" | b"line" | b"polyline" | b"polygon"
        | b"ellipse" | b"text" | b"tspan" | b"defs" | b"clippath" | b"mask" | b"lineargradient"
        | b"radialgradient" | b"stop" | b"use" | b"symbol" | b"title" | b"desc"
        | b"foreignobject" | b"marker" | b"pattern" | b"filter" | b"image" => {
            Some("http://www.w3.org/2000/svg")
        }
        _ => None,
    }
}

fn el_child_handles_array(
    vm: &mut Vm,
    this: JsValue,
    tag_filter: Option<&str>,
) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let list = with_doc_dom(vm, h.doc_id, |st| {
        let Some(n) = st.dom.get_checked(h.slot, h.generation) else {
            return Vec::new();
        };
        n.children
            .iter()
            .filter_map(|&idx| {
                let c = st.dom.get(idx)?;
                let keep =
                    tag_filter.is_none_or(|t| c.tag().is_some_and(|x| x.eq_ignore_ascii_case(t)));
                keep.then_some(ElementHandle {
                    slot: c.slot_index,
                    generation: c.generation,
                    doc_id: h.doc_id,
                })
            })
            .collect()
    })?;
    handles_to_js_array(vm, list)
}

fn handle_to_js_or_null(vm: &mut Vm, found: Option<ElementHandle>) -> EcmaResult<JsValue> {
    match found {
        Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
        None => Ok(js_null()),
    }
}

pub(super) fn el_noop(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_undef())
}

pub(super) fn el_get_scroll_top(
    _vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    Ok(js_num(0.0))
}

pub(super) fn el_set_scroll_top(
    _vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    Ok(js_undef())
}

pub(super) fn el_get_checked(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let checked = with_doc_dom(vm, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .is_some_and(|n| n.attr("checked").is_some())
    })?;
    Ok(js_bool(checked))
}

pub(super) fn el_set_checked(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let checked = arg_bool(vm, args, 0);
    with_doc_dom(vm, handle.doc_id, |state| {
        if let Some(n) = state.dom.get_mut(handle.slot)
            && n.generation == handle.generation
        {
            if checked {
                n.set_attr("checked", String::new());
            } else {
                n.remove_attr("checked");
            }
            state.dom_mutated = true;
        }
    })?;
    Ok(js_undef())
}

fn data_attr_key(prop: &str) -> String {
    let mut out = String::from("data-");
    for ch in prop.chars() {
        if ch.is_ascii_uppercase() {
            out.push('-');
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

fn dataset_get(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(h) = read_handle_from_value(vm, arg(args, 0)) else {
        return Ok(js_undef());
    };
    let attr = data_attr_key(&arg_str(vm, args, 1));
    let val = with_doc_dom(vm, h.doc_id, |st| {
        st.dom
            .get_checked(h.slot, h.generation)
            .and_then(|n| n.attr(&attr))
            .map(str::to_owned)
    })?;
    match val {
        Some(v) => js_str(vm, &v),
        None => Ok(js_undef()),
    }
}

fn dataset_set(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(h) = read_handle_from_value(vm, arg(args, 0)) else {
        return Ok(js_bool(false));
    };
    let attr = data_attr_key(&arg_str(vm, args, 1));
    let val = arg_str(vm, args, 2);
    with_doc_dom(vm, h.doc_id, |st| {
        if let Some(n) = st.dom.get_mut(h.slot)
            && n.generation == h.generation
        {
            n.set_attr(&attr, val);
            st.dom_mutated = true;
        }
    })?;
    Ok(js_bool(true))
}

pub(super) fn el_get_dataset(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let target = install_host_data_object(vm, vm.object_proto(), handle)?;
    let handler = alloc_object(vm)?;
    define_method(vm, handler, "get", Box::new(dataset_get))?;
    define_method(vm, handler, "set", Box::new(dataset_set))?;
    let proxy = vm.heap.alloc(HeapObject::Proxy(JsProxy {
        target: JsValue::from_handle(target),
        handler: JsValue::from_handle(handler),
        revoked: false,
    }))?;
    Ok(JsValue::from_handle(proxy))
}

pub(super) fn el_replace_child(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let parent = require_live_handle(vm, this)?;
    let new_c = read_handle_from_value(vm, arg(args, 0))
        .ok_or_else(|| type_error("replaceChild requires newChild node"))?;
    let old_val = arg(args, 1);
    let old_c = read_handle_from_value(vm, old_val)
        .ok_or_else(|| type_error("replaceChild requires oldChild node"))?;
    let ok = with_doc_dom(vm, parent.doc_id, |st| {
        if st
            .dom
            .get_checked(old_c.slot, old_c.generation)
            .is_none_or(|n| n.parent != parent.slot)
        {
            return false;
        }
        st.dom.insert_before(parent.slot, new_c.slot, old_c.slot);
        st.dom.detach(old_c.slot);
        st.dom_mutated = true;
        true
    })?;
    if !ok {
        return Err(dom_exception("NotFoundError", "oldChild not found"));
    }
    Ok(old_val)
}

pub(super) fn el_get_tbodies(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    el_child_handles_array(vm, this, Some("tbody"))
}

fn el_insert_row_or_cell(vm: &mut Vm, this: JsValue, tag: &str) -> EcmaResult<JsValue> {
    let parent = require_live_handle(vm, this)?;
    let h = with_doc_dom(vm, parent.doc_id, |st| {
        let slot = st.dom.alloc_slot(
            NodeKind::Element {
                tag: tag.to_owned(),
            },
            Vec::new(),
        );
        let generation = st.dom.get(slot).map_or(0, |n| n.generation);
        st.dom.append_child(parent.slot, slot);
        st.dom_mutated = true;
        ElementHandle {
            slot,
            generation,
            doc_id: parent.doc_id,
        }
    })?;
    Ok(JsValue::from_handle(make_element_object(h, vm)?))
}

pub(super) fn el_insert_row(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    el_insert_row_or_cell(vm, this, "tr")
}

pub(super) fn el_insert_cell(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    el_insert_row_or_cell(vm, this, "td")
}

fn el_sibling_step(
    vm: &mut Vm,
    this: JsValue,
    forward: bool,
    elements_only: bool,
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let found = with_doc_dom(vm, handle.doc_id, |st| {
        let node = st.dom.get_checked(handle.slot, handle.generation)?;
        let mut cur = if forward {
            node.next_sibling
        } else {
            node.prev_sibling
        };
        while cur != NO_NODE {
            let s = st.dom.get(cur)?;
            if !elements_only || matches!(s.kind, NodeKind::Element { .. }) {
                return Some(ElementHandle {
                    slot: s.slot_index,
                    generation: s.generation,
                    doc_id: handle.doc_id,
                });
            }
            cur = if forward {
                s.next_sibling
            } else {
                s.prev_sibling
            };
        }
        None
    })?;
    handle_to_js_or_null(vm, found)
}

pub(super) fn el_get_next_el_sib(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    el_sibling_step(vm, this, true, true)
}

pub(super) fn el_get_prev_el_sib(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    el_sibling_step(vm, this, false, true)
}

pub(super) fn el_get_next_sib(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    el_sibling_step(vm, this, true, false)
}

pub(super) fn el_get_prev_sib(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    el_sibling_step(vm, this, false, false)
}

fn el_last_child_step(vm: &mut Vm, this: JsValue, elements_only: bool) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let found = with_doc_dom(vm, h.doc_id, |st| {
        let node = st.dom.get_checked(h.slot, h.generation)?;
        node.children.iter().rev().find_map(|&idx| {
            let s = st.dom.get(idx)?;
            (!elements_only || matches!(s.kind, NodeKind::Element { .. })).then_some(
                ElementHandle {
                    slot: s.slot_index,
                    generation: s.generation,
                    doc_id: h.doc_id,
                },
            )
        })
    })?;
    handle_to_js_or_null(vm, found)
}

pub(super) fn el_get_last_child(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    el_last_child_step(vm, this, false)
}

pub(super) fn el_get_last_el_child(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    el_last_child_step(vm, this, true)
}

pub(crate) fn el_get_child_nodes(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    el_child_handles_array(vm, this, None)
}

pub(super) fn el_get_node_type(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let nt = with_doc_dom(vm, handle.doc_id, |st| {
        let Some(n) = st.dom.get_checked(handle.slot, handle.generation) else {
            return 0.0;
        };
        match &n.kind {
            NodeKind::Element { tag } if tag == "#fragment" => 11.0,
            NodeKind::Element { .. } => 1.0,
            NodeKind::Text(_) => 3.0,
            NodeKind::Document => 9.0,
            NodeKind::ShadowRoot(_) => 11.0,
            _ => 8.0,
        }
    })?;
    Ok(js_num(nt))
}

pub(super) fn el_get_node_name(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let name = with_doc_dom(vm, handle.doc_id, |st| {
        let Some(n) = st.dom.get_checked(handle.slot, handle.generation) else {
            return String::new();
        };
        match &n.kind {
            NodeKind::Element { tag } if tag == "#fragment" => "#document-fragment".to_owned(),
            NodeKind::Element { tag } => tag.to_ascii_uppercase(),
            NodeKind::Text(_) => "#text".to_owned(),
            NodeKind::Document => "#document".to_owned(),
            NodeKind::ShadowRoot(_) => "#document-fragment".to_owned(),
            _ => "#comment".to_owned(),
        }
    })?;
    js_str(vm, &name)
}

pub(super) fn el_get_owner_doc(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    if let Ok(handle) = require_live_handle(vm, this)
        && let Some(doc_id) = handle.doc_id
    {
        let frame_gen =
            with_bridge(vm, |st| st.child_frames.get(&doc_id).map(|c| c.generation))?.unwrap_or(0);
        let doc = get_or_create_child_document(vm, doc_id, frame_gen)?;
        return Ok(JsValue::from_handle(doc));
    }
    Ok(vm.get_global("document").unwrap_or_else(js_null))
}

fn el_parent_step(vm: &mut Vm, this: JsValue, elements_only: bool) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let mut is_doc_parent = false;
    let found = with_doc_dom(vm, h.doc_id, |st| {
        let node = st.dom.get_checked(h.slot, h.generation)?;
        if node.parent == NO_NODE {
            return None;
        }
        let parent = st.dom.get(node.parent)?;
        if !elements_only && matches!(parent.kind, NodeKind::Document) {
            is_doc_parent = true;
            return None;
        }
        (!elements_only || matches!(parent.kind, NodeKind::Element { .. })).then_some(
            ElementHandle {
                slot: parent.slot_index,
                generation: parent.generation,
                doc_id: h.doc_id,
            },
        )
    })?;
    if is_doc_parent {
        return el_get_owner_doc(vm, this, &[]);
    }
    handle_to_js_or_null(vm, found)
}

pub(super) fn el_get_parent_node(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    el_parent_step(vm, this, false)
}

pub(super) fn el_get_parent_element(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    el_parent_step(vm, this, true)
}

pub(super) fn el_get_is_connected(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let connected = with_doc_dom(vm, h.doc_id, |st| {
        st.dom.get_checked(h.slot, h.generation)?;
        let doc_slot = st.dom.document_slot();
        let mut cur = h.slot;
        for _ in 0..MAX_ANCESTOR_HOPS {
            if cur == doc_slot {
                return Some(());
            }
            let n = st.dom.get(cur)?;
            cur = if n.parent == NO_NODE {
                n.shadow_host?
            } else {
                n.parent
            };
        }
        None
    })?
    .is_some();
    Ok(js_bool(connected))
}

pub(super) fn el_get_namespace_uri(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let ns = with_doc_dom(vm, h.doc_id, |st| {
        let node = st.dom.get_checked(h.slot, h.generation)?;
        let NodeKind::Element { tag } = &node.kind else {
            return None;
        };
        if tag == "#fragment" {
            return None;
        }
        if let Some(uri) = tag_ns(tag) {
            return Some(uri);
        }
        let mut cur = node.parent;
        for _ in 0..MAX_ANCESTOR_HOPS {
            let Some(anc) = st.dom.get(cur) else { break };
            if let Some(t) = anc.tag() {
                if t.eq_ignore_ascii_case("foreignobject") {
                    return Some("http://www.w3.org/1999/xhtml");
                }
                if let Some(uri) = tag_ns(t) {
                    return Some(uri);
                }
            }
            cur = anc.parent;
        }
        Some("http://www.w3.org/1999/xhtml")
    })?;
    ns.map_or_else(|| Ok(js_null()), |uri| js_str(vm, uri))
}

fn check_arg_cow<'a>(vm: &'a Vm, args: &[JsValue], label: &str) -> EcmaResult<Cow<'a, str>> {
    let raw = arg_str_cow(vm, args, 0);
    let max_bytes = with_bridge(vm, |st| st.limits.max_string_bytes)?;
    check_string_limit(&raw, max_bytes, label)?;
    Ok(raw)
}

pub(super) fn el_has_attribute(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let name = check_arg_cow(vm, args, "attribute name")?;
    let has = with_doc_dom(vm, handle.doc_id, |st| {
        st.dom
            .get_checked(handle.slot, handle.generation)
            .is_some_and(|n| n.attr(&name).is_some())
    })?;
    Ok(js_bool(has))
}

fn find_descendants(
    dom: &SlabDom,
    root_slot: u32,
    doc_id: Option<u32>,
    limit: usize,
    predicate: impl Fn(&NodeSlot) -> bool,
) -> Vec<ElementHandle> {
    let mut results = Vec::new();
    let Some(root) = dom.get(root_slot) else {
        return results;
    };
    let mut stack: Vec<u32> = root.children.iter().rev().copied().collect();
    let mut visited = 0usize;
    while let Some(idx) = stack.pop() {
        if visited >= MAX_DESCENDANT_VISITS || results.len() >= limit {
            break;
        }
        let Some(slot) = dom.get(idx) else {
            continue;
        };
        visited = visited.saturating_add(1);
        if matches!(slot.kind, NodeKind::ShadowRoot(ShadowMode::Closed)) {
            continue;
        }
        if matches!(slot.kind, NodeKind::Element { .. }) && predicate(slot) {
            results.push(ElementHandle {
                slot: slot.slot_index,
                generation: slot.generation,
                doc_id,
            });
            if results.len() >= limit {
                break;
            }
        }
        for &child in slot.children.iter().rev() {
            stack.push(child);
        }
    }
    results
}

fn handles_to_js_array(vm: &mut Vm, handles: Vec<ElementHandle>) -> EcmaResult<JsValue> {
    let mut vals = Vec::with_capacity(handles.len());
    for h in handles {
        vals.push(JsValue::from_handle(make_element_object(h, vm)?));
    }
    Ok(JsValue::from_handle(alloc_array(vm, vals)?))
}

fn query_selector_handles(
    vm: &Vm,
    this: JsValue,
    args: &[JsValue],
    limit: usize,
) -> EcmaResult<Vec<ElementHandle>> {
    let handle = require_live_handle(vm, this)?;
    let selector = check_arg_cow(vm, args, "selector")?;
    if let Some(simple) = classify_simple_selector(&selector) {
        return with_doc_dom(vm, handle.doc_id, |st| {
            find_descendants(&st.dom, handle.slot, handle.doc_id, limit, |slot| {
                simple_selector_matches(slot, simple)
            })
        });
    }
    let list = parse_selector_cached(&selector)
        .map_err(|()| dom_exception("SyntaxError", "invalid selector"))?;
    with_doc_dom(vm, handle.doc_id, |st| {
        find_descendants(&st.dom, handle.slot, handle.doc_id, limit, |slot| {
            selector_list_matches(&st.dom, slot.slot_index, &list)
        })
    })
}

pub(super) fn el_query_selector(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let found = query_selector_handles(vm, this, args, 1)?
        .into_iter()
        .next();
    handle_to_js_or_null(vm, found)
}

pub(super) fn el_query_selector_all(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handles = query_selector_handles(vm, this, args, MAX_DESCENDANT_RESULTS)?;
    handles_to_js_array(vm, handles)
}

fn el_matching_descendants(
    vm: &Vm,
    this: JsValue,
    args: &[JsValue],
    label: &str,
    by_class: bool,
) -> EcmaResult<Vec<ElementHandle>> {
    let handle = require_live_handle(vm, this)?;
    let raw = check_arg_cow(vm, args, label)?;
    let wanted: Vec<&str> = if by_class {
        raw.split_ascii_whitespace().collect()
    } else {
        Vec::new()
    };
    if by_class && wanted.is_empty() {
        return Ok(Vec::new());
    }
    let match_all = !by_class && raw.as_ref() == "*";
    with_doc_dom(vm, handle.doc_id, |st| {
        find_descendants(
            &st.dom,
            handle.slot,
            handle.doc_id,
            MAX_DESCENDANT_RESULTS,
            |slot| {
                if by_class {
                    slot.attr("class").is_some_and(|cls| {
                        wanted
                            .iter()
                            .all(|w| cls.split_ascii_whitespace().any(|c| c == *w))
                    })
                } else {
                    match_all || slot.tag().is_some_and(|t| t.eq_ignore_ascii_case(&raw))
                }
            },
        )
    })
}

pub(super) fn el_get_elements_by_tag_name(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handles = el_matching_descendants(vm, this, args, "tag name", false)?;
    handles_to_js_array(vm, handles)
}

pub(super) fn el_get_elements_by_class_name(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handles = el_matching_descendants(vm, this, args, "class name", true)?;
    handles_to_js_array(vm, handles)
}

pub(super) fn el_replace_children(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let parent = require_live_handle(vm, this)?;
    let max_bytes = with_bridge(vm, |st| st.limits.max_string_bytes)?;
    let mut new_items: Vec<(Option<ElementHandle>, Option<String>)> =
        Vec::with_capacity(args.len());
    for &item in args {
        if let Some(child) = read_handle_from_value(vm, item) {
            new_items.push((Some(child), None));
        } else {
            let text = vm.format_value(item);
            check_string_limit(&text, max_bytes, "replaceChildren text")?;
            new_items.push((None, Some(text)));
        }
    }
    let removed_iframes = with_doc_dom(vm, parent.doc_id, |st| {
        let Some(node) = st.dom.get_checked(parent.slot, parent.generation) else {
            return Some(Vec::new());
        };
        for (handle_opt, _) in &new_items {
            if let Some(child) = handle_opt
                && (child.doc_id != parent.doc_id
                    || st.dom.get_checked(child.slot, child.generation).is_none()
                    || is_ancestor_or_too_deep(&st.dom, child.slot, parent.slot))
            {
                return None;
            }
        }
        let existing = node.children.clone();
        let kept_slots: Vec<u32> = new_items
            .iter()
            .filter_map(|(h, _)| h.as_ref().map(|el| el.slot))
            .collect();
        let dropped: Vec<u32> = existing
            .iter()
            .copied()
            .filter(|s| !kept_slots.contains(s))
            .collect();
        let iframes = crate::js::iframe_globals::collect_removed_iframes(&st.dom, &dropped);
        for child in existing {
            st.dom.detach(child);
        }
        for (handle_opt, text_opt) in new_items {
            if let Some(child) = handle_opt {
                st.dom.append_child(parent.slot, child.slot);
            } else if let Some(text) = text_opt {
                let txt_slot = st.dom.alloc_slot(NodeKind::Text(text), Vec::new());
                st.dom.append_child(parent.slot, txt_slot);
            }
        }
        st.dom_mutated = true;
        Some(iframes)
    })?;
    let Some(removed_iframes) = removed_iframes else {
        return Err(dom_exception(
            "HierarchyRequestError",
            "invalid child node in replaceChildren",
        ));
    };
    crate::js::iframe_globals::cleanup_removed_iframes(vm, parent.doc_id, &removed_iframes);
    Ok(js_undef())
}

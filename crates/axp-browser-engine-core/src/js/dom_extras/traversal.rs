//! DOM element traversal, form, table, dataset, and focus/scroll helpers.

use ecmar::heap::{HeapObject, JsProxy};
use ecmar::{EcmaResult, JsValue, Vm};

use crate::css::{parse_selector_list_strict, selector_list_matches};
use crate::dom::{NO_NODE, NodeKind, NodeSlot, ShadowMode, SlabDom, parse_html_chunked};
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

use super::element::clone_subtree_into;

const MAX_DESCENDANT_VISITS: usize = 65_536;
const MAX_DESCENDANT_RESULTS: usize = 4_096;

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
    let handle = require_live_handle(vm, this)?;
    let handles = with_doc_dom(vm, handle.doc_id, |st| {
        st.dom
            .get_checked(handle.slot, handle.generation)
            .map_or_else(Vec::new, |n| {
                n.children
                    .iter()
                    .filter_map(|&idx| {
                        let c = st.dom.get(idx)?;
                        c.tag()
                            .is_some_and(|t| t.eq_ignore_ascii_case("tbody"))
                            .then_some(ElementHandle {
                                slot: c.slot_index,
                                generation: c.generation,
                                doc_id: handle.doc_id,
                            })
                    })
                    .collect()
            })
    })?;
    handles_to_js_array(vm, handles)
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
        let parent = st.dom.get(node.parent)?;
        let pos = parent.children.iter().position(|&c| c == handle.slot)?;
        let slice = if forward {
            &parent.children[pos + 1..]
        } else {
            &parent.children[..pos]
        };
        let iter: Box<dyn Iterator<Item = &u32>> = if forward {
            Box::new(slice.iter())
        } else {
            Box::new(slice.iter().rev())
        };
        for &idx in iter {
            if let Some(s) = st.dom.get(idx)
                && (!elements_only || matches!(s.kind, NodeKind::Element { .. }))
            {
                return Some(ElementHandle {
                    slot: s.slot_index,
                    generation: s.generation,
                    doc_id: handle.doc_id,
                });
            }
        }
        None
    })?;
    match found {
        Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
        None => Ok(js_null()),
    }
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

pub(super) fn el_get_last_child(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let found = with_doc_dom(vm, handle.doc_id, |st| {
        let node = st.dom.get_checked(handle.slot, handle.generation)?;
        let &idx = node.children.last()?;
        let s = st.dom.get(idx)?;
        Some(ElementHandle {
            slot: s.slot_index,
            generation: s.generation,
            doc_id: handle.doc_id,
        })
    })?;
    match found {
        Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
        None => Ok(js_null()),
    }
}

pub(super) fn el_get_last_el_child(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let found = with_doc_dom(vm, handle.doc_id, |st| {
        let node = st.dom.get_checked(handle.slot, handle.generation)?;
        node.children.iter().rev().find_map(|&idx| {
            let s = st.dom.get(idx)?;
            matches!(s.kind, NodeKind::Element { .. }).then_some(ElementHandle {
                slot: s.slot_index,
                generation: s.generation,
                doc_id: handle.doc_id,
            })
        })
    })?;
    match found {
        Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
        None => Ok(js_null()),
    }
}

pub(crate) fn el_get_child_nodes(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let handles = with_doc_dom(vm, handle.doc_id, |st| {
        st.dom
            .get_checked(handle.slot, handle.generation)
            .map_or_else(Vec::new, |n| {
                n.children
                    .iter()
                    .filter_map(|&idx| {
                        let s = st.dom.get(idx)?;
                        Some(ElementHandle {
                            slot: s.slot_index,
                            generation: s.generation,
                            doc_id: handle.doc_id,
                        })
                    })
                    .collect()
            })
    })?;
    handles_to_js_array(vm, handles)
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

pub(super) fn el_get_parent_node(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let found = with_doc_dom(vm, handle.doc_id, |st| {
        let node = st.dom.get_checked(handle.slot, handle.generation)?;
        if node.parent == NO_NODE {
            return None;
        }
        let parent = st.dom.get(node.parent)?;
        Some(ElementHandle {
            slot: parent.slot_index,
            generation: parent.generation,
            doc_id: handle.doc_id,
        })
    })?;
    match found {
        Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
        None => Ok(js_null()),
    }
}

pub(super) fn el_get_parent_element(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let found = with_doc_dom(vm, handle.doc_id, |st| {
        let node = st.dom.get_checked(handle.slot, handle.generation)?;
        if node.parent == NO_NODE {
            return None;
        }
        let parent = st.dom.get(node.parent)?;
        matches!(parent.kind, NodeKind::Element { .. }).then_some(ElementHandle {
            slot: parent.slot_index,
            generation: parent.generation,
            doc_id: handle.doc_id,
        })
    })?;
    match found {
        Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
        None => Ok(js_null()),
    }
}

pub(super) fn el_has_attribute(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let name = arg_str(vm, args, 0);
    let max_bytes = with_bridge(vm, |st| st.limits.max_string_bytes)?;
    check_string_limit(&name, max_bytes, "attribute name")?;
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

fn parse_selector_arg(vm: &Vm, args: &[JsValue]) -> EcmaResult<crate::css::SelectorList> {
    let selector = arg_str(vm, args, 0);
    let max_bytes = with_bridge(vm, |st| st.limits.max_string_bytes)?;
    check_string_limit(&selector, max_bytes, "selector")?;
    parse_selector_list_strict(&selector)
        .map_err(|()| dom_exception("SyntaxError", "invalid selector"))
}

pub(super) fn el_query_selector(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let list = parse_selector_arg(vm, args)?;
    let found = with_doc_dom(vm, handle.doc_id, |st| {
        find_descendants(&st.dom, handle.slot, handle.doc_id, 1, |slot| {
            selector_list_matches(&st.dom, slot.slot_index, &list)
        })
        .into_iter()
        .next()
    })?;
    match found {
        Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
        None => Ok(js_null()),
    }
}

pub(super) fn el_query_selector_all(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let list = parse_selector_arg(vm, args)?;
    let handles = with_doc_dom(vm, handle.doc_id, |st| {
        find_descendants(
            &st.dom,
            handle.slot,
            handle.doc_id,
            MAX_DESCENDANT_RESULTS,
            |slot| selector_list_matches(&st.dom, slot.slot_index, &list),
        )
    })?;
    handles_to_js_array(vm, handles)
}

pub(super) fn el_get_elements_by_tag_name(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let tag = arg_str(vm, args, 0);
    let max_bytes = with_bridge(vm, |st| st.limits.max_string_bytes)?;
    check_string_limit(&tag, max_bytes, "tag name")?;
    let match_all = tag == "*";
    let handles = with_doc_dom(vm, handle.doc_id, |st| {
        find_descendants(
            &st.dom,
            handle.slot,
            handle.doc_id,
            MAX_DESCENDANT_RESULTS,
            |slot| match_all || slot.tag().is_some_and(|t| t.eq_ignore_ascii_case(&tag)),
        )
    })?;
    handles_to_js_array(vm, handles)
}

pub(super) fn el_get_elements_by_class_name(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let raw = arg_str(vm, args, 0);
    let max_bytes = with_bridge(vm, |st| st.limits.max_string_bytes)?;
    check_string_limit(&raw, max_bytes, "class name")?;
    let wanted: Vec<&str> = raw.split_ascii_whitespace().collect();
    if wanted.is_empty() {
        return Ok(JsValue::from_handle(alloc_array(vm, Vec::new())?));
    }
    let handles = with_doc_dom(vm, handle.doc_id, |st| {
        find_descendants(
            &st.dom,
            handle.slot,
            handle.doc_id,
            MAX_DESCENDANT_RESULTS,
            |slot| {
                slot.attr("class").is_some_and(|cls| {
                    wanted
                        .iter()
                        .all(|w| cls.split_ascii_whitespace().any(|c| c == *w))
                })
            },
        )
    })?;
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
    let ok = with_doc_dom(vm, parent.doc_id, |st| {
        let Some(node) = st.dom.get_checked(parent.slot, parent.generation) else {
            return true;
        };
        for (handle_opt, _) in &new_items {
            if let Some(child) = handle_opt
                && (child.doc_id != parent.doc_id
                    || st.dom.get_checked(child.slot, child.generation).is_none()
                    || is_ancestor_or_too_deep(&st.dom, child.slot, parent.slot))
            {
                return false;
            }
        }
        let existing = node.children.clone();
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
        true
    })?;
    if !ok {
        return Err(dom_exception(
            "HierarchyRequestError",
            "invalid child node in replaceChildren",
        ));
    }
    Ok(js_undef())
}

fn insert_cloned_children(
    parsed: &SlabDom,
    top_children: &[u32],
    dom: &mut SlabDom,
    target_parent: u32,
    before: Option<u32>,
) {
    for &src_idx in top_children {
        let prev_len = dom.get(target_parent).map_or(0, |n| n.children.len());
        clone_subtree_into(parsed, src_idx, dom, target_parent, 0);
        if let Some(anchor) = before
            && let Some(new_slot) = dom
                .get(target_parent)
                .and_then(|n| n.children.get(prev_len).copied())
        {
            dom.insert_before(target_parent, new_slot, anchor);
        }
    }
}

pub(super) fn el_insert_adjacent_html(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let position = arg_str(vm, args, 0).to_ascii_lowercase();
    if !matches!(
        position.as_str(),
        "beforebegin" | "afterbegin" | "beforeend" | "afterend"
    ) {
        return Err(dom_exception(
            "SyntaxError",
            "invalid insertAdjacentHTML position",
        ));
    }
    let html = arg_str(vm, args, 1);
    let max_bytes = with_bridge(vm, |st| st.limits.max_string_bytes)?;
    check_string_limit(&html, max_bytes, "insertAdjacentHTML")?;
    with_doc_dom(vm, handle.doc_id, |st| {
        let Some(node) = st.dom.get_checked(handle.slot, handle.generation) else {
            return;
        };
        let parent_slot = node.parent;
        if matches!(position.as_str(), "beforebegin" | "afterend") && parent_slot == NO_NODE {
            return;
        }
        let parsed =
            parse_html_chunked(&format!("<!doctype html><html><body>{html}</body></html>"));
        let Some(body_slot) = parsed
            .iter_slots()
            .find(|s| s.tag().is_some_and(|t| t.eq_ignore_ascii_case("body")))
            .map(|s| s.slot_index)
        else {
            return;
        };
        let top = parsed
            .get(body_slot)
            .map_or_else(Vec::new, |b| b.children.clone());
        match position.as_str() {
            "beforeend" => insert_cloned_children(&parsed, &top, &mut st.dom, handle.slot, None),
            "afterbegin" => {
                let first = st
                    .dom
                    .get(handle.slot)
                    .and_then(|n| n.children.first().copied());
                insert_cloned_children(&parsed, &top, &mut st.dom, handle.slot, first);
            }
            "beforebegin" => {
                insert_cloned_children(&parsed, &top, &mut st.dom, parent_slot, Some(handle.slot));
            }
            "afterend" => {
                let next = st.dom.get(parent_slot).and_then(|p| {
                    let pos = p.children.iter().position(|&c| c == handle.slot)?;
                    p.children.get(pos + 1).copied()
                });
                insert_cloned_children(&parsed, &top, &mut st.dom, parent_slot, next);
            }
            _ => return,
        }
        st.dom_mutated = true;
    })?;
    Ok(js_undef())
}

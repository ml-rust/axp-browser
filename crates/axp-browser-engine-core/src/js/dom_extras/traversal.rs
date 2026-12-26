//! DOM element traversal, form, table, and focus/scroll helpers.

use std::borrow::Cow;

use ecmar::{EcmaResult, JsValue, Vm};

use crate::css::selector_list_matches_with_scope;
use crate::dom::{NO_NODE, NodeKind, NodeSlot};
use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::dom_index::{
    find_descendants, try_descendants_list_indexed, try_descendants_simple_indexed,
};
use crate::js::ecmar_rt::{
    arg, dom_exception, js_bool, js_null, js_num, js_str, js_undef, type_error,
};
use crate::js::element::{
    ElementHandle, is_ancestor_or_too_deep, make_element_object, read_handle_from_value,
    require_live_handle, with_live_handle, with_live_handle_mut,
};
use crate::js::iframe::{get_or_create_child_document, with_doc_dom};
use crate::js::iframe_globals::{cleanup_removed_iframes, collect_removed_iframes};
use crate::js::observer_proto::static_upper_tag;
use crate::js::web_apis::{
    arg_str_cow, classify_simple_selector, parse_selector_cached, simple_selector_matches,
};

const MAX_DESCENDANT_RESULTS: usize = 4_096;
const MAX_ANCESTOR_HOPS: usize = 512;
use super::node_std::tag_ns;

fn handle_to_js_or_null(vm: &mut Vm, found: Option<ElementHandle>) -> EcmaResult<JsValue> {
    match found {
        Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
        None => Ok(js_null()),
    }
}

pub(super) fn el_noop(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_undef())
}
pub(super) fn el_get_scroll_top(_: &mut Vm, _: JsValue, _: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_num(0.0))
}
pub(super) fn el_set_scroll_top(_: &mut Vm, _: JsValue, _: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_undef())
}

pub(crate) fn el_replace_child(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let new_c = read_handle_from_value(vm, arg(args, 0))
        .ok_or_else(|| type_error("replaceChild requires newChild node"))?;
    let old_val = arg(args, 1);
    let old_c = read_handle_from_value(vm, old_val)
        .ok_or_else(|| type_error("replaceChild requires oldChild node"))?;
    let (parent_doc_id, parent_slot, parent_connected, removed_iframes) =
        with_live_handle_mut(vm, this, |st, parent| {
            if st
                .dom
                .get_checked(old_c.slot, old_c.generation)
                .is_none_or(|n| n.parent != parent.slot)
            {
                return (parent.doc_id, parent.slot, false, None);
            }
            let parent_connected = crate::js::dom_bridge::is_node_connected(&st.dom, parent.slot);
            let iframes = if !st.child_frames.is_empty() && new_c.slot != old_c.slot {
                collect_removed_iframes(&st.dom, &[old_c.slot])
            } else {
                Vec::new()
            };
            if new_c.slot != old_c.slot {
                crate::js::focus_forms::notify_ranges_remove_from_current_parent(
                    vm,
                    &st.dom,
                    parent.doc_id,
                    new_c.slot,
                );
                crate::js::focus_forms::notify_ranges_remove_from_current_parent(
                    vm,
                    &st.dom,
                    parent.doc_id,
                    old_c.slot,
                );
            }
            st.dom.insert_before(parent.slot, new_c.slot, old_c.slot);
            st.dom.detach(old_c.slot);
            st.dom_mutated = true;
            (parent.doc_id, parent.slot, parent_connected, Some(iframes))
        })?;
    let Some(removed_iframes) = removed_iframes else {
        return Err(dom_exception("NotFoundError", "oldChild not found"));
    };
    if !removed_iframes.is_empty() {
        cleanup_removed_iframes(vm, parent_doc_id, &removed_iframes);
    }
    if new_c.slot != old_c.slot {
        crate::js::ecmar_rt::detach_subtree_tree_group(
            vm,
            parent_doc_id,
            parent_slot,
            parent_connected,
            old_c.slot,
        );
    }
    Ok(old_val)
}

fn el_sibling_step(
    vm: &mut Vm,
    this: JsValue,
    forward: bool,
    el_only: bool,
) -> EcmaResult<JsValue> {
    let step = |n: &NodeSlot| {
        if forward {
            n.next_sibling
        } else {
            n.prev_sibling
        }
    };
    let found = with_live_handle(vm, this, |st, handle, node| {
        let mut cur = step(node);
        while cur != NO_NODE {
            let s = st.dom.get(cur)?;
            if !el_only || s.is_real_element() {
                return Some(ElementHandle {
                    slot: s.slot_index,
                    generation: s.generation,
                    doc_id: handle.doc_id,
                });
            }
            cur = step(s);
        }
        None
    })?;
    handle_to_js_or_null(vm, found)
}

pub(super) fn el_get_next_el_sib(vm: &mut Vm, t: JsValue, _a: &[JsValue]) -> EcmaResult<JsValue> {
    el_sibling_step(vm, t, true, true)
}
pub(super) fn el_get_prev_el_sib(vm: &mut Vm, t: JsValue, _a: &[JsValue]) -> EcmaResult<JsValue> {
    el_sibling_step(vm, t, false, true)
}
pub(super) fn el_get_next_sib(vm: &mut Vm, t: JsValue, _a: &[JsValue]) -> EcmaResult<JsValue> {
    el_sibling_step(vm, t, true, false)
}
pub(super) fn el_get_prev_sib(vm: &mut Vm, t: JsValue, _a: &[JsValue]) -> EcmaResult<JsValue> {
    el_sibling_step(vm, t, false, false)
}

fn el_last_child_step(vm: &mut Vm, this: JsValue, elements_only: bool) -> EcmaResult<JsValue> {
    let found = with_live_handle(vm, this, |st, h, node| {
        node.children.iter().rev().find_map(|&idx| {
            let s = st.dom.get(idx)?;
            (!elements_only || s.is_real_element()).then_some(ElementHandle {
                slot: s.slot_index,
                generation: s.generation,
                doc_id: h.doc_id,
            })
        })
    })?;
    handle_to_js_or_null(vm, found)
}

pub(super) fn el_get_last_child(vm: &mut Vm, t: JsValue, _a: &[JsValue]) -> EcmaResult<JsValue> {
    el_last_child_step(vm, t, false)
}
pub(crate) fn el_get_last_el_child(vm: &mut Vm, t: JsValue, _a: &[JsValue]) -> EcmaResult<JsValue> {
    el_last_child_step(vm, t, true)
}

pub(super) fn el_get_node_type(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let nt = with_live_handle(vm, this, |_st, _h, n| match &n.kind {
        NodeKind::Element { tag } if tag == "#fragment" => 11.0,
        NodeKind::Element { tag } if tag == "#doctype" => 10.0,
        NodeKind::Element { .. } => 1.0,
        NodeKind::Text(_) => 3.0,
        NodeKind::CDataSection(_) => 4.0,
        NodeKind::ProcessingInstruction { .. } => 7.0,
        NodeKind::Document => 9.0,
        NodeKind::ShadowRoot(_) => 11.0,
        _ => 8.0,
    })?;
    Ok(js_num(nt))
}

pub(super) fn el_get_node_name(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = crate::js::element::read_element_handle(vm, this)
        .ok_or_else(|| type_error("invalid DOM element handle"))?;
    let name = crate::js::dom_bridge::with_bridge(vm, |st| {
        let dom = st.dom_for(handle.doc_id)?;
        let n = dom.get_checked(handle.slot, handle.generation)?;
        let is_xml = !st.xml_docs.is_empty() && st.xml_docs.contains(&handle.doc_id);
        Some(match &n.kind {
            NodeKind::Element { tag } if tag == "#fragment" => Cow::Borrowed("#document-fragment"),
            NodeKind::Element { tag } if tag == "#doctype" => {
                Cow::Owned(n.attr("name").unwrap_or("").to_owned())
            }
            NodeKind::Element { tag } if is_xml || tag.contains(':') => Cow::Owned(tag.clone()),
            NodeKind::Element { tag } => static_upper_tag(tag)
                .map(Cow::Borrowed)
                .unwrap_or_else(|| Cow::Owned(tag.to_ascii_uppercase())),
            NodeKind::Text(_) => Cow::Borrowed("#text"),
            NodeKind::CDataSection(_) => Cow::Borrowed("#cdata-section"),
            NodeKind::ProcessingInstruction { target, .. } => Cow::Owned(target.clone()),
            NodeKind::Document => Cow::Borrowed("#document"),
            NodeKind::ShadowRoot(_) => Cow::Borrowed("#document-fragment"),
            _ => Cow::Borrowed("#comment"),
        })
    })?
    .ok_or_else(|| type_error("stale or removed DOM element handle"))?;
    js_str(vm, &name)
}

pub(super) fn el_get_owner_doc(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    if let Ok(handle) = require_live_handle(vm, this) {
        let is_doc = with_doc_dom(vm, handle.doc_id, |st| {
            st.dom
                .get_checked(handle.slot, handle.generation)
                .is_some_and(|n| matches!(n.kind, NodeKind::Document))
        })?;
        if is_doc {
            return Ok(js_null());
        }
        if let Some(doc_id) = handle.doc_id {
            let frame_gen =
                with_bridge(vm, |st| st.child_frames.get(&doc_id).map(|c| c.generation))?
                    .unwrap_or(0);
            let doc = get_or_create_child_document(vm, doc_id, frame_gen)?;
            return Ok(JsValue::from_handle(doc));
        }
    }
    Ok(vm.get_global("document").unwrap_or_else(js_null))
}

fn el_parent_step(vm: &mut Vm, this: JsValue, elements_only: bool) -> EcmaResult<JsValue> {
    let (is_doc_parent, found) = with_live_handle(vm, this, |st, h, node| {
        if node.parent == NO_NODE {
            return (false, None);
        }
        let Some(parent) = st.dom.get(node.parent) else {
            return (false, None);
        };
        if !elements_only && matches!(parent.kind, NodeKind::Document) {
            return (true, None);
        }
        let out = (!elements_only || parent.is_real_element()).then_some(ElementHandle {
            slot: parent.slot_index,
            generation: parent.generation,
            doc_id: h.doc_id,
        });
        (false, out)
    })?;
    if is_doc_parent {
        return el_get_owner_doc(vm, this, &[]);
    }
    handle_to_js_or_null(vm, found)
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
    let connected = with_live_handle(vm, this, |st, h, _n| {
        let doc_slot = st.dom.document_slot();
        let mut cur = h.slot;
        for _ in 0..MAX_ANCESTOR_HOPS {
            if cur == doc_slot {
                return true;
            }
            let Some(n) = st.dom.get(cur) else {
                return false;
            };
            cur = if n.parent == NO_NODE {
                let Some(host) = n.shadow_host else {
                    return false;
                };
                host
            } else {
                n.parent
            };
        }
        false
    })?;
    Ok(js_bool(connected))
}

pub(super) fn el_get_local_name(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let tag: Option<String> =
        with_live_handle(vm, this, |_, _, node| node.element_tag().map(str::to_owned))?;
    match tag {
        Some(t) => js_str(vm, &t),
        None => Ok(js_null()),
    }
}

pub(super) fn el_get_namespace_uri(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let ns: Option<String> = with_live_handle(vm, this, |st, h, node| {
        let NodeKind::Element { tag } = &node.kind else {
            return None;
        };
        if tag == "#fragment" {
            return None;
        }
        if let Some(explicit) = st.element_namespaces.get(&(h.doc_id, h.slot, h.generation)) {
            return explicit.clone();
        }
        if let Some(uri) = tag_ns(tag) {
            return Some(uri.to_owned());
        }
        let mut cur = node.parent;
        for _ in 0..MAX_ANCESTOR_HOPS {
            let Some(anc) = st.dom.get(cur) else { break };
            if let Some(t) = anc.tag() {
                if t.eq_ignore_ascii_case("foreignobject") {
                    return Some("http://www.w3.org/1999/xhtml".to_owned());
                }
                if let Some(uri) = tag_ns(t) {
                    return Some(uri.to_owned());
                }
            }
            cur = anc.parent;
        }
        Some("http://www.w3.org/1999/xhtml".to_owned())
    })?;
    ns.map_or_else(|| Ok(js_null()), |uri| js_str(vm, &uri))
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
    let name = arg_str_cow(vm, args, 0);
    let has = with_live_handle(vm, this, |st, _h, n| {
        check_string_limit(&name, st.limits.max_string_bytes, "attribute name")?;
        EcmaResult::Ok(n.attr(&name).is_some())
    })??;
    Ok(js_bool(has))
}

fn handles_to_js_array(vm: &mut Vm, handles: Vec<ElementHandle>) -> EcmaResult<JsValue> {
    let mut vals = Vec::with_capacity(handles.len());
    for h in handles {
        vals.push(JsValue::from_handle(make_element_object(h, vm)?));
    }
    Ok(JsValue::from_handle(
        crate::js::live_collections::alloc_static_node_list(vm, vals)?,
    ))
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
            try_descendants_simple_indexed(st, handle.slot, handle.doc_id, simple, limit)
                .unwrap_or_else(|| {
                    find_descendants(&st.dom, handle.slot, handle.doc_id, limit, |slot| {
                        simple_selector_matches(slot, simple)
                    })
                })
        });
    }
    let list = parse_selector_cached(&selector)
        .map_err(|()| dom_exception("SyntaxError", "invalid selector"))?;
    with_doc_dom(vm, handle.doc_id, |st| {
        try_descendants_list_indexed(st, handle.slot, handle.doc_id, &list, limit).unwrap_or_else(
            || {
                find_descendants(&st.dom, handle.slot, handle.doc_id, limit, |slot| {
                    selector_list_matches_with_scope(
                        &st.dom,
                        slot.slot_index,
                        &list,
                        Some(handle.slot),
                    )
                })
            },
        )
    })
}

pub(crate) fn el_query_selector(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let found = query_selector_handles(vm, this, args, 1)?
        .into_iter()
        .next();
    handle_to_js_or_null(vm, found)
}

pub(crate) fn el_query_selector_all(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handles = query_selector_handles(vm, this, args, MAX_DESCENDANT_RESULTS)?;
    handles_to_js_array(vm, handles)
}

pub(super) fn el_get_elements_by_tag_name(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let raw = check_arg_cow(vm, args, "tag name")?;
    let spec = crate::js::live_collections::LiveCollectionSpec::new(
        handle.doc_id,
        handle.slot,
        handle.generation,
        crate::js::live_collections::LiveCollectionKind::ElByTagName(raw.into_owned()),
    );
    Ok(JsValue::from_handle(
        crate::js::live_collections::make_live_collection_proxy(vm, spec)?,
    ))
}

pub(super) fn el_get_elements_by_class_name(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let raw = check_arg_cow(vm, args, "class name")?;
    let wanted: Vec<String> = raw.split_ascii_whitespace().map(str::to_owned).collect();
    let spec = crate::js::live_collections::LiveCollectionSpec::new(
        handle.doc_id,
        handle.slot,
        handle.generation,
        crate::js::live_collections::LiveCollectionKind::ElByClassName(wanted),
    );
    Ok(JsValue::from_handle(
        crate::js::live_collections::make_live_collection_proxy(vm, spec)?,
    ))
}

pub(crate) fn el_replace_children(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let _ = require_live_handle(vm, this)?;
    let parent_handle = require_live_handle(vm, this)?;
    let max_bytes = with_bridge(vm, |st| st.limits.max_string_bytes)?;
    let mut new_items: Vec<(Option<ElementHandle>, Option<String>)> =
        Vec::with_capacity(args.len());
    for &item in args {
        if let Some(child) = read_handle_from_value(vm, item) {
            let adopted =
                crate::js::dom_ranges::adopt_node_into_doc(vm, item, child, parent_handle.doc_id)?;
            new_items.push((Some(adopted), None));
        } else {
            let text = vm.format_value(item);
            check_string_limit(&text, max_bytes, "replaceChildren text")?;
            new_items.push((None, Some(text)));
        }
    }
    let (parent_doc_id, removed_iframes) = with_live_handle_mut(vm, this, |st, parent| {
        for (handle_opt, _) in &new_items {
            if let Some(child) = handle_opt
                && (child.doc_id != parent.doc_id
                    || st.dom.get_checked(child.slot, child.generation).is_none()
                    || is_ancestor_or_too_deep(&st.dom, child.slot, parent.slot))
            {
                return (parent.doc_id, None);
            }
        }
        let existing = st
            .dom
            .get_checked(parent.slot, parent.generation)
            .map(|n| n.children.clone())
            .unwrap_or_default();
        let parent_connected = crate::js::dom_bridge::is_node_connected(&st.dom, parent.slot);
        let kept_slots: Vec<u32> = new_items
            .iter()
            .filter_map(|(h, _)| h.as_ref().map(|el| el.slot))
            .collect();
        let dropped: Vec<u32> = existing
            .iter()
            .copied()
            .filter(|s| !kept_slots.contains(s))
            .collect();
        let iframes = if !st.child_frames.is_empty() {
            collect_removed_iframes(&st.dom, &dropped)
        } else {
            Vec::new()
        };
        crate::js::focus_forms::notify_ranges_remove_children(
            vm,
            &st.dom,
            parent.doc_id,
            parent.slot,
            &existing,
        );
        for child in existing {
            st.dom.detach(child);
        }
        for (handle_opt, text_opt) in new_items {
            if let Some(child) = handle_opt {
                crate::js::focus_forms::notify_ranges_remove_from_current_parent(
                    vm,
                    &st.dom,
                    parent.doc_id,
                    child.slot,
                );
                st.dom.append_child(parent.slot, child.slot);
            } else if let Some(text) = text_opt {
                let txt_slot = st.dom.alloc_slot(NodeKind::Text(text), Vec::new());
                st.dom.append_child(parent.slot, txt_slot);
            }
        }
        st.dom_mutated = true;
        (parent.doc_id, Some((parent_connected, dropped, iframes)))
    })?;
    let Some((parent_connected, dropped, removed_iframes)) = removed_iframes else {
        return Err(dom_exception(
            "HierarchyRequestError",
            "invalid child node in replaceChildren",
        ));
    };
    if !removed_iframes.is_empty() {
        cleanup_removed_iframes(vm, parent_doc_id, &removed_iframes);
    }
    if !dropped.is_empty() {
        crate::js::ecmar_rt::detach_subtrees_tree_group(
            vm,
            parent_doc_id,
            parent_handle.slot,
            parent_connected,
            &dropped,
        );
    }
    Ok(js_undef())
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};

    #[test]
    fn query_selector_all_supports_scope_direct_child_and_matches() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body>
                <div id="region">
                    <div id="d1" data-region-item="first"></div>
                    <div id="wrap"><div id="d2" data-region-item="nested"></div></div>
                    <div id="d3" data-region-item="second"></div>
                </div>
                <div id="out"></div>
            </body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var region = document.getElementById("region");
                var items = [...region.querySelectorAll(":scope > [data-region-item]")].map(function(el) {
                    return el.dataset.regionItem;
                });
                var docRootScope = document.querySelector(":scope") === document.documentElement;
                document.getElementById("out").textContent = [
                    items.join(","),
                    region.matches(":scope"),
                    region.closest(":scope") === region,
                    docRootScope,
                ].join("|");
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval :scope queries");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "first,second|true|true|true"
        );
    }
}

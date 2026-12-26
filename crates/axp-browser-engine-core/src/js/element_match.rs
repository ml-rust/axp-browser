//! Selector matching (`matches`, `closest`), `click()`, and select-option helpers for [`super::element`].

use ecmar::{EcmaResult, JsValue, Vm};

use crate::css::selector_list_matches_with_scope;
use crate::dom::{NO_NODE, NodeKind, NodeSlot, SlabDom};
use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{arg_str, js_bool, throw_dom_exception};
use crate::js::events::dispatch_event_on_handle;
use crate::js::web_apis::parse_selector_cached;

use super::element::{ElementHandle, MAX_PARENT_HOPS, make_element_object, with_live_node};

pub(super) fn element_click(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (handle, onclick_src) = with_live_node(vm, this, |_, handle, node| {
        let src = node
            .attr("onclick")
            .map(str::to_owned)
            .filter(|s| !s.trim().is_empty());
        (handle, src)
    })?;
    if let Some(src) = onclick_src {
        let _ = vm.eval_source(&src)?;
    }
    dispatch_event_on_handle(handle, "click", vm)
}

fn parse_element_selector(vm: &mut Vm, args: &[JsValue]) -> EcmaResult<crate::css::SelectorList> {
    let selector = arg_str(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&selector, max_bytes, "selector")?;
    parse_selector_cached(&selector)
        .map_err(|()| throw_dom_exception(vm, "SyntaxError", "invalid selector"))
}

pub(super) fn element_matches(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let list = parse_element_selector(vm, args)?;
    Ok(js_bool(with_live_node(vm, this, |dom, h, _| {
        selector_list_matches_with_scope(dom, h.slot, &list, Some(h.slot))
    })?))
}

pub(super) fn element_closest(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let list = parse_element_selector(vm, args)?;
    let found = with_live_node(vm, this, |dom, handle, _node| {
        let (mut cur, mut hops) = (handle.slot, 0usize);
        while cur != NO_NODE && hops < MAX_PARENT_HOPS {
            let node = dom.get(cur)?;
            if !matches!(node.kind, NodeKind::Element { .. }) {
                return None;
            }
            if selector_list_matches_with_scope(dom, cur, &list, Some(handle.slot)) {
                return Some(ElementHandle {
                    slot: node.slot_index,
                    generation: node.generation,
                    doc_id: handle.doc_id,
                });
            }
            cur = node.parent;
            hops = hops.saturating_add(1);
        }
        None
    })?;
    found.map_or_else(
        || Ok(JsValue::null()),
        |h| Ok(JsValue::from_handle(make_element_object(h, vm)?)),
    )
}

pub(super) fn has_tag(node: &NodeSlot, tag: &str) -> bool {
    node.tag().is_some_and(|t| t.eq_ignore_ascii_case(tag))
}

pub(super) fn collect_select_options(
    dom: &SlabDom,
    root: u32,
    doc_id: Option<u32>,
) -> Vec<ElementHandle> {
    let mut out = Vec::new();
    let Some(start) = dom.get(root) else {
        return out;
    };
    let mut stack: Vec<u32> = start.children.iter().rev().copied().collect();
    while let Some(idx) = stack.pop() {
        let Some(node) = dom.get(idx) else { continue };
        if has_tag(node, "option") {
            out.push(ElementHandle {
                slot: node.slot_index,
                generation: node.generation,
                doc_id,
            });
        }
        stack.extend(node.children.iter().rev().copied());
    }
    out
}

//! HTML fragment insertion helpers (`appendHTML`, `prependHTML`, `beforeHTML`,
//! `afterHTML`, `replaceWithHTML`) shared by `Element`, `Document`, `ShadowRoot`,
//! and `DocumentFragment`.

use ecmar::{EcmaResult, JsValue, Vm};

use crate::dom::{NO_NODE, NodeKind, NodeSlot};
use crate::js::dom_bridge::{check_string_limit, read_str_arg, with_bridge};
use crate::js::ecmar_rt::{define_stateless_method, js_undef};
use crate::js::element::ElementHandle;
use crate::js::iframe::with_doc_dom;

fn parse_html_fragment_slots(
    vm: &mut Vm,
    parent: &ElementHandle,
    html: &str,
) -> EcmaResult<Vec<u32>> {
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(html, max_bytes, "HTML fragment")?;
    if html.is_empty() {
        return Ok(Vec::new());
    }
    with_doc_dom(vm, parent.doc_id, |state| {
        let context = state
            .dom
            .get(parent.slot)
            .and_then(NodeSlot::tag)
            .filter(|t| !t.starts_with('#'))
            .unwrap_or("div")
            .to_owned();
        let tmp = state.dom.alloc_slot(
            NodeKind::Element {
                tag: "#fragment".to_owned(),
            },
            Vec::new(),
        );
        state.dom.parse_html_fragment_into(tmp, &context, html);
        let children = state.dom.clear_children(tmp);
        for &c in &children {
            state.dom.detach(c);
        }
        state.dom_mutated = true;
        children
    })
}

fn insert_html_children(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
    prepend: bool,
) -> EcmaResult<JsValue> {
    let parent = crate::js::element::require_live_handle(vm, this)?;
    let slots = parse_html_fragment_slots(vm, &parent, &read_str_arg(vm, args, 0))?;
    with_doc_dom(vm, parent.doc_id, |state| {
        let first = state
            .dom
            .get_checked(parent.slot, parent.generation)
            .and_then(|n| n.children.first().copied())
            .unwrap_or(NO_NODE);
        for s in slots {
            if prepend && first != NO_NODE {
                let _ = state.dom.insert_before(parent.slot, s, first);
            } else {
                state.dom.append_child(parent.slot, s);
            }
        }
        state.dom_mutated = true;
    })?;
    Ok(js_undef())
}

fn insert_html_relative(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
    after: bool,
    replace: bool,
) -> EcmaResult<JsValue> {
    let target = crate::js::element::require_live_handle(vm, this)?;
    let Some((parent, pos)) = with_doc_dom(vm, target.doc_id, |state| {
        let node = state.dom.get_checked(target.slot, target.generation)?;
        if node.parent == NO_NODE {
            return None;
        }
        let p = state.dom.get(node.parent)?;
        let pos = p.children.iter().position(|&c| c == target.slot)?;
        Some((
            ElementHandle {
                slot: node.parent,
                generation: p.generation,
                doc_id: target.doc_id,
            },
            pos,
        ))
    })?
    else {
        return Ok(js_undef());
    };
    let slots = parse_html_fragment_slots(vm, &parent, &read_str_arg(vm, args, 0))?;
    with_doc_dom(vm, target.doc_id, |state| {
        let mut at = if after { pos + 1 } else { pos };
        for s in slots {
            let ref_slot = state
                .dom
                .get(parent.slot)
                .and_then(|p| p.children.get(at).copied())
                .unwrap_or(NO_NODE);
            if ref_slot == NO_NODE {
                state.dom.append_child(parent.slot, s);
            } else {
                let _ = state.dom.insert_before(parent.slot, s, ref_slot);
            }
            at = at.saturating_add(1);
        }
        if replace {
            state.dom.detach(target.slot);
        }
        state.dom_mutated = true;
    })?;
    Ok(js_undef())
}

/// Parse an HTML string and append its nodes to `this`.
pub(crate) fn node_append_html(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    insert_html_children(vm, this, args, false)
}

/// Parse an HTML string and prepend its nodes to `this`.
pub(crate) fn node_prepend_html(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    insert_html_children(vm, this, args, true)
}

/// Parse an HTML string and insert its nodes before `this`.
pub(crate) fn node_before_html(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    insert_html_relative(vm, this, args, false, false)
}

/// Parse an HTML string and insert its nodes after `this`.
pub(crate) fn node_after_html(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    insert_html_relative(vm, this, args, true, false)
}

/// Parse an HTML string and replace `this` with its nodes.
pub(crate) fn node_replace_with_html(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    insert_html_relative(vm, this, args, false, true)
}

pub(super) fn attach_doc_fragment_html_methods(vm: &mut Vm) {
    let Some(proto) =
        crate::js::dom_constructors::dom_interface_protos(vm).and_then(|p| p.doc_fragment_proto)
    else {
        return;
    };
    type M = fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>;
    for (name, f) in [
        ("appendHTML", node_append_html as M),
        ("appendHTMLUnsafe", node_append_html),
        ("prependHTML", node_prepend_html),
        ("prependHTMLUnsafe", node_prepend_html),
    ] {
        let _ = define_stateless_method(vm, proto, name, f);
    }
}

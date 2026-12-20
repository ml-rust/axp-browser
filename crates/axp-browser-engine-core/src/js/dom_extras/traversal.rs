//! DOM element traversal, form, table, dataset, and focus/scroll helpers.

use boa_engine::object::ObjectInitializer;
use boa_engine::object::builtins::{JsArray, JsProxy};
use boa_engine::{Context, JsArgs, JsNativeError, JsResult, JsString, JsValue};

use crate::css::{parse_selector_list_strict, selector_list_matches};
use crate::dom::{NO_NODE, NodeKind, NodeSlot, ShadowMode, SlabDom, parse_html_chunked};
use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::element::{
    ElementHandle, is_ancestor_or_too_deep, make_element_object, read_handle_from_value,
    require_live_handle,
};
use crate::js::iframe::with_doc_dom;
use crate::js::web_apis::make_dom_exception_error;

use super::element::clone_subtree_into;

const MAX_DESCENDANT_VISITS: usize = 65_536;
const MAX_DESCENDANT_RESULTS: usize = 4_096;

pub(super) fn el_noop(_this: &JsValue, _args: &[JsValue], _ctx: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::undefined())
}

pub(super) fn el_get_scroll_top(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::from(0.0))
}

pub(super) fn el_set_scroll_top(_: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::undefined())
}

pub(super) fn el_get_checked(
    this: &JsValue,
    _args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, ctx)?;
    let checked = with_doc_dom(ctx, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .is_some_and(|n| n.attr("checked").is_some())
    })?;
    Ok(JsValue::from(checked))
}

pub(super) fn el_set_checked(
    this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, ctx)?;
    let checked = args.get_or_undefined(0).to_boolean();
    with_doc_dom(ctx, handle.doc_id, |state| {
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
    Ok(JsValue::undefined())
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

pub(super) fn el_get_dataset(
    this: &JsValue,
    _args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, ctx)?;
    let target = ObjectInitializer::with_native_data(handle, ctx).build();
    let proxy = JsProxy::builder(target)
        .get(|_t, args, c| {
            let Some(h) = read_handle_from_value(args.get_or_undefined(0)) else {
                return Ok(JsValue::undefined());
            };
            let attr = data_attr_key(
                &args
                    .get_or_undefined(1)
                    .to_string(c)?
                    .to_std_string_escaped(),
            );
            let val = with_doc_dom(c, h.doc_id, |st| {
                st.dom
                    .get_checked(h.slot, h.generation)
                    .and_then(|n| n.attr(&attr))
                    .map(str::to_owned)
            })?;
            Ok(val.map_or_else(JsValue::undefined, |v| JsString::from(v).into()))
        })
        .set(|_t, args, c| {
            let Some(h) = read_handle_from_value(args.get_or_undefined(0)) else {
                return Ok(JsValue::from(false));
            };
            let attr = data_attr_key(
                &args
                    .get_or_undefined(1)
                    .to_string(c)?
                    .to_std_string_escaped(),
            );
            let val = args
                .get_or_undefined(2)
                .to_string(c)?
                .to_std_string_escaped();
            with_doc_dom(c, h.doc_id, |st| {
                if let Some(n) = st.dom.get_mut(h.slot)
                    && n.generation == h.generation
                {
                    n.set_attr(&attr, val);
                    st.dom_mutated = true;
                }
            })?;
            Ok(JsValue::from(true))
        })
        .build(ctx);
    Ok(boa_engine::JsObject::from(proxy).into())
}

pub(super) fn el_replace_child(
    this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let parent = require_live_handle(this, ctx)?;
    let new_c = read_handle_from_value(args.get_or_undefined(0))
        .ok_or_else(|| JsNativeError::typ().with_message("replaceChild requires newChild node"))?;
    let old_val = args.get_or_undefined(1).clone();
    let old_c = read_handle_from_value(&old_val)
        .ok_or_else(|| JsNativeError::typ().with_message("replaceChild requires oldChild node"))?;
    let ok = with_doc_dom(ctx, parent.doc_id, |st| {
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
        return Err(JsNativeError::typ()
            .with_message("NotFoundError: oldChild not found")
            .into());
    }
    Ok(old_val)
}

pub(super) fn el_get_tbodies(
    this: &JsValue,
    _args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, ctx)?;
    let handles = with_doc_dom(ctx, handle.doc_id, |st| {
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
    handles_to_js_array(handles, ctx)
}

fn el_insert_row_or_cell(this: &JsValue, tag: &str, ctx: &mut Context) -> JsResult<JsValue> {
    let parent = require_live_handle(this, ctx)?;
    let h = with_doc_dom(ctx, parent.doc_id, |st| {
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
    Ok(make_element_object(h, ctx).into())
}

pub(super) fn el_insert_row(
    this: &JsValue,
    _args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    el_insert_row_or_cell(this, "tr", ctx)
}

pub(super) fn el_insert_cell(
    this: &JsValue,
    _args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    el_insert_row_or_cell(this, "td", ctx)
}

fn el_sibling_step(
    this: &JsValue,
    forward: bool,
    elements_only: bool,
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, ctx)?;
    let found = with_doc_dom(ctx, handle.doc_id, |st| {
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
    Ok(found.map_or_else(JsValue::null, |h| make_element_object(h, ctx).into()))
}

pub(super) fn el_get_next_el_sib(
    this: &JsValue,
    _a: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    el_sibling_step(this, true, true, ctx)
}

pub(super) fn el_get_prev_el_sib(
    this: &JsValue,
    _a: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    el_sibling_step(this, false, true, ctx)
}

pub(super) fn el_get_next_sib(
    this: &JsValue,
    _a: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    el_sibling_step(this, true, false, ctx)
}

pub(super) fn el_get_prev_sib(
    this: &JsValue,
    _a: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    el_sibling_step(this, false, false, ctx)
}

pub(super) fn el_get_last_child(
    this: &JsValue,
    _a: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, ctx)?;
    let found = with_doc_dom(ctx, handle.doc_id, |st| {
        let node = st.dom.get_checked(handle.slot, handle.generation)?;
        let &idx = node.children.last()?;
        let s = st.dom.get(idx)?;
        Some(ElementHandle {
            slot: s.slot_index,
            generation: s.generation,
            doc_id: handle.doc_id,
        })
    })?;
    Ok(found.map_or_else(JsValue::null, |h| make_element_object(h, ctx).into()))
}

pub(super) fn el_get_last_el_child(
    this: &JsValue,
    _args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, ctx)?;
    let found = with_doc_dom(ctx, handle.doc_id, |st| {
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
    Ok(found.map_or_else(JsValue::null, |h| make_element_object(h, ctx).into()))
}

pub(super) fn el_get_child_nodes(
    this: &JsValue,
    _args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, ctx)?;
    let handles = with_doc_dom(ctx, handle.doc_id, |st| {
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
    handles_to_js_array(handles, ctx)
}

pub(super) fn el_get_node_type(
    this: &JsValue,
    _args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, ctx)?;
    let nt = with_doc_dom(ctx, handle.doc_id, |st| {
        let Some(n) = st.dom.get_checked(handle.slot, handle.generation) else {
            return 0;
        };
        match &n.kind {
            NodeKind::Element { tag } if tag == "#fragment" => 11,
            NodeKind::Element { .. } => 1,
            NodeKind::Text(_) => 3,
            NodeKind::Document => 9,
            NodeKind::ShadowRoot(_) => 11,
            _ => 8,
        }
    })?;
    Ok(JsValue::from(nt))
}

pub(super) fn el_get_node_name(
    this: &JsValue,
    _args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, ctx)?;
    let name = with_doc_dom(ctx, handle.doc_id, |st| {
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
    Ok(JsString::from(name).into())
}

pub(super) fn el_get_owner_doc(
    this: &JsValue,
    _args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    if let Ok(handle) = require_live_handle(this, ctx)
        && let Some(doc_id) = handle.doc_id
    {
        let frame_gen =
            with_bridge(ctx, |st| st.child_frames.get(&doc_id).map(|c| c.generation))?.unwrap_or(0);
        return Ok(crate::js::iframe::get_or_create_child_document(ctx, doc_id, frame_gen)?.into());
    }
    ctx.global_object()
        .get(boa_engine::js_string!("document"), ctx)
}

pub(super) fn el_get_parent_node(
    this: &JsValue,
    _a: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, ctx)?;
    let found = with_doc_dom(ctx, handle.doc_id, |st| {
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
    Ok(found.map_or_else(JsValue::null, |h| make_element_object(h, ctx).into()))
}

pub(super) fn el_get_parent_element(
    this: &JsValue,
    _args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, ctx)?;
    let found = with_doc_dom(ctx, handle.doc_id, |st| {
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
    Ok(found.map_or_else(JsValue::null, |h| make_element_object(h, ctx).into()))
}

pub(super) fn el_has_attribute(
    this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, ctx)?;
    let name = args
        .get_or_undefined(0)
        .to_string(ctx)?
        .to_std_string_escaped();
    let max_bytes = with_bridge(ctx, |st| st.limits.max_string_bytes)?;
    check_string_limit(&name, max_bytes, "attribute name")?;
    let has = with_doc_dom(ctx, handle.doc_id, |st| {
        st.dom
            .get_checked(handle.slot, handle.generation)
            .is_some_and(|n| n.attr(&name).is_some())
    })?;
    Ok(JsValue::from(has))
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

fn handles_to_js_array(handles: Vec<ElementHandle>, ctx: &mut Context) -> JsResult<JsValue> {
    let arr = JsArray::new(ctx);
    for h in handles {
        arr.push(make_element_object(h, ctx), ctx)?;
    }
    Ok(arr.into())
}

fn parse_selector_arg(args: &[JsValue], ctx: &mut Context) -> JsResult<crate::css::SelectorList> {
    let selector = args
        .get_or_undefined(0)
        .to_string(ctx)?
        .to_std_string_escaped();
    let max_bytes = with_bridge(ctx, |st| st.limits.max_string_bytes)?;
    check_string_limit(&selector, max_bytes, "selector")?;
    parse_selector_list_strict(&selector)
        .map_err(|()| make_dom_exception_error(ctx, "invalid selector", "SyntaxError"))
}

pub(super) fn el_query_selector(
    this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, ctx)?;
    let list = parse_selector_arg(args, ctx)?;
    let found = with_doc_dom(ctx, handle.doc_id, |st| {
        find_descendants(&st.dom, handle.slot, handle.doc_id, 1, |slot| {
            selector_list_matches(&st.dom, slot.slot_index, &list)
        })
        .into_iter()
        .next()
    })?;
    Ok(found.map_or_else(JsValue::null, |h| make_element_object(h, ctx).into()))
}

pub(super) fn el_query_selector_all(
    this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, ctx)?;
    let list = parse_selector_arg(args, ctx)?;
    let handles = with_doc_dom(ctx, handle.doc_id, |st| {
        find_descendants(
            &st.dom,
            handle.slot,
            handle.doc_id,
            MAX_DESCENDANT_RESULTS,
            |slot| selector_list_matches(&st.dom, slot.slot_index, &list),
        )
    })?;
    handles_to_js_array(handles, ctx)
}

pub(super) fn el_get_elements_by_tag_name(
    this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, ctx)?;
    let tag = args
        .get_or_undefined(0)
        .to_string(ctx)?
        .to_std_string_escaped();
    let max_bytes = with_bridge(ctx, |st| st.limits.max_string_bytes)?;
    check_string_limit(&tag, max_bytes, "tag name")?;
    let match_all = tag == "*";
    let handles = with_doc_dom(ctx, handle.doc_id, |st| {
        find_descendants(
            &st.dom,
            handle.slot,
            handle.doc_id,
            MAX_DESCENDANT_RESULTS,
            |slot| match_all || slot.tag().is_some_and(|t| t.eq_ignore_ascii_case(&tag)),
        )
    })?;
    handles_to_js_array(handles, ctx)
}

pub(super) fn el_get_elements_by_class_name(
    this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, ctx)?;
    let raw = args
        .get_or_undefined(0)
        .to_string(ctx)?
        .to_std_string_escaped();
    let max_bytes = with_bridge(ctx, |st| st.limits.max_string_bytes)?;
    check_string_limit(&raw, max_bytes, "class name")?;
    let wanted: Vec<&str> = raw.split_ascii_whitespace().collect();
    if wanted.is_empty() {
        return Ok(JsArray::new(ctx).into());
    }
    let handles = with_doc_dom(ctx, handle.doc_id, |st| {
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
    handles_to_js_array(handles, ctx)
}

pub(super) fn el_replace_children(
    this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let parent = require_live_handle(this, ctx)?;
    let max_bytes = with_bridge(ctx, |st| st.limits.max_string_bytes)?;
    let mut new_items: Vec<(Option<ElementHandle>, Option<String>)> =
        Vec::with_capacity(args.len());
    for arg in args {
        if let Some(child) = read_handle_from_value(arg) {
            new_items.push((Some(child), None));
        } else {
            let text = arg.to_string(ctx)?.to_std_string_escaped();
            check_string_limit(&text, max_bytes, "replaceChildren text")?;
            new_items.push((None, Some(text)));
        }
    }
    let ok = with_doc_dom(ctx, parent.doc_id, |st| {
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
        return Err(make_dom_exception_error(
            ctx,
            "invalid child node in replaceChildren",
            "HierarchyRequestError",
        ));
    }
    Ok(JsValue::undefined())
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
    this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, ctx)?;
    let position = args
        .get_or_undefined(0)
        .to_string(ctx)?
        .to_std_string_escaped()
        .to_ascii_lowercase();
    if !matches!(
        position.as_str(),
        "beforebegin" | "afterbegin" | "beforeend" | "afterend"
    ) {
        return Err(make_dom_exception_error(
            ctx,
            "invalid insertAdjacentHTML position",
            "SyntaxError",
        ));
    }
    let html = args
        .get_or_undefined(1)
        .to_string(ctx)?
        .to_std_string_escaped();
    let max_bytes = with_bridge(ctx, |st| st.limits.max_string_bytes)?;
    check_string_limit(&html, max_bytes, "insertAdjacentHTML")?;
    with_doc_dom(ctx, handle.doc_id, |st| {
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
    Ok(JsValue::undefined())
}

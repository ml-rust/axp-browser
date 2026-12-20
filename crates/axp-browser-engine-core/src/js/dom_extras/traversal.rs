//! DOM element traversal, form, table, dataset, and focus/scroll helpers.

use boa_engine::object::ObjectInitializer;
use boa_engine::object::builtins::{JsArray, JsProxy};
use boa_engine::{Context, JsArgs, JsNativeError, JsResult, JsString, JsValue};

use crate::dom::NodeKind;
use crate::js::element::{
    ElementHandle, make_element_object, read_handle_from_value, require_live_handle,
};
use crate::js::iframe::with_doc_dom;

pub(super) fn el_noop(_this: &JsValue, _args: &[JsValue], _ctx: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::undefined())
}

pub(super) fn el_get_scroll_top(
    _this: &JsValue,
    _args: &[JsValue],
    _ctx: &mut Context,
) -> JsResult<JsValue> {
    Ok(JsValue::from(0.0))
}

pub(super) fn el_set_scroll_top(
    _this: &JsValue,
    _args: &[JsValue],
    _ctx: &mut Context,
) -> JsResult<JsValue> {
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
    let arr = JsArray::new(ctx);
    for h in handles {
        arr.push(make_element_object(h, ctx), ctx)?;
    }
    Ok(arr.into())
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

fn el_sibling_step(this: &JsValue, forward: bool, ctx: &mut Context) -> JsResult<JsValue> {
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
                && matches!(s.kind, NodeKind::Element { .. })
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
    _args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    el_sibling_step(this, true, ctx)
}

pub(super) fn el_get_prev_el_sib(
    this: &JsValue,
    _args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    el_sibling_step(this, false, ctx)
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
    let arr = JsArray::new(ctx);
    for h in handles {
        arr.push(make_element_object(h, ctx), ctx)?;
    }
    Ok(arr.into())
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
    _this: &JsValue,
    _args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    ctx.global_object()
        .get(boa_engine::js_string!("document"), ctx)
}

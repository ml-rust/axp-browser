//! `<select>` options/selectedIndex and boolean presence attribute accessors.

use ecmar::{EcmaResult, JsValue, Vm};

use crate::js::ecmar_rt::{arg_bool, arg_f64, js_bool, js_num};

use super::element::{
    ElementHandle, collect_select_options, has_tag, set_presence_attr, with_live_node,
    with_live_node_mut,
};

fn select_state(vm: &mut Vm, this: JsValue) -> EcmaResult<Option<(Vec<ElementHandle>, i32)>> {
    with_live_node(vm, this, |dom, handle, node| {
        if !has_tag(node, "select") {
            return None;
        }
        let multiple = node.attr("multiple").is_some();
        let opts = collect_select_options(dom, handle.slot, handle.doc_id);
        let sel = if opts.is_empty() {
            -1
        } else {
            opts.iter()
                .position(|h| {
                    dom.get_checked(h.slot, h.generation)
                        .is_some_and(|n| n.attr("selected").is_some())
                })
                .and_then(|i| i32::try_from(i).ok())
                .unwrap_or(if multiple { -1 } else { 0 })
        };
        Some((opts, sel))
    })
}

pub(super) fn element_get_options(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let is_select = with_live_node(vm, this, |_, _, n| has_tag(n, "select"))?;
    if !is_select {
        return Err(crate::js::ecmar_rt::type_error("Illegal invocation"));
    }
    crate::js::live_collections::get_element_collection_cached(
        vm,
        this,
        crate::js::live_collections::LiveCollectionSlot::SelectOptions,
        crate::js::live_collections::LiveCollectionKind::SelectOptions,
    )
}

pub(super) fn element_get_selected_index(
    vm: &mut Vm,
    this: JsValue,
    _a: &[JsValue],
) -> EcmaResult<JsValue> {
    let (_, i) = select_state(vm, this)?
        .ok_or_else(|| crate::js::ecmar_rt::type_error("Illegal invocation"))?;
    Ok(js_num(f64::from(i)))
}

pub(super) fn element_set_selected_index(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let raw = arg_f64(vm, args, 0).unwrap_or(-1.0);
    let target = (raw.is_finite() && raw >= 0.0).then_some(raw.trunc() as usize);
    let ok = with_live_node_mut(vm, this, |dom, mutated, _, _, handle| {
        if !dom
            .get_checked(handle.slot, handle.generation)
            .is_some_and(|n| has_tag(n, "select"))
        {
            return false;
        }
        for (i, h) in collect_select_options(dom, handle.slot, handle.doc_id)
            .into_iter()
            .enumerate()
        {
            if let Some(node) = dom.get_mut(h.slot).filter(|n| n.generation == h.generation) {
                set_presence_attr(node, "selected", target == Some(i));
            }
        }
        *mutated = true;
        true
    })?;
    if !ok {
        return Err(crate::js::ecmar_rt::type_error("Illegal invocation"));
    }
    Ok(JsValue::undefined())
}

pub(super) fn get_bool_attr(
    vm: &mut Vm,
    this: JsValue,
    tag: &str,
    attr: &str,
) -> EcmaResult<JsValue> {
    let val = with_live_node(vm, this, |_, _, n| {
        has_tag(n, tag).then(|| n.attr(attr).is_some())
    })?
    .ok_or_else(|| crate::js::ecmar_rt::type_error("Illegal invocation"))?;
    Ok(js_bool(val))
}

pub(super) fn set_bool_attr(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
    tag: &str,
    attr: &str,
) -> EcmaResult<JsValue> {
    let on = arg_bool(vm, args, 0);
    let ok = with_live_node_mut(vm, this, |dom, mutated, _, _, h| {
        let Some(n) = dom.get_mut(h.slot) else {
            return false;
        };
        if n.generation != h.generation || !has_tag(n, tag) {
            return false;
        }
        if n.attr(attr).is_some() != on {
            *mutated |= set_presence_attr(n, attr, on);
        }
        true
    })?;
    if !ok {
        return Err(crate::js::ecmar_rt::type_error("Illegal invocation"));
    }
    Ok(JsValue::undefined())
}

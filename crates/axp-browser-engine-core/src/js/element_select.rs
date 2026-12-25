//! `<select>` options/selectedIndex and boolean presence attribute accessors.

use ecmar::{EcmaResult, JsValue, Vm};

use crate::js::ecmar_rt::{alloc_array, arg_bool, arg_f64, js_bool, js_num, set_prop};

use super::element::{
    ElementHandle, collect_select_options, has_tag, make_element_object, set_presence_attr,
    with_live_node, with_live_node_mut,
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
    let Some((opts, sel)) = select_state(vm, this)? else {
        return Ok(JsValue::undefined());
    };
    let vals = opts
        .into_iter()
        .map(|h| Ok(JsValue::from_handle(make_element_object(h, vm)?)))
        .collect::<EcmaResult<Vec<_>>>()?;
    let arr = alloc_array(vm, vals)?;
    set_prop(vm, arr, "selectedIndex", js_num(f64::from(sel)))?;
    Ok(JsValue::from_handle(arr))
}

pub(super) fn element_get_selected_index(
    vm: &mut Vm,
    this: JsValue,
    _a: &[JsValue],
) -> EcmaResult<JsValue> {
    Ok(select_state(vm, this)?.map_or_else(JsValue::undefined, |(_, i)| js_num(f64::from(i))))
}

pub(super) fn element_set_selected_index(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let raw = arg_f64(vm, args, 0).unwrap_or(-1.0);
    let target = (raw.is_finite() && raw >= 0.0).then_some(raw.trunc() as usize);
    with_live_node_mut(vm, this, |dom, mutated, _, _, handle| {
        if !dom
            .get_checked(handle.slot, handle.generation)
            .is_some_and(|n| has_tag(n, "select"))
        {
            return;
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
    })?;
    Ok(JsValue::undefined())
}

pub(super) fn get_bool_attr(
    vm: &mut Vm,
    this: JsValue,
    tag: &str,
    attr: &str,
) -> EcmaResult<JsValue> {
    let val = with_live_node(vm, this, |_, _, n| {
        has_tag(n, tag) && n.attr(attr).is_some()
    })?;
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
    with_live_node_mut(vm, this, |dom, mutated, _, _, h| {
        let change = dom
            .get(h.slot)
            .is_some_and(|n| has_tag(n, tag) && n.attr(attr).is_some() != on);
        if change && let Some(n) = dom.get_mut(h.slot) {
            *mutated |= set_presence_attr(n, attr, on);
        }
    })?;
    Ok(JsValue::undefined())
}

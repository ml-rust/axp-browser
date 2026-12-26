//! `HTMLFormElement.prototype.requestSubmit`, `HTMLOptionElement.prototype.text`,
//! and `HTMLTableElement.prototype.createTBody`.

use ecmar::{EcmaResult, JsValue, Vm};

use crate::dom::{NO_NODE, NodeKind, SlabDom};
use crate::js::ecmar_rt::{
    alloc_object, arg, arg_str, js_str, js_undef, set_prop, throw_dom_exception, type_error,
};
use crate::js::element::{
    ElementHandle, make_element_object, read_handle_from_value, require_live_handle,
};
use crate::js::events::element_dispatch_event;
use crate::js::focus_forms::{collect_listed_form_controls, node_value_string};
use crate::js::iframe::with_doc_dom;

const MAX_ANCESTOR_HOPS: usize = 512;

fn has_tag_ci(dom: &SlabDom, slot: u32, tag: &str) -> bool {
    dom.get(slot)
        .and_then(|n| n.tag())
        .is_some_and(|t| t.eq_ignore_ascii_case(tag))
}

pub(super) fn option_get_text(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let raw = with_doc_dom(vm, h.doc_id, |state| state.dom.text_content(h.slot))?;
    let collapsed = raw.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
    js_str(vm, &collapsed)
}

pub(super) fn option_set_text(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let val = arg_str(vm, args, 0);
    with_doc_dom(vm, h.doc_id, |state| {
        state.dom.clear_children(h.slot);
        let text_slot = state.dom.alloc_slot(NodeKind::Text(val), Vec::new());
        state.dom.append_child(h.slot, text_slot);
        state.dom_mutated = true;
    })?;
    Ok(js_undef())
}

pub(super) fn form_request_submit(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let form_h = require_live_handle(vm, this)?;
    let submitter_val = arg(args, 0);
    if !submitter_val.is_nullish() {
        let Some(sub_h) = read_handle_from_value(vm, submitter_val) else {
            return Err(type_error("requestSubmit submitter must be an HTMLElement"));
        };
        let (is_submit_btn, valid_sub) = with_doc_dom(vm, form_h.doc_id, |state| {
            let is_btn = state
                .dom
                .get_checked(sub_h.slot, sub_h.generation)
                .is_some_and(|n| {
                    let tag = n.tag().unwrap_or("");
                    if tag.eq_ignore_ascii_case("button") {
                        !n.attr("type").is_some_and(|t| {
                            t.eq_ignore_ascii_case("button") || t.eq_ignore_ascii_case("reset")
                        })
                    } else if tag.eq_ignore_ascii_case("input") {
                        n.attr("type").is_some_and(|t| {
                            t.eq_ignore_ascii_case("submit") || t.eq_ignore_ascii_case("image")
                        })
                    } else {
                        false
                    }
                });
            let mut owned = false;
            let mut cur = sub_h.slot;
            for _ in 0..MAX_ANCESTOR_HOPS {
                if cur == form_h.slot {
                    owned = true;
                    break;
                }
                let Some(n) = state.dom.get(cur) else {
                    break;
                };
                if n.parent == NO_NODE {
                    break;
                }
                cur = n.parent;
            }
            (is_btn, owned)
        })?;
        if !is_submit_btn {
            return Err(type_error("The specified element is not a submit button."));
        }
        if !valid_sub {
            return Err(throw_dom_exception(
                vm,
                "NotFoundError",
                "The specified element is not owned by this form element.",
            ));
        }
    }
    let form_is_valid = with_doc_dom(vm, form_h.doc_id, |state| {
        if state
            .dom
            .get_checked(form_h.slot, form_h.generation)
            .is_some_and(|n| n.attr("novalidate").is_some())
        {
            return true;
        }
        let controls = collect_listed_form_controls(&state.dom, form_h.slot, form_h.doc_id);
        for (ctrl, _, _) in controls {
            let Some(n) = state.dom.get_checked(ctrl.slot, ctrl.generation) else {
                continue;
            };
            if n.attr("required").is_some() && !n.disabled {
                let val = node_value_string(&state.dom, &ctrl);
                if val.is_empty() {
                    return false;
                }
            }
        }
        true
    })?;
    if !form_is_valid {
        return Ok(js_undef());
    }
    let event_init = alloc_object(vm)?;
    set_prop(vm, event_init, "bubbles", JsValue::from_bool(true))?;
    set_prop(vm, event_init, "cancelable", JsValue::from_bool(true))?;
    if !submitter_val.is_nullish() {
        set_prop(vm, event_init, "submitter", submitter_val)?;
    }
    let ev = if let Some(ctor) = vm.get_global("SubmitEvent") {
        let ev_type = js_str(vm, "submit")?;
        super::nav_window_std::construct_js(vm, ctor, &[ev_type, JsValue::from_handle(event_init)])?
    } else if let Some(ctor) = vm.get_global("Event") {
        let ev_type = js_str(vm, "submit")?;
        super::nav_window_std::construct_js(vm, ctor, &[ev_type, JsValue::from_handle(event_init)])?
    } else {
        JsValue::from_handle(event_init)
    };
    let _ = element_dispatch_event(vm, this, &[ev])?;
    Ok(js_undef())
}

pub(super) fn table_create_tbody(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let tbody = with_doc_dom(vm, h.doc_id, |state| {
        if !has_tag_ci(&state.dom, h.slot, "table") {
            return None;
        }
        let slot = state.dom.alloc_slot(
            NodeKind::Element {
                tag: "tbody".to_owned(),
            },
            Vec::new(),
        );
        let children = state
            .dom
            .get(h.slot)
            .map(|n| n.children.clone())
            .unwrap_or_default();
        let last_tbody_pos = children
            .iter()
            .rposition(|&c| has_tag_ci(&state.dom, c, "tbody"));
        match last_tbody_pos.and_then(|p| children.get(p + 1).copied()) {
            Some(ref_slot) => {
                let _ = state.dom.insert_before(h.slot, slot, ref_slot);
            }
            None => state.dom.append_child(h.slot, slot),
        }
        let generation = state.dom.get(slot).map_or(0, |n| n.generation);
        state.dom_mutated = true;
        Some(ElementHandle {
            slot,
            generation,
            doc_id: h.doc_id,
        })
    })?;
    match tbody {
        Some(th) => Ok(JsValue::from_handle(make_element_object(th, vm)?)),
        None => Ok(js_undef()),
    }
}

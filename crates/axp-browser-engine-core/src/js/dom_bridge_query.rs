//! Document query helpers (`getElementById`, `querySelector`) extracted from [`super::dom_bridge`].

use ecmar::{EcmaResult, JsValue, Vm};

use crate::css::selector_list_matches;
use crate::js::ecmar_rt::throw_dom_exception;
use crate::js::element::{ElementHandle, make_element_object};
use crate::js::iframe::{read_doc_id, with_doc_dom};
use crate::js::web_apis::{
    SimpleSelector, arg_str_cow, classify_simple_selector, find_all_matching, find_first_simple,
    parse_selector_cached, query_list_indexed, slot_to_handle,
};

use super::dom_bridge::{check_string_limit, with_bridge};

pub(super) fn wrap_opt_element(vm: &mut Vm, found: Option<ElementHandle>) -> EcmaResult<JsValue> {
    match found {
        Some(handle) => Ok(JsValue::from_handle(make_element_object(handle, vm)?)),
        None => Ok(JsValue::null()),
    }
}

fn find_simple_in_doc(
    vm: &Vm,
    doc_id: Option<u32>,
    simple: SimpleSelector<'_>,
) -> EcmaResult<Option<ElementHandle>> {
    with_doc_dom(vm, doc_id, |state| {
        state
            .with_dom_index_if_ready(doc_id, |dom, index| {
                index
                    .first_simple(simple)
                    .and_then(|slot| slot_to_handle(dom, slot, doc_id))
            })
            .unwrap_or_else(|| find_first_simple(&state.dom, simple, doc_id))
    })
}

pub(super) fn document_get_element_by_id(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let id = arg_str_cow(vm, args, 0);
    let found = find_simple_in_doc(vm, doc_id, SimpleSelector::Id(id.as_ref()))?;
    wrap_opt_element(vm, found)
}

pub(super) fn document_query_selector(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let selector = arg_str_cow(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&selector, max_bytes, "selector")?;
    let found = if let Some(simple) = classify_simple_selector(&selector) {
        find_simple_in_doc(vm, doc_id, simple)?
    } else {
        let list = parse_selector_cached(&selector)
            .map_err(|()| throw_dom_exception(vm, "SyntaxError", "invalid selector"))?;
        with_doc_dom(vm, doc_id, |state| {
            if let Some(Some(indexed)) = state.with_dom_index_if_ready(doc_id, |dom, index| {
                query_list_indexed(dom, index, &list, None, doc_id, 1)
            }) {
                return indexed.into_iter().next();
            }
            find_all_matching(
                &state.dom,
                |slot| selector_list_matches(&state.dom, slot.slot_index, &list),
                1,
            )
            .into_iter()
            .next()
            .map(|mut h| {
                h.doc_id = doc_id;
                h
            })
        })?
    };
    wrap_opt_element(vm, found)
}

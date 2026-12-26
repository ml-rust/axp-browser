//! Per-realm text-control selection state and `selectionStart` /
//! `selectionEnd` / `setSelectionRange` / `select` element APIs.

use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::dom::SlabDom;
use crate::js::ecmar_rt::{
    arg, define_accessor, define_method, get_vm_data, get_vm_data_mut, js_num, js_undef,
    set_vm_data,
};
use crate::js::element::{ElementHandle, require_live_handle};
use crate::js::iframe::with_doc_dom;

/// Per-realm `(selectionStart, selectionEnd)` in UTF-16 code units for `<input>`/`<textarea>`.
#[derive(Debug, Default)]
pub(super) struct InputSelectionState {
    ranges: HashMap<(Option<u32>, u32, u32), (usize, usize)>,
}

/// Evict stored input selection ranges belonging to torn-down child iframe `doc_id`.
pub(super) fn evict_doc_input_selection(vm: &mut Vm, doc_id: u32) {
    if let Some(st) = get_vm_data_mut::<InputSelectionState>(vm) {
        st.ranges.retain(|k, _| k.0 != Some(doc_id));
    }
}

/// Install text-control selection accessors and methods on `HTMLInputElement` and `HTMLTextAreaElement`.
pub(super) fn install_input_selection_apis(vm: &mut Vm, _el_proto: Handle) -> EcmaResult<()> {
    use crate::js::dom_constructors::html_proto_for_ctor;

    set_vm_data(vm, InputSelectionState::default());
    for ctor in ["HTMLInputElement", "HTMLTextAreaElement"] {
        if let Some(proto) = html_proto_for_ctor(vm, ctor) {
            define_accessor(
                vm,
                proto,
                "selectionStart",
                Some(Box::new(input_get_selection_start)),
                Some(Box::new(input_set_selection_start)),
            )?;
            define_accessor(
                vm,
                proto,
                "selectionEnd",
                Some(Box::new(input_get_selection_end)),
                Some(Box::new(input_set_selection_end)),
            )?;
            define_method(
                vm,
                proto,
                "setSelectionRange",
                Box::new(input_set_selection_range),
            )?;
            define_method(vm, proto, "select", Box::new(input_select_all))?;
        }
    }
    Ok(())
}

pub(crate) fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

pub(crate) fn utf16_to_byte(s: &str, u16_pos: usize) -> usize {
    let mut u16_count = 0usize;
    for (byte_idx, ch) in s.char_indices() {
        if u16_count >= u16_pos {
            return byte_idx;
        }
        u16_count = u16_count.saturating_add(ch.len_utf16());
    }
    s.len()
}

pub(crate) fn is_text_control_slot(dom: &SlabDom, slot: u32, generation: u32) -> bool {
    let Some(node) = dom.get_checked(slot, generation) else {
        return false;
    };
    let Some(tag) = node.tag() else {
        return false;
    };
    if tag.eq_ignore_ascii_case("textarea") {
        return true;
    }
    if tag.eq_ignore_ascii_case("input") {
        let ty = node.attr("type").unwrap_or("text").to_ascii_lowercase();
        return matches!(
            ty.as_str(),
            "text" | "search" | "url" | "tel" | "password" | "email"
        );
    }
    false
}

pub(crate) fn is_editable_text_control(dom: &SlabDom, h: &ElementHandle) -> bool {
    if !is_text_control_slot(dom, h.slot, h.generation) {
        return false;
    }
    dom.get_checked(h.slot, h.generation)
        .is_some_and(|n| !n.disabled && n.attr("readonly").is_none())
}

pub(crate) fn node_value_string(dom: &SlabDom, h: &ElementHandle) -> String {
    let Some(node) = dom.get_checked(h.slot, h.generation) else {
        return String::new();
    };
    if node.tag().is_some_and(|t| t.eq_ignore_ascii_case("option")) {
        return crate::js::element_select::option_value_string(dom, h.slot, node);
    }
    if node.tag().is_some_and(|t| t.eq_ignore_ascii_case("select")) {
        return crate::js::element_select::select_value_string(dom, h.slot);
    }
    node.value
        .as_deref()
        .or_else(|| node.attr("value"))
        .unwrap_or_default()
        .to_owned()
}

pub(crate) fn get_input_selection(
    vm: &Vm,
    h: &ElementHandle,
    value_u16_len: usize,
) -> (usize, usize) {
    let key = (h.doc_id, h.slot, h.generation);
    let (s, e) = get_vm_data::<InputSelectionState>(vm)
        .and_then(|st| st.ranges.get(&key).copied())
        .unwrap_or((value_u16_len, value_u16_len));
    let start = s.min(value_u16_len);
    let end = e.min(value_u16_len).max(start);
    (start, end)
}

pub(crate) fn set_input_selection(
    vm: &mut Vm,
    h: &ElementHandle,
    start: usize,
    end: usize,
    len: usize,
) {
    let s = start.min(len);
    let e = end.min(len).max(s);
    let key = (h.doc_id, h.slot, h.generation);
    if let Some(st) = get_vm_data_mut::<InputSelectionState>(vm) {
        st.ranges.insert(key, (s, e));
    }
}

fn parse_u16_index(vm: &Vm, val: JsValue, fallback: usize) -> usize {
    let n = vm.to_number(val);
    if n.is_finite() && n >= 0.0 {
        n as usize
    } else {
        fallback
    }
}

pub(super) fn read_text_control_len(vm: &Vm, h: &ElementHandle) -> EcmaResult<Option<usize>> {
    with_doc_dom(vm, h.doc_id, |state| {
        is_text_control_slot(&state.dom, h.slot, h.generation)
            .then(|| utf16_len(&node_value_string(&state.dom, h)))
    })
}

fn input_get_selection_start(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let Some(len) = read_text_control_len(vm, &h)? else {
        return Ok(JsValue::null());
    };
    let (start, _) = get_input_selection(vm, &h, len);
    Ok(js_num(start as f64))
}

fn input_set_selection_start(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let Some(len) = read_text_control_len(vm, &h)? else {
        return Ok(js_undef());
    };
    let (_, cur_end) = get_input_selection(vm, &h, len);
    let next_start = parse_u16_index(vm, arg(args, 0), 0).min(len);
    set_input_selection(vm, &h, next_start, cur_end.max(next_start), len);
    Ok(js_undef())
}

fn input_get_selection_end(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let Some(len) = read_text_control_len(vm, &h)? else {
        return Ok(JsValue::null());
    };
    let (_, end) = get_input_selection(vm, &h, len);
    Ok(js_num(end as f64))
}

fn input_set_selection_end(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let Some(len) = read_text_control_len(vm, &h)? else {
        return Ok(js_undef());
    };
    let (cur_start, _) = get_input_selection(vm, &h, len);
    let next_end = parse_u16_index(vm, arg(args, 0), len).min(len);
    let next_start = cur_start.min(next_end);
    set_input_selection(vm, &h, next_start, next_end, len);
    Ok(js_undef())
}

fn input_set_selection_range(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let Some(len) = read_text_control_len(vm, &h)? else {
        return Ok(js_undef());
    };
    let start = parse_u16_index(vm, arg(args, 0), 0).min(len);
    let end = parse_u16_index(vm, arg(args, 1), len).min(len).max(start);
    set_input_selection(vm, &h, start, end, len);
    Ok(js_undef())
}

fn input_select_all(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    if let Some(len) = read_text_control_len(vm, &h)? {
        set_input_selection(vm, &h, 0, len, len);
    }
    Ok(js_undef())
}

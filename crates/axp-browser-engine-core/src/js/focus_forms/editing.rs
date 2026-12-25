//! Document editing commands (`queryCommandSupported`, `queryCommandEnabled`,
//! `execCommand`), per-realm clipboard buffer, and text-control selection state
//! (`selectionStart`, `selectionEnd`, `setSelectionRange`, `select`).

use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use super::dom_tools::{SelectionState, ensure_selection_root};
use super::focus::active_element_for_doc;
use super::forms::attach_range_rect_methods;
use super::range_ops::range_delete_contents;
use crate::dom::{NO_NODE, NodeKind, SlabDom};
use crate::js::dom_ranges::{RangeInner, make_range_object, read_range};
use crate::js::ecmar_rt::{
    arg, arg_str, define_accessor, define_method, get_vm_data, get_vm_data_mut, js_bool, js_num,
    js_undef, set_vm_data,
};
use crate::js::element::{ElementHandle, require_live_handle};
use crate::js::events::dispatch_event_with_options;
use crate::js::iframe::{read_doc_id, with_doc_dom};
use crate::js::web_apis::find_first_matching;

/// Per-realm in-memory clipboard buffer shared by `execCommand("copy"|"cut"|"paste")`.
#[derive(Debug, Default)]
pub(crate) struct ClipboardBuffer(pub(crate) String);

/// Per-realm `(selectionStart, selectionEnd)` in UTF-16 code units for `<input>`/`<textarea>`.
#[derive(Debug, Default)]
pub(super) struct InputSelectionState {
    ranges: HashMap<(Option<u32>, u32, u32), (usize, usize)>,
}

const SUPPORTED_COMMANDS: [&str; 9] = [
    "inserttext",
    "delete",
    "forwarddelete",
    "selectall",
    "copy",
    "cut",
    "paste",
    "insertlinebreak",
    "inserthtml",
];

/// Evict stored input selection ranges belonging to torn-down child iframe `doc_id`.
pub(super) fn evict_doc_input_selection(vm: &mut Vm, doc_id: u32) {
    if let Some(st) = get_vm_data_mut::<InputSelectionState>(vm) {
        st.ranges.retain(|k, _| k.0 != Some(doc_id));
    }
}

/// Read the current per-realm clipboard text.
pub(crate) fn read_clipboard_text(vm: &Vm) -> String {
    get_vm_data::<ClipboardBuffer>(vm).map_or_else(String::new, |c| c.0.clone())
}

/// Write text into the per-realm clipboard buffer.
pub(crate) fn write_clipboard_text(vm: &mut Vm, text: String) {
    if let Some(buf) = get_vm_data_mut::<ClipboardBuffer>(vm) {
        buf.0 = text;
    } else {
        set_vm_data(vm, ClipboardBuffer(text));
    }
}

/// Install editing command APIs and text-control selection accessors.
pub(super) fn install_editing_apis(vm: &mut Vm, doc: Handle, el_proto: Handle) -> EcmaResult<()> {
    set_vm_data(vm, ClipboardBuffer::default());
    set_vm_data(vm, InputSelectionState::default());
    define_method(vm, doc, "queryCommandSupported", Box::new(document_query_command_supported))?;
    define_method(vm, doc, "queryCommandEnabled", Box::new(document_query_command_enabled))?;
    define_method(vm, doc, "execCommand", Box::new(document_exec_command))?;
    define_accessor(
        vm, el_proto, "selectionStart",
        Some(Box::new(input_get_selection_start)), Some(Box::new(input_set_selection_start)),
    )?;
    define_accessor(
        vm, el_proto, "selectionEnd",
        Some(Box::new(input_get_selection_end)), Some(Box::new(input_set_selection_end)),
    )?;
    define_method(vm, el_proto, "setSelectionRange", Box::new(input_set_selection_range))?;
    define_method(vm, el_proto, "select", Box::new(input_select_all))?;
    Ok(())
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

fn utf16_to_byte(s: &str, u16_pos: usize) -> usize {
    let mut u16_count = 0usize;
    for (byte_idx, ch) in s.char_indices() {
        if u16_count >= u16_pos {
            return byte_idx;
        }
        u16_count = u16_count.saturating_add(ch.len_utf16());
    }
    s.len()
}

fn is_text_control_slot(dom: &SlabDom, slot: u32, generation: u32) -> bool {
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
        let ty = node
            .attr("type")
            .unwrap_or("text")
            .to_ascii_lowercase();
        return matches!(
            ty.as_str(),
            "text" | "search" | "url" | "tel" | "password" | "email"
        );
    }
    false
}

fn is_editable_text_control(dom: &SlabDom, h: &ElementHandle) -> bool {
    if !is_text_control_slot(dom, h.slot, h.generation) {
        return false;
    }
    dom.get_checked(h.slot, h.generation)
        .is_some_and(|n| !n.disabled && n.attr("readonly").is_none())
}

fn is_slot_content_editable(dom: &SlabDom, start_slot: u32) -> bool {
    let mut cur = start_slot;
    let mut hops = 0usize;
    while cur != NO_NODE && hops < 256 {
        let Some(node) = dom.get(cur) else {
            break;
        };
        if let Some(raw) = node.attr("contenteditable") {
            let lower = raw.to_ascii_lowercase();
            if lower.is_empty() || lower == "true" || lower == "plaintext-only" {
                return true;
            }
            if lower == "false" {
                return false;
            }
        }
        cur = node.parent;
        hops = hops.saturating_add(1);
    }
    false
}

fn node_value_string(dom: &SlabDom, h: &ElementHandle) -> String {
    dom.get_checked(h.slot, h.generation)
        .and_then(|n| n.value.as_deref().or_else(|| n.attr("value")))
        .unwrap_or_default()
        .to_owned()
}

fn get_input_selection(vm: &Vm, h: &ElementHandle, value_u16_len: usize) -> (usize, usize) {
    let key = (h.doc_id, h.slot, h.generation);
    let (s, e) = get_vm_data::<InputSelectionState>(vm)
        .and_then(|st| st.ranges.get(&key).copied())
        .unwrap_or((value_u16_len, value_u16_len));
    let start = s.min(value_u16_len);
    let end = e.min(value_u16_len).max(start);
    (start, end)
}

fn set_input_selection(vm: &mut Vm, h: &ElementHandle, start: usize, end: usize, len: usize) {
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

fn read_text_control_len(vm: &Vm, h: &ElementHandle) -> EcmaResult<Option<usize>> {
    with_doc_dom(vm, h.doc_id, |state| {
        is_text_control_slot(&state.dom, h.slot, h.generation)
            .then(|| utf16_len(&node_value_string(&state.dom, h)))
    })
}

fn input_get_selection_start(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let h = require_live_handle(vm, this)?;
    let Some(len) = read_text_control_len(vm, &h)? else {
        return Ok(JsValue::null());
    };
    let (start, _) = get_input_selection(vm, &h, len);
    Ok(js_num(start as f64))
}

fn input_set_selection_start(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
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

fn input_set_selection_range(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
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

fn range_is_collapsed(inner: &RangeInner) -> bool {
    inner.start_container == inner.end_container && inner.start_offset == inner.end_offset
}

fn insert_child_pos(dom: &mut SlabDom, parent: u32, pos: usize, child: u32) {
    let ref_child = dom
        .get(parent)
        .and_then(|n| n.children.get(pos).copied())
        .unwrap_or(NO_NODE);
    if ref_child == NO_NODE {
        dom.append_child(parent, child);
    } else {
        dom.insert_before(parent, child, ref_child);
    }
}

fn active_selection_range(vm: &mut Vm) -> EcmaResult<Option<(JsValue, RangeInner)>> {
    let root = ensure_selection_root(vm)?;
    let first = vm
        .host_data::<SelectionState>(root)
        .and_then(|s| s.ranges.first().copied());
    let Some(rv) = first else {
        return Ok(None);
    };
    Ok(read_range(vm, rv).ok().map(|inner| (rv, inner)))
}

fn is_dom_range_editable(vm: &Vm, inner: &RangeInner) -> EcmaResult<bool> {
    let Some(ref container) = inner.start_container else {
        return Ok(false);
    };
    with_doc_dom(vm, container.doc_id, |state| {
        state
            .dom
            .get_checked(container.slot, container.generation)
            .is_some()
            && is_slot_content_editable(&state.dom, container.slot)
    })
}

fn is_supported(cmd: &str) -> bool {
    SUPPORTED_COMMANDS.contains(&cmd)
}

/// Native `document.queryCommandSupported(commandId)`.
pub(crate) fn document_query_command_supported(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let cmd = arg_str(vm, args, 0).to_ascii_lowercase();
    Ok(js_bool(is_supported(&cmd)))
}

fn query_command_context(
    vm: &mut Vm,
    doc_id: Option<u32>,
) -> EcmaResult<(bool, bool, bool, bool)> {
    let active = active_element_for_doc(vm, doc_id);
    let (active_is_tc, active_editable) = match active.as_ref() {
        Some(h) => with_doc_dom(vm, h.doc_id, |state| {
            let tc = is_text_control_slot(&state.dom, h.slot, h.generation);
            let ce = state
                .dom
                .get_checked(h.slot, h.generation)
                .is_some()
                && is_slot_content_editable(&state.dom, h.slot);
            let ed = is_editable_text_control(&state.dom, h) || ce;
            (tc, ed)
        })?,
        None => (false, false),
    };
    let tc_non_empty = match (active_is_tc, active.as_ref()) {
        (true, Some(h)) => {
            let len = read_text_control_len(vm, h)?.unwrap_or(0);
            let (s, e) = get_input_selection(vm, h, len);
            s != e
        }
        _ => false,
    };
    let dom_sel = active_selection_range(vm)?;
    let (dom_non_empty, dom_editable) = match dom_sel {
        Some((_, ref inner)) => (!range_is_collapsed(inner), is_dom_range_editable(vm, inner)?),
        None => (false, false),
    };
    let has_body = with_doc_dom(vm, doc_id, |state| {
        find_first_matching(&state.dom, |slot| {
            slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("body"))
        })
        .is_some()
    })?;
    Ok((
        active_editable || dom_editable,
        tc_non_empty || dom_non_empty,
        active_is_tc || has_body,
        active_is_tc,
    ))
}

/// Native `document.queryCommandEnabled(commandId)`.
pub(crate) fn document_query_command_enabled(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let cmd = arg_str(vm, args, 0).to_ascii_lowercase();
    if !is_supported(&cmd) {
        return Ok(js_bool(false));
    }
    let doc_id = read_doc_id(vm, this);
    let (editable, has_selection, can_select_all, _) = query_command_context(vm, doc_id)?;
    let enabled = match cmd.as_str() {
        "copy" => has_selection,
        "cut" => has_selection && editable,
        "selectall" => can_select_all,
        "inserttext" | "delete" | "forwarddelete" | "paste" | "insertlinebreak" | "inserthtml" => {
            editable
        }
        _ => false,
    };
    Ok(js_bool(enabled))
}

fn replace_input_selection(
    vm: &mut Vm,
    h: &ElementHandle,
    replacement: &str,
    delete_dir: Option<i8>,
) -> EcmaResult<bool> {
    let Some((old_val, editable)) = with_doc_dom(vm, h.doc_id, |state| {
        is_text_control_slot(&state.dom, h.slot, h.generation)
            .then(|| (node_value_string(&state.dom, h), is_editable_text_control(&state.dom, h)))
    })?
    else {
        return Ok(false);
    };
    if !editable {
        return Ok(false);
    }
    let old_len = utf16_len(&old_val);
    let (mut start, mut end) = get_input_selection(vm, h, old_len);
    if start == end {
        if delete_dir == Some(-1) && start > 0 {
            let b = utf16_to_byte(&old_val, start);
            if let Some(prev) = old_val[..b].chars().next_back() {
                start = start.saturating_sub(prev.len_utf16());
            }
        } else if delete_dir == Some(1) && end < old_len {
            let b = utf16_to_byte(&old_val, end);
            if let Some(next) = old_val[b..].chars().next() {
                end = end.saturating_add(next.len_utf16());
            }
        }
    }
    let s_byte = utf16_to_byte(&old_val, start);
    let e_byte = utf16_to_byte(&old_val, end);
    let mut new_val = String::with_capacity(old_val.len() + replacement.len());
    new_val.push_str(&old_val[..s_byte]);
    new_val.push_str(replacement);
    new_val.push_str(&old_val[e_byte..]);
    let new_len = utf16_len(&new_val);
    let new_caret = start.saturating_add(utf16_len(replacement));
    with_doc_dom(vm, h.doc_id, |state| {
        if state.dom.set_value(h.slot, new_val) {
            state.dom_mutated = true;
        }
    })?;
    set_input_selection(vm, h, new_caret, new_caret, new_len);
    let _ = dispatch_event_with_options(h.clone(), "input", true, false, vm)?;
    Ok(true)
}

fn set_dom_selection_range(vm: &mut Vm, inner: RangeInner) -> EcmaResult<()> {
    let range = make_range_object(vm, inner)?;
    attach_range_rect_methods(vm, range)?;
    let root = ensure_selection_root(vm)?;
    if let Some(st) = vm.host_data_mut::<SelectionState>(root) {
        st.ranges.clear();
        st.ranges.push(JsValue::from_handle(range));
    }
    Ok(())
}

fn exec_dom_insert_text(vm: &mut Vm, text: &str) -> EcmaResult<bool> {
    let Some((range_val, inner)) = active_selection_range(vm)? else {
        return Ok(false);
    };
    if !is_dom_range_editable(vm, &inner)? {
        return Ok(false);
    }
    if !range_is_collapsed(&inner) {
        let _ = range_delete_contents(vm, range_val, &[])?;
    }
    let Some(container) = active_selection_range(vm)?
        .and_then(|(_, r)| r.start_container.map(|c| (c, r.start_offset)))
    else {
        return Ok(false);
    };
    let (h, offset) = container;
    let new_caret = with_doc_dom(vm, h.doc_id, |state| {
        let node = state.dom.get_mut(h.slot)?;
        if let NodeKind::Text(ref mut s) = node.kind {
            let clamped = offset.min(utf16_len(s));
            let b = utf16_to_byte(s, clamped);
            s.insert_str(b, text);
            state.dom_mutated = true;
            return Some((h.clone(), clamped.saturating_add(utf16_len(text))));
        }
        let text_slot = state.dom.alloc_slot(NodeKind::Text(text.to_owned()), Vec::new());
        let insert_at = offset.min(state.dom.get(h.slot).map_or(0, |n| n.children.len()));
        insert_child_pos(&mut state.dom, h.slot, insert_at, text_slot);
        let generation = state.dom.get(text_slot).map_or(0, |n| n.generation);
        state.dom_mutated = true;
        Some((
            ElementHandle {
                slot: text_slot,
                generation,
                doc_id: h.doc_id,
            },
            utf16_len(text),
        ))
    })?;
    let Some((caret_node, caret_off)) = new_caret else {
        return Ok(false);
    };
    set_dom_selection_range(
        vm,
        RangeInner {
            start_container: Some(caret_node.clone()),
            start_offset: caret_off,
            end_container: Some(caret_node),
            end_offset: caret_off,
            doc_id: h.doc_id,
        },
    )?;
    let _ = dispatch_event_with_options(h, "input", true, false, vm)?;
    Ok(true)
}

fn exec_dom_insert_nodes(vm: &mut Vm, html: Option<&str>) -> EcmaResult<bool> {
    let Some((range_val, inner)) = active_selection_range(vm)? else {
        return Ok(false);
    };
    if !is_dom_range_editable(vm, &inner)? {
        return Ok(false);
    }
    if !range_is_collapsed(&inner) {
        let _ = range_delete_contents(vm, range_val, &[])?;
    }
    let Some((h, offset)) = active_selection_range(vm)?
        .and_then(|(_, r)| r.start_container.map(|c| (c, r.start_offset)))
    else {
        return Ok(false);
    };
    let next_target = with_doc_dom(vm, h.doc_id, |state| {
        let is_text = state
            .dom
            .get_checked(h.slot, h.generation)
            .is_some_and(|n| matches!(n.kind, NodeKind::Text(_)));
        let (parent_slot, insert_at) = if is_text {
            let parent = state.dom.get(h.slot)?.parent;
            if parent == NO_NODE {
                return None;
            }
            let pos = state
                .dom
                .get(parent)?
                .children
                .iter()
                .position(|&c| c == h.slot)?;
            let orig_text = match state.dom.get(h.slot)?.kind {
                NodeKind::Text(ref s) => s.clone(),
                _ => String::new(),
            };
            let split_byte = utf16_to_byte(&orig_text, offset.min(utf16_len(&orig_text)));
            if split_byte > 0 && split_byte < orig_text.len() {
                let tail = orig_text[split_byte..].to_owned();
                if let Some(NodeKind::Text(s)) = state.dom.get_mut(h.slot).map(|n| &mut n.kind) {
                    s.truncate(split_byte);
                }
                let tail_slot = state.dom.alloc_slot(NodeKind::Text(tail), Vec::new());
                insert_child_pos(&mut state.dom, parent, pos + 1, tail_slot);
                (parent, pos + 1)
            } else if split_byte == 0 {
                (parent, pos)
            } else {
                (parent, pos + 1)
            }
        } else {
            let len = state.dom.get(h.slot).map_or(0, |n| n.children.len());
            (h.slot, offset.min(len))
        };
        let new_nodes = match html {
            Some(markup) => {
                let ctx = state
                    .dom
                    .get(parent_slot)
                    .and_then(|n| n.tag())
                    .unwrap_or("div")
                    .to_owned();
                state.dom.parse_html_fragment_into(NO_NODE, &ctx, markup)
            }
            None => vec![state.dom.alloc_slot(
                NodeKind::Element {
                    tag: "br".to_owned(),
                },
                Vec::new(),
            )],
        };
        let count = new_nodes.len();
        for (i, slot) in new_nodes.into_iter().enumerate() {
            insert_child_pos(&mut state.dom, parent_slot, insert_at + i, slot);
        }
        state.dom_mutated = true;
        let pgen = state.dom.get(parent_slot)?.generation;
        Some((
            ElementHandle {
                slot: parent_slot,
                generation: pgen,
                doc_id: h.doc_id,
            },
            insert_at.saturating_add(count),
        ))
    })?;
    let Some((parent_h, caret_off)) = next_target else {
        return Ok(false);
    };
    set_dom_selection_range(
        vm,
        RangeInner {
            start_container: Some(parent_h.clone()),
            start_offset: caret_off,
            end_container: Some(parent_h.clone()),
            end_offset: caret_off,
            doc_id: parent_h.doc_id,
        },
    )?;
    let _ = dispatch_event_with_options(parent_h, "input", true, false, vm)?;
    Ok(true)
}

fn exec_dom_delete(vm: &mut Vm, dir: i8) -> EcmaResult<bool> {
    let Some((range_val, inner)) = active_selection_range(vm)? else {
        return Ok(false);
    };
    if !is_dom_range_editable(vm, &inner)? {
        return Ok(false);
    }
    if !range_is_collapsed(&inner) {
        let _ = range_delete_contents(vm, range_val, &[])?;
        if let Some(target) = inner.start_container {
            let _ = dispatch_event_with_options(target, "input", true, false, vm)?;
        }
        return Ok(true);
    }
    let Some(h) = inner.start_container else {
        return Ok(false);
    };
    let offset = inner.start_offset;
    let next_off = with_doc_dom(vm, h.doc_id, |state| {
        let Some(NodeKind::Text(s)) = state.dom.get_mut(h.slot).map(|n| &mut n.kind) else {
            return None;
        };
        let len = utf16_len(s);
        let clamped = offset.min(len);
        if dir < 0 && clamped > 0 {
            let e_byte = utf16_to_byte(s, clamped);
            let ch = s[..e_byte].chars().next_back()?;
            let s_byte = e_byte.saturating_sub(ch.len_utf8());
            s.drain(s_byte..e_byte);
            state.dom_mutated = true;
            Some(clamped.saturating_sub(ch.len_utf16()))
        } else if dir > 0 && clamped < len {
            let s_byte = utf16_to_byte(s, clamped);
            let ch = s[s_byte..].chars().next()?;
            let e_byte = s_byte.saturating_add(ch.len_utf8());
            s.drain(s_byte..e_byte);
            state.dom_mutated = true;
            Some(clamped)
        } else {
            None
        }
    })?;
    let Some(caret_off) = next_off else {
        return Ok(false);
    };
    set_dom_selection_range(
        vm,
        RangeInner {
            start_container: Some(h.clone()),
            start_offset: caret_off,
            end_container: Some(h.clone()),
            end_offset: caret_off,
            doc_id: h.doc_id,
        },
    )?;
    let _ = dispatch_event_with_options(h, "input", true, false, vm)?;
    Ok(true)
}

fn exec_select_all(vm: &mut Vm, doc_id: Option<u32>, active: Option<ElementHandle>) -> EcmaResult<bool> {
    if let Some(ref h) = active
        && let Some(len) = read_text_control_len(vm, h)?
    {
        set_input_selection(vm, h, 0, len, len);
        return Ok(true);
    }
    let target = with_doc_dom(vm, doc_id, |state| {
        if let Some(ref h) = active
            && state.dom.get_checked(h.slot, h.generation).is_some()
            && is_slot_content_editable(&state.dom, h.slot)
        {
            let count = state.dom.get(h.slot).map_or(0, |n| n.children.len());
            return Some((h.clone(), count));
        }
        let body = find_first_matching(&state.dom, |slot| {
            slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("body"))
        })?;
        let count = state.dom.get(body.slot).map_or(0, |n| n.children.len());
        Some((
            ElementHandle {
                slot: body.slot,
                generation: body.generation,
                doc_id,
            },
            count,
        ))
    })?;
    let Some((el, child_count)) = target else {
        return Ok(false);
    };
    set_dom_selection_range(
        vm,
        RangeInner {
            start_container: Some(el.clone()),
            start_offset: 0,
            end_container: Some(el),
            end_offset: child_count,
            doc_id,
        },
    )?;
    Ok(true)
}

fn read_selected_text(vm: &mut Vm, active: Option<&ElementHandle>) -> EcmaResult<Option<String>> {
    if let Some(h) = active
        && let Some(val) = with_doc_dom(vm, h.doc_id, |state| {
            is_text_control_slot(&state.dom, h.slot, h.generation)
                .then(|| node_value_string(&state.dom, h))
        })?
    {
        let len = utf16_len(&val);
        let (s, e) = get_input_selection(vm, h, len);
        if s == e {
            return Ok(None);
        }
        let sb = utf16_to_byte(&val, s);
        let eb = utf16_to_byte(&val, e);
        return Ok(Some(val[sb..eb].to_owned()));
    }
    let Some((range_val, inner)) = active_selection_range(vm)? else {
        return Ok(None);
    };
    if range_is_collapsed(&inner) {
        return Ok(None);
    }
    let text = super::range_ops::range_to_string(vm, range_val, &[])?;
    Ok(Some(vm.format_value(text)))
}

/// Native `document.execCommand(commandId, showUI?, value?)`.
pub(crate) fn document_exec_command(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let cmd = arg_str(vm, args, 0).to_ascii_lowercase();
    if !is_supported(&cmd) {
        return Ok(js_bool(false));
    }
    let value = arg_str(vm, args, 2);
    let doc_id = read_doc_id(vm, this);
    let active = active_element_for_doc(vm, doc_id);
    let active_is_tc = match active.as_ref() {
        Some(h) => read_text_control_len(vm, h)?.is_some(),
        None => false,
    };
    let tc = if active_is_tc { active.as_ref() } else { None };
    let ok = match (cmd.as_str(), tc) {
        ("inserttext", Some(h)) => replace_input_selection(vm, h, &value, None)?,
        ("inserttext", None) => exec_dom_insert_text(vm, &value)?,
        ("insertlinebreak", Some(h)) => replace_input_selection(vm, h, "\n", None)?,
        ("insertlinebreak", None) => exec_dom_insert_nodes(vm, None)?,
        ("inserthtml", Some(h)) => replace_input_selection(vm, h, &value, None)?,
        ("inserthtml", None) => exec_dom_insert_nodes(vm, Some(&value))?,
        ("delete", Some(h)) => replace_input_selection(vm, h, "", Some(-1))?,
        ("delete", None) => exec_dom_delete(vm, -1)?,
        ("forwarddelete", Some(h)) => replace_input_selection(vm, h, "", Some(1))?,
        ("forwarddelete", None) => exec_dom_delete(vm, 1)?,
        ("selectall", _) => exec_select_all(vm, doc_id, active)?,
        ("copy", _) => match read_selected_text(vm, active.as_ref())? {
            Some(text) => {
                write_clipboard_text(vm, text);
                true
            }
            None => false,
        },
        ("cut", _) => match read_selected_text(vm, active.as_ref())? {
            Some(text) => {
                let deleted = match tc {
                    Some(h) => replace_input_selection(vm, h, "", None)?,
                    None => exec_dom_delete(vm, -1)?,
                };
                if deleted {
                    write_clipboard_text(vm, text);
                }
                deleted
            }
            None => false,
        },
        ("paste", _) => {
            let clip = read_clipboard_text(vm);
            match tc {
                Some(h) => replace_input_selection(vm, h, &clip, None)?,
                None => exec_dom_insert_text(vm, &clip)?,
            }
        }
        _ => false,
    };
    Ok(js_bool(ok))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::rc::Rc;

    use ecmar::Realm;

    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::dom_bridge::{DomBridgeState, install_dom_globals};

    fn run(html: &str, script: &str) -> Vec<String> {
        let dom = parse_html_chunked(html);
        let state = Rc::new(RefCell::new(DomBridgeState::new(
            dom,
            JsLimits::default(),
            Some("http://127.0.0.1:8080/index.html".to_owned()),
            crate::js::FetchCacheMap::default(),
            HashMap::new(),
            HashMap::new(),
        )));
        let mut realm = Realm::new().expect("realm init");
        let vm = realm.vm_mut();
        let _window = install_dom_globals(vm, Rc::clone(&state)).expect("install globals");
        vm.eval_source(script).expect("eval script");
        state.borrow().console_logs.clone()
    }

    #[test]
    fn query_command_supported_case_insensitive() {
        let logs = run(
            "<html><body></body></html>",
            r#"
            console.log(document.queryCommandSupported("insertText"));
            console.log(document.queryCommandSupported("INSERTHTML"));
            console.log(document.queryCommandSupported("delete"));
            console.log(document.queryCommandSupported("forwardDelete"));
            console.log(document.queryCommandSupported("selectAll"));
            console.log(document.queryCommandSupported("copy"));
            console.log(document.queryCommandSupported("cut"));
            console.log(document.queryCommandSupported("paste"));
            console.log(document.queryCommandSupported("insertLineBreak"));
            console.log(document.queryCommandSupported("bogusCommand"));
            "#,
        );
        assert_eq!(
            logs,
            vec![
                "true", "true", "true", "true", "true", "true", "true", "true", "true", "false"
            ]
        );
    }

    #[test]
    fn exec_command_input_edit_copy_cut_paste_and_events() {
        let logs = run(
            r#"<html><body><input id="inp" type="text" value="hello world"></body></html>"#,
            r#"
            const inp = document.getElementById("inp");
            let inputEvents = 0;
            inp.addEventListener("input", () => { inputEvents++; });
            console.log("before-insert-enabled:" + document.queryCommandEnabled("insertText"));
            console.log("before-copy-enabled:" + document.queryCommandEnabled("copy"));
            inp.focus();
            inp.setSelectionRange(6, 11);
            console.log("focused-insert-enabled:" + document.queryCommandEnabled("insertText"));
            console.log("focused-copy-enabled:" + document.queryCommandEnabled("copy"));
            console.log("copy:" + document.execCommand("copy", false, ""));
            inp.setSelectionRange(0, 5);
            console.log("cut:" + document.execCommand("cut", false, ""));
            console.log("after-cut:" + inp.value);
            inp.setSelectionRange(inp.value.length, inp.value.length);
            console.log("paste:" + document.execCommand("paste", false, ""));
            console.log("after-paste:" + inp.value);
            inp.setSelectionRange(0, 0);
            console.log("insert:" + document.execCommand("insertText", false, "hi "));
            console.log("after-insert:" + inp.value);
            console.log("forwardDelete:" + document.execCommand("forwardDelete", false, ""));
            console.log("after-fwd:" + inp.value);
            console.log("delete:" + document.execCommand("delete", false, ""));
            console.log("after-del:" + inp.value);
            console.log("selectAll:" + document.execCommand("selectAll", false, ""));
            console.log("sel:" + inp.selectionStart + "-" + inp.selectionEnd);
            console.log("events:" + inputEvents);
            "#,
        );
        assert_eq!(
            logs,
            vec![
                "before-insert-enabled:false",
                "before-copy-enabled:false",
                "focused-insert-enabled:true",
                "focused-copy-enabled:true",
                "copy:true",
                "cut:true",
                "after-cut: world",
                "paste:true",
                "after-paste: worldhello",
                "insert:true",
                "after-insert:hi  worldhello",
                "forwardDelete:true",
                "after-fwd:hi worldhello",
                "delete:true",
                "after-del:hiworldhello",
                "selectAll:true",
                "sel:0-12",
                "events:5",
            ]
        );
    }

    #[test]
    fn exec_command_contenteditable_insert_html_and_linebreak() {
        let logs = run(
            r#"<html><body><div id="ed" contenteditable="true"></div></body></html>"#,
            r#"
            const ed = document.getElementById("ed");
            ed.focus();
            const r = document.createRange();
            r.setStart(ed, 0);
            r.collapse(true);
            const sel = window.getSelection();
            sel.removeAllRanges();
            sel.addRange(r);
            console.log("text:" + document.execCommand("insertText", false, "abc"));
            console.log("br:" + document.execCommand("insertLineBreak", false, ""));
            console.log("html:" + document.execCommand("insertHTML", false, "<b>bold</b>"));
            console.log("inner:" + ed.innerHTML);
            console.log("selAll:" + document.execCommand("selectAll", false, ""));
            console.log("selStr:" + window.getSelection().toString());
            "#,
        );
        assert_eq!(
            logs,
            vec![
                "text:true",
                "br:true",
                "html:true",
                "inner:abc<br></br><b>bold</b>",
                "selAll:true",
                "selStr:abcbold",
            ]
        );
    }
}

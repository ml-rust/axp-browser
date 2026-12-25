//! `document.execCommand` and `document.queryCommand*` rich-text editing APIs.

use ecmar::{EcmaResult, JsValue, Vm};

use crate::dom::{NO_NODE, NodeKind, SlabDom};
use crate::js::dom_bridge_doc::find_body_slot_fast;
use crate::js::dom_ranges::{RangeInner, utf16_offset_to_byte};
use crate::js::ecmar_rt::{arg_str, js_bool, js_str};
use crate::js::element::ElementHandle;
use crate::js::exec_command_helpers::{
    MAX_DELETE_STEPS, boundary_first_node, collapsed_range, find_block_ancestor,
    find_contenteditable_ancestor, find_format_ancestor, is_block_tag, is_inline_format_cmd,
    is_range_collapsed, is_supported_cmd, make_handle, next_node_in_tree, node_max_offset,
};
use crate::js::focus_forms::{active_selection_range, set_selection_range};
use crate::js::iframe::{read_doc_id, with_doc_dom};

/// Delete the contents between `r.start` and `r.end`, returning the collapsed caret.
fn delete_selection_contents(dom: &mut SlabDom, r: &RangeInner) -> Option<(u32, usize, bool)> {
    let (start, end) = (r.start_container.as_ref()?, r.end_container.as_ref()?);
    if start == end {
        if r.start_offset == r.end_offset {
            return Some((start.slot, r.start_offset, false));
        }
        if let Some(node) = dom.get_mut(start.slot)
            && let NodeKind::Text(text) = &mut node.kind
        {
            let a = utf16_offset_to_byte(text, r.start_offset);
            let b = utf16_offset_to_byte(text, r.end_offset).max(a);
            if a < b {
                text.drain(a..b);
                return Some((start.slot, r.start_offset, true));
            }
            return Some((start.slot, r.start_offset, false));
        }
        let to_detach: Vec<u32> = dom
            .get(start.slot)
            .map(|n| {
                let e = r.end_offset.min(n.children.len());
                n.children[r.start_offset.min(e)..e].to_vec()
            })
            .unwrap_or_default();
        let mutated = !to_detach.is_empty();
        for child in to_detach {
            dom.detach(child);
        }
        return Some((start.slot, r.start_offset, mutated));
    }

    let end_is_text = dom
        .get(end.slot)
        .is_some_and(|n| matches!(n.kind, NodeKind::Text(_) | NodeKind::Comment(_)));
    let end_stop = if end_is_text {
        None
    } else {
        boundary_first_node(dom, end.slot, end.end_offset_clamped(dom))
    };
    let mut cur = boundary_first_node(dom, start.slot, r.start_offset)?;
    let mut to_detach = Vec::new();
    let mut mutated = false;
    for _ in 0..MAX_DELETE_STEPS {
        if !end_is_text && end_stop == Some(cur) {
            break;
        }
        let next = next_node_in_tree(dom, cur);
        if cur == start.slot
            && let Some(node) = dom.get_mut(cur)
            && let NodeKind::Text(t) = &mut node.kind
        {
            let a = utf16_offset_to_byte(t, r.start_offset);
            t.truncate(a);
            mutated = true;
        } else if cur == end.slot
            && let Some(node) = dom.get_mut(cur)
            && let NodeKind::Text(t) = &mut node.kind
        {
            let b = utf16_offset_to_byte(t, r.end_offset);
            t.drain(..b);
            mutated = true;
            break;
        } else if end_is_text && cur == end.slot {
            break;
        } else {
            to_detach.push(cur);
        }
        let Some(n) = next else {
            break;
        };
        cur = n;
    }
    for slot in to_detach {
        if dom.get(slot).is_some_and(|n| n.parent != NO_NODE) {
            dom.detach(slot);
            mutated = true;
        }
    }
    Some((start.slot, r.start_offset, mutated))
}

trait EndOffsetClamp {
    fn end_offset_clamped(&self, dom: &SlabDom) -> usize;
}

impl EndOffsetClamp for ElementHandle {
    fn end_offset_clamped(&self, dom: &SlabDom) -> usize {
        node_max_offset(dom, self.slot)
    }
}

fn exec_insert_text(vm: &mut Vm, r: &RangeInner, value: &str) -> EcmaResult<bool> {
    let doc_id = r.doc_id;
    let outcome = with_doc_dom(vm, doc_id, |state| {
        let (slot, off, deleted) = delete_selection_contents(&mut state.dom, r)?;
        if value.is_empty() {
            if deleted {
                state.dom_mutated = true;
            }
            return Some((make_handle(&state.dom, slot, doc_id)?, off, deleted));
        }
        let is_text = state
            .dom
            .get(slot)
            .is_some_and(|n| matches!(n.kind, NodeKind::Text(_)));
        if is_text {
            let new_off = off.saturating_add(value.encode_utf16().count());
            if let Some(node) = state.dom.get_mut(slot)
                && let NodeKind::Text(text) = &mut node.kind
            {
                let byte_idx = utf16_offset_to_byte(text, off);
                text.insert_str(byte_idx, value);
                state.dom_mutated = true;
            }
            return Some((make_handle(&state.dom, slot, doc_id)?, new_off, true));
        }
        let before = state
            .dom
            .get(slot)
            .and_then(|n| n.children.get(off).copied());
        let text_slot = state
            .dom
            .alloc_slot(NodeKind::Text(value.to_owned()), Vec::new());
        if let Some(b) = before {
            state.dom.insert_before(slot, text_slot, b);
        } else {
            state.dom.append_child(slot, text_slot);
        }
        state.dom_mutated = true;
        let caret = value.encode_utf16().count();
        Some((make_handle(&state.dom, text_slot, doc_id)?, caret, true))
    })?;
    if let Some((handle, offset, changed)) = outcome {
        if changed {
            set_selection_range(vm, collapsed_range(handle, offset))?;
        }
        return Ok(changed);
    }
    Ok(false)
}

fn exec_insert_line_break(vm: &mut Vm, r: &RangeInner) -> EcmaResult<bool> {
    let doc_id = r.doc_id;
    let outcome = with_doc_dom(vm, doc_id, |state| {
        let (slot, off, _) = delete_selection_contents(&mut state.dom, r)?;
        let br = state.dom.alloc_slot(
            NodeKind::Element {
                tag: "br".to_owned(),
            },
            Vec::new(),
        );
        let is_text = state
            .dom
            .get(slot)
            .is_some_and(|n| matches!(n.kind, NodeKind::Text(_)));
        let (parent, caret_off) = if is_text {
            let parent = state.dom.get(slot)?.parent;
            if parent == NO_NODE {
                return None;
            }
            let pos = state
                .dom
                .get(parent)?
                .children
                .iter()
                .position(|&c| c == slot)?;
            let byte_idx = state.dom.get(slot).and_then(|n| match &n.kind {
                NodeKind::Text(t) => Some(utf16_offset_to_byte(t, off)),
                _ => None,
            })?;
            let tail = match &mut state.dom.get_mut(slot)?.kind {
                NodeKind::Text(t) => t.split_off(byte_idx),
                _ => String::new(),
            };
            let next_sib = state
                .dom
                .get(parent)
                .and_then(|p| p.children.get(pos + 1).copied());
            if let Some(ns) = next_sib {
                state.dom.insert_before(parent, br, ns);
            } else {
                state.dom.append_child(parent, br);
            }
            if !tail.is_empty() {
                let tail_slot = state.dom.alloc_slot(NodeKind::Text(tail), Vec::new());
                let after_br = state
                    .dom
                    .get(parent)
                    .and_then(|p| p.children.iter().position(|&c| c == br))
                    .and_then(|i| state.dom.get(parent)?.children.get(i + 1).copied());
                if let Some(ab) = after_br {
                    state.dom.insert_before(parent, tail_slot, ab);
                } else {
                    state.dom.append_child(parent, tail_slot);
                }
            }
            (parent, pos + 2)
        } else {
            let before = state
                .dom
                .get(slot)
                .and_then(|n| n.children.get(off).copied());
            if let Some(b) = before {
                state.dom.insert_before(slot, br, b);
            } else {
                state.dom.append_child(slot, br);
            }
            (slot, off + 1)
        };
        state.dom_mutated = true;
        let max = node_max_offset(&state.dom, parent);
        Some((make_handle(&state.dom, parent, doc_id)?, caret_off.min(max)))
    })?;
    if let Some((handle, offset)) = outcome {
        set_selection_range(vm, collapsed_range(handle, offset))?;
        return Ok(true);
    }
    Ok(false)
}

fn delete_backward_collapsed(dom: &mut SlabDom, slot: u32, off: usize) -> Option<(u32, usize)> {
    let is_text = dom
        .get(slot)
        .is_some_and(|n| matches!(n.kind, NodeKind::Text(_)));
    if is_text && off > 0 {
        if let Some(node) = dom.get_mut(slot)
            && let NodeKind::Text(text) = &mut node.kind
        {
            let end_b = utf16_offset_to_byte(text, off);
            if let Some((start_b, ch)) = text[..end_b].char_indices().next_back() {
                text.drain(start_b..end_b);
                return Some((slot, off.saturating_sub(ch.len_utf16())));
            }
        }
        return None;
    }
    let (parent, child_idx) = if is_text {
        let p = dom.get(slot)?.parent;
        if p == NO_NODE {
            return None;
        }
        let idx = dom.get(p)?.children.iter().position(|&c| c == slot)?;
        (p, idx)
    } else {
        (slot, off)
    };
    if child_idx == 0 {
        return None;
    }
    let prev = dom.get(parent)?.children.get(child_idx - 1).copied()?;
    let prev_is_br = dom
        .get(prev)
        .and_then(|n| n.tag())
        .is_some_and(|t| t.eq_ignore_ascii_case("br"));
    if prev_is_br {
        dom.detach(prev);
        return Some((parent, child_idx - 1));
    }
    if let Some(node) = dom.get_mut(prev)
        && let NodeKind::Text(text) = &mut node.kind
        && text.pop().is_some()
    {
        return Some((prev, text.encode_utf16().count()));
    }
    None
}

fn delete_forward_collapsed(dom: &mut SlabDom, slot: u32, off: usize) -> Option<(u32, usize)> {
    let is_text = dom
        .get(slot)
        .is_some_and(|n| matches!(n.kind, NodeKind::Text(_)));
    if is_text {
        let max = node_max_offset(dom, slot);
        if off < max
            && let Some(node) = dom.get_mut(slot)
            && let NodeKind::Text(text) = &mut node.kind
        {
            let start_b = utf16_offset_to_byte(text, off);
            if let Some(ch) = text[start_b..].chars().next() {
                let end_b = start_b + ch.len_utf8();
                text.drain(start_b..end_b.min(text.len()));
                return Some((slot, off));
            }
        }
        let p = dom.get(slot)?.parent;
        if p == NO_NODE {
            return None;
        }
        let idx = dom.get(p)?.children.iter().position(|&c| c == slot)?;
        let next = dom.get(p)?.children.get(idx + 1).copied()?;
        if dom
            .get(next)
            .and_then(|n| n.tag())
            .is_some_and(|t| t.eq_ignore_ascii_case("br"))
        {
            dom.detach(next);
            return Some((p, idx + 1));
        }
        return None;
    }
    let next = dom.get(slot)?.children.get(off).copied()?;
    if dom
        .get(next)
        .and_then(|n| n.tag())
        .is_some_and(|t| t.eq_ignore_ascii_case("br"))
    {
        dom.detach(next);
        return Some((slot, off));
    }
    if let Some(node) = dom.get_mut(next)
        && let NodeKind::Text(text) = &mut node.kind
        && let Some(ch) = text.chars().next()
    {
        text.drain(..ch.len_utf8());
        return Some((next, 0));
    }
    None
}

fn exec_delete(vm: &mut Vm, r: &RangeInner, forward: bool) -> EcmaResult<bool> {
    let doc_id = r.doc_id;
    let outcome = with_doc_dom(vm, doc_id, |state| {
        if !is_range_collapsed(r) {
            let (slot, off, mutated) = delete_selection_contents(&mut state.dom, r)?;
            if mutated {
                state.dom_mutated = true;
            }
            return Some((make_handle(&state.dom, slot, doc_id)?, off, mutated));
        }
        let start = r.start_container.as_ref()?;
        let res = if forward {
            delete_forward_collapsed(&mut state.dom, start.slot, r.start_offset)
        } else {
            delete_backward_collapsed(&mut state.dom, start.slot, r.start_offset)
        }?;
        state.dom_mutated = true;
        Some((make_handle(&state.dom, res.0, doc_id)?, res.1, true))
    })?;
    if let Some((handle, offset, changed)) = outcome {
        if changed {
            set_selection_range(vm, collapsed_range(handle, offset))?;
        }
        return Ok(changed);
    }
    Ok(false)
}

fn unwrap_element(dom: &mut SlabDom, el_slot: u32) -> Option<(u32, usize)> {
    let parent = dom.get(el_slot)?.parent;
    if parent == NO_NODE {
        return None;
    }
    let pos = dom
        .get(parent)?
        .children
        .iter()
        .position(|&c| c == el_slot)?;
    let children = dom.get(el_slot)?.children.clone();
    for child in children {
        dom.detach(child);
        dom.insert_before(parent, child, el_slot);
    }
    dom.detach(el_slot);
    Some((parent, pos))
}

fn wrap_text_selection_in_tag(
    dom: &mut SlabDom,
    start_slot: u32,
    start_offset: usize,
    end_offset: usize,
    tag: &str,
) -> Option<(u32, usize)> {
    let parent = dom.get(start_slot)?.parent;
    if parent == NO_NODE {
        return None;
    }
    let (before_txt, sel_txt, after_txt) = match &dom.get(start_slot)?.kind {
        NodeKind::Text(t) => {
            let a = utf16_offset_to_byte(t, start_offset);
            let b = utf16_offset_to_byte(t, end_offset).max(a);
            (t[..a].to_owned(), t[a..b].to_owned(), t[b..].to_owned())
        }
        _ => return None,
    };
    if sel_txt.is_empty() {
        return None;
    }
    let wrapper = dom.alloc_slot(
        NodeKind::Element {
            tag: tag.to_owned(),
        },
        Vec::new(),
    );
    let inner_txt = dom.alloc_slot(NodeKind::Text(sel_txt.clone()), Vec::new());
    dom.append_child(wrapper, inner_txt);

    if before_txt.is_empty() {
        dom.insert_before(parent, wrapper, start_slot);
        if after_txt.is_empty() {
            dom.detach(start_slot);
        } else if let Some(n) = dom.get_mut(start_slot)
            && let NodeKind::Text(t) = &mut n.kind
        {
            *t = after_txt;
        }
    } else {
        if let Some(n) = dom.get_mut(start_slot)
            && let NodeKind::Text(t) = &mut n.kind
        {
            *t = before_txt;
        }
        let pos = dom
            .get(parent)?
            .children
            .iter()
            .position(|&c| c == start_slot)?;
        let next_sib = dom.get(parent)?.children.get(pos + 1).copied();
        if let Some(ns) = next_sib {
            dom.insert_before(parent, wrapper, ns);
        } else {
            dom.append_child(parent, wrapper);
        }
        if !after_txt.is_empty() {
            let after_slot = dom.alloc_slot(NodeKind::Text(after_txt), Vec::new());
            if let Some(ns) = next_sib {
                dom.insert_before(parent, after_slot, ns);
            } else {
                dom.append_child(parent, after_slot);
            }
        }
    }
    Some((inner_txt, sel_txt.encode_utf16().count()))
}

fn exec_inline_format(
    vm: &mut Vm,
    r: &RangeInner,
    tag: &str,
    match_tags: &[&str],
) -> EcmaResult<bool> {
    let doc_id = r.doc_id;
    let outcome = with_doc_dom(vm, doc_id, |state| {
        let start = r.start_container.as_ref()?;
        let end = r.end_container.as_ref()?;
        if let Some(existing) = find_format_ancestor(&state.dom, start.slot, match_tags) {
            let (parent, pos) = unwrap_element(&mut state.dom, existing)?;
            state.dom_mutated = true;
            let h = make_handle(&state.dom, parent, doc_id)?;
            return Some((collapsed_range(h, pos), true));
        }
        if start != end || r.start_offset == r.end_offset {
            return None;
        }
        let (inner_txt, len) = wrap_text_selection_in_tag(
            &mut state.dom,
            start.slot,
            r.start_offset,
            r.end_offset,
            tag,
        )?;
        state.dom_mutated = true;
        let inner_h = make_handle(&state.dom, inner_txt, doc_id)?;
        Some((
            RangeInner {
                start_container: Some(inner_h.clone()),
                start_offset: 0,
                end_container: Some(inner_h),
                end_offset: len,
                doc_id,
            },
            true,
        ))
    })?;
    if let Some((new_range, changed)) = outcome {
        if changed {
            set_selection_range(vm, new_range)?;
        }
        return Ok(changed);
    }
    Ok(false)
}

fn exec_format_block(vm: &mut Vm, r: &RangeInner, raw_value: &str) -> EcmaResult<bool> {
    let cleaned = raw_value
        .trim()
        .trim_matches(|c| c == '<' || c == '>')
        .to_ascii_lowercase();
    if !is_block_tag(&cleaned) {
        return Ok(false);
    }
    let doc_id = r.doc_id;
    let outcome = with_doc_dom(vm, doc_id, |state| {
        let start = r.start_container.as_ref()?;
        if let Some(block) = find_block_ancestor(&state.dom, start.slot) {
            if let Some(node) = state.dom.get_mut(block) {
                node.kind = NodeKind::Element {
                    tag: cleaned.clone(),
                };
                state.dom_mutated = true;
                return Some((true, None));
            }
            return Some((false, None));
        }
        let ce = find_contenteditable_ancestor(&state.dom, start.slot)?;
        let children = state.dom.get(ce)?.children.clone();
        let len = children.len();
        let wrapper = state.dom.alloc_slot(
            NodeKind::Element {
                tag: cleaned.clone(),
            },
            Vec::new(),
        );
        for child in children {
            state.dom.detach(child);
            state.dom.append_child(wrapper, child);
        }
        state.dom.append_child(ce, wrapper);
        state.dom_mutated = true;
        let new_range = make_handle(&state.dom, wrapper, doc_id).map(|h| RangeInner {
            start_container: Some(h.clone()),
            start_offset: 0,
            end_container: Some(h),
            end_offset: len,
            doc_id,
        });
        Some((true, new_range))
    })?;
    if let Some((changed, new_range)) = outcome {
        if let Some(nr) = new_range {
            set_selection_range(vm, nr)?;
        }
        return Ok(changed);
    }
    Ok(false)
}

fn exec_select_all(vm: &mut Vm, doc_id: Option<u32>) -> EcmaResult<bool> {
    let active = active_selection_range(vm);
    let target = with_doc_dom(vm, doc_id, |state| {
        let slot = active
            .as_ref()
            .and_then(|r| r.start_container.as_ref())
            .and_then(|s| find_contenteditable_ancestor(&state.dom, s.slot))
            .or_else(|| find_body_slot_fast(&state.dom))
            .unwrap_or_else(|| state.dom.document_slot());
        let len = node_max_offset(&state.dom, slot);
        Some((make_handle(&state.dom, slot, doc_id)?, len))
    })?;
    if let Some((handle, len)) = target {
        set_selection_range(
            vm,
            RangeInner {
                start_container: Some(handle.clone()),
                start_offset: 0,
                end_container: Some(handle),
                end_offset: len,
                doc_id,
            },
        )?;
        return Ok(true);
    }
    Ok(false)
}

/// Native `document.execCommand(commandId, showUI?, value?)`.
pub(crate) fn document_exec_command(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let cmd = arg_str(vm, args, 0).trim().to_ascii_lowercase();
    if !is_supported_cmd(&cmd) {
        return Ok(js_bool(false));
    }
    let doc_id = read_doc_id(vm, this);
    if cmd == "selectall" {
        return Ok(js_bool(exec_select_all(vm, doc_id)?));
    }
    let Some(range) = active_selection_range(vm) else {
        return Ok(js_bool(false));
    };
    let value = arg_str(vm, args, 2);
    let ok = match cmd.as_str() {
        "inserttext" => exec_insert_text(vm, &range, &value)?,
        "insertlinebreak" => exec_insert_line_break(vm, &range)?,
        "delete" => exec_delete(vm, &range, false)?,
        "forwarddelete" => exec_delete(vm, &range, true)?,
        "formatblock" => exec_format_block(vm, &range, &value)?,
        other => match is_inline_format_cmd(other) {
            Some((tag, match_tags)) => exec_inline_format(vm, &range, tag, match_tags)?,
            None => false,
        },
    };
    Ok(js_bool(ok))
}

/// Native `document.queryCommandSupported(commandId)`.
pub(crate) fn document_query_command_supported(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let cmd = arg_str(vm, args, 0).trim().to_ascii_lowercase();
    Ok(js_bool(is_supported_cmd(&cmd)))
}

/// Native `document.queryCommandState(commandId)`.
pub(crate) fn document_query_command_state(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let cmd = arg_str(vm, args, 0).trim().to_ascii_lowercase();
    let Some((_, match_tags)) = is_inline_format_cmd(&cmd) else {
        return Ok(js_bool(false));
    };
    let Some(range) = active_selection_range(vm) else {
        return Ok(js_bool(false));
    };
    let Some(start) = range.start_container else {
        return Ok(js_bool(false));
    };
    let active = with_doc_dom(vm, range.doc_id, |state| {
        find_format_ancestor(&state.dom, start.slot, match_tags).is_some()
    })
    .unwrap_or(false);
    Ok(js_bool(active))
}

/// Native `document.queryCommandEnabled(commandId)`.
pub(crate) fn document_query_command_enabled(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let cmd = arg_str(vm, args, 0).trim().to_ascii_lowercase();
    if !is_supported_cmd(&cmd) {
        return Ok(js_bool(false));
    }
    if cmd == "selectall" {
        return Ok(js_bool(true));
    }
    Ok(js_bool(active_selection_range(vm).is_some()))
}

/// Native `document.queryCommandValue(commandId)`.
pub(crate) fn document_query_command_value(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let cmd = arg_str(vm, args, 0).trim().to_ascii_lowercase();
    if cmd != "formatblock" {
        return js_str(vm, "");
    }
    let Some(range) = active_selection_range(vm) else {
        return js_str(vm, "");
    };
    let Some(start) = range.start_container else {
        return js_str(vm, "");
    };
    let tag = with_doc_dom(vm, range.doc_id, |state| {
        let block = find_block_ancestor(&state.dom, start.slot)?;
        state.dom.get(block)?.tag().map(str::to_ascii_lowercase)
    })
    .ok()
    .flatten()
    .unwrap_or_default();
    js_str(vm, &tag)
}

#[cfg(test)]
mod tests {
    use crate::dom::{SlabDom, parse_html_chunked};
    use crate::js::{FetchCacheMap, JsLimits, eval_script_on_dom_with_fetch};

    fn run(html: &str, script: &str) -> SlabDom {
        let mut dom = parse_html_chunked(html);
        let cache = FetchCacheMap::default();
        let (_out, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &cache,
            None,
        );
        assert!(err.is_none(), "script failed: {err:?}");
        dom
    }

    fn text_of(dom: &SlabDom, id: &str) -> String {
        let slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some(id))
            .expect("element present")
            .slot_index;
        dom.text_content(slot)
    }

    #[test]
    fn exec_command_insert_text_and_delete() {
        let dom = run(
            "<html><body><div id='ed' contenteditable='true'>hello</div><div id='out'></div></body></html>",
            r#"
            const ed = document.getElementById('ed');
            const sel = window.getSelection();
            sel.collapse(ed.firstChild, 5);
            const ok1 = document.execCommand('insertText', false, ' world');
            sel.collapse(ed.firstChild, 11);
            const ok2 = document.execCommand('delete', false, '');
            const sup = document.queryCommandSupported('insertText');
            const en = document.queryCommandEnabled('delete');
            document.getElementById('out').textContent = [ok1, ok2, sup, en, ed.textContent].join('|');
            "#,
        );
        assert_eq!(text_of(&dom, "out"), "true|true|true|true|hello worl");
    }

    #[test]
    fn exec_command_bold_and_query_state() {
        let dom = run(
            "<html><body><div id='ed' contenteditable='true'>hello world</div><div id='out'></div></body></html>",
            r#"
            const ed = document.getElementById('ed');
            const sel = window.getSelection();
            sel.setBaseAndExtent(ed.firstChild, 0, ed.firstChild, 5);
            const before = document.queryCommandState('bold');
            const ok = document.execCommand('bold', false, '');
            const after = document.queryCommandState('bold');
            const hasB = ed.querySelector('b') ? ed.querySelector('b').textContent : '';
            document.getElementById('out').textContent = [before, ok, after, hasB, ed.textContent].join('|');
            "#,
        );
        assert_eq!(text_of(&dom, "out"), "false|true|true|hello|hello world");
    }

    #[test]
    fn exec_command_select_all_and_format_block() {
        let dom = run(
            "<html><body><div id='ed' contenteditable='true'>title</div><div id='out'></div></body></html>",
            r#"
            const ed = document.getElementById('ed');
            const sel = window.getSelection();
            sel.collapse(ed.firstChild, 0);
            const okSel = document.execCommand('selectAll', false, '');
            const selected = sel.toString();
            const okFmt = document.execCommand('formatBlock', false, '<h2>');
            const fmtVal = document.queryCommandValue('formatBlock');
            document.getElementById('out').textContent = [okSel, selected, okFmt, fmtVal].join('|');
            "#,
        );
        assert_eq!(text_of(&dom, "out"), "true|title|true|h2");
    }
}

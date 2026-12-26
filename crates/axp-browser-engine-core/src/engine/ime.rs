//! Canonical IME composition trace events recorded during text input.

use std::collections::HashMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::dom::{NodeKind, SlabDom};

use super::frame_state::{
    FetchCacheMap, FrameState, apply_script_to_frame, dispatch_dom_event_to_frame,
};

/// Canonical IME or input trace event recorded during `InputText`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImeTraceEvent {
    /// Event type (`compositionstart`, `beforeinput`, `compositionupdate`, `input`, `compositionend`).
    #[serde(rename = "type")]
    pub event_type: String,
    /// Event payload text.
    pub data: String,
    /// Monotonic sequence number within the frame.
    pub seq: u64,
}

const MAX_IME_EVENTS: usize = 1024;
const MAX_WALK_DEPTH: usize = 512;

fn cap_ime_events(events: &mut Vec<ImeTraceEvent>) {
    if events.len() > MAX_IME_EVENTS {
        let excess = events.len() - MAX_IME_EVENTS;
        events.drain(..excess);
    }
}

pub(super) fn record_ime_sequence(frame: &mut FrameState, text: &str) {
    frame.ime_cancelled = false;
    let steps = [
        ("compositionstart", ""),
        ("beforeinput", text),
        ("compositionupdate", text),
        ("input", text),
        ("compositionend", text),
    ];
    for (event_type, data) in steps {
        frame.ime_seq = frame.ime_seq.saturating_add(1);
        frame.ime_events.push(ImeTraceEvent {
            event_type: event_type.to_owned(),
            data: data.to_owned(),
            seq: frame.ime_seq,
        });
    }
    cap_ime_events(&mut frame.ime_events);
}

pub(super) fn record_ime_cancel(frame: &mut FrameState) {
    frame.ime_cancelled = true;
    for event_type in ["compositionstart", "compositionend"] {
        frame.ime_seq = frame.ime_seq.saturating_add(1);
        frame.ime_events.push(ImeTraceEvent {
            event_type: event_type.to_owned(),
            data: String::new(),
            seq: frame.ime_seq,
        });
    }
    cap_ime_events(&mut frame.ime_events);
}

/// Run `document.execCommand(cmd, false, value)` against the live `Selection` if present.
/// Returns `true` when a selection range existed and mutated the DOM.
pub(super) fn try_exec_command_on_selection(
    frame: &mut FrameState,
    cmd: &str,
    value: &str,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage: &mut HashMap<String, String>,
) -> bool {
    if frame.js_actor.is_none() {
        return false;
    }
    let Ok(cmd_js) = serde_json::to_string(cmd) else {
        return false;
    };
    let Ok(val_js) = serde_json::to_string(value) else {
        return false;
    };
    let script = format!(
        "(function(){{var s=document.getSelection&&document.getSelection();if(s&&s.rangeCount>0){{return document.execCommand({cmd_js},false,{val_js});}}return false;}})()"
    );
    apply_script_to_frame(frame, &script, fetch_cache, local_storage)
        .is_ok_and(|outcome| outcome.dom_mutated)
}

/// Dispatch a cancelable `beforeinput` event for `contenteditable`; returns `true` if prevented.
pub(super) fn dispatch_beforeinput_prevented(
    frame: &mut FrameState,
    slot_index: u32,
    slot_gen: u32,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage: &mut HashMap<String, String>,
) -> bool {
    dispatch_dom_event_to_frame(
        frame,
        slot_index,
        slot_gen,
        "beforeinput",
        true,
        true,
        None,
        fetch_cache,
        local_storage,
    )
}

/// Record IME trace events and apply text mutation to the active `contenteditable` node
/// at the current selection caret (falling back to end-of-node).
pub(super) fn commit_ime_to_contenteditable(
    frame: &mut FrameState,
    slot_index: u32,
    text: &str,
    fetch_cache: &Arc<FetchCacheMap>,
    local_storage: &mut HashMap<String, String>,
) {
    record_ime_sequence(frame, text);
    if !try_exec_command_on_selection(frame, "insertText", text, fetch_cache, local_storage) {
        append_text_to_contenteditable(&mut frame.dom, slot_index, text);
    }
}

pub(super) fn append_text_to_contenteditable(dom: &mut SlabDom, slot_index: u32, text: &str) {
    let last_child = dom
        .get(slot_index)
        .and_then(|slot| slot.children.last().copied());
    if let Some(child_idx) = last_child
        && let Some(child) = dom.get_mut(child_idx)
        && let NodeKind::Text(existing) = &mut child.kind
    {
        existing.push_str(text);
        return;
    }
    let text_slot = dom.alloc_slot(NodeKind::Text(text.to_owned()), Vec::new());
    dom.append_child(slot_index, text_slot);
}

pub(super) fn insert_br_in_contenteditable(dom: &mut SlabDom, slot_index: u32) {
    let br_slot = dom.alloc_slot(
        NodeKind::Element {
            tag: "br".to_owned(),
        },
        Vec::new(),
    );
    dom.append_child(slot_index, br_slot);
}

pub(super) fn pop_char_from_contenteditable(dom: &mut SlabDom, slot_index: u32) -> bool {
    let Some(root_children) = dom.get(slot_index).map(|slot| slot.children.clone()) else {
        return false;
    };
    let mut stack: Vec<(u32, usize)> = root_children.into_iter().map(|c| (c, 1)).collect();
    while let Some((child_idx, depth)) = stack.pop() {
        let is_br = dom
            .get(child_idx)
            .and_then(|n| n.tag())
            .is_some_and(|t| t.eq_ignore_ascii_case("br"));
        if is_br {
            dom.detach(child_idx);
            return true;
        }
        let Some(child) = dom.get_mut(child_idx) else {
            continue;
        };
        match &mut child.kind {
            NodeKind::Text(existing) => {
                if existing.pop().is_some() {
                    return true;
                }
            }
            NodeKind::Element { .. } if depth < MAX_WALK_DEPTH => {
                let nested: Vec<u32> = child.children.clone();
                for nested_idx in nested {
                    stack.push((nested_idx, depth + 1));
                }
            }
            NodeKind::Element { .. }
            | NodeKind::Document
            | NodeKind::ShadowRoot { .. }
            | NodeKind::Comment(_)
            | NodeKind::CDataSection(_)
            | NodeKind::ProcessingInstruction { .. } => {}
        }
    }
    false
}

//! Deterministic 80/20 head/tail token budgeting and `WireNodeEntry` projection helpers.

use std::collections::{HashMap, HashSet};

use axp_browser_ipc::{NO_PARENT_SLOT, WireNodeEntry};

use crate::dom::{NO_NODE, NodeKind, NodeSlot, SlabDom};
use crate::project::{accessible_label, is_sensitive_semantic_slot, semantic_role};

/// Retain 80% head and 20% tail nodes when `all` exceeds `cap`, fixing any
/// `parent_slot` that referenced a dropped node to `NO_PARENT_SLOT`.
///
/// Returns `(retained_nodes, dropped_count)`.
#[must_use]
pub fn apply_head_tail_budget(
    mut all: Vec<WireNodeEntry>,
    cap: usize,
) -> (Vec<WireNodeEntry>, usize) {
    if all.len() <= cap {
        return (all, 0);
    }
    if cap == 0 {
        let dropped = all.len();
        return (Vec::new(), dropped);
    }
    let head_count = ((cap * 4) / 5).max(1);
    let tail_count = cap.saturating_sub(head_count);
    let dropped = all.len().saturating_sub(cap);
    let tail_start = all.len().saturating_sub(tail_count);
    let tail = all.split_off(tail_start);
    all.truncate(head_count);
    all.extend(tail);

    let kept: HashSet<u32> = all.iter().map(|n| n.slot_index).collect();
    for node in &mut all {
        if node.parent_slot != NO_PARENT_SLOT && !kept.contains(&node.parent_slot) {
            node.parent_slot = NO_PARENT_SLOT;
        }
    }
    (all, dropped)
}

fn is_focusable_slot(slot: &NodeSlot) -> bool {
    let NodeKind::Element { tag } = &slot.kind else {
        return false;
    };
    if slot.disabled {
        return false;
    }
    matches!(
        tag.to_ascii_lowercase().as_str(),
        "input" | "button" | "select" | "textarea" | "a"
    ) || slot.attr("tabindex").is_some()
}

fn node_selected_state(slot: &NodeSlot) -> Option<bool> {
    if slot.attr("selected").is_some()
        || slot.attr("checked").is_some()
        || slot
            .attr("aria-selected")
            .is_some_and(|v| v.eq_ignore_ascii_case("true"))
    {
        return Some(true);
    }
    if slot
        .attr("aria-selected")
        .is_some_and(|v| v.eq_ignore_ascii_case("false"))
    {
        return Some(false);
    }
    let NodeKind::Element { tag } = &slot.kind else {
        return None;
    };
    let lower = tag.to_ascii_lowercase();
    if lower == "option" {
        return Some(false);
    }
    if lower == "input"
        && slot
            .attr("type")
            .is_some_and(|t| t.eq_ignore_ascii_case("checkbox") || t.eq_ignore_ascii_case("radio"))
    {
        return Some(false);
    }
    None
}

pub(super) fn build_wire_entry(
    dom: &SlabDom,
    slot: &NodeSlot,
    parent_slot: u32,
    ordinal: usize,
    label_map: &HashMap<&str, String>,
    focused_slot: Option<u32>,
) -> WireNodeEntry {
    let parent_ok = if parent_slot == NO_NODE {
        NO_PARENT_SLOT
    } else {
        parent_slot
    };
    let y = (ordinal as f32) * 20.0;
    let value = if is_sensitive_semantic_slot(slot) {
        slot.value.as_ref().map(|_| "[REDACTED]".to_owned())
    } else if slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("iframe")) {
        slot.value
            .clone()
            .or_else(|| slot.attr("src").map(str::to_owned))
    } else {
        slot.value.clone()
    };
    let aria_disabled = slot
        .attr("aria-disabled")
        .is_some_and(|v| v.eq_ignore_ascii_case("true"));
    let enabled =
        matches!(slot.kind, NodeKind::Element { .. }).then_some(!slot.disabled && !aria_disabled);
    let focused = if focused_slot == Some(slot.slot_index) {
        Some(true)
    } else if is_focusable_slot(slot) {
        Some(false)
    } else {
        None
    };
    let expanded = match slot.attr("aria-expanded") {
        Some(v) if v.eq_ignore_ascii_case("true") => Some(true),
        Some(v) if v.eq_ignore_ascii_case("false") => Some(false),
        _ => None,
    };
    WireNodeEntry {
        slot_index: slot.slot_index,
        slot_generation: slot.generation,
        parent_slot: parent_ok,
        role: semantic_role(slot).to_owned(),
        label: accessible_label(dom, slot, label_map),
        value,
        bounds: [0.0, y, 800.0, 20.0],
        enabled,
        focused,
        selected: node_selected_state(slot),
        expanded,
    }
}

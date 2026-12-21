//! Deterministic 80/20 head/tail token budgeting for projected semantic snapshots.

use std::collections::HashSet;

use axp_browser_ipc::{NO_PARENT_SLOT, WireNodeEntry};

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

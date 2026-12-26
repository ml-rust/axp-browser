//! Live `Range` registry and DOM mutation boundary adjustment per DOM Standard §5.5.

use std::rc::{Rc, Weak};

use ecmar::Vm;

use crate::dom::{NO_NODE, SlabDom};
use crate::js::dom_ranges::{LiveRangeState, cached_wrapper_for_opt};
use crate::js::ecmar_rt::{get_vm_data, get_vm_data_mut, set_vm_data};
use crate::js::element::ElementHandle;

const MAX_ANCESTOR_WALK: usize = 512;
const COMPACT_THRESHOLD: usize = 64;

#[derive(Default)]
struct LiveRangeRegistry {
    ranges: Vec<Weak<LiveRangeState>>,
    next_compact_at: usize,
}

/// Register a newly allocated live `Range` backing store for mutation updates.
pub(crate) fn register_live_range(vm: &mut Vm, state: &Rc<LiveRangeState>) {
    if let Some(reg) = get_vm_data_mut::<LiveRangeRegistry>(vm) {
        if reg.ranges.len() >= reg.next_compact_at.max(COMPACT_THRESHOLD) {
            reg.ranges.retain(|w| w.strong_count() > 0);
            reg.next_compact_at = reg.ranges.len().saturating_mul(2).max(COMPACT_THRESHOLD);
        }
        reg.ranges.push(Rc::downgrade(state));
    } else {
        set_vm_data(
            vm,
            LiveRangeRegistry {
                ranges: vec![Rc::downgrade(state)],
                next_compact_at: COMPACT_THRESHOLD,
            },
        );
    }
}

#[inline]
fn has_live_ranges(vm: &Vm) -> bool {
    get_vm_data::<LiveRangeRegistry>(vm).is_some_and(|reg| !reg.ranges.is_empty())
}

fn for_each_live_range(vm: &Vm, mut f: impl FnMut(&LiveRangeState)) {
    let Some(reg) = get_vm_data::<LiveRangeRegistry>(vm) else {
        return;
    };
    for weak in &reg.ranges {
        if let Some(rc) = weak.upgrade() {
            f(&rc);
        }
    }
}

pub(crate) fn is_inclusive_descendant(dom: &SlabDom, candidate: u32, ancestor: u32) -> bool {
    let mut cur = candidate;
    for _ in 0..MAX_ANCESTOR_WALK {
        if cur == ancestor {
            return true;
        }
        let Some(node) = dom.get(cur) else {
            return false;
        };
        if node.parent == NO_NODE {
            return false;
        }
        cur = node.parent;
    }
    false
}

/// Adjust live range boundaries after inserting `count` nodes into `parent_slot` at `index`.
pub(crate) fn notify_ranges_insert(
    vm: &Vm,
    doc_id: Option<u32>,
    parent_slot: u32,
    index: usize,
    count: usize,
) {
    if count == 0 || !has_live_ranges(vm) {
        return;
    }
    for_each_live_range(vm, |state| {
        let Ok(mut r) = state.inner.try_borrow_mut() else {
            return;
        };
        if r.doc_id != doc_id {
            return;
        }
        if r.start_container
            .as_ref()
            .is_some_and(|h| h.doc_id == doc_id && h.slot == parent_slot)
            && r.start_offset > index
        {
            r.start_offset = r.start_offset.saturating_add(count);
        }
        if r.end_container
            .as_ref()
            .is_some_and(|h| h.doc_id == doc_id && h.slot == parent_slot)
            && r.end_offset > index
        {
            r.end_offset = r.end_offset.saturating_add(count);
        }
    });
}

fn adjust_point_on_remove(
    container: &mut Option<ElementHandle>,
    offset: &mut usize,
    dom: &SlabDom,
    doc_id: Option<u32>,
    removed_slot: u32,
    parent_handle: &ElementHandle,
    index: usize,
) -> bool {
    let Some(h) = container.as_ref() else {
        return false;
    };
    if h.doc_id != doc_id {
        return false;
    }
    if is_inclusive_descendant(dom, h.slot, removed_slot) {
        *container = Some(parent_handle.clone());
        *offset = index;
        return true;
    } else if h.slot == parent_handle.slot && *offset > index {
        *offset = offset.saturating_sub(1);
    }
    false
}

/// Adjust live range boundaries when `removed_slot` is removed from `parent_slot` at `index`.
pub(crate) fn notify_ranges_remove(
    vm: &Vm,
    dom: &SlabDom,
    doc_id: Option<u32>,
    removed_slot: u32,
    parent_slot: u32,
    index: usize,
) {
    if !has_live_ranges(vm) {
        return;
    }
    let parent_gen = dom.get(parent_slot).map_or(0, |n| n.generation);
    let parent_handle = ElementHandle {
        slot: parent_slot,
        generation: parent_gen,
        doc_id,
    };
    let parent_wrapper = cached_wrapper_for_opt(vm, &Some(parent_handle.clone()));
    for_each_live_range(vm, |state| {
        let (start_changed, end_changed) = {
            let Ok(mut guard) = state.inner.try_borrow_mut() else {
                return;
            };
            let r = &mut *guard;
            if r.doc_id != doc_id {
                return;
            }
            let sc = adjust_point_on_remove(
                &mut r.start_container,
                &mut r.start_offset,
                dom,
                doc_id,
                removed_slot,
                &parent_handle,
                index,
            );
            let ec = adjust_point_on_remove(
                &mut r.end_container,
                &mut r.end_offset,
                dom,
                doc_id,
                removed_slot,
                &parent_handle,
                index,
            );
            (sc, ec)
        };
        if start_changed && let Ok(mut w) = state.start_wrapper.try_borrow_mut() {
            *w = parent_wrapper;
        }
        if end_changed && let Ok(mut w) = state.end_wrapper.try_borrow_mut() {
            *w = parent_wrapper;
        }
    });
}

/// Adjust live range boundaries before detaching `child_slot` from its current parent.
pub(crate) fn notify_ranges_remove_from_current_parent(
    vm: &Vm,
    dom: &SlabDom,
    doc_id: Option<u32>,
    child_slot: u32,
) {
    if !has_live_ranges(vm) {
        return;
    }
    let Some(node) = dom.get(child_slot) else {
        return;
    };
    let parent_slot = node.parent;
    if parent_slot == NO_NODE {
        return;
    }
    if let Some(old_idx) = dom
        .get(parent_slot)
        .and_then(|p| p.children.iter().position(|&c| c == child_slot))
    {
        notify_ranges_remove(vm, dom, doc_id, child_slot, parent_slot, old_idx);
    }
}

/// Adjust live range boundaries before clearing all `children` of `parent_slot`.
///
/// Notifies in forward order at index `0` (equivalent to removing children one by one
/// from the front), matching DOM Standard "replace all" range boundary updates.
pub(crate) fn notify_ranges_remove_children(
    vm: &Vm,
    dom: &SlabDom,
    doc_id: Option<u32>,
    parent_slot: u32,
    children: &[u32],
) {
    if children.is_empty() || !has_live_ranges(vm) {
        return;
    }
    for &child_slot in children {
        notify_ranges_remove(vm, dom, doc_id, child_slot, parent_slot, 0);
    }
}

fn adjust_offset_on_replace_data(
    cur_offset: &mut usize,
    replace_offset: usize,
    count: usize,
    inserted_len: usize,
) {
    let end = replace_offset.saturating_add(count);
    if *cur_offset > replace_offset && *cur_offset <= end {
        *cur_offset = replace_offset;
    } else if *cur_offset > end {
        *cur_offset = cur_offset
            .saturating_add(inserted_len)
            .saturating_sub(count);
    }
}

/// Adjust live range boundaries after `CharacterData` replaceData `(offset, count, data_utf16_len)`.
pub(crate) fn notify_ranges_replace_data(
    vm: &Vm,
    doc_id: Option<u32>,
    node_slot: u32,
    offset: usize,
    count: usize,
    inserted_utf16_len: usize,
) {
    if !has_live_ranges(vm) {
        return;
    }
    for_each_live_range(vm, |state| {
        let Ok(mut r) = state.inner.try_borrow_mut() else {
            return;
        };
        if r.doc_id != doc_id {
            return;
        }
        if r.start_container
            .as_ref()
            .is_some_and(|h| h.doc_id == doc_id && h.slot == node_slot)
        {
            adjust_offset_on_replace_data(&mut r.start_offset, offset, count, inserted_utf16_len);
        }
        if r.end_container
            .as_ref()
            .is_some_and(|h| h.doc_id == doc_id && h.slot == node_slot)
        {
            adjust_offset_on_replace_data(&mut r.end_offset, offset, count, inserted_utf16_len);
        }
    });
}

pub(crate) struct SplitTextInfo {
    pub(crate) doc_id: Option<u32>,
    pub(crate) old_slot: u32,
    pub(crate) split_offset: usize,
    pub(crate) new_handle: ElementHandle,
    pub(crate) parent_slot: u32,
    pub(crate) idx_after: usize,
}

fn adjust_point_on_split_text(
    container: &mut Option<ElementHandle>,
    offset: &mut usize,
    info: &SplitTextInfo,
) -> bool {
    let Some(h) = container.as_ref() else {
        return false;
    };
    if h.doc_id != info.doc_id {
        return false;
    }
    if info.parent_slot != NO_NODE {
        if h.slot == info.old_slot && *offset > info.split_offset {
            *container = Some(info.new_handle.clone());
            *offset -= info.split_offset;
            return true;
        } else if h.slot == info.parent_slot && *offset == info.idx_after {
            *offset = offset.saturating_add(1);
        }
    } else if h.slot == info.old_slot && *offset > info.split_offset {
        *offset = info.split_offset;
    }
    false
}

/// Adjust live range boundaries after splitting a `Text` node according to `info`.
pub(crate) fn notify_ranges_split_text(vm: &Vm, info: &SplitTextInfo) {
    if !has_live_ranges(vm) {
        return;
    }
    let new_wrapper = cached_wrapper_for_opt(vm, &Some(info.new_handle.clone()));
    for_each_live_range(vm, |state| {
        let (start_changed, end_changed) = {
            let Ok(mut guard) = state.inner.try_borrow_mut() else {
                return;
            };
            let r = &mut *guard;
            if r.doc_id != info.doc_id {
                return;
            }
            let sc = adjust_point_on_split_text(&mut r.start_container, &mut r.start_offset, info);
            let ec = adjust_point_on_split_text(&mut r.end_container, &mut r.end_offset, info);
            (sc, ec)
        };
        if start_changed && let Ok(mut w) = state.start_wrapper.try_borrow_mut() {
            *w = new_wrapper;
        }
        if end_changed && let Ok(mut w) = state.end_wrapper.try_borrow_mut() {
            *w = new_wrapper;
        }
    });
}

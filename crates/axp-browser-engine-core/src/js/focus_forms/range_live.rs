//! Live `Range` registry and DOM mutation boundary adjustment per DOM Standard §5.5.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use ecmar::Vm;

use crate::dom::{NO_NODE, SlabDom};
use crate::js::dom_ranges::RangeInner;
use crate::js::ecmar_rt::{get_vm_data, get_vm_data_mut, set_vm_data};
use crate::js::element::ElementHandle;

const MAX_ANCESTOR_WALK: usize = 512;
const COMPACT_THRESHOLD: usize = 64;

#[derive(Default)]
struct LiveRangeRegistry {
    ranges: Vec<Weak<RefCell<RangeInner>>>,
    next_compact_at: usize,
}

/// Register a newly allocated live `Range` backing store for mutation updates.
pub(crate) fn register_live_range(vm: &mut Vm, inner: &Rc<RefCell<RangeInner>>) {
    if let Some(reg) = get_vm_data_mut::<LiveRangeRegistry>(vm) {
        if reg.ranges.len() >= reg.next_compact_at.max(COMPACT_THRESHOLD) {
            reg.ranges.retain(|w| w.strong_count() > 0);
            reg.next_compact_at = reg.ranges.len().saturating_mul(2).max(COMPACT_THRESHOLD);
        }
        reg.ranges.push(Rc::downgrade(inner));
    } else {
        set_vm_data(
            vm,
            LiveRangeRegistry {
                ranges: vec![Rc::downgrade(inner)],
                next_compact_at: COMPACT_THRESHOLD,
            },
        );
    }
}

fn for_each_live_range(vm: &Vm, mut f: impl FnMut(&mut RangeInner)) {
    let Some(reg) = get_vm_data::<LiveRangeRegistry>(vm) else {
        return;
    };
    for weak in &reg.ranges {
        if let Some(rc) = weak.upgrade()
            && let Ok(mut guard) = rc.try_borrow_mut()
        {
            f(&mut guard);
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
    if count == 0 {
        return;
    }
    for_each_live_range(vm, |r| {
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
) {
    let Some(h) = container.as_ref() else {
        return;
    };
    if h.doc_id != doc_id {
        return;
    }
    if is_inclusive_descendant(dom, h.slot, removed_slot) {
        *container = Some(parent_handle.clone());
        *offset = index;
    } else if h.slot == parent_handle.slot && *offset > index {
        *offset = offset.saturating_sub(1);
    }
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
    let parent_gen = dom.get(parent_slot).map_or(0, |n| n.generation);
    let parent_handle = ElementHandle {
        slot: parent_slot,
        generation: parent_gen,
        doc_id,
    };
    for_each_live_range(vm, |r| {
        if r.doc_id != doc_id {
            return;
        }
        adjust_point_on_remove(
            &mut r.start_container,
            &mut r.start_offset,
            dom,
            doc_id,
            removed_slot,
            &parent_handle,
            index,
        );
        adjust_point_on_remove(
            &mut r.end_container,
            &mut r.end_offset,
            dom,
            doc_id,
            removed_slot,
            &parent_handle,
            index,
        );
    });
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
    for_each_live_range(vm, |r| {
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
) {
    let Some(h) = container.as_ref() else {
        return;
    };
    if h.doc_id != info.doc_id {
        return;
    }
    if info.parent_slot != NO_NODE {
        if h.slot == info.old_slot && *offset > info.split_offset {
            *container = Some(info.new_handle.clone());
            *offset -= info.split_offset;
        } else if h.slot == info.parent_slot && *offset == info.idx_after {
            *offset = offset.saturating_add(1);
        }
    } else if h.slot == info.old_slot && *offset > info.split_offset {
        *offset = info.split_offset;
    }
}

/// Adjust live range boundaries after splitting a `Text` node according to `info`.
pub(crate) fn notify_ranges_split_text(vm: &Vm, info: &SplitTextInfo) {
    for_each_live_range(vm, |r| {
        if r.doc_id != info.doc_id {
            return;
        }
        adjust_point_on_split_text(&mut r.start_container, &mut r.start_offset, info);
        adjust_point_on_split_text(&mut r.end_container, &mut r.end_offset, info);
    });
}

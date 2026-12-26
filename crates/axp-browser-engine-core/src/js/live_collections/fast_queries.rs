//! Zero-allocation count and indexed-lookup fast paths for live DOM collections.

use ecmar::{EcmaResult, Vm};

use crate::dom::{NodeKind, SlabDom};
use crate::js::element::ElementHandle;
use crate::js::iframe::with_target_dom;

use super::queries::LiveCollectionKind;

const MAX_COLLECTION_RESULTS: usize = 16_384;

fn has_tag_ci(dom: &SlabDom, slot: u32, tag: &str) -> bool {
    dom.get(slot)
        .and_then(|n| n.tag())
        .is_some_and(|t| t.eq_ignore_ascii_case(tag))
}

fn nth_direct_child(
    dom: &SlabDom,
    slot: u32,
    generation: Option<u32>,
    doc_id: Option<u32>,
    mode: u8,
    idx: usize,
) -> Option<ElementHandle> {
    if mode == 1 && idx >= MAX_COLLECTION_RESULTS {
        return None;
    }
    let node = match generation {
        Some(g) => dom.get_checked(slot, g),
        None => dom.get(slot),
    }?;
    if mode == 0 {
        let &child_slot = node.children.get(idx)?;
        let s = dom.get(child_slot)?;
        return Some(ElementHandle {
            slot: s.slot_index,
            generation: s.generation,
            doc_id,
        });
    }
    let mut seen = 0usize;
    for &child_slot in &node.children {
        let Some(s) = dom.get(child_slot) else {
            continue;
        };
        let keep = if mode == 1 {
            matches!(s.kind, NodeKind::Element { .. })
        } else {
            s.is_real_element()
        };
        if keep {
            if seen == idx {
                return Some(ElementHandle {
                    slot: s.slot_index,
                    generation: s.generation,
                    doc_id,
                });
            }
            seen += 1;
        }
    }
    None
}

fn count_direct_children(dom: &SlabDom, slot: u32, generation: Option<u32>, mode: u8) -> usize {
    let node = match generation {
        Some(g) => dom.get_checked(slot, g),
        None => dom.get(slot),
    };
    let Some(node) = node else {
        return 0;
    };
    if mode == 0 {
        return node.children.len();
    }
    let count = node
        .children
        .iter()
        .filter_map(|&c| dom.get(c))
        .filter(|s| {
            if mode == 1 {
                matches!(s.kind, NodeKind::Element { .. })
            } else {
                s.is_real_element()
            }
        })
        .count();
    if mode == 1 {
        count.min(MAX_COLLECTION_RESULTS)
    } else {
        count
    }
}

fn direct_children_pred_count(
    dom: &SlabDom,
    parent_slot: u32,
    pred: impl Fn(&str) -> bool,
) -> usize {
    let Some(parent) = dom.get(parent_slot) else {
        return 0;
    };
    parent
        .children
        .iter()
        .filter_map(|&idx| dom.get(idx)?.tag())
        .filter(|t| pred(t))
        .count()
}

fn direct_children_pred_nth(
    dom: &SlabDom,
    parent_slot: u32,
    doc_id: Option<u32>,
    pred: impl Fn(&str) -> bool,
    idx: usize,
) -> Option<ElementHandle> {
    let parent = dom.get(parent_slot)?;
    let mut seen = 0usize;
    for &c in &parent.children {
        let Some(n) = dom.get(c) else { continue };
        if n.tag().is_some_and(&pred) {
            if seen == idx {
                return Some(ElementHandle {
                    slot: n.slot_index,
                    generation: n.generation,
                    doc_id,
                });
            }
            seen += 1;
        }
    }
    None
}

/// Zero-allocation item count for direct/structural live collection kinds.
pub(super) fn fast_item_count(
    vm: &Vm,
    doc_id: Option<u32>,
    slot: u32,
    generation: u32,
    kind: &LiveCollectionKind,
) -> Option<EcmaResult<usize>> {
    match kind {
        LiveCollectionKind::ChildNodes => Some(with_target_dom(vm, doc_id, |dom, _, _| {
            count_direct_children(dom, slot, Some(generation), 0)
        })),
        LiveCollectionKind::Children => Some(with_target_dom(vm, doc_id, |dom, _, _| {
            count_direct_children(dom, slot, Some(generation), 1)
        })),
        LiveCollectionKind::DocumentChildren => Some(with_target_dom(vm, doc_id, |dom, _, _| {
            let doc_slot = dom.document_slot();
            count_direct_children(dom, doc_slot, None, 2)
        })),
        LiveCollectionKind::TrCells => Some(with_target_dom(vm, doc_id, |dom, _, _| {
            if has_tag_ci(dom, slot, "tr") {
                direct_children_pred_count(dom, slot, |t| {
                    t.eq_ignore_ascii_case("td") || t.eq_ignore_ascii_case("th")
                })
            } else {
                0
            }
        })),
        _ => None,
    }
}

/// Zero-allocation indexed lookup for direct/structural live collection kinds.
pub(super) fn fast_nth_item(
    vm: &Vm,
    doc_id: Option<u32>,
    slot: u32,
    generation: u32,
    kind: &LiveCollectionKind,
    idx: usize,
) -> Option<EcmaResult<Option<ElementHandle>>> {
    match kind {
        LiveCollectionKind::ChildNodes => Some(with_target_dom(vm, doc_id, |dom, _, _| {
            nth_direct_child(dom, slot, Some(generation), doc_id, 0, idx)
        })),
        LiveCollectionKind::Children => Some(with_target_dom(vm, doc_id, |dom, _, _| {
            nth_direct_child(dom, slot, Some(generation), doc_id, 1, idx)
        })),
        LiveCollectionKind::DocumentChildren => Some(with_target_dom(vm, doc_id, |dom, _, _| {
            let doc_slot = dom.document_slot();
            nth_direct_child(dom, doc_slot, None, doc_id, 2, idx)
        })),
        LiveCollectionKind::TrCells => Some(with_target_dom(vm, doc_id, |dom, _, _| {
            if has_tag_ci(dom, slot, "tr") {
                direct_children_pred_nth(
                    dom,
                    slot,
                    doc_id,
                    |t| t.eq_ignore_ascii_case("td") || t.eq_ignore_ascii_case("th"),
                    idx,
                )
            } else {
                None
            }
        })),
        _ => None,
    }
}

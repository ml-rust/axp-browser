//! Zero-allocation count and indexed-lookup fast paths for live DOM collections.

use ecmar::{EcmaResult, Vm};

use crate::dom::{NodeKind, SlabDom};
use crate::js::element::ElementHandle;
use crate::js::iframe::with_doc_dom;

use super::queries::LiveCollectionKind;

const MAX_COLLECTION_RESULTS: usize = 16_384;
const MAX_TRAVERSAL_NODES: usize = 16_384;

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

fn table_rows_count(dom: &SlabDom, table_slot: u32) -> usize {
    let Some(table) = dom.get(table_slot) else {
        return 0;
    };
    let mut total = 0usize;
    for &child in &table.children {
        let Some(tag) = dom.get(child).and_then(|n| n.tag()) else {
            continue;
        };
        if tag.eq_ignore_ascii_case("thead")
            || tag.eq_ignore_ascii_case("tbody")
            || tag.eq_ignore_ascii_case("tfoot")
        {
            total += direct_children_pred_count(dom, child, |t| t.eq_ignore_ascii_case("tr"));
        } else if tag.eq_ignore_ascii_case("tr") {
            total += 1;
        }
    }
    total
}

fn table_rows_nth(
    dom: &SlabDom,
    table_slot: u32,
    doc_id: Option<u32>,
    mut idx: usize,
) -> Option<ElementHandle> {
    let table = dom.get(table_slot)?;
    for phase in 0u8..3u8 {
        for &child in &table.children {
            let Some(n) = dom.get(child) else { continue };
            let Some(tag) = n.tag() else { continue };
            let in_phase = match phase {
                0 => tag.eq_ignore_ascii_case("thead"),
                1 => tag.eq_ignore_ascii_case("tbody") || tag.eq_ignore_ascii_case("tr"),
                _ => tag.eq_ignore_ascii_case("tfoot"),
            };
            if !in_phase {
                continue;
            }
            if phase == 1 && tag.eq_ignore_ascii_case("tr") {
                if idx == 0 {
                    return Some(ElementHandle {
                        slot: n.slot_index,
                        generation: n.generation,
                        doc_id,
                    });
                }
                idx -= 1;
            } else {
                let c = direct_children_pred_count(dom, child, |t| t.eq_ignore_ascii_case("tr"));
                if idx < c {
                    return direct_children_pred_nth(
                        dom,
                        child,
                        doc_id,
                        |t| t.eq_ignore_ascii_case("tr"),
                        idx,
                    );
                }
                idx -= c;
            }
        }
    }
    None
}

fn select_options_visit(
    dom: &SlabDom,
    root: u32,
    doc_id: Option<u32>,
    target: Option<usize>,
) -> (usize, Option<ElementHandle>) {
    let Some(start) = dom.get(root) else {
        return (0, None);
    };
    let mut stack: Vec<u32> = start.children.iter().rev().copied().collect();
    let (mut seen, mut count) = (0usize, 0usize);
    while let Some(slot) = stack.pop() {
        seen += 1;
        if seen > MAX_TRAVERSAL_NODES {
            break;
        }
        let Some(node) = dom.get(slot) else { continue };
        if node.tag().is_some_and(|t| t.eq_ignore_ascii_case("option")) {
            if target == Some(count) {
                return (
                    count + 1,
                    Some(ElementHandle {
                        slot,
                        generation: node.generation,
                        doc_id,
                    }),
                );
            }
            count += 1;
        }
        stack.extend(node.children.iter().rev().copied());
    }
    (count, None)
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
        LiveCollectionKind::ChildNodes => Some(with_doc_dom(vm, doc_id, |state| {
            count_direct_children(&state.dom, slot, Some(generation), 0)
        })),
        LiveCollectionKind::Children => Some(with_doc_dom(vm, doc_id, |state| {
            count_direct_children(&state.dom, slot, Some(generation), 1)
        })),
        LiveCollectionKind::DocumentChildren => Some(with_doc_dom(vm, doc_id, |state| {
            let doc_slot = state.dom.document_slot();
            count_direct_children(&state.dom, doc_slot, None, 2)
        })),
        LiveCollectionKind::TableRows => Some(with_doc_dom(vm, doc_id, |state| {
            if has_tag_ci(&state.dom, slot, "table") {
                table_rows_count(&state.dom, slot)
            } else {
                direct_children_pred_count(&state.dom, slot, |t| t.eq_ignore_ascii_case("tr"))
            }
        })),
        LiveCollectionKind::TrCells => Some(with_doc_dom(vm, doc_id, |state| {
            if has_tag_ci(&state.dom, slot, "tr") {
                direct_children_pred_count(&state.dom, slot, |t| {
                    t.eq_ignore_ascii_case("td") || t.eq_ignore_ascii_case("th")
                })
            } else {
                0
            }
        })),
        LiveCollectionKind::SelectOptions => Some(with_doc_dom(vm, doc_id, |state| {
            if has_tag_ci(&state.dom, slot, "select") {
                select_options_visit(&state.dom, slot, doc_id, None).0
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
        LiveCollectionKind::ChildNodes => Some(with_doc_dom(vm, doc_id, |state| {
            nth_direct_child(&state.dom, slot, Some(generation), doc_id, 0, idx)
        })),
        LiveCollectionKind::Children => Some(with_doc_dom(vm, doc_id, |state| {
            nth_direct_child(&state.dom, slot, Some(generation), doc_id, 1, idx)
        })),
        LiveCollectionKind::DocumentChildren => Some(with_doc_dom(vm, doc_id, |state| {
            let doc_slot = state.dom.document_slot();
            nth_direct_child(&state.dom, doc_slot, None, doc_id, 2, idx)
        })),
        LiveCollectionKind::TableRows => Some(with_doc_dom(vm, doc_id, |state| {
            if has_tag_ci(&state.dom, slot, "table") {
                table_rows_nth(&state.dom, slot, doc_id, idx)
            } else {
                direct_children_pred_nth(
                    &state.dom,
                    slot,
                    doc_id,
                    |t| t.eq_ignore_ascii_case("tr"),
                    idx,
                )
            }
        })),
        LiveCollectionKind::TrCells => Some(with_doc_dom(vm, doc_id, |state| {
            if has_tag_ci(&state.dom, slot, "tr") {
                direct_children_pred_nth(
                    &state.dom,
                    slot,
                    doc_id,
                    |t| t.eq_ignore_ascii_case("td") || t.eq_ignore_ascii_case("th"),
                    idx,
                )
            } else {
                None
            }
        })),
        LiveCollectionKind::SelectOptions => Some(with_doc_dom(vm, doc_id, |state| {
            if has_tag_ci(&state.dom, slot, "select") {
                select_options_visit(&state.dom, slot, doc_id, Some(idx)).1
            } else {
                None
            }
        })),
        _ => None,
    }
}

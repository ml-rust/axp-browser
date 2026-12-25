//! Incremental `DomLookupIndex` update helpers and exact document-order insertion.

use std::borrow::Cow;
use std::cmp::Ordering;

use crate::dom::{NO_NODE, NodeKind, NodeSlot, ShadowMode, SlabDom};
use crate::dom_ops::DomIndexEvent;
use crate::js::dom_index::{DomLookupIndex, FxHashMap, is_connected_to_document};

const MAX_TRAVERSAL_NODES: usize = 65_536;
const PRUNE_MAP_THRESHOLD: usize = 256;

pub(super) fn lower_tag(tag: &str) -> Cow<'_, str> {
    if tag.bytes().any(|b| b.is_ascii_uppercase()) {
        Cow::Owned(tag.to_ascii_lowercase())
    } else {
        Cow::Borrowed(tag)
    }
}

pub(super) fn prune_if_sparse(map: &mut FxHashMap<String, Vec<u32>>) {
    if map.len() > PRUNE_MAP_THRESHOLD {
        let empty = map.values().filter(|v| v.is_empty()).count();
        if empty.saturating_mul(2) >= map.len() {
            map.retain(|_, v| !v.is_empty());
        }
    }
}

fn remove_from_map(map: &mut FxHashMap<String, Vec<u32>>, key: &str, slot: u32) {
    if let Some(list) = map.get_mut(key)
        && let Some(pos) = list.iter().position(|&s| s == slot)
    {
        list.remove(pos);
    }
}

fn fill_ancestor_path(dom: &SlabDom, start: u32, out: &mut Vec<u32>) -> bool {
    out.clear();
    let doc_slot = dom.document_slot();
    let max_hops = dom.slot_capacity().max(1);
    let mut cur = start;
    for _ in 0..max_hops {
        out.push(cur);
        if cur == doc_slot {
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

fn compare_document_order(
    dom: &SlabDom,
    a: u32,
    b: u32,
    path_a: &mut Vec<u32>,
    path_b: &mut Vec<u32>,
) -> Ordering {
    if a == b {
        return Ordering::Equal;
    }
    if !fill_ancestor_path(dom, a, path_a) || !fill_ancestor_path(dom, b, path_b) {
        return a.cmp(&b);
    }
    let mut ia = path_a.len();
    let mut ib = path_b.len();
    while ia > 0 && ib > 0 && path_a[ia - 1] == path_b[ib - 1] {
        ia -= 1;
        ib -= 1;
    }
    if ia == 0 {
        return Ordering::Less;
    }
    if ib == 0 {
        return Ordering::Greater;
    }
    let (lca, child_a, child_b) = (path_a[ia], path_a[ia - 1], path_b[ib - 1]);
    let Some(parent) = dom.get(lca) else {
        return a.cmp(&b);
    };
    for &c in &parent.children {
        if c == child_a {
            return Ordering::Less;
        }
        if c == child_b {
            return Ordering::Greater;
        }
    }
    a.cmp(&b)
}

fn insert_sorted_in_map(
    dom: &SlabDom,
    map: &mut FxHashMap<String, Vec<u32>>,
    key: &str,
    slot: u32,
    path_a: &mut Vec<u32>,
    path_b: &mut Vec<u32>,
) {
    let Some(bucket) = map.get_mut(key) else {
        map.insert(key.to_owned(), vec![slot]);
        return;
    };
    if let Some(&last) = bucket.last() {
        match compare_document_order(dom, last, slot, path_a, path_b) {
            Ordering::Less => {
                bucket.push(slot);
                return;
            }
            Ordering::Equal => return,
            Ordering::Greater => {}
        }
    } else {
        bucket.push(slot);
        return;
    }
    if let Err(pos) =
        bucket.binary_search_by(|&probe| compare_document_order(dom, probe, slot, path_a, path_b))
    {
        bucket.insert(pos, slot);
    }
}

impl DomLookupIndex {
    fn index_element_sorted(&mut self, dom: &SlabDom, idx: u32, tag: &str, slot: &NodeSlot) {
        let lower = lower_tag(tag);
        insert_sorted_in_map(
            dom,
            &mut self.by_tag,
            lower.as_ref(),
            idx,
            &mut self.order_a,
            &mut self.order_b,
        );
        if let Some(id) = slot.attr("id") {
            insert_sorted_in_map(
                dom,
                &mut self.by_id,
                id,
                idx,
                &mut self.order_a,
                &mut self.order_b,
            );
        }
        if let Some(cls) = slot.attr("class") {
            for token in cls.split_ascii_whitespace() {
                insert_sorted_in_map(
                    dom,
                    &mut self.by_class,
                    token,
                    idx,
                    &mut self.order_a,
                    &mut self.order_b,
                );
            }
        }
    }

    fn apply_subtree_inserted(&mut self, dom: &SlabDom, root: u32) {
        if !is_connected_to_document(dom, root) {
            return;
        }
        self.stack.clear();
        self.stack.push(root);
        let mut visited = 0usize;
        while let Some(idx) = self.stack.pop() {
            if visited >= MAX_TRAVERSAL_NODES {
                break;
            }
            let Some(slot) = dom.get(idx) else {
                continue;
            };
            visited = visited.saturating_add(1);
            if matches!(slot.kind, NodeKind::ShadowRoot(ShadowMode::Closed)) {
                continue;
            }
            if let NodeKind::Element { tag } = &slot.kind {
                self.index_element_sorted(dom, idx, tag, slot);
            }
            self.stack.extend(slot.children.iter().rev().copied());
        }
    }

    fn apply_class_changed(
        &mut self,
        dom: &SlabDom,
        slot: u32,
        old: Option<&str>,
        new: Option<&str>,
    ) {
        let old_str = old.unwrap_or("");
        let new_str = new.unwrap_or("");
        for token in old_str.split_ascii_whitespace() {
            if !new_str.split_ascii_whitespace().any(|t| t == token) {
                remove_from_map(&mut self.by_class, token, slot);
            }
        }
        if is_connected_to_document(dom, slot)
            && dom
                .get(slot)
                .is_some_and(|n| matches!(n.kind, NodeKind::Element { .. }))
        {
            for token in new_str.split_ascii_whitespace() {
                if !old_str.split_ascii_whitespace().any(|t| t == token) {
                    insert_sorted_in_map(
                        dom,
                        &mut self.by_class,
                        token,
                        slot,
                        &mut self.order_a,
                        &mut self.order_b,
                    );
                }
            }
        }
    }

    /// Apply queued incremental [`DomIndexEvent`]s in exact document order.
    pub(super) fn sync_incremental(&mut self, dom: &mut SlabDom) {
        let events = std::mem::take(&mut dom.index_tracker.events);
        for event in events {
            match event {
                DomIndexEvent::SubtreeInserted(root) => self.apply_subtree_inserted(dom, root),
                DomIndexEvent::ElementRemoved {
                    slot,
                    tag,
                    id,
                    class,
                } => {
                    remove_from_map(&mut self.by_tag, lower_tag(&tag).as_ref(), slot);
                    if let Some(id_val) = id.as_deref() {
                        remove_from_map(&mut self.by_id, id_val, slot);
                    }
                    if let Some(cls_val) = class.as_deref() {
                        for token in cls_val.split_ascii_whitespace() {
                            remove_from_map(&mut self.by_class, token, slot);
                        }
                    }
                }
                DomIndexEvent::IdChanged { slot, old, new } => {
                    if let Some(old_id) = old.as_deref() {
                        remove_from_map(&mut self.by_id, old_id, slot);
                    }
                    if let Some(new_id) = new.as_deref()
                        && is_connected_to_document(dom, slot)
                        && dom
                            .get(slot)
                            .is_some_and(|n| matches!(n.kind, NodeKind::Element { .. }))
                    {
                        insert_sorted_in_map(
                            dom,
                            &mut self.by_id,
                            new_id,
                            slot,
                            &mut self.order_a,
                            &mut self.order_b,
                        );
                    }
                }
                DomIndexEvent::ClassChanged { slot, old, new } => {
                    self.apply_class_changed(dom, slot, old.as_deref(), new.as_deref());
                }
            }
        }
        self.epoch = dom.index_tracker.epoch;
        self.incremental_sync_count = self.incremental_sync_count.saturating_add(1);
        prune_if_sparse(&mut self.by_id);
        prune_if_sparse(&mut self.by_tag);
        prune_if_sparse(&mut self.by_class);
    }
}

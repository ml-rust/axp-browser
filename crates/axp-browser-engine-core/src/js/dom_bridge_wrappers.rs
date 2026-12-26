//! Detached DOM wrapper lifetime helpers (`promote`, `demote`, and ancestor ephemeron links).

use ecmar::{Handle, Vm};

use crate::dom::{NO_NODE, NodeKind, SlabDom};
use crate::js::dom_bridge::{MAX_CONNECT_HOPS, with_bridge};
use crate::js::ecmar_rt::{
    demote_cached_wrapper, get_cached_wrapper, link_detached_child_wrapper, promote_cached_wrapper,
};

fn collect_subtree_keys(dom: &SlabDom, roots: &[u32]) -> Vec<(u32, u32)> {
    let mut keys = Vec::new();
    let mut stack = Vec::new();
    for &root in roots {
        stack.push(root);
        while let Some(idx) = stack.pop() {
            let Some(node) = dom.get(idx) else { continue };
            keys.push((node.slot_index, node.generation));
            stack.extend(node.shadow_root);
            stack.extend(node.children.iter().copied());
        }
    }
    keys
}

/// Promote all cached wrappers in `roots` and their descendants to the strong GC cache.
pub(crate) fn promote_subtree_wrappers(vm: &mut Vm, doc_id: Option<u32>, roots: &[u32]) {
    let Ok(keys) = with_bridge(vm, |state| {
        state
            .dom_for(doc_id)
            .map_or_else(Vec::new, |dom| collect_subtree_keys(dom, roots))
    }) else {
        return;
    };
    for (slot, generation) in keys {
        promote_cached_wrapper(vm, (doc_id, slot, generation));
    }
}

/// Link a detached wrapper `child_obj` to its nearest live cached ancestor wrapper
/// (crossing `ShadowRoot -> shadow_host` boundaries) so `child_obj` survives GC
/// while that ancestor remains reachable.
pub(crate) fn link_detached_wrapper_to_ancestor(
    vm: &mut Vm,
    doc_id: Option<u32>,
    slot: u32,
    child_obj: Handle,
) {
    let Ok(ancestors) = with_bridge(vm, |state| {
        let Some(dom) = state.dom_for(doc_id) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut cur = slot;
        for _ in 0..MAX_CONNECT_HOPS {
            let Some(node) = dom.get(cur) else {
                break;
            };
            let next = if node.parent != NO_NODE {
                node.parent
            } else if matches!(node.kind, NodeKind::ShadowRoot(_))
                && let Some(host) = node.shadow_host
            {
                host
            } else {
                break;
            };
            let Some(anc) = dom.get(next) else {
                break;
            };
            out.push((anc.slot_index, anc.generation));
            cur = next;
        }
        out
    }) else {
        return;
    };
    for (anc_slot, anc_gen) in ancestors {
        if let Some(anc_obj) = get_cached_wrapper(vm, (doc_id, anc_slot, anc_gen)) {
            link_detached_child_wrapper(vm, anc_obj, child_obj);
            return;
        }
    }
}

/// Demote all cached wrappers in `roots` and their descendants to the weak GC cache,
/// linking non-root descendants to their nearest live cached ancestor wrapper so
/// expandos survive GC while the detached root remains reachable.
pub(crate) fn demote_subtree_wrappers(vm: &mut Vm, doc_id: Option<u32>, roots: &[u32]) {
    let Ok(keys) = with_bridge(vm, |state| {
        state
            .dom_for(doc_id)
            .map_or_else(Vec::new, |dom| collect_subtree_keys(dom, roots))
    }) else {
        return;
    };
    for &(slot, generation) in &keys {
        demote_cached_wrapper(vm, (doc_id, slot, generation));
    }
    for (slot, generation) in keys {
        if roots.contains(&slot) {
            continue;
        }
        if let Some(child_obj) = get_cached_wrapper(vm, (doc_id, slot, generation)) {
            link_detached_wrapper_to_ancestor(vm, doc_id, slot, child_obj);
        }
    }
}

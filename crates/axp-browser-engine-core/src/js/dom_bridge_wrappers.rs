//! Detached DOM wrapper lifetime helpers (`promote`, `demote`, and tree-group sync).

use ecmar::Vm;

use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{
    clear_root_tree_group, detach_wrappers_from_tree_groups, promote_cached_wrappers,
};
use crate::js::ecmar_tree_group::collect_detached_subtree_keys;

/// Promote all cached wrappers in `roots` and their descendants (including shadow roots
/// and `<template>.content` fragments) to the strong GC cache, clearing their detached
/// `TreeGroup` table entries and `WeakMap` edges.
pub(crate) fn promote_subtree_wrappers(vm: &mut Vm, doc_id: Option<u32>, roots: &[u32]) {
    let Ok((root_gens, keys)) = with_bridge(vm, |state| {
        let Some(dom) = state.dom_for(doc_id) else {
            return (Vec::new(), Vec::new());
        };
        let root_gens = roots
            .iter()
            .filter_map(|&slot| Some((slot, dom.get(slot)?.generation)))
            .collect::<Vec<_>>();
        let keys = collect_detached_subtree_keys(vm, dom, doc_id, roots);
        (root_gens, keys)
    }) else {
        return;
    };
    for (slot, generation) in root_gens {
        let _ = clear_root_tree_group(vm, doc_id, slot, generation);
    }
    let (grouped_keys, grouped_handles) = promote_cached_wrappers(vm, doc_id, &keys);
    if !grouped_handles.is_empty() {
        detach_wrappers_from_tree_groups(vm, doc_id, &grouped_keys, &grouped_handles);
    }
}

//! Detached DOM wrapper lifetime helpers (`promote`, `demote`, and tree-group sync).

use ecmar::Vm;

use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{promote_cached_wrapper, remove_tree_group_entry};
use crate::js::ecmar_tree_group::collect_detached_subtree_keys;

/// Promote all cached wrappers in `roots` and their descendants (including shadow roots
/// and `<template>.content` fragments) to the strong GC cache, clearing their detached
/// `TreeGroup` table entries.
pub(crate) fn promote_subtree_wrappers(vm: &mut Vm, doc_id: Option<u32>, roots: &[u32]) {
    let Ok(keys) = with_bridge(vm, |state| {
        state.dom_for(doc_id).map_or_else(Vec::new, |dom| {
            collect_detached_subtree_keys(vm, dom, doc_id, roots)
        })
    }) else {
        return;
    };
    for (slot, generation) in keys {
        promote_cached_wrapper(vm, (doc_id, slot, generation));
        remove_tree_group_entry(vm, doc_id, slot, generation);
    }
}

//! Shared live and static DOM collections (`NodeList` and `HTMLCollection`).
//!
//! All live collection proxy logic, intrinsic prototype setup, and GC-safe
//! `WeakMap` caching live in this module so a future `ecmar` host-collection
//! primitive can replace the proxy backend in one place.

mod cache;
mod fast_queries;
mod protos;
mod proxy;
mod queries;
#[cfg(test)]
mod tests;

pub(crate) use protos::{
    alloc_js_values_iterator, alloc_static_html_collection, alloc_static_node_list,
    collection_array_entries, collection_array_for_each, collection_array_keys,
    collection_array_values, collection_sym_iterator_key, collection_sym_to_string_tag_key,
    install_collection_protos,
};
pub(crate) use proxy::{
    LiveCollectionSpec, get_doc_children_cached, get_doc_collection_cached,
    get_element_collection_cached, make_live_collection_proxy,
};
pub(crate) use queries::{DocCollectionKind, LiveCollectionKind, LiveCollectionSlot};

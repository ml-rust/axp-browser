//! Standard members for `Node.prototype`, `Document.prototype`,
//! `DocumentType.prototype`, `Text.prototype`, and `DocumentFragment.prototype`.

mod doc_collections;
mod doc_std;
mod doctype_text_frag;
mod node_ns;

pub(in crate::js::dom_extras) use doc_std::{alloc_detached_attr, is_real_element};
pub(crate) use doc_std::{build_dom_rect_obj, clone_document_node, validate_document_child_insert};
pub(crate) use doctype_text_frag::install_std_node_protos;
pub(super) use node_ns::inferred_element_ns;
pub(crate) use node_ns::{install_node_std_members, tag_ns};

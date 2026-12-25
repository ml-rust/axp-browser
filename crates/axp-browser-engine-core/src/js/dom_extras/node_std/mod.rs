//! Standard members for `Node.prototype`, `Document.prototype`,
//! `DocumentType.prototype`, `Text.prototype`, and `DocumentFragment.prototype`.

mod doc_std;
mod doctype_text_frag;
mod node_ns;

pub(crate) use doc_std::clone_document_node;
pub(crate) use doctype_text_frag::install_std_node_protos;
pub(crate) use node_ns::{install_node_std_members, tag_ns};

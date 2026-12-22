//! Section 5 DOM Core helpers, Focus Manager, Forms, Media Elements, Windows, and Scheduling.

mod dialogs;
mod dom_tools;
mod focus;
mod forms;
mod intersection;
mod range_ops;
mod window_env;

pub(crate) use dialogs::{MAX_DIALOG_EVENTS, drain_vm_dialogs};
pub(crate) use dom_tools::document_create_tree_walker;
pub(crate) use range_ops::{
    range_clone_contents, range_delete_contents, range_extract_contents, range_insert_node,
    range_to_string,
};
pub(crate) use window_env::{cancel_doc_idle_callbacks, install_section5_apis};

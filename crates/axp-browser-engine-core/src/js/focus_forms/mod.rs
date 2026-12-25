//! Section 5 DOM Core helpers, Focus Manager, Forms, Media Elements, Windows, and Scheduling.

mod dialogs;
mod dom_tools;
mod focus;
mod forms;
mod html_forms;
mod html_tables;
mod intersection;
mod node_iterator;
mod range_ops;
mod selection;
mod window_env;

pub(crate) use dialogs::{MAX_DIALOG_EVENTS, drain_vm_dialogs};
pub(crate) use dom_tools::document_create_tree_walker;
#[cfg(test)]
pub(crate) use focus::focus_active_count;
pub(crate) use focus::{evict_doc_focus, evict_doc_selection};
pub(crate) use forms::evict_doc_form_control_state;
#[cfg(test)]
pub(crate) use forms::form_control_state_counts;
pub(crate) use node_iterator::document_create_node_iterator;
pub(crate) use range_ops::{
    install_range_constants, range_clone_contents, range_clone_range, range_collapse,
    range_compare_boundary_points, range_delete_contents, range_extract_contents,
    range_insert_node, range_to_string,
};
pub(crate) use selection::{active_selection_range, set_selection_range};
pub(crate) use window_env::{cancel_doc_idle_callbacks, install_section5_apis};

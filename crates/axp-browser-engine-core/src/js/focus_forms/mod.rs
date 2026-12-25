//! Section 5 DOM Core helpers, Focus Manager, Forms, Media Elements, Windows, and Scheduling.

mod animate;
mod aria_reflect;
mod dialogs;
mod dom_tools;
mod editing;
mod focus;
mod forms;
mod geometry_events;
mod html_forms;
mod html_tables;
mod input_selection;
mod interaction;
mod intersection;
mod node_iterator;
mod range_ops;
mod reflect_attrs;
#[cfg(test)]
mod reflect_attrs_tests;
mod window_env;

pub(crate) use animate::element_animate;
pub(crate) use dialogs::{MAX_DIALOG_EVENTS, drain_vm_dialogs};
pub(crate) use dom_tools::document_create_tree_walker;
pub(crate) use editing::{
    document_exec_command, document_query_command_enabled, document_query_command_supported,
};
#[cfg(test)]
pub(crate) use focus::focus_active_count;
pub(crate) use focus::{evict_doc_focus, evict_doc_selection};
pub(crate) use forms::evict_doc_form_control_state;
#[cfg(test)]
pub(crate) use forms::form_control_state_counts;
pub(crate) use interaction::{
    doc_caret_position_from_point, doc_caret_range_from_point, doc_exit_fullscreen,
    doc_get_fullscreen_element,
};
pub(crate) use node_iterator::document_create_node_iterator;
pub(crate) use range_ops::{
    install_range_constants, range_clone_contents, range_clone_range, range_collapse,
    range_compare_boundary_points, range_delete_contents, range_extract_contents,
    range_insert_node, range_to_string,
};
pub(crate) use reflect_attrs::{mark_script_force_async, resolve_url_attr};
pub(crate) use window_env::{cancel_doc_idle_callbacks, install_section5_apis};

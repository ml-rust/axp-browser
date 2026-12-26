//! Cached DOM interface prototype handles stored per VM.

use ecmar::{Handle, Vm};

use crate::js::ecmar_rt::{get_vm_data, pin_internal_gc_root, set_vm_data};

/// Cached interface prototypes used when wrapping specific DOM node kinds.
#[derive(Clone, Copy, Debug)]
pub(crate) struct DomInterfaceProtos {
    pub(crate) dialog_proto: Option<Handle>,
    pub(crate) text_proto: Option<Handle>,
    pub(crate) cdata_section_proto: Option<Handle>,
    pub(crate) processing_instruction_proto: Option<Handle>,
    pub(crate) comment_proto: Option<Handle>,
    pub(crate) document_proto: Option<Handle>,
    pub(crate) html_document_proto: Option<Handle>,
    pub(crate) doc_fragment_proto: Option<Handle>,
    pub(crate) doc_type_proto: Option<Handle>,
    pub(crate) node_list_proto: Option<Handle>,
    pub(crate) radio_node_list_proto: Option<Handle>,
    pub(crate) html_collection_proto: Option<Handle>,
    pub(crate) css_style_declaration_proto: Option<Handle>,
    pub(crate) named_node_map_proto: Option<Handle>,
    pub(crate) dom_string_map_proto: Option<Handle>,
}

/// Store interface prototypes installed during `install_dom_constructors`.
pub(super) fn store_interface_protos(vm: &mut Vm, protos: DomInterfaceProtos) {
    crate::js::dom_extras::install_std_node_protos(
        vm,
        protos.document_proto,
        protos.doc_type_proto,
        protos.text_proto,
        protos.doc_fragment_proto,
    );
    let _ = crate::js::live_collections::install_collection_protos(
        vm,
        protos.node_list_proto,
        protos.radio_node_list_proto,
        protos.html_collection_proto,
    );
    for h in [
        protos.dialog_proto,
        protos.text_proto,
        protos.cdata_section_proto,
        protos.processing_instruction_proto,
        protos.comment_proto,
        protos.document_proto,
        protos.html_document_proto,
        protos.doc_fragment_proto,
        protos.doc_type_proto,
        protos.node_list_proto,
        protos.radio_node_list_proto,
        protos.html_collection_proto,
        protos.css_style_declaration_proto,
        protos.named_node_map_proto,
        protos.dom_string_map_proto,
    ]
    .into_iter()
    .flatten()
    {
        pin_internal_gc_root(vm, h);
    }
    set_vm_data(vm, protos);
    crate::js::dom_html_insert::attach_doc_fragment_html_methods(vm);
}

/// Retrieve cached interface prototypes, if installed.
pub(crate) fn dom_interface_protos(vm: &Vm) -> Option<DomInterfaceProtos> {
    get_vm_data::<DomInterfaceProtos>(vm).copied()
}

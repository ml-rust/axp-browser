//! `Document` JS object construction, method wiring, and fast HTML-root lookups.

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::dom::{NodeSlot, SlabDom};
use crate::js::dom_constructors::{
    NODE_TYPE_CONSTANTS, document_add_event_listener, document_remove_event_listener,
};
use crate::js::dom_extras::{
    document_close, document_create_document, document_create_document_type,
    document_create_element_ns, document_create_html_document, document_element_from_point,
    document_get_document_element, document_get_elements_by_class_name,
    document_get_elements_by_tag_name, document_get_head, document_get_title, document_open,
    document_set_title, document_write, document_writeln,
};
use crate::js::ecmar_rt::{
    alloc_object, define_accessor, define_method, define_readonly_prop, define_stateless_method,
    get_prop, install_host_data_object, js_num, js_str, set_prop,
};
use crate::js::element::STANDARD_EVENT_HANDLER_PROPS;
use crate::js::events::document_create_event;
use crate::js::iframe::{DocumentHandle, read_doc_id, with_target_dom};
use crate::js::location::{
    document_get_base_uri, document_get_default_view, document_get_location,
    document_get_ready_state, document_set_location,
};
use crate::js::observer::{
    document_create_document_fragment, document_create_range, document_create_tree_walker,
};
use crate::js::web_apis::{document_query_selector_all, find_first_matching, slot_to_handle};

use super::dom_bridge::create_data_node;
use super::dom_bridge::{
    document_create_element, document_get_element_by_id, document_query_selector, wrap_opt_element,
};

/// Construct a JS `document` object bound to `doc_id` (`None` = main document, `Some(slot)` = iframe).
pub(crate) fn build_document_object_for(vm: &mut Vm, doc_id: Option<u32>) -> EcmaResult<Handle> {
    let impl_obj = alloc_object(vm)?;
    define_method(
        vm,
        impl_obj,
        "createHTMLDocument",
        Box::new(document_create_html_document),
    )?;
    define_method(
        vm,
        impl_obj,
        "createDocument",
        Box::new(document_create_document),
    )?;
    define_method(
        vm,
        impl_obj,
        "createDocumentType",
        Box::new(document_create_document_type),
    )?;
    let doc_obj = install_host_data_object(vm, vm.object_proto(), DocumentHandle { doc_id })?;
    attach_document_methods(vm, doc_obj)?;
    let doc_name = js_str(vm, "#document")?;
    let compat = js_str(vm, "CSS1Compat")?;
    define_readonly_prop(vm, doc_obj, "nodeType", js_num(9.0))?;
    define_readonly_prop(vm, doc_obj, "nodeName", doc_name)?;
    define_readonly_prop(vm, doc_obj, "compatMode", compat)?;
    define_readonly_prop(
        vm,
        doc_obj,
        "implementation",
        JsValue::from_handle(impl_obj),
    )?;
    for &(k, v) in NODE_TYPE_CONSTANTS {
        define_readonly_prop(vm, doc_obj, k, js_num(v))?;
    }
    for name in STANDARD_EVENT_HANDLER_PROPS.split_ascii_whitespace() {
        set_prop(vm, doc_obj, name, JsValue::null())?;
    }

    type DocGetter = fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>;
    for (name, getter) in [
        ("head", document_get_head as DocGetter),
        ("body", document_get_body),
        ("activeElement", document_get_body),
        ("documentElement", document_get_document_element),
        ("readyState", document_get_ready_state),
        ("baseURI", document_get_base_uri),
        ("URL", document_get_base_uri),
        ("documentURI", document_get_base_uri),
        ("defaultView", document_get_default_view),
    ] {
        define_accessor(vm, doc_obj, name, Some(Box::new(getter)), None)?;
    }
    for (name, getter, setter) in [
        (
            "location",
            document_get_location as DocGetter,
            document_set_location as DocGetter,
        ),
        ("title", document_get_title, document_set_title),
    ] {
        define_accessor(
            vm,
            doc_obj,
            name,
            Some(Box::new(getter)),
            Some(Box::new(setter)),
        )?;
    }
    Ok(doc_obj)
}

fn attach_document_methods(vm: &mut Vm, doc_obj: Handle) -> EcmaResult<()> {
    use crate::js::{dom_extras as ex, dom_ranges as dr, focus_forms as ff};
    type DocMethod = fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>;
    let methods: [(&str, DocMethod); 29] = [
        ("appendChild", crate::js::element::element_append_child),
        ("insertBefore", dr::element_insert_before_impl),
        ("removeChild", ex::element_remove_child),
        ("replaceChild", ex::el_replace_child),
        ("hasChildNodes", ex::node_has_child_nodes),
        ("getElementById", document_get_element_by_id),
        ("getElementsByTagName", document_get_elements_by_tag_name),
        (
            "getElementsByClassName",
            document_get_elements_by_class_name,
        ),
        ("querySelector", document_query_selector),
        ("querySelectorAll", document_query_selector_all),
        ("createElement", document_create_element),
        ("createElementNS", document_create_element_ns),
        ("createTextNode", |vm, t, a| {
            create_data_node(vm, t, a, false)
        }),
        ("createComment", |vm, t, a| create_data_node(vm, t, a, true)),
        ("createEvent", document_create_event),
        ("createDocumentFragment", document_create_document_fragment),
        ("importNode", dr::document_import_node),
        ("createRange", document_create_range),
        ("createTreeWalker", document_create_tree_walker),
        ("createNodeIterator", ff::document_create_node_iterator),
        ("getSelection", document_get_selection),
        ("hasFocus", |_, _, _| Ok(JsValue::from_bool(true))),
        ("elementFromPoint", document_element_from_point),
        ("addEventListener", document_add_event_listener),
        ("removeEventListener", document_remove_event_listener),
        ("write", document_write),
        ("writeln", document_writeln),
        ("open", document_open),
        ("close", document_close),
    ];
    for (name, f) in methods {
        define_stateless_method(vm, doc_obj, name, f)?;
    }
    Ok(())
}

fn document_get_selection(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(win) = vm.get_global("window").and_then(|v| v.as_handle()) else {
        return Ok(JsValue::null());
    };
    let sel_fn = get_prop(vm, win, "getSelection")?;
    vm.call_value(sel_fn, JsValue::from_handle(win), args)
}

fn find_child_tag(dom: &SlabDom, parent: u32, tag: &str) -> Option<u32> {
    dom.get(parent)?.children.iter().copied().find(|&c| {
        dom.get(c)
            .and_then(|n| n.tag())
            .is_some_and(|t| t.eq_ignore_ascii_case(tag))
    })
}

fn find_html_child(dom: &SlabDom, tag: &str) -> Option<u32> {
    let html = find_child_tag(dom, dom.document_slot(), "html")?;
    find_child_tag(dom, html, tag)
}

pub(crate) fn find_head_slot_fast(dom: &SlabDom) -> Option<u32> {
    find_html_child(dom, "head")
}

pub(crate) fn find_body_slot_fast(dom: &SlabDom) -> Option<u32> {
    find_html_child(dom, "body")
}

pub(crate) fn find_title_slot_fast(dom: &SlabDom) -> Option<u32> {
    let is_title = |s: &NodeSlot| s.tag().is_some_and(|t| t.eq_ignore_ascii_case("title"));
    find_head_slot_fast(dom)
        .and_then(|h| find_child_tag(dom, h, "title"))
        .or_else(|| find_first_matching(dom, is_title).map(|h| h.slot))
}

fn document_get_body(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let found = with_target_dom(vm, doc_id, |dom, _, _| {
        find_body_slot_fast(dom).and_then(|slot| slot_to_handle(dom, slot, doc_id))
    })?;
    wrap_opt_element(vm, found)
}

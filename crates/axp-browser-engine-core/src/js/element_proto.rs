//! Shared DOM prototype hierarchy (`EventTarget -> Node -> Element -> HTMLElement`).

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use super::element::{
    element_append_child, element_click, element_closest, element_get_attribute,
    element_get_attribute_names, element_get_inner_text, element_get_text, element_get_value,
    element_has_attributes, element_is_disabled, element_matches, element_remove,
    element_set_attribute, element_set_disabled, element_set_inner_text, element_set_text,
    element_set_value, element_toggle_attribute,
};
use super::element_select::{
    element_get_options, element_get_selected_index, element_set_selected_index, get_bool_attr,
    set_bool_attr,
};
use crate::js::dom_extras::{attach_extra_element_apis, attach_extra_node_apis, node_normalize};
use crate::js::dom_ranges::element_insert_before_impl;
use crate::js::ecmar_rt::{
    define_accessor, define_stateless_accessor, define_stateless_method, get_vm_data,
    pin_internal_gc_root, set_prop, set_vm_data,
};
use crate::js::events::{
    element_add_event_listener, element_dispatch_event, element_get_content_editable,
    element_is_content_editable, element_remove_event_listener, element_set_content_editable,
};
use crate::js::observer::{
    element_get_children, element_get_first_element_child, element_get_id, element_get_parent_node,
    element_get_tag_name, element_set_id, element_submit,
};
use crate::js::shadow::{element_attach_shadow, element_get_shadow_root};
use crate::js::web_apis::{element_get_class_list, element_remove_attribute};
use crate::js::web_std::element_get_context;

/// Shared DOM prototype hierarchy (`EventTarget -> Node -> Element -> HTMLElement`).
///
/// Every handle is rooted in `vm.globals` so mark-sweep GC never reclaims it.
#[derive(Clone, Copy, Debug)]
#[allow(dead_code)]
pub(crate) struct DomPrototypes {
    pub(crate) event_target_ctor: Handle,
    pub(crate) node_ctor: Handle,
    pub(crate) element_ctor: Handle,
    pub(crate) html_element_ctor: Handle,
    pub(crate) event_target_proto: Handle,
    pub(crate) node_proto: Handle,
    pub(crate) element_proto: Handle,
    pub(crate) html_element_proto: Handle,
}

/// Return the shared DOM prototype chain installed on `vm`.
#[must_use]
pub(crate) fn dom_prototypes(vm: &Vm) -> Option<DomPrototypes> {
    get_vm_data::<DomPrototypes>(vm).copied()
}

/// Allocate and populate the shared `EventTarget -> Node -> Element -> HTMLElement`
/// prototype chain on `vm`.
pub(crate) fn install_dom_prototypes(vm: &mut Vm) -> EcmaResult<DomPrototypes> {
    use crate::js::dom_constructors::{event_target_ctor, html_element_ctor, illegal_dom_ctor};
    let (event_target_ctor, event_target_proto) =
        vm.create_constructor(Box::new(event_target_ctor))?;
    let (node_ctor, node_proto) = vm.create_constructor(Box::new(illegal_dom_ctor))?;
    let (element_ctor, element_proto) = vm.create_constructor(Box::new(illegal_dom_ctor))?;
    let (html_element_ctor, html_element_proto) =
        vm.create_constructor(Box::new(html_element_ctor))?;
    for (child, parent) in [
        (node_proto, event_target_proto),
        (element_proto, node_proto),
        (html_element_proto, element_proto),
    ] {
        if let Some(mut obj) = vm.heap.obj_mut(child) {
            obj.set_proto(Some(parent));
        }
    }
    for handle in [
        event_target_ctor,
        node_ctor,
        element_ctor,
        html_element_ctor,
        event_target_proto,
        node_proto,
        element_proto,
        html_element_proto,
    ] {
        pin_internal_gc_root(vm, handle);
    }
    type MethodFn = fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>;
    for (name, f) in [
        ("addEventListener", element_add_event_listener as MethodFn),
        ("removeEventListener", element_remove_event_listener),
        ("dispatchEvent", element_dispatch_event),
    ] {
        define_stateless_method(vm, event_target_proto, name, f)?;
    }
    for (name, f) in [
        ("appendChild", element_append_child as MethodFn),
        ("insertBefore", element_insert_before_impl),
        ("hasChildNodes", crate::js::dom_extras::node_has_child_nodes),
        ("normalize", node_normalize),
    ] {
        define_stateless_method(vm, node_proto, name, f)?;
    }
    define_stateless_accessor(
        vm,
        node_proto,
        "parentNode",
        Some(element_get_parent_node),
        None,
    )?;
    define_stateless_accessor(
        vm,
        node_proto,
        "textContent",
        Some(element_get_text),
        Some(element_set_text),
    )?;
    define_stateless_accessor(
        vm,
        html_element_proto,
        "innerText",
        Some(element_get_inner_text),
        Some(element_set_inner_text),
    )?;
    attach_extra_node_apis(vm, node_proto)?;
    attach_element_proto_methods(vm, element_proto)?;
    attach_element_proto_accessors(vm, element_proto)?;
    attach_extra_element_apis(vm, element_proto)?;
    for name in STANDARD_EVENT_HANDLER_PROPS.split_ascii_whitespace() {
        set_prop(vm, html_element_proto, name, JsValue::null())?;
    }
    let protos = DomPrototypes {
        event_target_ctor,
        node_ctor,
        element_ctor,
        html_element_ctor,
        event_target_proto,
        node_proto,
        element_proto,
        html_element_proto,
    };
    set_vm_data(vm, protos);
    Ok(protos)
}

pub(crate) const STANDARD_EVENT_HANDLER_PROPS: &str = "\
    onclick ondblclick onmousedown onmouseup onmousemove onmouseover onmouseout \
    onmouseenter onmouseleave onkeydown onkeyup onkeypress oninput onchange onsubmit \
    onreset onfocus onblur onfocusin onfocusout onscroll onwheel onload onerror onresize \
    oncontextmenu onpointerdown onpointerup onpointermove ontouchstart ontouchmove \
    ontouchend onanimationend ontransitionend onhashchange onpopstate onselectionchange \
    oncopy oncut onpaste";

fn attach_element_proto_methods(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    type MethodFn = fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>;
    let methods: &[(&str, MethodFn)] = &[
        ("getAttribute", element_get_attribute),
        ("getAttributeNames", element_get_attribute_names),
        ("hasAttributes", element_has_attributes),
        ("setAttribute", element_set_attribute),
        ("removeAttribute", element_remove_attribute),
        ("toggleAttribute", element_toggle_attribute),
        ("getText", element_get_text),
        ("setText", element_set_text),
        ("getValue", element_get_value),
        ("setValue", element_set_value),
        ("isDisabled", element_is_disabled),
        ("setDisabled", element_set_disabled),
        ("remove", element_remove),
        ("click", element_click),
        ("submit", element_submit),
        ("attachShadow", element_attach_shadow),
        ("getContext", element_get_context),
        ("matches", element_matches),
        ("webkitMatchesSelector", element_matches),
        ("closest", element_closest),
        ("animate", crate::js::focus_forms::element_animate),
    ];
    for &(name, func) in methods {
        define_stateless_method(vm, proto, name, func)?;
    }
    Ok(())
}

fn attach_element_proto_accessors(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    type AccFn = fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>;
    let accessors: &[(&str, AccFn, Option<AccFn>)] = &[
        ("value", element_get_value, Some(element_set_value)),
        ("disabled", element_is_disabled, Some(element_set_disabled)),
        ("classList", element_get_class_list, None),
        ("children", element_get_children, None),
        ("firstElementChild", element_get_first_element_child, None),
        ("tagName", element_get_tag_name, None),
        ("id", element_get_id, Some(element_set_id)),
        ("shadowRoot", element_get_shadow_root, None),
        (
            "contentEditable",
            element_get_content_editable,
            Some(element_set_content_editable),
        ),
        ("isContentEditable", element_is_content_editable, None),
        ("options", element_get_options, None),
        (
            "selectedIndex",
            element_get_selected_index,
            Some(element_set_selected_index),
        ),
    ];
    for &(name, get, set) in accessors {
        define_stateless_accessor(vm, proto, name, Some(get), set)?;
    }
    for (name, tag, attr) in [
        ("multiple", "select", "multiple"),
        ("selected", "option", "selected"),
        ("defaultSelected", "option", "selected"),
    ] {
        define_accessor(
            vm,
            proto,
            name,
            Some(Box::new(move |vm, t, _| get_bool_attr(vm, t, tag, attr))),
            Some(Box::new(move |vm, t, a| set_bool_attr(vm, t, a, tag, attr))),
        )?;
    }
    Ok(())
}

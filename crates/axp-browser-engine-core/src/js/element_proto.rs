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
use crate::js::web_std::{element_get_context, element_to_blob, element_to_data_url};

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
        ("remove", element_remove),
        ("click", element_click),
        ("attachShadow", element_attach_shadow),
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
    ];
    for &(name, get, set) in accessors {
        define_stateless_accessor(vm, proto, name, Some(get), set)?;
    }
    Ok(())
}

/// Install interface-specific element members on their owning `HTML*Element.prototype` objects.
pub(crate) fn install_specific_element_proto_members(vm: &mut Vm) -> EcmaResult<()> {
    use crate::js::dom_constructors::html_proto_for_ctor;

    for ctor in [
        "HTMLInputElement",
        "HTMLSelectElement",
        "HTMLTextAreaElement",
        "HTMLButtonElement",
        "HTMLOptionElement",
        "HTMLOutputElement",
        "HTMLProgressElement",
        "HTMLMeterElement",
        "HTMLLIElement",
        "HTMLDataElement",
        "HTMLParamElement",
    ] {
        if let Some(proto) = html_proto_for_ctor(vm, ctor) {
            define_stateless_accessor(
                vm,
                proto,
                "value",
                Some(element_get_value),
                Some(element_set_value),
            )?;
            define_stateless_method(vm, proto, "getValue", element_get_value)?;
            define_stateless_method(vm, proto, "setValue", element_set_value)?;
        }
    }
    for ctor in [
        "HTMLInputElement",
        "HTMLSelectElement",
        "HTMLTextAreaElement",
        "HTMLButtonElement",
        "HTMLOptionElement",
        "HTMLOptGroupElement",
        "HTMLFieldSetElement",
        "HTMLLinkElement",
        "HTMLStyleElement",
    ] {
        if let Some(proto) = html_proto_for_ctor(vm, ctor) {
            define_stateless_accessor(
                vm,
                proto,
                "disabled",
                Some(element_is_disabled),
                Some(element_set_disabled),
            )?;
            define_stateless_method(vm, proto, "isDisabled", element_is_disabled)?;
            define_stateless_method(vm, proto, "setDisabled", element_set_disabled)?;
        }
    }
    install_form_and_svg_proto_members(vm)?;
    if let Some(proto) = html_proto_for_ctor(vm, "HTMLCanvasElement") {
        define_stateless_method(vm, proto, "getContext", element_get_context)?;
        define_stateless_method(vm, proto, "toDataURL", element_to_data_url)?;
        define_stateless_method(vm, proto, "toBlob", element_to_blob)?;
    }
    if let Some(proto) = html_proto_for_ctor(vm, "HTMLSelectElement") {
        define_stateless_accessor(vm, proto, "options", Some(element_get_options), None)?;
        define_stateless_accessor(
            vm,
            proto,
            "selectedIndex",
            Some(element_get_selected_index),
            Some(element_set_selected_index),
        )?;
        define_accessor(
            vm,
            proto,
            "multiple",
            Some(Box::new(|vm, t, _| {
                get_bool_attr(vm, t, "select", "multiple")
            })),
            Some(Box::new(|vm, t, a| {
                set_bool_attr(vm, t, a, "select", "multiple")
            })),
        )?;
    }
    if let Some(proto) = html_proto_for_ctor(vm, "HTMLOptionElement") {
        for name in ["selected", "defaultSelected"] {
            define_accessor(
                vm,
                proto,
                name,
                Some(Box::new(|vm, t, _| {
                    get_bool_attr(vm, t, "option", "selected")
                })),
                Some(Box::new(|vm, t, a| {
                    set_bool_attr(vm, t, a, "option", "selected")
                })),
            )?;
        }
    }
    Ok(())
}

fn install_form_and_svg_proto_members(vm: &mut Vm) -> EcmaResult<()> {
    use crate::js::dom_constructors::html_proto_for_ctor;

    if let Some(proto) = html_proto_for_ctor(vm, "HTMLFormElement") {
        define_stateless_method(vm, proto, "submit", element_submit)?;
        if let Some(sym_key) = crate::js::live_collections::collection_sym_iterator_key(vm)
            && let Some(values_fn) = crate::js::live_collections::collection_array_values(vm)
        {
            vm.define_property(
                proto,
                &sym_key,
                values_fn,
                ecmar::PropertyAttributes::new(true, false, true),
            )?;
        }
    }
    if let Some(proto) = html_proto_for_ctor(vm, "SVGElement") {
        define_stateless_accessor(vm, proto, "className", Some(svg_get_class_name), None)?;
    }
    Ok(())
}

fn svg_get_class_name(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    use crate::js::ecmar_rt::{alloc_object, js_str, js_undef};
    use crate::js::element::{ElementHandle, require_live_handle};
    use crate::js::iframe::with_doc_dom;
    let handle = require_live_handle(vm, this)?;
    let anim = alloc_object(vm)?;
    vm.set_host_data(anim, Box::new(handle))?;
    let get_class = |vm: &mut Vm, obj: JsValue, _args: &[JsValue]| -> EcmaResult<JsValue> {
        let Some(h) = crate::js::ecmar_rt::get_this_data::<ElementHandle>(vm, obj).cloned() else {
            return js_str(vm, "");
        };
        let cls = with_doc_dom(vm, h.doc_id, |state| {
            state
                .dom
                .get_checked(h.slot, h.generation)
                .and_then(|n| n.attr("class"))
                .unwrap_or("")
                .to_owned()
        })?;
        js_str(vm, &cls)
    };
    let set_class = |vm: &mut Vm, obj: JsValue, args: &[JsValue]| -> EcmaResult<JsValue> {
        let Some(h) = crate::js::ecmar_rt::get_this_data::<ElementHandle>(vm, obj).cloned() else {
            return Ok(js_undef());
        };
        let val = crate::js::ecmar_rt::arg_str(vm, args, 0);
        with_doc_dom(vm, h.doc_id, |state| {
            if let Some(n) = state
                .dom
                .get_mut(h.slot)
                .filter(|n| n.generation == h.generation)
            {
                let old_val = n.attr("class").map(str::to_owned);
                n.set_attr("class", val.clone());
                state
                    .dom
                    .note_index_attr_change(h.slot, "class", old_val, Some(val));
                state.dom_mutated = true;
            }
        })?;
        Ok(js_undef())
    };
    define_stateless_accessor(vm, anim, "baseVal", Some(get_class), Some(set_class))?;
    define_stateless_accessor(vm, anim, "animVal", Some(get_class), None)?;
    Ok(JsValue::from_handle(anim))
}

#[derive(Clone, Copy)]
struct FormProxyHandlerRoot(Handle);

fn form_parse_index(prop: &str) -> Option<usize> {
    if prop.is_empty() || !prop.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if prop.len() > 1 && prop.starts_with('0') {
        return None;
    }
    prop.parse::<usize>().ok()
}

fn form_is_symbol(val: JsValue) -> bool {
    val.as_handle()
        .is_some_and(|h| h.kind() == ecmar::HeapKind::Symbol)
}

fn form_symbol_key(vm: &Vm, val: JsValue) -> Option<String> {
    let h = val.as_handle()?;
    let sym = vm.heap.symbol(h)?;
    Some(format!("\u{0001}__sym_{}", sym.id))
}

fn form_proxy_get(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    use crate::js::ecmar_rt::{arg, js_undef};
    use crate::js::element::{ElementHandle, make_element_object};
    use crate::js::focus_forms::collect_listed_form_controls;
    use crate::js::iframe::with_doc_dom;
    use crate::js::live_collections::{
        LiveCollectionKind, LiveCollectionSpec, make_live_collection_proxy,
    };
    let target = arg(args, 0);
    let key_val = arg(args, 1);
    if form_is_symbol(key_val) {
        let Some(sym_key) = form_symbol_key(vm, key_val) else {
            return Ok(js_undef());
        };
        return vm.get_property(target, &sym_key);
    }
    let Some(target_h) = target.as_handle() else {
        return Ok(js_undef());
    };
    let Some(h) = vm.host_data::<ElementHandle>(target_h).cloned() else {
        return Ok(js_undef());
    };
    let prop_cow = crate::js::web_apis::arg_str_cow(vm, args, 1);
    let prop = prop_cow.as_ref();
    if let Some(idx) = form_parse_index(prop) {
        let found = with_doc_dom(vm, h.doc_id, |state| {
            collect_listed_form_controls(&state.dom, h.slot, h.doc_id)
                .into_iter()
                .nth(idx)
                .map(|(ch, _, _)| ch)
        })?;
        return match found {
            Some(ch) => Ok(JsValue::from_handle(make_element_object(ch, vm)?)),
            None => Ok(js_undef()),
        };
    }
    let prop_owned = prop_cow.into_owned();
    let from_target = vm.get_property(target, &prop_owned)?;
    if !from_target.is_undefined() {
        return Ok(from_target);
    }
    if prop_owned.is_empty() {
        return Ok(js_undef());
    }
    let matches = with_doc_dom(vm, h.doc_id, |state| {
        collect_listed_form_controls(&state.dom, h.slot, h.doc_id)
            .into_iter()
            .filter(|(_, name, id)| {
                name.as_deref() == Some(prop_owned.as_str())
                    || id.as_deref() == Some(prop_owned.as_str())
            })
            .map(|(ch, _, _)| ch)
            .collect::<Vec<_>>()
    })?;
    match matches.as_slice() {
        [] => Ok(js_undef()),
        [only] => Ok(JsValue::from_handle(make_element_object(only.clone(), vm)?)),
        _ => {
            let spec = LiveCollectionSpec::new(
                h.doc_id,
                h.slot,
                h.generation,
                LiveCollectionKind::FormNamedControls(prop_owned),
            );
            Ok(JsValue::from_handle(make_live_collection_proxy(vm, spec)?))
        }
    }
}

fn form_proxy_has(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    use crate::js::ecmar_rt::{arg, js_bool};
    use crate::js::element::ElementHandle;
    use crate::js::focus_forms::collect_listed_form_controls;
    use crate::js::iframe::with_doc_dom;
    let target = arg(args, 0);
    let key_val = arg(args, 1);
    let Some(target_h) = target.as_handle() else {
        return Ok(js_bool(false));
    };
    if form_is_symbol(key_val) {
        let Some(sym_key) = form_symbol_key(vm, key_val) else {
            return Ok(js_bool(false));
        };
        let mut cur = Some(target_h);
        for _ in 0..64 {
            let Some(c) = cur else { break };
            if vm
                .heap
                .get_property_descriptor(c, &sym_key, &vm.shapes)
                .is_some()
            {
                return Ok(js_bool(true));
            }
            cur = vm.heap.obj(c).and_then(|o| o.proto());
        }
        return Ok(js_bool(false));
    }
    let Some(h) = vm.host_data::<ElementHandle>(target_h).cloned() else {
        return Ok(js_bool(false));
    };
    let prop = crate::js::ecmar_rt::arg_str(vm, args, 1);
    let mut cur = Some(target_h);
    for _ in 0..64 {
        let Some(c) = cur else { break };
        if vm
            .heap
            .get_property_descriptor(c, &prop, &vm.shapes)
            .is_some()
        {
            return Ok(js_bool(true));
        }
        cur = vm.heap.obj(c).and_then(|o| o.proto());
    }
    let found = with_doc_dom(vm, h.doc_id, |state| {
        let list = collect_listed_form_controls(&state.dom, h.slot, h.doc_id);
        if let Some(idx) = form_parse_index(&prop) {
            idx < list.len()
        } else {
            list.iter().any(|(_, name, id)| {
                name.as_deref() == Some(prop.as_str()) || id.as_deref() == Some(prop.as_str())
            })
        }
    })?;
    Ok(js_bool(found))
}

fn ensure_form_proxy_handler(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<FormProxyHandlerRoot>(vm).copied() {
        return Ok(root.0);
    }
    let handler = crate::js::ecmar_rt::alloc_object(vm)?;
    define_stateless_method(vm, handler, "get", form_proxy_get)?;
    define_stateless_method(vm, handler, "has", form_proxy_has)?;
    pin_internal_gc_root(vm, handler);
    set_vm_data(vm, FormProxyHandlerRoot(handler));
    Ok(handler)
}

/// Wrap an `HTMLFormElement` target object in a `Proxy` providing indexed and named control access.
pub(crate) fn wrap_form_proxy(vm: &mut Vm, target: Handle) -> EcmaResult<Handle> {
    let handler = ensure_form_proxy_handler(vm)?;
    vm.heap
        .alloc(ecmar::heap::HeapObject::Proxy(ecmar::heap::JsProxy {
            target: JsValue::from_handle(target),
            handler: JsValue::from_handle(handler),
            revoked: false,
            callable: false,
            private_bag: None,
        }))
}

/// Replace all children of an element node with a single text node.
///
/// Rejects the document root, stale handles, and non-element targets.
pub(crate) fn set_text_content(
    dom: &mut crate::dom::SlabDom,
    handle: crate::js::element::ElementHandle,
    text: String,
) -> bool {
    set_text_content_detached(dom, handle, text).is_some()
}

pub(crate) fn set_text_content_detached(
    dom: &mut crate::dom::SlabDom,
    handle: crate::js::element::ElementHandle,
    text: String,
) -> Option<(Vec<u32>, Option<usize>)> {
    use crate::dom::NodeKind;
    if handle.slot == dom.document_slot() {
        return None;
    }
    let node = dom.get_checked(handle.slot, handle.generation)?;
    if matches!(
        node.kind,
        NodeKind::Text(_)
            | NodeKind::CDataSection(_)
            | NodeKind::Comment(_)
            | NodeKind::ProcessingInstruction { .. }
    ) {
        return dom.get_mut(handle.slot).and_then(|slot| {
            let old_len = match &mut slot.kind {
                NodeKind::Text(buf)
                | NodeKind::CDataSection(buf)
                | NodeKind::Comment(buf)
                | NodeKind::ProcessingInstruction { data: buf, .. } => {
                    let prev = buf.encode_utf16().count();
                    *buf = text;
                    prev
                }
                _ => return None,
            };
            Some((Vec::new(), Some(old_len)))
        });
    }
    if !matches!(node.kind, NodeKind::Element { ref tag } if tag != "#doctype") {
        return None;
    }
    let detached = dom.clear_children(handle.slot);
    if !text.is_empty() {
        let text_slot = dom.alloc_slot(NodeKind::Text(text), Vec::new());
        dom.append_child(handle.slot, text_slot);
    }
    Some((detached, None))
}

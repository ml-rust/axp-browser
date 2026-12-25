//! Unforgeable generational DOM element handles and shared prototype hierarchy for `ecmar`.

use std::any::Any;

use ecmar::{EcmaResult, Handle, HeapKind, HostData, JsValue, Vm};

use super::element_select::{
    element_get_options, element_get_selected_index, element_set_selected_index, get_bool_attr,
    set_bool_attr,
};
use crate::css::selector_list_matches;
use crate::dom::{NO_NODE, NodeKind, NodeSlot, SlabDom};
use crate::js::backend::JsLimits;
use crate::js::dom_bridge::{
    DomBridgeState, cache_element_wrapper, check_string_limit, get_cached_element_wrapper,
    with_bridge,
};
use crate::js::dom_extras::{attach_extra_element_apis, attach_extra_node_apis, node_normalize};
pub(crate) use crate::js::dom_ranges::element_append_child_impl as element_append_child;
use crate::js::dom_ranges::element_insert_before_impl;
use crate::js::ecmar_rt::{
    alloc_array, alloc_object_with_proto, arg_bool, arg_str, define_accessor,
    define_stateless_accessor, define_stateless_method, get_this_data, get_vm_data, js_bool,
    js_str, pin_internal_gc_root, set_prop, set_vm_data, throw_dom_exception, type_error,
};
use crate::js::events::{
    dispatch_event_on_handle, element_add_event_listener, element_dispatch_event,
    element_get_content_editable, element_is_content_editable, element_remove_event_listener,
    element_set_content_editable,
};
use crate::js::iframe::{
    attach_iframe_accessors, is_iframe_tag, with_doc_dom, with_target_dom, with_target_dom_mut,
};
use crate::js::media_api::{attach_media_element_api, is_media_tag};
use crate::js::observer::{
    element_get_children, element_get_first_element_child, element_get_id, element_get_parent_node,
    element_get_tag_name, element_set_id, element_submit, has_active_attribute_observer,
    has_active_child_list_observer, record_attribute_mutation, record_child_list_mutation,
};
use crate::js::shadow::{element_attach_shadow, element_get_shadow_root};
use crate::js::web_apis::{
    arg_str_cow, element_get_class_list, element_remove_attribute, parse_selector_cached,
};
use crate::js::web_std::element_get_context;

const MAX_PARENT_HOPS: usize = 512;

/// Unforgeable generational reference stored as [`HostData`] on JS element handles.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ElementHandle {
    pub(crate) slot: u32,
    pub(crate) generation: u32,
    pub(crate) doc_id: Option<u32>,
}

impl HostData for ElementHandle {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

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
    for proto in [
        event_target_proto,
        node_proto,
        element_proto,
        html_element_proto,
    ] {
        pin_internal_gc_root(vm, proto);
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
        ("closest", element_closest),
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

/// Construct or reuse a cached JS element wrapper backed by [`ElementHandle`] data.
///
/// Wrappers inherit from the shared `HTMLElement.prototype` chain, avoiding per-instance
/// method/accessor closure allocation.
pub(crate) fn make_element_object(handle: ElementHandle, vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(cached) =
        get_cached_element_wrapper(vm, handle.doc_id, handle.slot, handle.generation)
    {
        return Ok(cached);
    }
    let cache_key = (handle.doc_id, handle.slot, handle.generation);
    let (
        is_shadow,
        is_media,
        is_iframe,
        is_dialog,
        is_anchor,
        is_link_or_base,
        is_text,
        is_comment,
    ) = with_target_dom(vm, handle.doc_id, |dom, _, _| {
        dom.get_checked(handle.slot, handle.generation).map(|n| {
            let t = n.tag();
            (
                matches!(n.kind, NodeKind::ShadowRoot(_)),
                t.is_some_and(is_media_tag),
                t.is_some_and(is_iframe_tag),
                t.is_some_and(|tag| tag.eq_ignore_ascii_case("dialog")),
                t.is_some_and(crate::js::anchor_url::is_anchor_tag),
                t.is_some_and(crate::js::anchor_url::is_link_or_base_tag),
                matches!(n.kind, NodeKind::Text(_)),
                matches!(n.kind, NodeKind::Comment(_)),
            )
        })
    })
    .unwrap_or(None)
    .unwrap_or((false, false, false, false, false, false, false, false));
    if is_shadow {
        return crate::js::shadow::make_shadow_root_object(handle, vm);
    }

    let iface_protos = crate::js::dom_constructors::dom_interface_protos(vm);
    let proto = if is_text {
        iface_protos.and_then(|p| p.text_proto)
    } else if is_comment {
        iface_protos.and_then(|p| p.comment_proto)
    } else if is_dialog {
        iface_protos.and_then(|p| p.dialog_proto)
    } else {
        None
    }
    .or_else(|| dom_prototypes(vm).map(|p| p.html_element_proto))
    .or_else(|| vm.object_proto());
    let obj = alloc_object_with_proto(vm, proto)?;
    vm.set_host_data(obj, Box::new(handle))?;

    if is_iframe {
        attach_iframe_accessors(vm, obj)?;
    }
    if is_media {
        attach_media_element_api(vm, obj)?;
    }
    if is_anchor {
        crate::js::anchor_url::attach_anchor_url_accessors(vm, obj)?;
    } else if is_link_or_base {
        crate::js::anchor_url::attach_href_accessor(vm, obj)?;
    }
    cache_element_wrapper(vm, cache_key.0, cache_key.1, cache_key.2, obj)?;
    Ok(obj)
}

/// Read an [`ElementHandle`] (or `DocumentHandle`) attached to `this` via [`HostData`].
#[must_use]
pub(crate) fn read_element_handle(vm: &Vm, this: JsValue) -> Option<ElementHandle> {
    if let Some(h) = this.as_handle()
        && h.kind() == HeapKind::Object
        && let Some(eh) = vm.host_data::<ElementHandle>(h)
    {
        return Some(eh.clone());
    }
    get_this_data::<ElementHandle>(vm, this)
        .cloned()
        .or_else(|| crate::js::iframe::document_element_handle(vm, this))
}

/// Alias for [`read_element_handle`] for ergonomics across DOM modules.
#[must_use]
pub(crate) fn read_handle_from_value(vm: &Vm, value: JsValue) -> Option<ElementHandle> {
    read_element_handle(vm, value)
}

/// Return a verified live [`ElementHandle`] from `this` or raise a `TypeError`.
pub(crate) fn require_live_handle(vm: &Vm, this: JsValue) -> EcmaResult<ElementHandle> {
    with_live_node(vm, this, |_dom, handle, _node| handle)
}

/// Execute `f` against a verified live [`NodeSlot`] without swapping `state.active_doc`.
pub(crate) fn with_live_node<R>(
    vm: &Vm,
    this: JsValue,
    f: impl FnOnce(&SlabDom, ElementHandle, &NodeSlot) -> R,
) -> EcmaResult<R> {
    let handle =
        read_element_handle(vm, this).ok_or_else(|| type_error("invalid DOM element handle"))?;
    with_target_dom(vm, handle.doc_id, |dom, _, _| {
        let node = dom.get_checked(handle.slot, handle.generation)?;
        Some(f(dom, handle, node))
    })?
    .ok_or_else(|| type_error("stale or removed DOM element handle"))
}

/// Execute `f` mutably against `doc_id`'s [`SlabDom`] without swapping `state.active_doc`.
pub(crate) fn with_live_node_mut<R>(
    vm: &Vm,
    this: JsValue,
    f: impl FnOnce(&mut SlabDom, &mut bool, &JsLimits, bool, ElementHandle) -> R,
) -> EcmaResult<R> {
    let handle =
        read_element_handle(vm, this).ok_or_else(|| type_error("invalid DOM element handle"))?;
    with_target_dom_mut(vm, handle.doc_id, |dom, mutated, limits, has_frames| {
        dom.get_checked(handle.slot, handle.generation)?;
        Some(f(dom, mutated, limits, has_frames, handle))
    })?
    .ok_or_else(|| type_error("stale or removed DOM element handle"))
}

/// Execute `f` against a verified live [`NodeSlot`] in a single DOM borrow.
pub(crate) fn with_live_handle<R>(
    vm: &Vm,
    this: JsValue,
    f: impl FnOnce(&DomBridgeState, ElementHandle, &NodeSlot) -> R,
) -> EcmaResult<R> {
    let handle =
        read_element_handle(vm, this).ok_or_else(|| type_error("invalid DOM element handle"))?;
    with_doc_dom(vm, handle.doc_id, |state| {
        let node = state.dom.get_checked(handle.slot, handle.generation)?;
        Some(f(state, handle, node))
    })?
    .ok_or_else(|| type_error("stale or removed DOM element handle"))
}

/// Execute `f` with mutable [`DomBridgeState`] access after verifying `this` is live.
pub(crate) fn with_live_handle_mut<R>(
    vm: &Vm,
    this: JsValue,
    f: impl FnOnce(&mut DomBridgeState, ElementHandle) -> R,
) -> EcmaResult<R> {
    let handle =
        read_element_handle(vm, this).ok_or_else(|| type_error("invalid DOM element handle"))?;
    with_doc_dom(vm, handle.doc_id, |state| {
        state.dom.get_checked(handle.slot, handle.generation)?;
        Some(f(state, handle))
    })?
    .ok_or_else(|| type_error("stale or removed DOM element handle"))
}

pub(crate) use crate::js::observer_proto::reclaim_unwrapped_subtrees;

/// Replace all children of an element node with a single text node.
///
/// Rejects the document root, stale handles, and non-element targets.
pub(crate) fn set_text_content(dom: &mut SlabDom, handle: ElementHandle, text: String) -> bool {
    set_text_content_detached(dom, handle, text).is_some()
}

fn set_text_content_detached(
    dom: &mut SlabDom,
    handle: ElementHandle,
    text: String,
) -> Option<Vec<u32>> {
    if handle.slot == dom.document_slot() {
        return None;
    }
    let node = dom.get_checked(handle.slot, handle.generation)?;
    if matches!(node.kind, NodeKind::Text(_)) {
        return dom.get_mut(handle.slot).map(|slot| {
            slot.kind = NodeKind::Text(text);
            Vec::new()
        });
    }
    if !matches!(node.kind, NodeKind::Element { .. }) {
        return None;
    }
    let detached = dom.clear_children(handle.slot);
    if !text.is_empty() {
        let text_slot = dom.alloc_slot(NodeKind::Text(text), Vec::new());
        dom.append_child(handle.slot, text_slot);
    }
    Some(detached)
}

pub(crate) fn is_ancestor_or_too_deep(dom: &SlabDom, candidate: u32, node: u32) -> bool {
    let mut current = node;
    let mut hops = 0usize;
    while current != NO_NODE && hops < MAX_PARENT_HOPS {
        if current == candidate {
            return true;
        }
        let Some(slot) = dom.get(current) else {
            return false;
        };
        current = slot.parent;
        hops = hops.saturating_add(1);
    }
    current != NO_NODE
}

/// Collect `(slot, generation)` for `root` and all descendants (including shadow roots).
pub(crate) fn collect_subtree_handles(dom: &SlabDom, root: u32) -> Vec<(u32, u32)> {
    let mut nodes = Vec::new();
    let mut stack = vec![root];
    while let Some(idx) = stack.pop() {
        let Some(slot) = dom.get(idx) else { continue };
        nodes.push((slot.slot_index, slot.generation));
        stack.extend(slot.shadow_root);
        stack.extend(slot.children.iter().copied());
    }
    nodes
}

fn element_get_attribute_names(vm: &mut Vm, this: JsValue, _: &[JsValue]) -> EcmaResult<JsValue> {
    let names = with_live_node(vm, this, |_, _, n| {
        n.attrs.iter().map(|(k, _)| k.clone()).collect::<Vec<_>>()
    })?;
    let vals = names
        .iter()
        .map(|name| js_str(vm, name))
        .collect::<EcmaResult<Vec<_>>>()?;
    Ok(JsValue::from_handle(alloc_array(vm, vals)?))
}

fn element_has_attributes(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(h) = read_element_handle(vm, this) else {
        return Ok(js_bool(false));
    };
    let has = with_target_dom(vm, h.doc_id, |dom, _, _| {
        dom.get_checked(h.slot, h.generation)
            .is_some_and(|n| !n.attrs.is_empty())
    })?;
    Ok(js_bool(has))
}

fn element_get_attribute(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let name = arg_str_cow(vm, args, 0);
    with_live_node(vm, this, |_, _, n| n.attr(&name).map(str::to_owned))?
        .map_or_else(|| Ok(JsValue::null()), |v| js_str(vm, &v))
}

fn element_set_attribute(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let changed = {
        let (name, value) = (arg_str_cow(vm, args, 0), arg_str_cow(vm, args, 1));
        let h = with_live_node_mut(vm, this, |dom, mutated, limits, _, handle| {
            check_string_limit(&name, limits.max_string_bytes, "attribute name")?;
            check_string_limit(&value, limits.max_string_bytes, "attribute value")?;
            if dom
                .get(handle.slot)
                .is_none_or(|n| n.attr(&name) == Some(value.as_ref()))
            {
                return EcmaResult::Ok(None);
            }
            let Some(node) = dom.get_mut(handle.slot) else {
                return EcmaResult::Ok(None);
            };
            let old_val = node.attr(&name).map(str::to_owned);
            let new_val = value.into_owned();
            node.set_attr(&name, new_val.clone());
            *mutated = true;
            EcmaResult::Ok(Some((handle, old_val, new_val)))
        })??;
        h.map(|(h, old_val, new_val)| (h, name.into_owned(), old_val, new_val))
    };
    if let Some((handle, attr_name, old_val, new_val)) = changed {
        if has_active_attribute_observer(vm) {
            record_attribute_mutation(vm, handle.clone(), &attr_name);
        }
        crate::js::dom_constructors::notify_custom_element_attribute_changed(
            vm,
            &handle,
            &attr_name,
            old_val.as_deref(),
            Some(&new_val),
        )?;
    }
    Ok(JsValue::undefined())
}

pub(super) fn set_presence_attr(node: &mut NodeSlot, attr: &str, on: bool) -> bool {
    if on && node.attr(attr).is_none() {
        node.set_attr(attr, String::new());
        true
    } else if !on {
        node.remove_attr(attr)
    } else {
        false
    }
}

fn element_toggle_attribute(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let name = arg_str(vm, args, 0);
    let force = args
        .get(1)
        .filter(|v| !v.is_undefined())
        .map(|v| vm.is_truthy(*v));
    let (present, changed) = with_live_node_mut(vm, this, |dom, mutated, limits, _, handle| {
        check_string_limit(&name, limits.max_string_bytes, "attribute name")?;
        let Some(present) = dom.get(handle.slot).map(|n| n.attr(&name).is_some()) else {
            return EcmaResult::Ok((false, None));
        };
        let add = force.unwrap_or(!present);
        if add == present {
            return EcmaResult::Ok((add, None));
        }
        let Some(node) = dom.get_mut(handle.slot) else {
            return EcmaResult::Ok((false, None));
        };
        let did = set_presence_attr(node, &name, add);
        *mutated |= did;
        EcmaResult::Ok((add, did.then_some(handle)))
    })??;
    if let Some(h) = changed.filter(|_| has_active_attribute_observer(vm)) {
        record_attribute_mutation(vm, h, &name);
    }
    Ok(js_bool(present))
}

fn element_get_text(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let text = with_live_node(vm, this, |dom, h, _| dom.text_content(h.slot))?;
    js_str(vm, &text)
}

fn element_get_inner_text(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let text = with_live_node(vm, this, |dom, h, _| dom.inner_text(h.slot))?;
    js_str(vm, &text)
}

fn element_set_inner_text(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let text = arg_str(vm, args, 0);
    let (handle, has_frames) =
        with_live_node_mut(vm, this, |_, _, limits, has_frames, handle| {
            check_string_limit(&text, limits.max_string_bytes, "innerText")?;
            EcmaResult::Ok((handle, has_frames))
        })??;
    if has_frames {
        crate::js::iframe_globals::cleanup_iframes_in_children(vm, handle.doc_id, handle.slot);
    }
    let doc_id = handle.doc_id;
    with_target_dom_mut(vm, doc_id, |dom, mutated, _, _| {
        if text.contains('\n') || text.contains('\r') {
            let detached = dom.clear_children(handle.slot);
            reclaim_unwrapped_subtrees(vm, dom, doc_id, &detached);
            let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
            let mut parts = normalized.split('\n').peekable();
            while let Some(part) = parts.next() {
                if !part.is_empty() {
                    let txt = dom.alloc_slot(NodeKind::Text(part.to_owned()), Vec::new());
                    dom.append_child(handle.slot, txt);
                }
                if parts.peek().is_some() {
                    let br = dom.alloc_slot(
                        NodeKind::Element {
                            tag: "br".to_owned(),
                        },
                        Vec::new(),
                    );
                    dom.append_child(handle.slot, br);
                }
            }
            *mutated = true;
        } else if let Some(detached) = set_text_content_detached(dom, handle, text) {
            reclaim_unwrapped_subtrees(vm, dom, doc_id, &detached);
            *mutated = true;
        }
    })?;
    Ok(JsValue::undefined())
}

fn element_set_text(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let text = arg_str(vm, args, 0);
    let (handle, has_frames) =
        with_live_node_mut(vm, this, |_, _, limits, has_frames, handle| {
            check_string_limit(&text, limits.max_string_bytes, "textContent")?;
            EcmaResult::Ok((handle, has_frames))
        })??;
    if has_frames {
        crate::js::iframe_globals::cleanup_iframes_in_children(vm, handle.doc_id, handle.slot);
    }
    let doc_id = handle.doc_id;
    with_target_dom_mut(vm, doc_id, |dom, mutated, _, _| {
        if let Some(detached) = set_text_content_detached(dom, handle, text) {
            reclaim_unwrapped_subtrees(vm, dom, doc_id, &detached);
            *mutated = true;
        }
    })?;
    Ok(JsValue::undefined())
}

fn element_get_value(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let val = with_live_node(vm, this, |_, _, n| {
        n.value
            .as_deref()
            .or_else(|| n.attr("value"))
            .unwrap_or_default()
            .to_owned()
    })?;
    js_str(vm, &val)
}

fn element_set_value(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let value = arg_str(vm, args, 0);
    with_live_node_mut(vm, this, |dom, mutated, limits, _, handle| {
        check_string_limit(&value, limits.max_string_bytes, "value")?;
        if dom.set_value(handle.slot, value) {
            *mutated = true;
        }
        EcmaResult::Ok(())
    })??;
    Ok(JsValue::undefined())
}

fn element_is_disabled(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_bool(with_live_node(vm, this, |_, _, n| n.disabled)?))
}

fn element_set_disabled(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let disabled = arg_bool(vm, args, 0);
    with_live_node_mut(vm, this, |dom, mutated, _, _, handle| {
        if dom.get(handle.slot).is_some_and(|n| n.disabled != disabled)
            && let Some(node) = dom.get_mut(handle.slot)
        {
            node.disabled = disabled;
            *mutated = true;
        }
    })?;
    Ok(JsValue::undefined())
}

pub(crate) fn element_remove(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let outcome = with_live_node_mut(vm, this, |dom, mutated, _, has_frames, handle| {
        if handle.slot == dom.document_slot() {
            return Err("cannot remove document node");
        }
        let parent_handle = dom
            .get_checked(handle.slot, handle.generation)
            .filter(|n| n.parent != NO_NODE)
            .and_then(|n| dom.get(n.parent))
            .map(|p| ElementHandle {
                slot: p.slot_index,
                generation: p.generation,
                doc_id: handle.doc_id,
            });
        if parent_handle.is_some() {
            dom.detach(handle.slot);
            *mutated = true;
        }
        Ok((handle, parent_handle, has_frames))
    })?;
    let (handle, parent_handle, has_child_frames) =
        outcome.map_err(|msg| throw_dom_exception(vm, "HierarchyRequestError", msg))?;
    if let Some(parent) = parent_handle {
        if has_child_frames {
            crate::js::iframe_globals::cleanup_iframes_in_subtree(
                vm,
                handle.doc_id,
                &[handle.slot],
            );
        }
        if has_active_child_list_observer(vm) {
            record_child_list_mutation(vm, parent, Vec::new(), vec![handle]);
        }
    }
    Ok(JsValue::undefined())
}

fn element_click(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (handle, onclick_src) = with_live_node(vm, this, |_, handle, node| {
        let src = node
            .attr("onclick")
            .map(str::to_owned)
            .filter(|s| !s.trim().is_empty());
        (handle, src)
    })?;
    if let Some(src) = onclick_src {
        let _ = vm.eval_source(&src)?;
    }
    dispatch_event_on_handle(handle, "click", vm)
}

fn parse_element_selector(vm: &mut Vm, args: &[JsValue]) -> EcmaResult<crate::css::SelectorList> {
    let selector = arg_str(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&selector, max_bytes, "selector")?;
    parse_selector_cached(&selector)
        .map_err(|()| throw_dom_exception(vm, "SyntaxError", "invalid selector"))
}

fn element_matches(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let list = parse_element_selector(vm, args)?;
    Ok(js_bool(with_live_node(vm, this, |dom, h, _| {
        selector_list_matches(dom, h.slot, &list)
    })?))
}

fn element_closest(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let list = parse_element_selector(vm, args)?;
    let found = with_live_node(vm, this, |dom, handle, _node| {
        let (mut cur, mut hops) = (handle.slot, 0usize);
        while cur != NO_NODE && hops < MAX_PARENT_HOPS {
            let node = dom.get(cur)?;
            if !matches!(node.kind, NodeKind::Element { .. }) {
                return None;
            }
            if selector_list_matches(dom, cur, &list) {
                return Some(ElementHandle {
                    slot: node.slot_index,
                    generation: node.generation,
                    doc_id: handle.doc_id,
                });
            }
            cur = node.parent;
            hops = hops.saturating_add(1);
        }
        None
    })?;
    found.map_or_else(
        || Ok(JsValue::null()),
        |h| Ok(JsValue::from_handle(make_element_object(h, vm)?)),
    )
}

pub(super) fn has_tag(node: &NodeSlot, tag: &str) -> bool {
    node.tag().is_some_and(|t| t.eq_ignore_ascii_case(tag))
}

pub(super) fn collect_select_options(
    dom: &SlabDom,
    root: u32,
    doc_id: Option<u32>,
) -> Vec<ElementHandle> {
    let mut out = Vec::new();
    let Some(start) = dom.get(root) else {
        return out;
    };
    let mut stack: Vec<u32> = start.children.iter().rev().copied().collect();
    while let Some(idx) = stack.pop() {
        let Some(node) = dom.get(idx) else { continue };
        if has_tag(node, "option") {
            out.push(ElementHandle {
                slot: node.slot_index,
                generation: node.generation,
                doc_id,
            });
        }
        stack.extend(node.children.iter().rev().copied());
    }
    out
}

//! Unforgeable generational DOM element handles and shared prototype hierarchy for `ecmar`.

use std::any::Any;

use ecmar::{EcmaResult, Handle, HeapKind, HostData, JsValue, Vm};

pub(crate) use super::element_proto::{
    STANDARD_EVENT_HANDLER_PROPS, dom_prototypes, install_dom_prototypes,
    install_specific_element_proto_members,
};
use crate::dom::{NO_NODE, NodeKind, NodeSlot, SlabDom};
use crate::js::backend::JsLimits;
use crate::js::dom_bridge::{
    DomBridgeState, cache_detached_element_wrapper, cache_element_wrapper, check_string_limit,
    get_cached_element_wrapper, is_node_connected,
};
pub(crate) use crate::js::dom_ranges::element_append_child_impl as element_append_child;
use crate::js::ecmar_rt::{
    alloc_array, alloc_object_with_proto, arg_bool, arg_str, get_this_data, js_bool, js_str,
    throw_dom_exception, type_error,
};
use crate::js::iframe::{with_doc_dom, with_target_dom, with_target_dom_mut};
use crate::js::observer::{
    has_active_attribute_observer, has_active_child_list_observer, record_attribute_mutation,
    record_child_list_mutation,
};
use crate::js::web_apis::arg_str_cow;

pub(super) const MAX_PARENT_HOPS: usize = 512;

pub(crate) use crate::js::ecmar_tree_group_store::ElementWrapperData;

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

#[derive(Clone, Copy)]
enum NodeProtoKind {
    Shadow,
    DocType,
    Fragment,
    CData,
    Text,
    ProcessingInstruction,
    Comment,
    Html(crate::js::dom_constructors::HtmlProtoId),
    Svg(crate::js::dom_constructors::SvgProtoId),
    Element,
    DefaultHtml,
}

/// Fast-path wrapper builder for newly created disconnected HTML elements.
///
/// Skips wrapper cache lookup and second DOM borrow because the node was just allocated.
pub(crate) fn wrap_new_html_element(
    handle: ElementHandle,
    tag: &str,
    vm: &mut Vm,
) -> EcmaResult<Handle> {
    let cache_key = (handle.doc_id, handle.slot, handle.generation);
    let proto = crate::js::dom_constructors::html_proto_for_tag(vm, tag)
        .or_else(|| dom_prototypes(vm).map(|p| p.html_element_proto))
        .or_else(|| vm.object_proto());
    let obj = alloc_object_with_proto(vm, proto)?;
    let is_form = tag.eq_ignore_ascii_case("form");
    if is_form {
        super::form_proxy::attach_form_host_collection(vm, obj, handle.clone())?;
    }
    vm.set_host_data(obj, Box::new(ElementWrapperData::new(handle)))?;
    let wrapped = if tag.eq_ignore_ascii_case("select") {
        super::select_proxy::wrap_select_proxy(vm, obj)?
    } else {
        obj
    };
    cache_detached_element_wrapper(vm, cache_key.0, cache_key.1, cache_key.2, wrapped)?;
    Ok(wrapped)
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
    let (kind, connected) = with_doc_dom(vm, handle.doc_id, |state| {
        let Some(n) = state.dom.get_checked(handle.slot, handle.generation) else {
            return (NodeProtoKind::DefaultHtml, true);
        };
        let connected = is_node_connected(&state.dom, handle.slot);
        let kind = match &n.kind {
            NodeKind::ShadowRoot(_) => NodeProtoKind::Shadow,
            NodeKind::Text(_) => NodeProtoKind::Text,
            NodeKind::CDataSection(_) => NodeProtoKind::CData,
            NodeKind::ProcessingInstruction { .. } => NodeProtoKind::ProcessingInstruction,
            NodeKind::Comment(_) => NodeProtoKind::Comment,
            NodeKind::Element { tag } if tag == "#doctype" => NodeProtoKind::DocType,
            NodeKind::Element { tag } if tag == "#fragment" => NodeProtoKind::Fragment,
            NodeKind::Element { tag } => {
                match crate::js::dom_extras::inferred_element_ns_kind(
                    &state.dom,
                    &state.element_namespaces,
                    handle.doc_id,
                    handle.slot,
                ) {
                    crate::js::dom_extras::ElementNsKind::Html => {
                        NodeProtoKind::Html(crate::js::dom_constructors::html_proto_id_for_tag(tag))
                    }
                    crate::js::dom_extras::ElementNsKind::Svg => {
                        NodeProtoKind::Svg(crate::js::dom_constructors::svg_proto_id_for_tag(tag))
                    }
                    crate::js::dom_extras::ElementNsKind::Other => NodeProtoKind::Element,
                }
            }
            _ => NodeProtoKind::DefaultHtml,
        };
        (kind, connected)
    })
    .unwrap_or((NodeProtoKind::DefaultHtml, true));
    if matches!(kind, NodeProtoKind::Shadow) {
        return crate::js::shadow::make_shadow_root_object(handle, vm);
    }

    let iface_protos = crate::js::dom_constructors::dom_interface_protos(vm);
    let proto = match kind {
        NodeProtoKind::Shadow => None,
        NodeProtoKind::DocType => iface_protos.and_then(|p| p.doc_type_proto),
        NodeProtoKind::Fragment => iface_protos.and_then(|p| p.doc_fragment_proto),
        NodeProtoKind::CData => iface_protos.and_then(|p| p.cdata_section_proto.or(p.text_proto)),
        NodeProtoKind::Text => iface_protos.and_then(|p| p.text_proto),
        NodeProtoKind::ProcessingInstruction => {
            iface_protos.and_then(|p| p.processing_instruction_proto)
        }
        NodeProtoKind::Comment => iface_protos.and_then(|p| p.comment_proto),
        NodeProtoKind::Html(id) => crate::js::dom_constructors::html_proto_for_id(vm, id),
        NodeProtoKind::Svg(id) => crate::js::dom_constructors::svg_proto_for_id(vm, id)
            .or_else(|| crate::js::dom_constructors::html_proto_for_ctor(vm, "SVGElement")),
        NodeProtoKind::Element => dom_prototypes(vm).map(|p| p.element_proto),
        NodeProtoKind::DefaultHtml => None,
    }
    .or_else(|| dom_prototypes(vm).map(|p| p.html_element_proto))
    .or_else(|| vm.object_proto());
    let obj = alloc_object_with_proto(vm, proto)?;
    if matches!(
        kind,
        NodeProtoKind::Html(crate::js::dom_constructors::HtmlProtoId::Form)
    ) {
        super::form_proxy::attach_form_host_collection(vm, obj, handle.clone())?;
    }
    vm.set_host_data(obj, Box::new(ElementWrapperData::new(handle)))?;
    let wrapped = match kind {
        NodeProtoKind::Html(crate::js::dom_constructors::HtmlProtoId::Select) => {
            super::select_proxy::wrap_select_proxy(vm, obj)?
        }
        _ => obj,
    };

    if connected {
        cache_element_wrapper(vm, cache_key.0, cache_key.1, cache_key.2, wrapped)?;
    } else {
        cache_detached_element_wrapper(vm, cache_key.0, cache_key.1, cache_key.2, wrapped)?;
        crate::js::ecmar_rt::register_detached_tree_member(vm, cache_key.0, cache_key.1, wrapped);
    }
    Ok(wrapped)
}

/// Unwrap nested non-revoked `Proxy` handles to reach the backing target object.
#[must_use]
pub(crate) fn unwrap_proxy_target(vm: &Vm, mut obj: Handle) -> Handle {
    for _ in 0..8 {
        if let Some(p) = vm.heap.proxy(obj)
            && !p.revoked
            && let Some(next) = p.target.as_handle()
        {
            obj = next;
        } else {
            break;
        }
    }
    obj
}

/// Read an [`ElementHandle`] (or `DocumentHandle`) attached to `this` via [`HostData`].
#[must_use]
pub(crate) fn read_element_handle(vm: &Vm, this: JsValue) -> Option<ElementHandle> {
    if let Some(h) = this.as_handle()
        && h.kind() == HeapKind::Object
    {
        if let Some(d) = vm.host_data::<ElementWrapperData>(h) {
            return Some(d.handle.clone());
        }
        if let Some(eh) = vm.host_data::<ElementHandle>(h) {
            return Some(eh.clone());
        }
    }
    get_this_data::<ElementWrapperData>(vm, this)
        .map(|d| d.handle.clone())
        .or_else(|| get_this_data::<ElementHandle>(vm, this).cloned())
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

pub(crate) use crate::js::element_proto::{set_text_content, set_text_content_detached};
pub(crate) use crate::js::observer_proto::reclaim_unwrapped_subtrees;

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

pub(super) fn element_get_attribute_names(
    vm: &mut Vm,
    this: JsValue,
    _: &[JsValue],
) -> EcmaResult<JsValue> {
    let names = with_live_node(vm, this, |_, _, n| {
        n.attrs.iter().map(|(k, _)| k.clone()).collect::<Vec<_>>()
    })?;
    let vals = names
        .iter()
        .map(|name| js_str(vm, name))
        .collect::<EcmaResult<Vec<_>>>()?;
    Ok(JsValue::from_handle(alloc_array(vm, vals)?))
}

pub(super) fn element_has_attributes(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let Some(h) = read_element_handle(vm, this) else {
        return Ok(js_bool(false));
    };
    let has = with_target_dom(vm, h.doc_id, |dom, _, _| {
        dom.get_checked(h.slot, h.generation)
            .is_some_and(|n| !n.attrs.is_empty())
    })?;
    Ok(js_bool(has))
}

pub(super) fn element_get_attribute(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let name = arg_str_cow(vm, args, 0);
    with_live_node(vm, this, |_, _, n| n.attr(&name).map(str::to_owned))?
        .map_or_else(|| Ok(JsValue::null()), |v| js_str(vm, &v))
}

pub(super) fn element_set_attribute(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let name = crate::js::ecmar_rt::to_dom_string(vm, crate::js::ecmar_rt::arg(args, 0))?;
    let value = crate::js::ecmar_rt::to_dom_string(vm, crate::js::ecmar_rt::arg(args, 1))?;
    let changed = {
        let h = with_live_node_mut(vm, this, |dom, mutated, limits, _, handle| {
            check_string_limit(&name, limits.max_string_bytes, "attribute name")?;
            check_string_limit(&value, limits.max_string_bytes, "attribute value")?;
            if dom
                .get(handle.slot)
                .is_none_or(|n| n.attr(&name) == Some(value.as_str()))
            {
                return EcmaResult::Ok(None);
            }
            let Some(node) = dom.get_mut(handle.slot) else {
                return EcmaResult::Ok(None);
            };
            let old_val = node.attr(&name).map(str::to_owned);
            node.set_attr(&name, value.clone());
            dom.note_index_attr_change(handle.slot, &name, old_val.clone(), Some(value.clone()));
            *mutated = true;
            EcmaResult::Ok(Some((handle, old_val, value.clone())))
        })??;
        h.map(|(h, old_val, new_val)| (h, name, old_val, new_val))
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

pub(crate) fn set_presence_attr(node: &mut NodeSlot, attr: &str, on: bool) -> bool {
    if on && node.attr(attr).is_none() {
        node.set_attr(attr, String::new());
        true
    } else if !on {
        node.remove_attr(attr)
    } else {
        false
    }
}

pub(super) fn element_toggle_attribute(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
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

pub(super) fn element_get_text(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let text = with_live_node(vm, this, |dom, h, n| match &n.kind {
        NodeKind::Document => None,
        NodeKind::Element { tag } if tag == "#doctype" => None,
        _ => Some(dom.text_content(h.slot)),
    })?;
    match text {
        Some(t) => js_str(vm, &t),
        None => Ok(JsValue::null()),
    }
}

pub(super) fn element_get_inner_text(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let text = with_live_node(vm, this, |dom, h, _| dom.inner_text(h.slot))?;
    js_str(vm, &text)
}

pub(super) fn element_set_inner_text(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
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
    let mut detached_for_gc: Vec<u32> = Vec::new();
    let mut parent_connected = false;
    with_target_dom_mut(vm, doc_id, |dom, mutated, _, _| {
        parent_connected = crate::js::dom_bridge::is_node_connected(dom, handle.slot);
        if text.contains('\n') || text.contains('\r') {
            if let Some(children) = dom.get(handle.slot).map(|n| n.children.clone()) {
                crate::js::focus_forms::notify_ranges_remove_children(
                    vm,
                    dom,
                    doc_id,
                    handle.slot,
                    &children,
                );
            }
            let detached = dom.clear_children(handle.slot);
            reclaim_unwrapped_subtrees(vm, dom, doc_id, &detached);
            detached_for_gc = detached;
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
        } else {
            if let Some(children) = dom
                .get_checked(handle.slot, handle.generation)
                .filter(|n| matches!(&n.kind, NodeKind::Element { tag } if tag != "#doctype"))
                .map(|n| n.children.clone())
            {
                crate::js::focus_forms::notify_ranges_remove_children(
                    vm,
                    dom,
                    doc_id,
                    handle.slot,
                    &children,
                );
            }
            if let Some((detached, _)) = set_text_content_detached(dom, handle.clone(), text) {
                reclaim_unwrapped_subtrees(vm, dom, doc_id, &detached);
                detached_for_gc = detached;
                *mutated = true;
            }
        }
    })?;
    if !detached_for_gc.is_empty() {
        crate::js::ecmar_rt::detach_subtrees_tree_group(
            vm,
            doc_id,
            handle.slot,
            parent_connected,
            &detached_for_gc,
        );
    }
    Ok(JsValue::undefined())
}

pub(super) fn element_set_text(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let text = arg_str(vm, args, 0);
    let new_len = text.encode_utf16().count();
    let (handle, has_frames) =
        with_live_node_mut(vm, this, |_, _, limits, has_frames, handle| {
            check_string_limit(&text, limits.max_string_bytes, "textContent")?;
            EcmaResult::Ok((handle, has_frames))
        })??;
    if has_frames {
        crate::js::iframe_globals::cleanup_iframes_in_children(vm, handle.doc_id, handle.slot);
    }
    let doc_id = handle.doc_id;
    let mut detached_for_gc: Vec<u32> = Vec::new();
    let mut parent_connected = false;
    let char_data_old_len = with_target_dom_mut(vm, doc_id, |dom, mutated, _, _| {
        parent_connected = crate::js::dom_bridge::is_node_connected(dom, handle.slot);
        if let Some(children) = dom
            .get_checked(handle.slot, handle.generation)
            .filter(|n| matches!(&n.kind, NodeKind::Element { tag } if tag != "#doctype"))
            .map(|n| n.children.clone())
        {
            crate::js::focus_forms::notify_ranges_remove_children(
                vm,
                dom,
                doc_id,
                handle.slot,
                &children,
            );
        }
        if let Some((detached, old_len)) = set_text_content_detached(dom, handle.clone(), text) {
            reclaim_unwrapped_subtrees(vm, dom, doc_id, &detached);
            detached_for_gc = detached;
            *mutated = true;
            return old_len;
        }
        None
    })?;
    if !detached_for_gc.is_empty() {
        crate::js::ecmar_rt::detach_subtrees_tree_group(
            vm,
            doc_id,
            handle.slot,
            parent_connected,
            &detached_for_gc,
        );
    }
    if let Some(old_len) = char_data_old_len {
        crate::js::focus_forms::notify_ranges_replace_data(
            vm,
            doc_id,
            handle.slot,
            0,
            old_len,
            new_len,
        );
    }
    Ok(JsValue::undefined())
}

use super::element_select::{is_disabled_element, is_value_element, is_value_tag};

pub(super) fn element_get_value(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let val = with_live_node(vm, this, |dom, h, n| {
        let tag = n.tag()?;
        let raw = || {
            n.value
                .as_deref()
                .or_else(|| n.attr("value"))
                .unwrap_or_default()
                .to_owned()
        };
        if tag == "input" || tag.eq_ignore_ascii_case("input") {
            return Some(raw());
        }
        if tag.eq_ignore_ascii_case("option") {
            return Some(crate::js::element_select::option_value_string(
                dom, h.slot, n,
            ));
        }
        if tag.eq_ignore_ascii_case("select") {
            let chosen = crate::js::select_proxy::resolve_select_selected_option(vm, dom, &h);
            let out = chosen
                .and_then(|oh| {
                    let n = dom.get_checked(oh.slot, oh.generation)?;
                    Some(crate::js::element_select::option_value_string(
                        dom, oh.slot, n,
                    ))
                })
                .unwrap_or_default();
            return Some(out);
        }
        is_value_tag(tag).then(raw)
    })?
    .ok_or_else(|| type_error("Illegal invocation"))?;
    js_str(vm, &val)
}

pub(super) fn element_set_value(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let value = arg_str(vm, args, 0);
    let (ok, select_update) = with_live_node_mut(vm, this, |dom, mutated, limits, _, handle| {
        check_string_limit(&value, limits.max_string_bytes, "value")?;
        let Some(node) = dom.get_checked(handle.slot, handle.generation) else {
            return EcmaResult::Ok((false, None));
        };
        if !is_value_element(node) {
            return EcmaResult::Ok((false, None));
        }
        if has_tag(node, "select") {
            if super::element_select::set_select_value(dom, handle.slot, &value) {
                *mutated = true;
            }
            let matched = collect_select_options(dom, handle.slot, handle.doc_id)
                .into_iter()
                .find(|oh| {
                    dom.get_checked(oh.slot, oh.generation)
                        .is_some_and(|n| n.attr("selected").is_some())
                });
            return EcmaResult::Ok((true, Some((handle, matched))));
        }
        if dom.set_value(handle.slot, value) {
            *mutated = true;
        }
        EcmaResult::Ok((true, None))
    })??;
    if let Some((sel_h, matched_opt)) = select_update {
        crate::js::select_proxy::set_select_selected_option(vm, &sel_h, matched_opt);
    }
    if !ok {
        return Err(type_error("Illegal invocation"));
    }
    Ok(JsValue::undefined())
}

pub(super) fn element_is_disabled(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let val = with_live_node(vm, this, |_, _, n| {
        if !is_disabled_element(n) {
            return None;
        }
        Some(n.disabled || n.attr("disabled").is_some())
    })?
    .ok_or_else(|| type_error("Illegal invocation"))?;
    Ok(js_bool(val))
}

pub(super) fn element_set_disabled(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let disabled = arg_bool(vm, args, 0);
    let ok = with_live_node_mut(vm, this, |dom, mutated, _, _, handle| {
        if let Some(node) = dom.get_mut(handle.slot)
            && node.generation == handle.generation
        {
            if !is_disabled_element(node) {
                return false;
            }
            let attr_changed = set_presence_attr(node, "disabled", disabled);
            if node.disabled != disabled || attr_changed {
                node.disabled = disabled;
                *mutated = true;
            }
            return true;
        }
        false
    })?;
    if !ok {
        return Err(type_error("Illegal invocation"));
    }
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
        let parent_connected = parent_handle
            .as_ref()
            .is_some_and(|p| crate::js::dom_bridge::is_node_connected(dom, p.slot));
        if parent_handle.is_some() {
            crate::js::focus_forms::notify_ranges_remove_from_current_parent(
                vm,
                dom,
                handle.doc_id,
                handle.slot,
            );
            dom.detach(handle.slot);
            *mutated = true;
        }
        Ok((handle, parent_handle, parent_connected, has_frames))
    })?;
    let (handle, parent_handle, parent_connected, has_child_frames) =
        outcome.map_err(|msg| throw_dom_exception(vm, "HierarchyRequestError", msg))?;
    if let Some(parent) = parent_handle {
        if has_child_frames {
            crate::js::iframe_globals::cleanup_iframes_in_subtree(
                vm,
                handle.doc_id,
                &[handle.slot],
            );
        }
        crate::js::ecmar_rt::detach_subtree_tree_group(
            vm,
            handle.doc_id,
            parent.slot,
            parent_connected,
            handle.slot,
        );
        if has_active_child_list_observer(vm) {
            record_child_list_mutation(vm, parent, Vec::new(), vec![handle]);
        }
    }
    Ok(JsValue::undefined())
}

pub(super) use super::element_match::{
    collect_select_options, element_click, element_closest, element_matches, has_tag,
};

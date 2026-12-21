//! Unforgeable generational DOM element handles and shared prototype hierarchy for `ecmar`.

use std::any::Any;

use ecmar::{EcmaResult, Handle, HeapKind, HostData, JsValue, Vm};

use crate::css::selector_list_matches;
use crate::dom::{NO_NODE, NodeKind, NodeSlot, SlabDom};
use crate::js::dom_bridge::{
    DomBridgeState, cache_element_wrapper, check_string_limit, get_cached_element_wrapper,
    with_bridge,
};
use crate::js::dom_extras::attach_extra_element_apis;
pub(crate) use crate::js::dom_ranges::element_append_child_impl as element_append_child;
use crate::js::dom_ranges::element_insert_before_impl;
use crate::js::ecmar_rt::{
    alloc_array, alloc_object_with_proto, arg_bool, arg_f64, arg_str, define_stateless_accessor,
    define_stateless_method, dom_exception, get_this_data, get_vm_data, js_bool, js_num, js_str,
    set_prop, set_vm_data, type_error,
};
use crate::js::events::{
    dispatch_event_on_handle, element_add_event_listener, element_dispatch_event,
    element_get_content_editable, element_is_content_editable, element_remove_event_listener,
    element_set_content_editable,
};
use crate::js::iframe::{attach_iframe_accessors, is_iframe_tag, with_doc_dom};
use crate::js::media_api::{attach_media_element_api, is_media_tag};
use crate::js::observer::{
    element_get_children, element_get_first_element_child, element_get_id, element_get_parent_node,
    element_get_tag_name, element_set_id, element_submit, has_active_child_list_observer,
    record_attribute_mutation, record_child_list_mutation,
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
    let event_target_proto = alloc_object_with_proto(vm, vm.object_proto())?;
    let node_proto = alloc_object_with_proto(vm, Some(event_target_proto))?;
    let element_proto = alloc_object_with_proto(vm, Some(node_proto))?;
    let html_element_proto = alloc_object_with_proto(vm, Some(element_proto))?;

    // Root all four prototypes in globals so GC keeps them alive indefinitely.
    vm.set_global(
        "__axp_proto_event_target",
        JsValue::from_handle(event_target_proto),
    );
    vm.set_global("__axp_proto_node", JsValue::from_handle(node_proto));
    vm.set_global("__axp_proto_element", JsValue::from_handle(element_proto));
    vm.set_global(
        "__axp_proto_html_element",
        JsValue::from_handle(html_element_proto),
    );

    // EventTarget.prototype
    define_stateless_method(
        vm,
        event_target_proto,
        "addEventListener",
        element_add_event_listener,
    )?;
    define_stateless_method(
        vm,
        event_target_proto,
        "removeEventListener",
        element_remove_event_listener,
    )?;
    define_stateless_method(
        vm,
        event_target_proto,
        "dispatchEvent",
        element_dispatch_event,
    )?;

    // Node.prototype
    define_stateless_method(vm, node_proto, "appendChild", element_append_child)?;
    define_stateless_method(vm, node_proto, "insertBefore", element_insert_before_impl)?;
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

    // Element.prototype
    attach_element_proto_methods(vm, element_proto)?;
    attach_element_proto_accessors(vm, element_proto)?;
    attach_extra_element_apis(vm, element_proto)?;

    // HTMLElement.prototype standard on* event handler properties
    attach_html_element_event_handlers(vm, html_element_proto)?;

    let protos = DomPrototypes {
        event_target_proto,
        node_proto,
        element_proto,
        html_element_proto,
    };
    set_vm_data(vm, protos);
    Ok(protos)
}

const STANDARD_EVENT_HANDLER_PROPS: &str = "\
    onclick ondblclick onmousedown onmouseup onmousemove onmouseover onmouseout \
    onmouseenter onmouseleave onkeydown onkeyup onkeypress oninput onchange onsubmit \
    onreset onfocus onblur onfocusin onfocusout onscroll onwheel onload onerror onresize \
    oncontextmenu onpointerdown onpointerup onpointermove ontouchstart ontouchmove \
    ontouchend onanimationend ontransitionend onhashchange onpopstate onselectionchange \
    oncopy oncut onpaste";

fn attach_html_element_event_handlers(vm: &mut Vm, proto: Handle) -> EcmaResult<()> {
    for name in STANDARD_EVENT_HANDLER_PROPS.split_ascii_whitespace() {
        set_prop(vm, proto, name, JsValue::null())?;
    }
    Ok(())
}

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
        ("multiple", element_get_multiple, Some(element_set_multiple)),
        ("selected", element_get_selected, Some(element_set_selected)),
        (
            "defaultSelected",
            element_get_selected,
            Some(element_set_selected),
        ),
    ];
    for &(name, get, set) in accessors {
        define_stateless_accessor(vm, proto, name, Some(get), set)?;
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
    let (is_shadow, is_media, is_iframe) = with_doc_dom(vm, handle.doc_id, |s| {
        s.dom.get_checked(handle.slot, handle.generation).map(|n| {
            let t = n.tag();
            let is_shadow = matches!(n.kind, NodeKind::ShadowRoot(_));
            (
                is_shadow,
                t.is_some_and(is_media_tag),
                t.is_some_and(is_iframe_tag),
            )
        })
    })
    .unwrap_or(None)
    .unwrap_or((false, false, false));
    if is_shadow {
        return crate::js::shadow::make_shadow_root_object(handle, vm);
    }

    let proto = dom_prototypes(vm)
        .map(|p| p.html_element_proto)
        .or_else(|| vm.object_proto());
    let obj = alloc_object_with_proto(vm, proto)?;
    vm.set_host_data(obj, Box::new(handle))?;

    if is_iframe {
        attach_iframe_accessors(vm, obj)?;
    }
    if is_media {
        attach_media_element_api(vm, obj)?;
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
    with_live_handle(vm, this, |_state, handle, _node| handle)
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

/// Replace all children of an element node with a single text node.
///
/// Rejects the document root, stale handles, and non-element targets.
pub(crate) fn set_text_content(dom: &mut SlabDom, handle: ElementHandle, text: String) -> bool {
    if handle.slot == dom.document_slot() {
        return false;
    }
    let Some(node) = dom.get_checked(handle.slot, handle.generation) else {
        return false;
    };
    if matches!(node.kind, NodeKind::Text(_)) {
        if let Some(slot) = dom.get_mut(handle.slot) {
            slot.kind = NodeKind::Text(text);
            return true;
        }
        return false;
    }
    if !matches!(node.kind, NodeKind::Element { .. }) {
        return false;
    }
    let _ = dom.clear_children(handle.slot);
    if !text.is_empty() {
        let text_slot = dom.alloc_slot(NodeKind::Text(text), Vec::new());
        dom.append_child(handle.slot, text_slot);
    }
    true
}

pub(crate) fn is_ancestor_or_too_deep(dom: &SlabDom, candidate: u32, node: u32) -> bool {
    let mut current = node;
    let mut hops = 0usize;
    while current != NO_NODE {
        if current == candidate {
            return true;
        }
        if hops >= MAX_PARENT_HOPS {
            return true;
        }
        let Some(slot) = dom.get(current) else {
            return false;
        };
        current = slot.parent;
        hops = hops.saturating_add(1);
    }
    false
}

/// Collect `(slot, generation)` for `root` and all descendants (including shadow roots).
pub(crate) fn collect_subtree_handles(dom: &SlabDom, root: u32) -> Vec<(u32, u32)> {
    let mut nodes = Vec::new();
    let mut stack = vec![root];
    while let Some(idx) = stack.pop() {
        let Some(slot) = dom.get(idx) else {
            continue;
        };
        nodes.push((slot.slot_index, slot.generation));
        if let Some(sr) = slot.shadow_root {
            stack.push(sr);
        }
        stack.extend(slot.children.iter().copied());
    }
    nodes
}

fn element_get_attribute_names(vm: &mut Vm, this: JsValue, _: &[JsValue]) -> EcmaResult<JsValue> {
    let names: Vec<String> = with_live_handle(vm, this, |_, _, n| {
        n.attrs.iter().map(|(k, _)| k.clone()).collect()
    })?;
    let mut vals = Vec::with_capacity(names.len());
    for name in names {
        vals.push(js_str(vm, &name)?);
    }
    Ok(JsValue::from_handle(alloc_array(vm, vals)?))
}

fn element_has_attributes(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(handle) = read_element_handle(vm, this) else {
        return Ok(js_bool(false));
    };
    let has = with_doc_dom(vm, handle.doc_id, |s| {
        s.dom
            .get_checked(handle.slot, handle.generation)
            .is_some_and(|n| !n.attrs.is_empty())
    })?;
    Ok(js_bool(has))
}

fn element_get_attribute(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let name = arg_str_cow(vm, args, 0);
    let value = with_live_handle(vm, this, |_, _, n| n.attr(&name).map(str::to_owned))?;
    match value {
        Some(v) => js_str(vm, &v),
        None => Ok(JsValue::null()),
    }
}

fn element_set_attribute(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let changed = {
        let (name, value) = (arg_str_cow(vm, args, 0), arg_str_cow(vm, args, 1));
        with_live_handle_mut(vm, this, |state, handle| {
            check_string_limit(&name, state.limits.max_string_bytes, "attribute name")?;
            check_string_limit(&value, state.limits.max_string_bytes, "attribute value")?;
            let Some(node) = state.dom.get_mut(handle.slot) else {
                return EcmaResult::Ok(None);
            };
            if node.generation != handle.generation || node.attr(&name) == Some(value.as_ref()) {
                return EcmaResult::Ok(None);
            }
            node.set_attr(&name, value.into_owned());
            state.dom_mutated = true;
            EcmaResult::Ok(Some(handle))
        })??
        .map(|h| (h, name.into_owned()))
    };
    if let Some((handle, attr_name)) = changed {
        record_attribute_mutation(vm, handle, &attr_name);
    }
    Ok(JsValue::undefined())
}

fn element_toggle_attribute(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let name = arg_str(vm, args, 0);
    let force = args
        .get(1)
        .filter(|v| !v.is_undefined())
        .map(|v| vm.is_truthy(*v));
    let (present, changed) = with_live_handle_mut(vm, this, |state, handle| {
        check_string_limit(&name, state.limits.max_string_bytes, "attribute name")?;
        let Some(node) = state
            .dom
            .get_mut(handle.slot)
            .filter(|n| n.generation == handle.generation)
        else {
            return EcmaResult::Ok((false, None));
        };
        let has = node.attr(&name).is_some();
        let add = force.unwrap_or(!has);
        let changed = if add && !has {
            node.set_attr(&name, String::new());
            true
        } else if !add && has {
            node.remove_attr(&name)
        } else {
            false
        };
        if changed {
            state.dom_mutated = true;
        }
        EcmaResult::Ok((add, changed.then_some(handle)))
    })??;
    if let Some(handle) = changed {
        record_attribute_mutation(vm, handle, &name);
    }
    Ok(js_bool(present))
}

fn element_get_text(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let text = with_live_handle(vm, this, |s, h, _| s.dom.text_content(h.slot))?;
    js_str(vm, &text)
}

fn element_set_text(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let text = arg_str(vm, args, 0);
    let (handle, has_frames) = with_live_handle_mut(vm, this, |state, handle| {
        check_string_limit(&text, state.limits.max_string_bytes, "textContent")?;
        EcmaResult::Ok((handle, !state.child_frames.is_empty()))
    })??;
    if has_frames {
        crate::js::iframe_globals::cleanup_iframes_in_children(vm, handle.doc_id, handle.slot);
    }
    with_doc_dom(vm, handle.doc_id, |state| {
        if set_text_content(&mut state.dom, handle, text) {
            state.dom_mutated = true;
        }
    })?;
    Ok(JsValue::undefined())
}

fn element_get_value(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let value = with_live_handle(vm, this, |_, _, n| {
        n.value
            .as_deref()
            .or_else(|| n.attr("value"))
            .unwrap_or_default()
            .to_owned()
    })?;
    js_str(vm, &value)
}

fn element_set_value(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let value = arg_str(vm, args, 0);
    with_live_handle_mut(vm, this, |state, handle| {
        check_string_limit(&value, state.limits.max_string_bytes, "value")?;
        if state.dom.set_value(handle.slot, value) {
            state.dom_mutated = true;
        }
        EcmaResult::Ok(())
    })??;
    Ok(JsValue::undefined())
}

fn element_is_disabled(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let disabled = with_live_handle(vm, this, |_state, _handle, node| node.disabled)?;
    Ok(js_bool(disabled))
}

fn element_set_disabled(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let disabled = arg_bool(vm, args, 0);
    with_live_handle_mut(vm, this, |state, handle| {
        if let Some(node) = state.dom.get_mut(handle.slot)
            && node.generation == handle.generation
        {
            node.disabled = disabled;
            state.dom_mutated = true;
        }
    })?;
    Ok(JsValue::undefined())
}

fn element_remove(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let outcome = with_live_handle_mut(vm, this, |state, handle| {
        if handle.slot == state.dom.document_slot() {
            return Err("cannot remove document node");
        }
        let parent_handle = state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|node| {
                if node.parent == NO_NODE {
                    return None;
                }
                let parent_slot = state.dom.get(node.parent)?;
                Some(ElementHandle {
                    slot: parent_slot.slot_index,
                    generation: parent_slot.generation,
                    doc_id: handle.doc_id,
                })
            });
        if parent_handle.is_some() {
            state.dom.detach(handle.slot);
            state.dom_mutated = true;
        }
        Ok((handle, parent_handle, !state.child_frames.is_empty()))
    })?;
    let (handle, parent_handle, has_child_frames) =
        outcome.map_err(|msg| dom_exception("HierarchyRequestError", msg))?;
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
    let (handle, onclick_src) = with_live_handle(vm, this, |_state, handle, node| {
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

fn parse_element_selector(vm: &Vm, args: &[JsValue]) -> EcmaResult<crate::css::SelectorList> {
    let selector = arg_str(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&selector, max_bytes, "selector")?;
    parse_selector_cached(&selector).map_err(|()| dom_exception("SyntaxError", "invalid selector"))
}

fn element_matches(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let list = parse_element_selector(vm, args)?;
    Ok(js_bool(with_live_handle(vm, this, |s, h, _| {
        selector_list_matches(&s.dom, h.slot, &list)
    })?))
}

fn element_closest(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let list = parse_element_selector(vm, args)?;
    let found = with_live_handle(vm, this, |state, handle, _node| {
        let mut cur = handle.slot;
        let mut hops = 0usize;
        while cur != NO_NODE && hops < MAX_PARENT_HOPS {
            let Some(node) = state.dom.get(cur) else {
                break;
            };
            if !matches!(node.kind, NodeKind::Element { .. }) {
                break;
            }
            if selector_list_matches(&state.dom, cur, &list) {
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
    match found {
        Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
        None => Ok(JsValue::null()),
    }
}

fn collect_select_options(dom: &SlabDom, root: u32, doc_id: Option<u32>) -> Vec<ElementHandle> {
    let mut out = Vec::new();
    let Some(start) = dom.get(root) else {
        return out;
    };
    let mut stack: Vec<u32> = start.children.iter().rev().copied().collect();
    while let Some(idx) = stack.pop() {
        let Some(node) = dom.get(idx) else { continue };
        if node.tag().is_some_and(|t| t.eq_ignore_ascii_case("option")) {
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

fn select_state(vm: &mut Vm, this: JsValue) -> EcmaResult<Option<(Vec<ElementHandle>, i32)>> {
    with_live_handle(vm, this, |state, handle, node| {
        if !node.tag().is_some_and(|t| t.eq_ignore_ascii_case("select")) {
            return None;
        }
        let multiple = node.attr("multiple").is_some();
        let opts = collect_select_options(&state.dom, handle.slot, handle.doc_id);
        let sel = if opts.is_empty() {
            -1
        } else {
            opts.iter()
                .position(|h| {
                    state
                        .dom
                        .get_checked(h.slot, h.generation)
                        .is_some_and(|n| n.attr("selected").is_some())
                })
                .and_then(|i| i32::try_from(i).ok())
                .unwrap_or(if multiple { -1 } else { 0 })
        };
        Some((opts, sel))
    })
}

fn element_get_options(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some((opts, sel)) = select_state(vm, this)? else {
        return Ok(JsValue::undefined());
    };
    let mut vals = Vec::with_capacity(opts.len());
    for h in opts {
        vals.push(JsValue::from_handle(make_element_object(h, vm)?));
    }
    let arr = alloc_array(vm, vals)?;
    set_prop(vm, arr, "selectedIndex", js_num(f64::from(sel)))?;
    Ok(JsValue::from_handle(arr))
}

fn element_get_selected_index(vm: &mut Vm, this: JsValue, _a: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(select_state(vm, this)?.map_or_else(JsValue::undefined, |(_, i)| js_num(f64::from(i))))
}

fn element_set_selected_index(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let raw = arg_f64(vm, args, 0).unwrap_or(-1.0);
    let target = (raw.is_finite() && raw >= 0.0).then_some(raw.trunc() as usize);
    with_live_handle_mut(vm, this, |state, handle| {
        let is_select = state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|n| n.tag())
            .is_some_and(|t| t.eq_ignore_ascii_case("select"));
        if !is_select {
            return;
        }
        for (i, h) in collect_select_options(&state.dom, handle.slot, handle.doc_id)
            .into_iter()
            .enumerate()
        {
            if let Some(node) = state.dom.get_mut(h.slot)
                && node.generation == h.generation
            {
                if target == Some(i) {
                    node.set_attr("selected", String::new());
                } else {
                    node.remove_attr("selected");
                }
            }
        }
        state.dom_mutated = true;
    })?;
    Ok(JsValue::undefined())
}

fn element_get_multiple(vm: &mut Vm, this: JsValue, _: &[JsValue]) -> EcmaResult<JsValue> {
    get_bool_attr(vm, this, "select", "multiple")
}
fn element_set_multiple(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    set_bool_attr(vm, this, args, "select", "multiple")
}
fn element_get_selected(vm: &mut Vm, this: JsValue, _: &[JsValue]) -> EcmaResult<JsValue> {
    get_bool_attr(vm, this, "option", "selected")
}
fn element_set_selected(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    set_bool_attr(vm, this, args, "option", "selected")
}

fn get_bool_attr(vm: &mut Vm, this: JsValue, tag: &str, attr: &str) -> EcmaResult<JsValue> {
    let val = with_live_handle(vm, this, |_state, _handle, n| {
        n.tag().is_some_and(|t| t.eq_ignore_ascii_case(tag)) && n.attr(attr).is_some()
    })?;
    Ok(js_bool(val))
}

fn set_bool_attr(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
    tag: &str,
    attr: &str,
) -> EcmaResult<JsValue> {
    let on = arg_bool(vm, args, 0);
    with_live_handle_mut(vm, this, |state, handle| {
        if let Some(node) = state.dom.get_mut(handle.slot)
            && node.generation == handle.generation
            && node.tag().is_some_and(|t| t.eq_ignore_ascii_case(tag))
        {
            if on {
                node.set_attr(attr, String::new());
            } else {
                node.remove_attr(attr);
            }
            state.dom_mutated = true;
        }
    })?;
    Ok(JsValue::undefined())
}

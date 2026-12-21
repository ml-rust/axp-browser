//! Unforgeable generational DOM element handles and element methods/events.

use boa_engine::object::{FunctionObjectBuilder, ObjectInitializer};
use boa_engine::property::Attribute;
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsString, JsValue,
    NativeFunction, Source, Trace, js_string,
};

use crate::css::{matches_selector_str, parse_selector_list_strict, selector_list_matches};
use crate::dom::{NO_NODE, NodeKind, SlabDom};
use crate::js::dom_bridge::{
    cache_element_wrapper, check_string_limit, evict_element_wrappers, get_cached_element_wrapper,
    with_bridge,
};
use crate::js::dom_extras::{attach_extra_element_apis, build_extra_element_accessors};
pub(crate) use crate::js::dom_ranges::element_append_child_impl as element_append_child;
use crate::js::dom_ranges::element_insert_before_impl;
use crate::js::events::{
    dispatch_event_on_handle, element_add_event_listener, element_dispatch_event,
    element_get_content_editable, element_is_content_editable, element_remove_event_listener,
    element_set_content_editable,
};
use crate::js::iframe::{
    element_get_content_document, element_get_content_window, element_get_iframe_onload,
    element_get_iframe_src, element_set_iframe_onload, element_set_iframe_src, is_iframe_tag,
    with_doc_dom,
};
use crate::js::media_api::{attach_media_element_api, build_media_accessors, is_media_tag};
use crate::js::observer::{
    element_get_children, element_get_first_element_child, element_get_id, element_get_parent_node,
    element_get_tag_name, element_set_id, element_submit, record_attribute_mutation,
    record_child_list_mutation,
};
use crate::js::shadow::{element_attach_shadow, element_get_shadow_root};
use crate::js::web_apis::{
    element_get_class_list, element_remove_attribute, make_dom_exception_error,
};
use crate::js::web_std::element_get_context;

const MAX_PARENT_HOPS: usize = 512;

/// Unforgeable generational reference stored as native object data on JS element handles.
#[derive(Clone, Debug, PartialEq, Eq, Trace, Finalize, JsData)]
pub(crate) struct ElementHandle {
    #[unsafe_ignore_trace]
    pub(crate) slot: u32,
    #[unsafe_ignore_trace]
    pub(crate) generation: u32,
    #[unsafe_ignore_trace]
    pub(crate) doc_id: Option<u32>,
}

fn build_accessor_pair(
    context: &mut Context,
    name: &str,
    getter_fn: fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>,
    setter_fn: fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>,
) -> (
    boa_engine::object::builtins::JsFunction,
    boa_engine::object::builtins::JsFunction,
) {
    let getter =
        FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(getter_fn))
            .name(JsString::from(format!("get {name}")))
            .length(0)
            .constructor(false)
            .build();
    let setter =
        FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(setter_fn))
            .name(JsString::from(format!("set {name}")))
            .length(1)
            .constructor(false)
            .build();
    (getter, setter)
}

struct ElementAccessors {
    text_get: boa_engine::object::builtins::JsFunction,
    text_set: boa_engine::object::builtins::JsFunction,
    val_get: boa_engine::object::builtins::JsFunction,
    val_set: boa_engine::object::builtins::JsFunction,
    dis_get: boa_engine::object::builtins::JsFunction,
    dis_set: boa_engine::object::builtins::JsFunction,
    class_list_get: boa_engine::object::builtins::JsFunction,
    parent_node_get: boa_engine::object::builtins::JsFunction,
    children_get: boa_engine::object::builtins::JsFunction,
    first_element_child_get: boa_engine::object::builtins::JsFunction,
    tag_name_get: boa_engine::object::builtins::JsFunction,
    id_get: boa_engine::object::builtins::JsFunction,
    id_set: boa_engine::object::builtins::JsFunction,
    shadow_root_get: boa_engine::object::builtins::JsFunction,
    content_editable_get: boa_engine::object::builtins::JsFunction,
    content_editable_set: boa_engine::object::builtins::JsFunction,
    is_content_editable_get: boa_engine::object::builtins::JsFunction,
}

fn build_getter(
    context: &mut Context,
    name: &str,
    getter_fn: fn(&JsValue, &[JsValue], &mut Context) -> JsResult<JsValue>,
) -> boa_engine::object::builtins::JsFunction {
    FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(getter_fn))
        .name(JsString::from(format!("get {name}")))
        .length(0)
        .constructor(false)
        .build()
}

fn build_element_accessors(context: &mut Context) -> ElementAccessors {
    let (text_get, text_set) =
        build_accessor_pair(context, "textContent", element_get_text, element_set_text);
    let (val_get, val_set) =
        build_accessor_pair(context, "value", element_get_value, element_set_value);
    let (dis_get, dis_set) = build_accessor_pair(
        context,
        "disabled",
        element_is_disabled,
        element_set_disabled,
    );
    let (id_get, id_set) = build_accessor_pair(context, "id", element_get_id, element_set_id);
    let (content_editable_get, content_editable_set) = build_accessor_pair(
        context,
        "contentEditable",
        element_get_content_editable,
        element_set_content_editable,
    );
    ElementAccessors {
        text_get,
        text_set,
        val_get,
        val_set,
        dis_get,
        dis_set,
        class_list_get: build_getter(context, "classList", element_get_class_list),
        parent_node_get: build_getter(context, "parentNode", element_get_parent_node),
        children_get: build_getter(context, "children", element_get_children),
        first_element_child_get: build_getter(
            context,
            "firstElementChild",
            element_get_first_element_child,
        ),
        tag_name_get: build_getter(context, "tagName", element_get_tag_name),
        id_get,
        id_set,
        shadow_root_get: build_getter(context, "shadowRoot", element_get_shadow_root),
        content_editable_get,
        content_editable_set,
        is_content_editable_get: build_getter(
            context,
            "isContentEditable",
            element_is_content_editable,
        ),
    }
}

fn attach_element_accessors(builder: &mut ObjectInitializer<'_>, accessors: ElementAccessors) {
    let attrs = Attribute::CONFIGURABLE | Attribute::ENUMERABLE;
    builder
        .accessor(
            js_string!("textContent"),
            Some(accessors.text_get),
            Some(accessors.text_set),
            attrs,
        )
        .accessor(
            js_string!("value"),
            Some(accessors.val_get),
            Some(accessors.val_set),
            attrs,
        )
        .accessor(
            js_string!("disabled"),
            Some(accessors.dis_get),
            Some(accessors.dis_set),
            attrs,
        )
        .accessor(
            js_string!("classList"),
            Some(accessors.class_list_get),
            None,
            attrs,
        )
        .accessor(
            js_string!("parentNode"),
            Some(accessors.parent_node_get),
            None,
            attrs,
        )
        .accessor(
            js_string!("children"),
            Some(accessors.children_get),
            None,
            attrs,
        )
        .accessor(
            js_string!("firstElementChild"),
            Some(accessors.first_element_child_get),
            None,
            attrs,
        )
        .accessor(
            js_string!("tagName"),
            Some(accessors.tag_name_get),
            None,
            attrs,
        )
        .accessor(
            js_string!("id"),
            Some(accessors.id_get),
            Some(accessors.id_set),
            attrs,
        )
        .accessor(
            js_string!("shadowRoot"),
            Some(accessors.shadow_root_get),
            None,
            attrs,
        )
        .accessor(
            js_string!("contentEditable"),
            Some(accessors.content_editable_get),
            Some(accessors.content_editable_set),
            attrs,
        )
        .accessor(
            js_string!("isContentEditable"),
            Some(accessors.is_content_editable_get),
            None,
            attrs,
        );
}

/// Construct or reuse a cached JS element wrapper backed by native [`ElementHandle`] data.
pub(crate) fn make_element_object(handle: ElementHandle, context: &mut Context) -> JsObject {
    if let Some(cached) =
        get_cached_element_wrapper(context, handle.doc_id, handle.slot, handle.generation)
    {
        return cached;
    }
    let cache_key = (handle.doc_id, handle.slot, handle.generation);
    let tag_flags = with_doc_dom(context, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|n| n.tag())
            .map(|t| (is_media_tag(t), is_iframe_tag(t)))
    })
    .unwrap_or(None)
    .unwrap_or((false, false));
    let (is_media, is_iframe) = tag_flags;
    let media_accessors = is_media.then(|| build_media_accessors(context));
    let iframe_accessors = is_iframe.then(|| build_iframe_accessors(context));
    let accessors = build_element_accessors(context);
    let extra_accessors = build_extra_element_accessors(context);
    let mut builder = ObjectInitializer::with_native_data(handle, context);
    builder
        .function(
            NativeFunction::from_fn_ptr(element_get_attribute),
            js_string!("getAttribute"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(element_set_attribute),
            js_string!("setAttribute"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(element_remove_attribute),
            js_string!("removeAttribute"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(element_get_text),
            js_string!("getText"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(element_set_text),
            js_string!("setText"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(element_get_value),
            js_string!("getValue"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(element_set_value),
            js_string!("setValue"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(element_is_disabled),
            js_string!("isDisabled"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(element_set_disabled),
            js_string!("setDisabled"),
            1,
        );
    attach_dom_action_methods(&mut builder);
    attach_event_methods(&mut builder);
    attach_selector_methods(&mut builder);
    attach_element_accessors(&mut builder, accessors);
    attach_extra_element_apis(&mut builder, extra_accessors);
    if let Some(iframe_acc) = iframe_accessors {
        attach_iframe_accessors(&mut builder, iframe_acc);
    }
    if let Some(acc) = media_accessors {
        attach_media_element_api(&mut builder, acc);
    }
    let obj = builder.build();
    cache_element_wrapper(context, cache_key.0, cache_key.1, cache_key.2, obj.clone());
    obj
}

fn attach_dom_action_methods(builder: &mut ObjectInitializer<'_>) {
    builder
        .function(
            NativeFunction::from_fn_ptr(element_remove),
            js_string!("remove"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(element_append_child),
            js_string!("appendChild"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(element_insert_before_impl),
            js_string!("insertBefore"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(element_click),
            js_string!("click"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(element_submit),
            js_string!("submit"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(element_attach_shadow),
            js_string!("attachShadow"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(element_get_context),
            js_string!("getContext"),
            1,
        );
}

struct IframeAccessors {
    cw: boa_engine::object::builtins::JsFunction,
    cd: boa_engine::object::builtins::JsFunction,
    onload_get: boa_engine::object::builtins::JsFunction,
    onload_set: boa_engine::object::builtins::JsFunction,
    src_get: boa_engine::object::builtins::JsFunction,
    src_set: boa_engine::object::builtins::JsFunction,
}

fn build_iframe_accessors(context: &mut Context) -> IframeAccessors {
    let (onload_get, onload_set) = build_accessor_pair(
        context,
        "onload",
        element_get_iframe_onload,
        element_set_iframe_onload,
    );
    let (src_get, src_set) = build_accessor_pair(
        context,
        "src",
        element_get_iframe_src,
        element_set_iframe_src,
    );
    IframeAccessors {
        cw: build_getter(context, "contentWindow", element_get_content_window),
        cd: build_getter(context, "contentDocument", element_get_content_document),
        onload_get,
        onload_set,
        src_get,
        src_set,
    }
}

fn attach_iframe_accessors(builder: &mut ObjectInitializer<'_>, acc: IframeAccessors) {
    let attrs = Attribute::CONFIGURABLE | Attribute::ENUMERABLE;
    builder
        .accessor(js_string!("contentWindow"), Some(acc.cw), None, attrs)
        .accessor(js_string!("contentDocument"), Some(acc.cd), None, attrs)
        .accessor(
            js_string!("onload"),
            Some(acc.onload_get),
            Some(acc.onload_set),
            attrs,
        )
        .accessor(
            js_string!("src"),
            Some(acc.src_get),
            Some(acc.src_set),
            attrs,
        );
}

fn attach_event_methods(builder: &mut ObjectInitializer<'_>) {
    builder
        .function(
            NativeFunction::from_fn_ptr(element_add_event_listener),
            js_string!("addEventListener"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(element_remove_event_listener),
            js_string!("removeEventListener"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(element_dispatch_event),
            js_string!("dispatchEvent"),
            1,
        );
}

fn attach_selector_methods(builder: &mut ObjectInitializer<'_>) {
    builder
        .function(
            NativeFunction::from_fn_ptr(element_matches),
            js_string!("matches"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(element_closest),
            js_string!("closest"),
            1,
        );
}

pub(crate) fn read_handle_from_value(value: &JsValue) -> Option<ElementHandle> {
    let obj = value.as_object()?;
    let handle = obj.downcast_ref::<ElementHandle>()?;
    Some(handle.clone())
}

pub(crate) fn require_live_handle(this: &JsValue, context: &Context) -> JsResult<ElementHandle> {
    let handle = read_handle_from_value(this)
        .ok_or_else(|| JsNativeError::typ().with_message("invalid DOM element handle"))?;
    let is_live = with_doc_dom(context, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .is_some()
    })?;
    if !is_live {
        return Err(JsNativeError::typ()
            .with_message("stale or removed DOM element handle")
            .into());
    }
    Ok(handle)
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
    let children = node.children.clone();
    for child in children {
        dom.detach(child);
    }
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

fn element_get_attribute(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let name = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    let value = with_doc_dom(context, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|node| node.attr(&name))
            .map(str::to_owned)
    })?;
    Ok(value.map_or_else(JsValue::null, |v| JsString::from(v).into()))
}

fn element_set_attribute(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let name = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    let value = args
        .get_or_undefined(1)
        .to_string(context)?
        .to_std_string_escaped();
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    check_string_limit(&name, max_bytes, "attribute name")?;
    check_string_limit(&value, max_bytes, "attribute value")?;
    let changed = with_doc_dom(context, handle.doc_id, |state| {
        if let Some(node) = state.dom.get_mut(handle.slot)
            && node.generation == handle.generation
        {
            node.set_attr(&name, value);
            state.dom_mutated = true;
            return true;
        }
        false
    })?;
    if changed {
        record_attribute_mutation(context, handle, &name);
    }
    Ok(JsValue::undefined())
}

fn element_get_text(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let text = with_doc_dom(context, handle.doc_id, |state| {
        state.dom.text_content(handle.slot)
    })?;
    Ok(JsString::from(text).into())
}

fn element_set_text(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let text = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    check_string_limit(&text, max_bytes, "textContent")?;
    with_doc_dom(context, handle.doc_id, |state| {
        if set_text_content(&mut state.dom, handle, text) {
            state.dom_mutated = true;
        }
    })?;
    Ok(JsValue::undefined())
}

fn element_get_value(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let value = with_doc_dom(context, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|node| node.value.as_deref().or_else(|| node.attr("value")))
            .unwrap_or_default()
            .to_owned()
    })?;
    Ok(JsString::from(value).into())
}

fn element_set_value(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let value = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    check_string_limit(&value, max_bytes, "value")?;
    with_doc_dom(context, handle.doc_id, |state| {
        if state
            .dom
            .get_checked(handle.slot, handle.generation)
            .is_some()
            && state.dom.set_value(handle.slot, value)
        {
            state.dom_mutated = true;
        }
    })?;
    Ok(JsValue::undefined())
}

fn element_is_disabled(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let disabled = with_doc_dom(context, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .is_some_and(|node| node.disabled)
    })?;
    Ok(JsValue::from(disabled))
}

fn element_set_disabled(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let disabled = args.get_or_undefined(0).to_boolean();
    with_doc_dom(context, handle.doc_id, |state| {
        if let Some(node) = state.dom.get_mut(handle.slot)
            && node.generation == handle.generation
        {
            node.disabled = disabled;
            state.dom_mutated = true;
        }
    })?;
    Ok(JsValue::undefined())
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

fn element_remove(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let outcome = with_doc_dom(context, handle.doc_id, |state| {
        if handle.slot == state.dom.document_slot() {
            return Err("HierarchyRequestError: cannot remove document node");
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
        let removed_nodes = collect_subtree_handles(&state.dom, handle.slot);
        if state.dom.remove_subtree(handle.slot) > 0 {
            state.dom_mutated = true;
            return Ok((parent_handle, removed_nodes));
        }
        Ok((None, Vec::new()))
    })?;
    let (parent_handle, removed_nodes) =
        outcome.map_err(|msg| JsNativeError::error().with_message(msg))?;
    if let Some(parent) = parent_handle {
        record_child_list_mutation(context, parent, Vec::new(), vec![handle.clone()]);
    }
    evict_element_wrappers(context, handle.doc_id, &removed_nodes);
    Ok(JsValue::undefined())
}

fn element_click(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let onclick_src = with_doc_dom(context, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|node| node.attr("onclick"))
            .map(str::to_owned)
            .filter(|src| !src.trim().is_empty())
    })?;
    if let Some(src) = onclick_src {
        let _ = context.eval(Source::from_bytes(src.as_str()))?;
    }
    dispatch_event_on_handle(handle, "click", context)
}

fn element_matches(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let selector = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    check_string_limit(&selector, max_bytes, "selector")?;
    let res = with_doc_dom(context, handle.doc_id, |state| {
        matches_selector_str(&state.dom, handle.slot, &selector)
    })?;
    let matched =
        res.map_err(|()| make_dom_exception_error(context, "invalid selector", "SyntaxError"))?;
    Ok(JsValue::from(matched))
}

fn element_closest(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let selector = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    check_string_limit(&selector, max_bytes, "selector")?;
    let list = parse_selector_list_strict(&selector)
        .map_err(|()| make_dom_exception_error(context, "invalid selector", "SyntaxError"))?;
    let found = with_doc_dom(context, handle.doc_id, |state| {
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
    Ok(found.map_or_else(JsValue::null, |h| make_element_object(h, context).into()))
}

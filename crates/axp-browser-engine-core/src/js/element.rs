//! Unforgeable generational DOM element handles and element methods/events.

use boa_engine::object::{FunctionObjectBuilder, ObjectInitializer};
use boa_engine::property::Attribute;
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsNativeError, JsObject, JsResult, JsString, JsValue,
    NativeFunction, Trace, js_string,
};

use crate::css::{matches_selector_str, parse_selector_list_strict, selector_list_matches};
use crate::dom::{NO_NODE, NodeKind, SlabDom};
use crate::js::dom_bridge::{ListenerEntry, ListenerStore, check_string_limit, with_bridge};
use crate::js::observer::{
    element_get_children, element_get_first_element_child, element_get_id, element_get_parent_node,
    element_get_tag_name, element_insert_before, element_set_id, element_submit,
    record_attribute_mutation, record_child_list_mutation,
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
        );
}

/// Construct a JS element wrapper backed by unforgeable native [`ElementHandle`] data.
pub(crate) fn make_element_object(handle: ElementHandle, context: &mut Context) -> JsObject {
    let accessors = build_element_accessors(context);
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
        )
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
            NativeFunction::from_fn_ptr(element_insert_before),
            js_string!("insertBefore"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(element_add_event_listener),
            js_string!("addEventListener"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(element_dispatch_event),
            js_string!("dispatchEvent"),
            1,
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
    attach_selector_methods(&mut builder);
    attach_element_accessors(&mut builder, accessors);
    builder.build()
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
    let is_live = with_bridge(context, |state| {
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
    if !matches!(node.kind, NodeKind::Element { .. }) {
        return false;
    }
    let children = node.children.clone();
    for child in children {
        dom.remove_subtree(child);
    }
    let text_slot = dom.alloc_slot(NodeKind::Text(text), Vec::new());
    dom.append_child(handle.slot, text_slot);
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
    let value = with_bridge(context, |state| {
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
    let changed = with_bridge(context, |state| {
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
    let text = with_bridge(context, |state| state.dom.text_content(handle.slot))?;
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
    with_bridge(context, |state| {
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
    let value = with_bridge(context, |state| {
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
    with_bridge(context, |state| {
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
    let disabled = with_bridge(context, |state| {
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
    with_bridge(context, |state| {
        if let Some(node) = state.dom.get_mut(handle.slot)
            && node.generation == handle.generation
        {
            node.disabled = disabled;
            state.dom_mutated = true;
        }
    })?;
    Ok(JsValue::undefined())
}

fn element_remove(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let outcome = with_bridge(context, |state| {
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
                })
            });
        if state.dom.remove_subtree(handle.slot) > 0 {
            state.dom_mutated = true;
            return Ok(parent_handle);
        }
        Ok(None)
    })?;
    let parent_handle = outcome.map_err(|msg| JsNativeError::error().with_message(msg))?;
    if let Some(parent) = parent_handle {
        record_child_list_mutation(context, parent, Vec::new(), vec![handle]);
    }
    Ok(JsValue::undefined())
}

pub(crate) fn element_append_child(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let parent = require_live_handle(this, context)?;
    let child_val = args.get_or_undefined(0).clone();
    let child = read_handle_from_value(&child_val)
        .ok_or_else(|| JsNativeError::typ().with_message("appendChild requires a DOM element"))?;
    let outcome = with_bridge(context, |state| {
        let Some(child_node) = state.dom.get_checked(child.slot, child.generation) else {
            return Err("appendChild target child is stale or removed");
        };
        if matches!(child_node.kind, NodeKind::ShadowRoot(_)) {
            return Err("HierarchyRequestError: cannot append a ShadowRoot as a child");
        }
        if parent.slot == child.slot {
            return Err("HierarchyRequestError: cannot append an element to itself");
        }
        if child.slot == state.dom.document_slot() {
            return Err("HierarchyRequestError: cannot append the document node");
        }
        if is_ancestor_or_too_deep(&state.dom, child.slot, parent.slot) {
            return Err("HierarchyRequestError: cyclic DOM appendChild rejected");
        }
        state.dom.append_child(parent.slot, child.slot);
        state.dom_mutated = true;
        Ok(())
    })?;
    outcome.map_err(|msg| JsNativeError::error().with_message(msg))?;
    record_child_list_mutation(context, parent, vec![child], Vec::new());
    Ok(child_val)
}

fn element_add_event_listener(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let event_type = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped()
        .to_ascii_lowercase();
    let (max_string, max_total, max_per_el) = with_bridge(context, |state| {
        (
            state.limits.max_string_bytes,
            state.limits.max_event_listeners,
            state.limits.max_event_listeners_per_element,
        )
    })?;
    check_string_limit(&event_type, max_string, "event type")?;
    let callback = args
        .get_or_undefined(1)
        .as_object()
        .filter(|obj| obj.is_callable())
        .ok_or_else(|| {
            JsNativeError::typ().with_message("addEventListener requires a callable listener")
        })?;
    let store = context
        .get_data::<ListenerStore>()
        .ok_or_else(|| JsNativeError::error().with_message("listener store not initialized"))?;
    let mut entries = store
        .entries
        .try_borrow_mut()
        .map_err(|_| JsNativeError::error().with_message("listener store re-entrancy error"))?;
    if entries.len() >= max_total {
        return Err(JsNativeError::range()
            .with_message("maximum total event listeners exceeded")
            .into());
    }
    let per_element = entries
        .iter()
        .filter(|entry| entry.handle == handle)
        .count();
    if per_element >= max_per_el {
        return Err(JsNativeError::range()
            .with_message("maximum event listeners per element exceeded")
            .into());
    }
    entries.push(ListenerEntry {
        handle,
        event_type,
        callback,
    });
    Ok(JsValue::undefined())
}

pub(crate) fn dispatch_event_on_handle(
    handle: ElementHandle,
    event_type: &str,
    context: &mut Context,
) -> JsResult<JsValue> {
    let entered = with_bridge(context, |state| {
        if state.event_dispatch_depth >= state.limits.max_event_dispatch_depth {
            return false;
        }
        state.event_dispatch_depth = state.event_dispatch_depth.saturating_add(1);
        true
    })?;
    if !entered {
        return Err(JsNativeError::range()
            .with_message("event dispatch re-entrancy depth exceeded")
            .into());
    }

    let listeners: Vec<JsObject> = {
        let store = context.get_data::<ListenerStore>();
        match store {
            Some(store) => match store.entries.try_borrow() {
                Ok(entries) => entries
                    .iter()
                    .filter(|entry| entry.handle == handle && entry.event_type == event_type)
                    .map(|entry| entry.callback.clone())
                    .collect(),
                Err(_) => {
                    let _ = with_bridge(context, |state| {
                        state.event_dispatch_depth = state.event_dispatch_depth.saturating_sub(1);
                    });
                    return Err(JsNativeError::error()
                        .with_message("listener store re-entrancy error")
                        .into());
                }
            },
            None => {
                let _ = with_bridge(context, |state| {
                    state.event_dispatch_depth = state.event_dispatch_depth.saturating_sub(1);
                });
                return Err(JsNativeError::error()
                    .with_message("listener store not initialized")
                    .into());
            }
        }
    };

    let target_obj: JsValue = make_element_object(handle, context).into();
    let event_obj: JsValue = ObjectInitializer::new(context)
        .property(
            js_string!("type"),
            JsString::from(event_type),
            Attribute::READONLY | Attribute::ENUMERABLE,
        )
        .property(
            js_string!("target"),
            target_obj.clone(),
            Attribute::READONLY | Attribute::ENUMERABLE,
        )
        .build()
        .into();

    let mut call_result = Ok(());
    for listener in listeners {
        if let Err(err) = listener.call(&target_obj, std::slice::from_ref(&event_obj), context) {
            call_result = Err(err);
            break;
        }
    }

    let _ = with_bridge(context, |state| {
        state.event_dispatch_depth = state.event_dispatch_depth.saturating_sub(1);
    });
    call_result?;
    Ok(JsValue::from(true))
}

fn element_dispatch_event(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let arg = args.get_or_undefined(0);
    let event_type = if let Some(obj) = arg.as_object() {
        obj.get(js_string!("type"), context)?
            .to_string(context)?
            .to_std_string_escaped()
            .to_ascii_lowercase()
    } else {
        arg.to_string(context)?
            .to_std_string_escaped()
            .to_ascii_lowercase()
    };
    dispatch_event_on_handle(handle, &event_type, context)
}

fn element_click(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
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
    let res = with_bridge(context, |state| {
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
    let found = with_bridge(context, |state| {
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
                });
            }
            cur = node.parent;
            hops = hops.saturating_add(1);
        }
        None
    })?;
    Ok(found.map_or_else(JsValue::null, |h| make_element_object(h, context).into()))
}

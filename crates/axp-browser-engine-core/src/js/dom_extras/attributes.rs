//! `Element.prototype.attributes` (`NamedNodeMap`) implementation.

use std::any::Any;

use ecmar::heap::{HeapObject, JsProxy};
use ecmar::{EcmaResult, HeapKind, HostData, JsValue, Vm};

use crate::dom::NodeKind;
use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, arg_str, define_stateless_method, dom_exception, get_this_data,
    install_host_data_object, js_bool, js_null, js_num, js_str, js_undef, set_prop,
};
use crate::js::element::{ElementHandle, require_live_handle};
use crate::js::iframe::with_doc_dom;
use crate::js::observer::record_attribute_mutation;

const RESERVED_MAP_PROPS: [&str; 4] = ["item", "getNamedItem", "removeNamedItem", "setNamedItem"];

struct NamedNodeMapData {
    owner: Option<ElementHandle>,
    owner_val: JsValue,
}

impl HostData for NamedNodeMapData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        visitor(self.owner_val);
    }
}

/// Implementation of the `Element.prototype.attributes` getter returning a live `NamedNodeMap`.
pub(crate) fn element_get_attributes(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let is_element = with_doc_dom(vm, handle.doc_id, |state| {
        if handle.slot == state.dom.document_slot() {
            return false;
        }
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .is_some_and(|node| matches!(node.kind, NodeKind::Element { .. }))
    })?;
    let owner = is_element.then_some(handle);
    build_named_node_map(vm, owner, this)
}

fn build_named_node_map(
    vm: &mut Vm,
    owner: Option<ElementHandle>,
    owner_val: JsValue,
) -> EcmaResult<JsValue> {
    let target = install_host_data_object(
        vm,
        vm.object_proto(),
        NamedNodeMapData {
            owner: owner.clone(),
            owner_val,
        },
    )?;
    define_stateless_method(vm, target, "item", named_node_map_item)?;
    define_stateless_method(vm, target, "getNamedItem", named_node_map_get_named_item)?;
    define_stateless_method(
        vm,
        target,
        "removeNamedItem",
        named_node_map_remove_named_item,
    )?;

    let handler = install_host_data_object(vm, vm.object_proto(), NamedNodeMapData { owner, owner_val })?;
    define_stateless_method(vm, handler, "get", named_node_map_proxy_get)?;
    define_stateless_method(vm, handler, "has", named_node_map_proxy_has)?;
    define_stateless_method(
        vm,
        handler,
        "getOwnPropertyDescriptor",
        named_node_map_proxy_get_own_desc,
    )?;
    define_stateless_method(vm, handler, "ownKeys", named_node_map_proxy_own_keys)?;

    let proxy = vm.heap.alloc(HeapObject::Proxy(JsProxy {
        target: JsValue::from_handle(target),
        handler: JsValue::from_handle(handler),
        revoked: false,
        callable: false,
    }))?;
    Ok(JsValue::from_handle(proxy))
}

fn is_symbol_key(key_val: JsValue) -> bool {
    key_val
        .as_handle()
        .is_some_and(|h| h.kind() == HeapKind::Symbol)
}

fn parse_attr_index(key: &str) -> Option<usize> {
    if key.is_empty() || !key.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    key.parse::<usize>().ok()
}

fn read_live_attr_len(vm: &Vm, owner: &Option<ElementHandle>) -> EcmaResult<usize> {
    let Some(handle) = owner else {
        return Ok(0);
    };
    with_doc_dom(vm, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .map_or(0, |n| n.attrs.len())
    })
}

fn read_live_attr_at(
    vm: &Vm,
    owner: &Option<ElementHandle>,
    idx: usize,
) -> EcmaResult<Option<(String, String)>> {
    let Some(handle) = owner else {
        return Ok(None);
    };
    with_doc_dom(vm, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|n| n.attrs.get(idx).cloned())
    })
}

fn read_live_attr_by_name(
    vm: &Vm,
    owner: &Option<ElementHandle>,
    name: &str,
) -> EcmaResult<Option<(String, String)>> {
    let Some(handle) = owner else {
        return Ok(None);
    };
    with_doc_dom(vm, handle.doc_id, |state| {
        let node = state.dom.get_checked(handle.slot, handle.generation)?;
        node.attrs
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .cloned()
    })
}

fn make_configurable_data_desc(
    vm: &mut Vm,
    value: JsValue,
    enumerable: bool,
) -> EcmaResult<JsValue> {
    let desc = alloc_object(vm)?;
    set_prop(vm, desc, "value", value)?;
    set_prop(vm, desc, "writable", js_bool(false))?;
    set_prop(vm, desc, "enumerable", js_bool(enumerable))?;
    set_prop(vm, desc, "configurable", js_bool(true))?;
    Ok(JsValue::from_handle(desc))
}

fn named_node_map_proxy_get(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let (owner, owner_val) = match get_this_data::<NamedNodeMapData>(vm, this) {
        Some(data) => (data.owner.clone(), data.owner_val),
        None => return Ok(js_undef()),
    };
    let target = arg(args, 0);
    let key_val = arg(args, 1);
    let key = arg_str(vm, args, 1);
    if key == "length" {
        return Ok(js_num(read_live_attr_len(vm, &owner)? as f64));
    }
    if RESERVED_MAP_PROPS.contains(&key.as_str()) {
        return vm.get_property(target, &key);
    }
    if !is_symbol_key(key_val) {
        if let Some(idx) = parse_attr_index(&key) {
            return match read_live_attr_at(vm, &owner, idx)? {
                Some((name, value)) => alloc_attr_object(vm, &name, &value, owner_val),
                None => Ok(js_undef()),
            };
        }
        if let Some((name, value)) = read_live_attr_by_name(vm, &owner, &key)? {
            return alloc_attr_object(vm, &name, &value, owner_val);
        }
    }
    vm.get_property(target, &key)
}

fn named_node_map_proxy_has(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let Some(data) = get_this_data::<NamedNodeMapData>(vm, this) else {
        return Ok(js_bool(false));
    };
    let owner = data.owner.clone();
    let key_val = arg(args, 1);
    let key = arg_str(vm, args, 1);
    if key == "length" || RESERVED_MAP_PROPS.contains(&key.as_str()) {
        return Ok(js_bool(true));
    }
    if !is_symbol_key(key_val) {
        if let Some(idx) = parse_attr_index(&key) {
            let len = read_live_attr_len(vm, &owner)?;
            return Ok(js_bool(idx < len));
        }
        if read_live_attr_by_name(vm, &owner, &key)?.is_some() {
            return Ok(js_bool(true));
        }
    }
    Ok(js_bool(false))
}

fn named_node_map_proxy_get_own_desc(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let (owner, owner_val) = match get_this_data::<NamedNodeMapData>(vm, this) {
        Some(data) => (data.owner.clone(), data.owner_val),
        None => return Ok(js_undef()),
    };
    let key_val = arg(args, 1);
    let key = arg_str(vm, args, 1);
    if key == "length" {
        let len = read_live_attr_len(vm, &owner)?;
        return make_configurable_data_desc(vm, js_num(len as f64), false);
    }
    if !is_symbol_key(key_val) {
        if let Some(idx) = parse_attr_index(&key) {
            return match read_live_attr_at(vm, &owner, idx)? {
                Some((name, value)) => {
                    let attr = alloc_attr_object(vm, &name, &value, owner_val)?;
                    make_configurable_data_desc(vm, attr, true)
                }
                None => Ok(js_undef()),
            };
        }
        if !RESERVED_MAP_PROPS.contains(&key.as_str())
            && let Some((name, value)) = read_live_attr_by_name(vm, &owner, &key)?
        {
            let attr = alloc_attr_object(vm, &name, &value, owner_val)?;
            return make_configurable_data_desc(vm, attr, false);
        }
    }
    Ok(js_undef())
}

fn named_node_map_proxy_own_keys(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let owner = get_this_data::<NamedNodeMapData>(vm, this).and_then(|d| d.owner.clone());
    let len = read_live_attr_len(vm, &owner)?;
    let mut keys = Vec::with_capacity(len);
    for idx in 0..len {
        keys.push(js_str(vm, &idx.to_string())?);
    }
    Ok(JsValue::from_handle(alloc_array(vm, keys)?))
}

fn alloc_attr_object(
    vm: &mut Vm,
    name: &str,
    value: &str,
    owner_val: JsValue,
) -> EcmaResult<JsValue> {
    let attr = alloc_object(vm)?;
    let name_val = js_str(vm, name)?;
    let value_val = js_str(vm, value)?;
    set_prop(vm, attr, "name", name_val)?;
    set_prop(vm, attr, "localName", name_val)?;
    set_prop(vm, attr, "nodeName", name_val)?;
    set_prop(vm, attr, "value", value_val)?;
    set_prop(vm, attr, "nodeValue", value_val)?;
    set_prop(vm, attr, "textContent", value_val)?;
    set_prop(vm, attr, "nodeType", js_num(2.0))?;
    set_prop(vm, attr, "specified", js_bool(true))?;
    set_prop(vm, attr, "ownerElement", owner_val)?;
    Ok(JsValue::from_handle(attr))
}

fn named_node_map_item(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let (owner, owner_val) = match get_this_data::<NamedNodeMapData>(vm, this) {
        Some(data) => (data.owner.clone(), data.owner_val),
        None => return Ok(js_null()),
    };
    let num = vm.to_number(arg(args, 0));
    if !num.is_finite() || num < 0.0 {
        return Ok(js_null());
    }
    let idx = num as usize;
    match read_live_attr_at(vm, &owner, idx)? {
        Some((name, value)) => alloc_attr_object(vm, &name, &value, owner_val),
        None => Ok(js_null()),
    }
}

fn named_node_map_get_named_item(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let (owner, owner_val) = match get_this_data::<NamedNodeMapData>(vm, this) {
        Some(data) => (data.owner.clone(), data.owner_val),
        None => return Ok(js_null()),
    };
    let target = arg_str(vm, args, 0);
    match read_live_attr_by_name(vm, &owner, &target)? {
        Some((name, value)) => alloc_attr_object(vm, &name, &value, owner_val),
        None => Ok(js_null()),
    }
}

fn named_node_map_remove_named_item(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let name = arg_str(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&name, max_bytes, "attribute name")?;
    let owner = get_this_data::<NamedNodeMapData>(vm, this).and_then(|d| d.owner.clone());
    let Some(handle) = owner else {
        return Err(dom_exception(
            "NotFoundError",
            "attribute not found on this element",
        ));
    };
    let removed = with_doc_dom(vm, handle.doc_id, |state| {
        if handle.slot == state.dom.document_slot() {
            return Err("cannot remove attribute on document node");
        }
        if let Some(node) = state.dom.get_mut(handle.slot)
            && node.generation == handle.generation
            && let Some((orig_name, prev)) = node
                .attrs
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(&name))
                .cloned()
            && node.remove_attr(&orig_name)
        {
            state.dom_mutated = true;
            return Ok(Some((orig_name, prev)));
        }
        Ok(None)
    })?
    .map_err(|msg| dom_exception("HierarchyRequestError", msg))?;
    let Some((orig_name, value)) = removed else {
        return Err(dom_exception(
            "NotFoundError",
            "attribute not found on this element",
        ));
    };
    record_attribute_mutation(vm, handle, &orig_name);
    alloc_attr_object(vm, &orig_name, &value, js_null())
}

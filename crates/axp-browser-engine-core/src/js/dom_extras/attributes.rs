//! `Element.prototype.attributes` (`NamedNodeMap`) implementation.

use std::any::Any;

use ecmar::heap::{HeapObject, JsProxy};
use ecmar::{EcmaResult, Handle, HeapKind, HostData, JsValue, Vm};

use crate::dom::NodeKind;
use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, arg_str, define_method, define_stateless_method,
    define_symbol_iterator, dom_exception, get_this_data, get_this_data_mut, get_vm_data,
    install_host_data_object, js_bool, js_null, js_num, js_str, js_undef, pin_internal_gc_root,
    set_prop, set_vm_data,
};
use crate::js::element::{ElementHandle, require_live_handle};
use crate::js::iframe::with_doc_dom;
use crate::js::observer::record_attribute_mutation;

const RESERVED_MAP_PROPS: [&str; 4] = ["item", "getNamedItem", "removeNamedItem", "setNamedItem"];

#[derive(Clone, Copy)]
struct NamedNodeMapShared {
    proto: Handle,
    handler: Handle,
}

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

fn named_node_map_shared(vm: &mut Vm) -> EcmaResult<NamedNodeMapShared> {
    if let Some(shared) = get_vm_data::<NamedNodeMapShared>(vm).copied() {
        return Ok(shared);
    }
    let proto = alloc_object(vm)?;
    define_stateless_method(vm, proto, "item", named_node_map_item)?;
    define_stateless_method(vm, proto, "getNamedItem", named_node_map_get_named_item)?;
    define_stateless_method(
        vm,
        proto,
        "removeNamedItem",
        named_node_map_remove_named_item,
    )?;
    define_symbol_iterator(vm, proto, Box::new(named_node_map_iterator))?;

    let handler = alloc_object(vm)?;
    define_stateless_method(vm, handler, "get", named_node_map_proxy_get)?;
    define_stateless_method(vm, handler, "has", named_node_map_proxy_has)?;
    define_stateless_method(
        vm,
        handler,
        "getOwnPropertyDescriptor",
        named_node_map_proxy_get_own_desc,
    )?;
    define_stateless_method(vm, handler, "ownKeys", named_node_map_proxy_own_keys)?;

    pin_internal_gc_root(vm, proto);
    pin_internal_gc_root(vm, handler);
    let shared = NamedNodeMapShared { proto, handler };
    set_vm_data(vm, shared);
    Ok(shared)
}

fn build_named_node_map(
    vm: &mut Vm,
    owner: Option<ElementHandle>,
    owner_val: JsValue,
) -> EcmaResult<JsValue> {
    let shared = named_node_map_shared(vm)?;
    let target = install_host_data_object(
        vm,
        Some(shared.proto),
        NamedNodeMapData { owner, owner_val },
    )?;
    let proxy = vm.heap.alloc(HeapObject::Proxy(JsProxy {
        target: JsValue::from_handle(target),
        handler: JsValue::from_handle(shared.handler),
        revoked: false,
        callable: false,
        private_bag: None,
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

fn named_node_map_proxy_get(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let (owner, owner_val) = match get_this_data::<NamedNodeMapData>(vm, target) {
        Some(data) => (data.owner.clone(), data.owner_val),
        None => return Ok(js_undef()),
    };
    let key_val = arg(args, 1);
    let key = arg_str(vm, args, 1);
    if key == "length" {
        return Ok(js_num(read_live_attr_len(vm, &owner)? as f64));
    }
    if RESERVED_MAP_PROPS.contains(&key.as_str()) {
        return vm.get_property(target, &key);
    }
    if is_symbol_key(key_val) {
        if let Some(reflect) = vm.get_global("Reflect")
            && let Ok(get_fn) = vm.get_property(reflect, "get")
        {
            return vm.call_value(get_fn, reflect, &[target, key_val, target]);
        }
        return vm.get_property(target, &key);
    }
    if let Some(idx) = parse_attr_index(&key) {
        return match read_live_attr_at(vm, &owner, idx)? {
            Some((name, value)) => alloc_attr_object(vm, &name, &value, owner_val),
            None => Ok(js_undef()),
        };
    }
    if let Some((name, value)) = read_live_attr_by_name(vm, &owner, &key)? {
        return alloc_attr_object(vm, &name, &value, owner_val);
    }
    vm.get_property(target, &key)
}

fn named_node_map_proxy_has(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let Some(data) = get_this_data::<NamedNodeMapData>(vm, target) else {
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
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let (owner, owner_val) = match get_this_data::<NamedNodeMapData>(vm, target) {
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
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let owner = get_this_data::<NamedNodeMapData>(vm, target).and_then(|d| d.owner.clone());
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
            state
                .dom
                .note_index_attr_change(handle.slot, &orig_name, Some(prev.clone()), None);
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

struct NamedNodeMapIteratorData {
    owner: Option<ElementHandle>,
    owner_val: JsValue,
    index: usize,
}

impl HostData for NamedNodeMapIteratorData {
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

fn named_node_map_iterator_self(
    _vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    Ok(this)
}

fn named_node_map_iterator_next(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let next_attr = match get_this_data_mut::<NamedNodeMapIteratorData>(vm, this) {
        Some(data) => {
            let idx = data.index;
            data.index = idx.saturating_add(1);
            Some((data.owner.clone(), data.owner_val, idx))
        }
        None => None,
    };
    let result = alloc_object(vm)?;
    if let Some((owner, owner_val, idx)) = next_attr
        && let Some((name, value)) = read_live_attr_at(vm, &owner, idx)?
    {
        let attr = alloc_attr_object(vm, &name, &value, owner_val)?;
        set_prop(vm, result, "value", attr)?;
        set_prop(vm, result, "done", js_bool(false))?;
    } else {
        set_prop(vm, result, "value", js_undef())?;
        set_prop(vm, result, "done", js_bool(true))?;
    }
    Ok(JsValue::from_handle(result))
}

fn named_node_map_iterator(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (owner, owner_val) = match get_this_data::<NamedNodeMapData>(vm, this) {
        Some(data) => (data.owner.clone(), data.owner_val),
        None => (None, js_null()),
    };
    let iter = install_host_data_object(
        vm,
        vm.object_proto(),
        NamedNodeMapIteratorData {
            owner,
            owner_val,
            index: 0,
        },
    )?;
    define_method(vm, iter, "next", Box::new(named_node_map_iterator_next))?;
    define_symbol_iterator(vm, iter, Box::new(named_node_map_iterator_self))?;
    Ok(JsValue::from_handle(iter))
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};

    #[test]
    fn named_node_map_shared_proto_and_handler_methods_and_traps() {
        let mut dom =
            parse_html_chunked(r#"<!doctype html><html><body><div id="out"></div></body></html>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var a = document.createElement("div");
                a.setAttribute("id", "first");
                a.setAttribute("data-x", "1");
                var b = document.createElement("span");
                b.setAttribute("class", "second");
                var item0 = a.attributes.item(0).name + "=" + a.attributes.item(0).value;
                var got = a.attributes.getNamedItem("data-x").value;
                var removed = a.attributes.removeNamedItem("data-x");
                var afterLen = a.attributes.length;
                var hasId = "id" in a.attributes;
                var hasZero = "0" in a.attributes;
                var hasLen = "length" in a.attributes;
                var hasItem = "item" in a.attributes;
                var hasRemoved = "data-x" in a.attributes;
                var desc0 = Object.getOwnPropertyDescriptor(a.attributes, "0");
                var descLen = Object.getOwnPropertyDescriptor(a.attributes, "length");
                var keysA = Object.keys(a.attributes).join(",");
                var bItem = b.attributes.item(0).name + "=" + b.attributes.getNamedItem("class").value;
                var sameMethod = a.attributes.item === b.attributes.item;
                document.getElementById("out").textContent = [
                    item0,
                    got,
                    removed.name + "=" + removed.value,
                    afterLen,
                    hasId,
                    hasZero,
                    hasLen,
                    hasItem,
                    hasRemoved,
                    desc0.enumerable + ":" + desc0.value.name,
                    descLen.enumerable + ":" + descLen.value,
                    keysA,
                    bItem,
                    sameMethod,
                ].join("|");
                "#,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .expect("eval shared NamedNodeMap");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "id=first|1|data-x=1|1|true|true|true|true|false|true:id|false:1|0|class=second|true"
        );
    }

    #[test]
    fn named_node_map_symbol_iterator_spread_and_for_of() {
        let mut dom =
            parse_html_chunked(r#"<!doctype html><html><body><div id="out"></div></body></html>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var el = document.createElement("div");
                el.setAttribute("id", "box");
                el.setAttribute("data-role", "panel");
                var spread = [...el.attributes].map(function(a) { return a.name + "=" + a.value; });
                var looped = [];
                for (const { name, value } of el.attributes) {
                    looped.push(name + ":" + value);
                }
                document.getElementById("out").textContent = spread.join(",") + "|" + looped.join(",");
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval NamedNodeMap iterator");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "id=box,data-role=panel|id:box,data-role:panel"
        );
    }
}

//! `Element.prototype.attributes` (`NamedNodeMap`) implementation.

use std::any::Any;
use std::collections::HashMap;

use ecmar::heap::{HeapObject, JsProxy};
use ecmar::{EcmaResult, Handle, HeapKind, HostData, JsValue, Vm};

use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, alloc_object_with_proto, arg, arg_str, define_accessor,
    define_method, define_stateless_method, define_symbol_iterator, dom_exception, get_this_data,
    get_this_data_mut, get_vm_data, get_vm_data_mut, install_host_data_object, js_bool, js_null,
    js_num, js_str, js_undef, pin_internal_gc_root, set_prop, set_vm_data,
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
            .is_some_and(crate::dom::NodeSlot::is_real_element)
    })?;
    let owner = is_element.then_some(handle);
    build_named_node_map(vm, owner, this)
}

fn named_node_map_shared(vm: &mut Vm) -> EcmaResult<NamedNodeMapShared> {
    if let Some(shared) = get_vm_data::<NamedNodeMapShared>(vm).copied() {
        return Ok(shared);
    }
    let proto = match crate::js::dom_constructors::dom_interface_protos(vm)
        .and_then(|p| p.named_node_map_proto)
    {
        Some(p) => p,
        None => alloc_object(vm)?,
    };
    crate::js::ecmar_rt::define_to_string_tag(vm, proto, "NamedNodeMap")?;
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
        NamedNodeMapData {
            owner: owner.clone(),
            owner_val,
        },
    )?;
    let proxy = vm.heap.alloc(HeapObject::Proxy(JsProxy {
        target: JsValue::from_handle(target),
        handler: JsValue::from_handle(shared.handler),
        revoked: false,
        callable: false,
        private_bag: None,
    }))?;
    if let Some(ref h) = owner {
        crate::js::ecmar_rt::register_detached_helper_if_detached(vm, h.doc_id, h.slot, proxy);
    }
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
    let receiver = args.get(2).copied().unwrap_or(target);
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
        return match target.as_handle() {
            Some(th) => crate::js::ecmar_rt::get_property_with_receiver(vm, th, &key, receiver),
            None => vm.get_property(target, &key),
        };
    }
    if is_symbol_key(key_val) {
        if let Some(reflect) = vm.get_global("Reflect")
            && let Ok(get_fn) = vm.get_property(reflect, "get")
        {
            return vm.call_value(get_fn, reflect, &[target, key_val, receiver]);
        }
        return vm.get_property(target, &key);
    }
    if let Some(idx) = parse_attr_index(&key) {
        return match read_live_attr_at(vm, &owner, idx)? {
            Some((name, _value)) => match &owner {
                Some(h) => get_or_alloc_owned_attr(vm, h, owner_val, &name),
                None => alloc_attr_object(vm, &name, "", owner_val),
            },
            None => Ok(js_undef()),
        };
    }
    if let Some((name, _value)) = read_live_attr_by_name(vm, &owner, &key)? {
        return match &owner {
            Some(h) => get_or_alloc_owned_attr(vm, h, owner_val, &name),
            None => alloc_attr_object(vm, &name, "", owner_val),
        };
    }
    match target.as_handle() {
        Some(th) => crate::js::ecmar_rt::get_property_with_receiver(vm, th, &key, receiver),
        None => vm.get_property(target, &key),
    }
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

type AttrCacheKey = (Option<u32>, u32, u32, String);

#[derive(Default)]
struct AttrObjectCache {
    entries: HashMap<AttrCacheKey, Handle>,
}

impl HostData for AttrObjectCache {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for &handle in self.entries.values() {
            visitor(JsValue::from_handle(handle));
        }
    }
}

#[derive(Clone, Copy)]
struct AttrObjectCacheRoot(Handle);

#[derive(Default)]
struct AttrNamespaceStore {
    entries: HashMap<AttrCacheKey, String>,
}

fn ensure_attr_cache_root(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<AttrObjectCacheRoot>(vm).map(|r| r.0) {
        return Ok(root);
    }
    let root = install_host_data_object(vm, None, AttrObjectCache::default())?;
    pin_internal_gc_root(vm, root);
    set_vm_data(vm, AttrObjectCacheRoot(root));
    Ok(root)
}

/// Look up `window.Attr.prototype` if registered.
pub(in crate::js::dom_extras) fn attr_proto(vm: &mut Vm) -> Option<Handle> {
    vm.get_global("Attr")
        .and_then(|v| v.as_handle())
        .and_then(|ctor| crate::js::ecmar_rt::get_prop(vm, ctor, "prototype").ok())
        .and_then(|v| v.as_handle())
}

/// Record (or clear) the namespace URI for an element attribute.
pub(in crate::js::dom_extras) fn record_attr_ns(
    vm: &mut Vm,
    owner: &ElementHandle,
    attr_name: &str,
    ns: Option<&str>,
) {
    let key = (
        owner.doc_id,
        owner.slot,
        owner.generation,
        attr_name.to_ascii_lowercase(),
    );
    if let Some(store) = get_vm_data_mut::<AttrNamespaceStore>(vm) {
        match ns {
            Some(uri) if !uri.is_empty() => {
                store.entries.insert(key, uri.to_owned());
            }
            _ => {
                store.entries.remove(&key);
            }
        }
    } else if let Some(uri) = ns.filter(|s| !s.is_empty()) {
        let mut store = AttrNamespaceStore::default();
        store.entries.insert(key, uri.to_owned());
        set_vm_data(vm, store);
    }
}

/// Look up the recorded namespace URI for an element attribute.
pub(in crate::js::dom_extras) fn lookup_attr_ns(
    vm: &Vm,
    owner: &ElementHandle,
    attr_name: &str,
) -> Option<String> {
    let key = (
        owner.doc_id,
        owner.slot,
        owner.generation,
        attr_name.to_ascii_lowercase(),
    );
    get_vm_data::<AttrNamespaceStore>(vm).and_then(|s| s.entries.get(&key).cloned())
}

/// Cache an `Attr` JS object under `(owner, attr_name)`.
pub(in crate::js::dom_extras) fn cache_owned_attr(
    vm: &mut Vm,
    owner: &ElementHandle,
    attr_name: &str,
    attr_obj: Handle,
) -> EcmaResult<()> {
    let root = ensure_attr_cache_root(vm)?;
    let key = (
        owner.doc_id,
        owner.slot,
        owner.generation,
        attr_name.to_ascii_lowercase(),
    );
    if let Some(cache) = vm.host_data_mut::<AttrObjectCache>(root) {
        cache.entries.insert(key, attr_obj);
    }
    Ok(())
}

/// Return the cached live `Attr` JS object for `(owner, attr_name)`, creating one if absent.
pub(in crate::js::dom_extras) fn get_or_alloc_owned_attr(
    vm: &mut Vm,
    owner: &ElementHandle,
    owner_val: JsValue,
    attr_name: &str,
) -> EcmaResult<JsValue> {
    let root = ensure_attr_cache_root(vm)?;
    let key = (
        owner.doc_id,
        owner.slot,
        owner.generation,
        attr_name.to_ascii_lowercase(),
    );
    if let Some(cached) = vm
        .host_data::<AttrObjectCache>(root)
        .and_then(|c| c.entries.get(&key).copied())
    {
        return Ok(JsValue::from_handle(cached));
    }
    let proto = attr_proto(vm);
    let attr = alloc_object_with_proto(vm, proto)?;
    let (prefix, local) = match attr_name.split_once(':') {
        Some((p, l)) => (Some(p), l),
        None => (None, attr_name),
    };
    let name_val = js_str(vm, attr_name)?;
    let local_val = js_str(vm, local)?;
    let pfx_val = match prefix {
        Some(p) => js_str(vm, p)?,
        None => js_null(),
    };
    let ns_val = match lookup_attr_ns(vm, owner, attr_name) {
        Some(uri) => js_str(vm, &uri)?,
        None => js_null(),
    };
    for (k, v) in [
        ("name", name_val),
        ("localName", local_val),
        ("nodeName", name_val),
        ("prefix", pfx_val),
        ("namespaceURI", ns_val),
    ] {
        let _ = vm.define_property(attr, k, v, ecmar::PropertyAttributes::DATA_DEFAULT);
    }
    let _ = crate::js::ecmar_rt::define_readonly_prop(vm, attr, "nodeType", js_num(2.0));
    set_prop(vm, attr, "specified", js_bool(true))?;
    set_prop(vm, attr, "ownerElement", owner_val)?;
    for prop_name in ["value", "nodeValue", "textContent"] {
        let hg = owner.clone();
        let ng = attr_name.to_owned();
        let hs = owner.clone();
        let ns = attr_name.to_owned();
        define_accessor(
            vm,
            attr,
            prop_name,
            Some(Box::new(move |vm, _, _| {
                let val = with_doc_dom(vm, hg.doc_id, |state| {
                    state
                        .dom
                        .get_checked(hg.slot, hg.generation)
                        .and_then(|n| n.attr(&ng))
                        .unwrap_or("")
                        .to_owned()
                })?;
                js_str(vm, &val)
            })),
            Some(Box::new(move |vm, _, args| {
                let new_val = arg_str(vm, args, 0);
                with_doc_dom(vm, hs.doc_id, |state| {
                    if let Some(node) = state.dom.get_mut(hs.slot)
                        && node.generation == hs.generation
                    {
                        let old = node.attr(&ns).map(str::to_owned);
                        node.set_attr(&ns, new_val.clone());
                        state
                            .dom
                            .note_index_attr_change(hs.slot, &ns, old, Some(new_val));
                        state.dom_mutated = true;
                    }
                })?;
                Ok(js_undef())
            })),
        )?;
    }
    if let Some(cache) = vm.host_data_mut::<AttrObjectCache>(root) {
        cache.entries.insert(key, attr);
    }
    crate::js::ecmar_rt::register_detached_helper_if_detached(vm, owner.doc_id, owner.slot, attr);
    Ok(JsValue::from_handle(attr))
}

fn alloc_attr_object(
    vm: &mut Vm,
    name: &str,
    value: &str,
    owner_val: JsValue,
) -> EcmaResult<JsValue> {
    let proto = attr_proto(vm);
    let attr = alloc_object_with_proto(vm, proto)?;
    let name_val = js_str(vm, name)?;
    let value_val = js_str(vm, value)?;
    let _ = vm.define_property(
        attr,
        "name",
        name_val,
        ecmar::PropertyAttributes::DATA_DEFAULT,
    );
    let _ = vm.define_property(
        attr,
        "localName",
        name_val,
        ecmar::PropertyAttributes::DATA_DEFAULT,
    );
    let _ = vm.define_property(
        attr,
        "nodeName",
        name_val,
        ecmar::PropertyAttributes::DATA_DEFAULT,
    );
    let _ = vm.define_property(
        attr,
        "value",
        value_val,
        ecmar::PropertyAttributes::DATA_DEFAULT,
    );
    let _ = vm.define_property(
        attr,
        "nodeValue",
        value_val,
        ecmar::PropertyAttributes::DATA_DEFAULT,
    );
    let _ = vm.define_property(
        attr,
        "textContent",
        value_val,
        ecmar::PropertyAttributes::DATA_DEFAULT,
    );
    let _ = crate::js::ecmar_rt::define_readonly_prop(vm, attr, "nodeType", js_num(2.0));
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
        Some((name, value)) => match &owner {
            Some(h) => get_or_alloc_owned_attr(vm, h, owner_val, &name),
            None => alloc_attr_object(vm, &name, &value, owner_val),
        },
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
        Some((name, value)) => match &owner {
            Some(h) => get_or_alloc_owned_attr(vm, h, owner_val, &name),
            None => alloc_attr_object(vm, &name, &value, owner_val),
        },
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

    #[test]
    fn owned_attr_wrapper_works_in_strict_mode_and_remove_attribute_node() {
        let mut dom =
            parse_html_chunked(r#"<!doctype html><html><body><div id="out"></div></body></html>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                "use strict";
                const el = document.createElement("div");
                el.setAttribute("id", "box");
                el.setAttribute("data-role", "panel");
                const first = el.attributes[0];
                const meta = [
                    first.name,
                    first.localName,
                    first.nodeName,
                    String(first.prefix),
                    String(first.namespaceURI),
                    String(first.nodeType),
                ].join(":");
                while (el.attributes.length) {
                    el.removeAttributeNode(el.attributes[0]);
                }
                document.getElementById("out").textContent = meta + "|" + el.attributes.length;
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval strict owned Attr");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "id:id:id:null:null:2|0"
        );
    }

    #[test]
    fn get_attribute_ns_matches_uppercase_prefix_and_unicode_local_names() {
        let mut dom =
            parse_html_chunked(r#"<!doctype html><html><body><div id="out"></div></body></html>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var el = document.createElement("div");
                el.setAttributeNS("http://FOO", "ABC:abc", "v1");
                el.setAttributeNS("http://FOO", "Abc:ä", "v2");
                el.setAttributeNS("http://FOO", "ABC:Ä", "v3");
                document.getElementById("out").textContent = [
                    el.getAttributeNS("http://FOO", "abc"),
                    el.getAttributeNS("http://FOO", "ä"),
                    el.getAttributeNS("http://FOO", "Ä"),
                    el.hasAttributeNS("http://FOO", "abc"),
                    el.hasAttributeNS("http://BAR", "abc"),
                ].join("|");
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval getAttributeNS case");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(dom.text_content(out_slot.slot_index), "v1|v2|v3|true|false");
    }
}

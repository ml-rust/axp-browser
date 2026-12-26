//! `DOMStringMap` (`element.dataset`) proxy and cache helpers.

use std::any::Any;
use std::collections::HashMap;

use ecmar::heap::{HeapObject, JsProxy};
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::ecmar_rt::{
    MAX_ELEMENT_WRAPPERS, WrapperCacheKey, alloc_array, alloc_object, arg, arg_str, define_method,
    get_vm_data, install_host_data_object, js_bool, js_str, js_undef, pin_internal_gc_root,
    set_prop, set_vm_data, throw_dom_exception,
};
use crate::js::element::{read_handle_from_value, require_live_handle};
use crate::js::iframe::with_doc_dom;

#[derive(Clone, Copy)]
struct DatasetSharedRoot(Handle);

#[derive(Clone, Copy)]
struct DatasetProxyCacheRoot(Handle);

struct DatasetProxyData {
    element: crate::js::element::ElementHandle,
    owner_wrapper: Option<Handle>,
}

impl HostData for DatasetProxyData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        if let Some(h) = self.owner_wrapper {
            visitor(JsValue::from_handle(h));
        }
    }
}

fn read_dataset_handle(vm: &Vm, val: JsValue) -> Option<crate::js::element::ElementHandle> {
    let h = val.as_handle()?;
    let target = crate::js::element::unwrap_proxy_target(vm, h);
    vm.host_data::<DatasetProxyData>(target)
        .map(|d| d.element.clone())
        .or_else(|| read_handle_from_value(vm, val))
}

#[derive(Default)]
struct DatasetProxyCache {
    entries: HashMap<WrapperCacheKey, Handle>,
}

impl HostData for DatasetProxyCache {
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

fn data_attr_key(prop: &str) -> String {
    let mut out = String::with_capacity(5 + prop.len());
    out.push_str("data-");
    for ch in prop.chars() {
        if ch.is_ascii_uppercase() {
            out.push('-');
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

fn is_invalid_dataset_key(prop: &str) -> bool {
    let bytes = prop.as_bytes();
    for i in 0..bytes.len().saturating_sub(1) {
        if bytes[i] == b'-' && bytes[i + 1].is_ascii_lowercase() {
            return true;
        }
    }
    false
}

fn dataset_symbol_key(vm: &Vm, val: JsValue) -> Option<String> {
    let h = val.as_handle()?;
    if h.kind() != ecmar::HeapKind::Symbol {
        return None;
    }
    let sym = vm.heap.symbol(h)?;
    Some(format!("\u{0001}__sym_{}", sym.id))
}

fn exact_data_attr<'a>(node: &'a crate::dom::NodeSlot, attr: &str) -> Option<&'a str> {
    node.attrs
        .iter()
        .find(|(k, _)| k.as_str() == attr)
        .map(|(_, v)| v.as_str())
}

fn dataset_get(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let key_val = arg(args, 1);
    if let Some(sym_key) = dataset_symbol_key(vm, key_val) {
        let Some(target_h) = target.as_handle() else {
            return Ok(js_undef());
        };
        let receiver = args.get(2).copied().unwrap_or(target);
        return crate::js::ecmar_rt::get_property_with_receiver(vm, target_h, &sym_key, receiver);
    }
    let Some(h) = read_dataset_handle(vm, target) else {
        return Ok(js_undef());
    };
    let prop = arg_str(vm, args, 1);
    if is_invalid_dataset_key(&prop) {
        return Ok(js_undef());
    }
    let attr = data_attr_key(&prop);
    let val = with_doc_dom(vm, h.doc_id, |st| {
        st.dom
            .get_checked(h.slot, h.generation)
            .and_then(|n| exact_data_attr(n, &attr))
            .map(str::to_owned)
    })?;
    match val {
        Some(v) => js_str(vm, &v),
        None => Ok(js_undef()),
    }
}

fn dataset_set(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let key_val = arg(args, 1);
    if let Some(sym_key) = dataset_symbol_key(vm, key_val) {
        let val = arg(args, 2);
        vm.set_property(target, &sym_key, val)?;
        return Ok(js_bool(true));
    }
    let Some(h) = read_dataset_handle(vm, target) else {
        return Ok(js_bool(false));
    };
    let prop = arg_str(vm, args, 1);
    if is_invalid_dataset_key(&prop) {
        return Err(throw_dom_exception(
            vm,
            "SyntaxError",
            &format!(
                "Failed to set the '{prop}' property on 'DOMStringMap': '{prop}' is not a valid property name."
            ),
        ));
    }
    let (attr, val) = (data_attr_key(&prop), arg_str(vm, args, 2));
    with_doc_dom(vm, h.doc_id, |st| {
        let diff = st
            .dom
            .get_checked(h.slot, h.generation)
            .is_some_and(|n| n.attr(&attr) != Some(&val));
        if diff && let Some(n) = st.dom.get_mut(h.slot) {
            n.set_attr(&attr, val);
            st.dom_mutated = true;
        }
    })?;
    Ok(js_bool(true))
}

fn attr_to_dataset_key(attr: &str) -> Option<String> {
    let rest = attr.strip_prefix("data-")?;
    if rest.bytes().any(|b| b.is_ascii_uppercase()) {
        return None;
    }
    let mut out = String::with_capacity(rest.len());
    let mut chars = rest.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '-'
            && let Some(&next) = chars.peek()
            && next.is_ascii_lowercase()
        {
            out.push(next.to_ascii_uppercase());
            let _ = chars.next();
        } else {
            out.push(ch);
        }
    }
    Some(out)
}

fn dataset_has(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let key_val = arg(args, 1);
    if key_val
        .as_handle()
        .is_some_and(|h| h.kind() == ecmar::HeapKind::Symbol)
    {
        return Ok(js_bool(false));
    }
    let Some(h) = read_dataset_handle(vm, target) else {
        return Ok(js_bool(false));
    };
    let prop = arg_str(vm, args, 1);
    if is_invalid_dataset_key(&prop) {
        return Ok(js_bool(false));
    }
    let attr = data_attr_key(&prop);
    let exists = with_doc_dom(vm, h.doc_id, |st| {
        st.dom
            .get_checked(h.slot, h.generation)
            .is_some_and(|n| exact_data_attr(n, &attr).is_some())
    })?;
    Ok(js_bool(exists))
}

fn dataset_delete(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let key_val = arg(args, 1);
    if key_val
        .as_handle()
        .is_some_and(|h| h.kind() == ecmar::HeapKind::Symbol)
    {
        return Ok(js_bool(true));
    }
    let Some(h) = read_dataset_handle(vm, target) else {
        return Ok(js_bool(false));
    };
    let prop = arg_str(vm, args, 1);
    if is_invalid_dataset_key(&prop) {
        return Ok(js_bool(true));
    }
    let attr = data_attr_key(&prop);
    with_doc_dom(vm, h.doc_id, |st| {
        if let Some(n) = st
            .dom
            .get_mut(h.slot)
            .filter(|n| n.generation == h.generation)
            && n.remove_attr(&attr)
        {
            st.dom_mutated = true;
        }
    })?;
    Ok(js_bool(true))
}

fn dataset_own_keys(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(h) = read_dataset_handle(vm, arg(args, 0)) else {
        return Ok(JsValue::from_handle(alloc_array(vm, Vec::new())?));
    };
    let names = with_doc_dom(vm, h.doc_id, |st| {
        st.dom
            .get_checked(h.slot, h.generation)
            .map(|n| {
                n.attrs
                    .iter()
                    .filter_map(|(k, _)| attr_to_dataset_key(k))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    })?;
    let mut keys = Vec::with_capacity(names.len());
    for name in names {
        keys.push(js_str(vm, &name)?);
    }
    Ok(JsValue::from_handle(alloc_array(vm, keys)?))
}

fn dataset_get_own_prop_desc(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let key_val = arg(args, 1);
    if key_val
        .as_handle()
        .is_some_and(|h| h.kind() == ecmar::HeapKind::Symbol)
    {
        return Ok(js_undef());
    }
    let Some(h) = read_dataset_handle(vm, target) else {
        return Ok(js_undef());
    };
    let prop = arg_str(vm, args, 1);
    if is_invalid_dataset_key(&prop) {
        return Ok(js_undef());
    }
    let attr = data_attr_key(&prop);
    let val = with_doc_dom(vm, h.doc_id, |st| {
        st.dom
            .get_checked(h.slot, h.generation)
            .and_then(|n| exact_data_attr(n, &attr))
            .map(str::to_owned)
    })?;
    let Some(v) = val else {
        return Ok(js_undef());
    };
    let desc = alloc_object(vm)?;
    let js_v = js_str(vm, &v)?;
    set_prop(vm, desc, "value", js_v)?;
    set_prop(vm, desc, "writable", js_bool(true))?;
    set_prop(vm, desc, "enumerable", js_bool(true))?;
    set_prop(vm, desc, "configurable", js_bool(true))?;
    Ok(JsValue::from_handle(desc))
}

fn ensure_dataset_handler(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<DatasetSharedRoot>(vm).copied() {
        return Ok(root.0);
    }
    let handler = alloc_object(vm)?;
    define_method(vm, handler, "get", Box::new(dataset_get))?;
    define_method(vm, handler, "set", Box::new(dataset_set))?;
    define_method(vm, handler, "has", Box::new(dataset_has))?;
    define_method(vm, handler, "deleteProperty", Box::new(dataset_delete))?;
    define_method(vm, handler, "ownKeys", Box::new(dataset_own_keys))?;
    define_method(
        vm,
        handler,
        "getOwnPropertyDescriptor",
        Box::new(dataset_get_own_prop_desc),
    )?;
    pin_internal_gc_root(vm, handler);
    set_vm_data(vm, DatasetSharedRoot(handler));
    Ok(handler)
}

fn ensure_dataset_proxy_cache(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<DatasetProxyCacheRoot>(vm).copied() {
        return Ok(root.0);
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::new(DatasetProxyCache::default()))?;
    pin_internal_gc_root(vm, holder);
    set_vm_data(vm, DatasetProxyCacheRoot(holder));
    Ok(holder)
}

/// Evict cached `dataset` proxies belonging to child iframe `doc_id`.
pub(crate) fn evict_doc_dataset_proxies(vm: &mut Vm, doc_id: u32) {
    if let Some(root) = get_vm_data::<DatasetProxyCacheRoot>(vm).copied()
        && let Some(cache) = vm.host_data_mut::<DatasetProxyCache>(root.0)
    {
        cache.entries.retain(|(d, _, _), _| *d != Some(doc_id));
    }
}

pub(super) fn el_get_dataset(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let key: WrapperCacheKey = (handle.doc_id, handle.slot, handle.generation);
    if let Some(root) = get_vm_data::<DatasetProxyCacheRoot>(vm).copied()
        && let Some(cache) = vm.host_data::<DatasetProxyCache>(root.0)
        && let Some(&cached) = cache.entries.get(&key)
    {
        return Ok(JsValue::from_handle(cached));
    }
    let proto = crate::js::dom_constructors::dom_interface_protos(vm)
        .and_then(|p| p.dom_string_map_proto)
        .or_else(|| vm.object_proto());
    let target = install_host_data_object(
        vm,
        proto,
        DatasetProxyData {
            element: handle.clone(),
            owner_wrapper: this.as_handle(),
        },
    )?;
    let handler = ensure_dataset_handler(vm)?;
    let proxy = vm.heap.alloc(HeapObject::Proxy(JsProxy {
        target: JsValue::from_handle(target),
        handler: JsValue::from_handle(handler),
        revoked: false,
        callable: false,
        private_bag: None,
    }))?;
    let root = ensure_dataset_proxy_cache(vm)?;
    if let Some(cache) = vm.host_data_mut::<DatasetProxyCache>(root)
        && (cache.entries.len() < MAX_ELEMENT_WRAPPERS || cache.entries.contains_key(&key))
    {
        cache.entries.insert(key, proxy);
    }
    Ok(JsValue::from_handle(proxy))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::parse_html_chunked;
    use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};

    #[test]
    fn attr_to_dataset_key_rejects_ascii_uppercase() {
        assert_eq!(
            attr_to_dataset_key("data-foo-bar").as_deref(),
            Some("fooBar")
        );
        assert_eq!(attr_to_dataset_key("data-Foo"), None);
        assert_eq!(attr_to_dataset_key("data-foo-Bar"), None);
        assert_eq!(attr_to_dataset_key("aria-label"), None);
    }

    #[test]
    fn dataset_invalid_names_return_undefined_and_false_in_operator() {
        let mut dom =
            parse_html_chunked("<!doctype html><html><body><div id='out'></div></body></html>");
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        let script = r#"
            const cases = [
                ["aria-label", "label"],
                ["title", ""],
                ["class", ""],
                ["dataxfoo", "foo"],
                ["data-Foo", "Foo"],
                ["data-foo-bar", "foo-bar"],
                ["data-foo-bar-baz", "foo-barBaz"],
            ];
            let ok = 0;
            for (const [attr, prop] of cases) {
                const el = document.createElement("div");
                el.setAttributeNS(null, attr, "value");
                if (el.dataset[prop] === undefined && !(prop in el.dataset)) {
                    ok++;
                }
            }
            document.getElementById("out").textContent = String(ok) + "/" + cases.length;
        "#;
        realm
            .eval_script(&mut dom, script, JsLimits::default(), None, None, &cache)
            .expect("eval dataset test");
        let out = dom
            .iter_slots()
            .find(|n| n.attr("id") == Some("out"))
            .expect("out element");
        assert_eq!(dom.text_content(out.slot_index), "7/7");
    }
}

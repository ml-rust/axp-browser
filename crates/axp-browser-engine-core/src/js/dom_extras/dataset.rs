//! `DOMStringMap` (`element.dataset`) `HostCollection` backend and cache helpers.

use std::any::Any;
use std::collections::HashMap;
use std::rc::Rc;

use ecmar::{EcmaResult, Handle, HostCollection, HostData, JsValue, Vm};

use crate::js::ecmar_rt::{
    MAX_ELEMENT_WRAPPERS, WrapperCacheKey, alloc_object_with_proto, get_vm_data, js_str,
    pin_internal_gc_root, set_vm_data, throw_dom_exception,
};
use crate::js::element::require_live_handle;
use crate::js::iframe::with_doc_dom;

#[derive(Clone, Copy)]
struct DatasetProxyCacheRoot(Handle);

struct DatasetHostCollection {
    element: crate::js::element::ElementHandle,
    owner_wrapper: Option<Handle>,
}

impl HostData for DatasetHostCollection {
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

impl HostCollection for DatasetHostCollection {
    fn supports_indexed(&self) -> bool {
        false
    }

    fn length(&self, _vm: &mut Vm, _this: Handle) -> EcmaResult<u32> {
        Ok(0)
    }

    fn get_index(&self, _vm: &mut Vm, _this: Handle, _index: u32) -> EcmaResult<Option<JsValue>> {
        Ok(None)
    }

    fn supports_named(&self) -> bool {
        true
    }

    fn named_writable(&self) -> bool {
        true
    }

    fn named_enumerable(&self) -> bool {
        true
    }

    fn override_builtins(&self) -> bool {
        true
    }

    fn supported_names(&self, vm: &mut Vm, _this: Handle) -> EcmaResult<Vec<String>> {
        with_doc_dom(vm, self.element.doc_id, |st| {
            st.dom
                .get_checked(self.element.slot, self.element.generation)
                .map(|n| {
                    n.attrs
                        .iter()
                        .filter_map(|(k, _)| attr_to_dataset_key(k))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        })
    }

    fn get_named(&self, vm: &mut Vm, _this: Handle, name: &str) -> EcmaResult<Option<JsValue>> {
        if is_invalid_dataset_key(name) {
            return Ok(None);
        }
        let attr = data_attr_key(name);
        let val = with_doc_dom(vm, self.element.doc_id, |st| {
            st.dom
                .get_checked(self.element.slot, self.element.generation)
                .and_then(|n| exact_data_attr(n, &attr))
                .map(str::to_owned)
        })?;
        match val {
            Some(v) => Ok(Some(js_str(vm, &v)?)),
            None => Ok(None),
        }
    }

    fn set_named(
        &self,
        vm: &mut Vm,
        _this: Handle,
        name: &str,
        value: JsValue,
    ) -> EcmaResult<Option<bool>> {
        if is_invalid_dataset_key(name) {
            return Err(throw_dom_exception(
                vm,
                "SyntaxError",
                &format!(
                    "Failed to set the '{name}' property on 'DOMStringMap': '{name}' is not a valid property name."
                ),
            ));
        }
        let (attr, val) = (data_attr_key(name), vm.format_value(value));
        with_doc_dom(vm, self.element.doc_id, |st| {
            let diff = st
                .dom
                .get_checked(self.element.slot, self.element.generation)
                .is_some_and(|n| n.attr(&attr) != Some(&val));
            if diff && let Some(n) = st.dom.get_mut(self.element.slot) {
                n.set_attr(&attr, val);
                st.dom_mutated = true;
            }
        })?;
        Ok(Some(true))
    }

    fn delete_named(&self, vm: &mut Vm, _this: Handle, name: &str) -> EcmaResult<Option<bool>> {
        if is_invalid_dataset_key(name) {
            return Ok(Some(true));
        }
        let attr = data_attr_key(name);
        with_doc_dom(vm, self.element.doc_id, |st| {
            if let Some(n) = st
                .dom
                .get_mut(self.element.slot)
                .filter(|n| n.generation == self.element.generation)
                && n.remove_attr(&attr)
            {
                st.dom_mutated = true;
            }
        })?;
        Ok(Some(true))
    }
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

fn exact_data_attr<'a>(node: &'a crate::dom::NodeSlot, attr: &str) -> Option<&'a str> {
    node.attrs
        .iter()
        .find(|(k, _)| k.as_str() == attr)
        .map(|(_, v)| v.as_str())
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

/// Evict cached `dataset` objects belonging to child iframe `doc_id`.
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
    let obj = alloc_object_with_proto(vm, proto)?;
    let coll: Rc<dyn HostCollection> = Rc::new(DatasetHostCollection {
        element: handle,
        owner_wrapper: this.as_handle(),
    });
    vm.set_host_collection(obj, coll)?;
    let root = ensure_dataset_proxy_cache(vm)?;
    if let Some(cache) = vm.host_data_mut::<DatasetProxyCache>(root)
        && (cache.entries.len() < MAX_ELEMENT_WRAPPERS || cache.entries.contains_key(&key))
    {
        cache.entries.insert(key, obj);
    }
    Ok(JsValue::from_handle(obj))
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

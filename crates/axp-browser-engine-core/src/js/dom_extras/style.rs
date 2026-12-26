//! Live `CSSStyleDeclaration` proxy backed by an element's inline `style` attribute.

use std::any::Any;
use std::borrow::Cow;

use ecmar::heap::{HeapObject, JsProxy};
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::ecmar_rt::{
    EcmarWrapperCache, MAX_ELEMENT_WRAPPERS, WrapperCacheKey, alloc_object, arg, arg_str,
    define_method, define_readonly_prop, get_prop, get_vm_data, install_host_data_object, js_bool,
    js_num, js_str, js_undef, pin_internal_gc_root, set_vm_data,
};
use crate::js::element::{ElementHandle, read_handle_from_value, require_live_handle};
use crate::js::iframe::with_doc_dom;

#[derive(Clone, Copy)]
struct StyleSharedRoot(Handle);

#[derive(Clone, Copy)]
struct StyleProxyCacheRoot(Handle);

fn ensure_style_proxy_cache(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<StyleProxyCacheRoot>(vm).copied() {
        return Ok(root.0);
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::new(EcmarWrapperCache::new()))?;
    pin_internal_gc_root(vm, holder);
    set_vm_data(vm, StyleProxyCacheRoot(holder));
    Ok(holder)
}

/// Evict cached inline `style` proxies belonging to child iframe `doc_id`.
pub(crate) fn evict_doc_style_proxies(vm: &mut Vm, doc_id: u32) {
    if let Some(root) = get_vm_data::<StyleProxyCacheRoot>(vm).copied()
        && let Some(cache) = vm.host_data_mut::<EcmarWrapperCache>(root.0)
    {
        cache.evict(|(d, _, _)| *d == Some(doc_id));
    }
}

#[derive(Clone, Copy)]
struct StyleShared {
    proto: Handle,
    handler: Handle,
}

impl HostData for StyleShared {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        visitor(JsValue::from_handle(self.proto));
        visitor(JsValue::from_handle(self.handler));
    }
}

fn ensure_style_shared(vm: &mut Vm) -> EcmaResult<StyleShared> {
    if let Some(root) = get_vm_data::<StyleSharedRoot>(vm).copied()
        && let Some(shared) = vm.host_data::<StyleShared>(root.0).copied()
    {
        return Ok(shared);
    }
    let proto = match crate::js::dom_constructors::dom_interface_protos(vm)
        .and_then(|p| p.css_style_declaration_proto)
    {
        Some(p) => p,
        None => alloc_object(vm)?,
    };
    crate::js::ecmar_rt::define_to_string_tag(vm, proto, "CSSStyleDeclaration")?;
    define_readonly_prop(vm, proto, "length", js_num(0.0))?;
    define_method(
        vm,
        proto,
        "getPropertyValue",
        Box::new(style_get_property_value),
    )?;
    define_method(vm, proto, "setProperty", Box::new(style_set_property))?;
    define_method(vm, proto, "removeProperty", Box::new(style_remove_property))?;
    define_method(vm, proto, "item", Box::new(style_item))?;

    let handler = alloc_object(vm)?;
    define_method(vm, handler, "get", Box::new(style_proxy_get))?;
    define_method(vm, handler, "set", Box::new(style_proxy_set))?;

    let shared = StyleShared { proto, handler };
    let holder = install_host_data_object(vm, None, shared)?;
    pin_internal_gc_root(vm, holder);
    set_vm_data(vm, StyleSharedRoot(holder));
    Ok(shared)
}

/// Property getter for `el.style`.
pub(crate) fn element_get_style(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let proxy = build_element_style_proxy(vm, handle)?;
    Ok(JsValue::from_handle(proxy))
}

struct StyleProxyData {
    element: ElementHandle,
    owner_wrapper: Option<Handle>,
}

impl HostData for StyleProxyData {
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

fn read_style_handle(vm: &Vm, val: JsValue) -> Option<ElementHandle> {
    let h = val.as_handle()?;
    let target = crate::js::element::unwrap_proxy_target(vm, h);
    vm.host_data::<StyleProxyData>(target)
        .map(|d| d.element.clone())
        .or_else(|| read_handle_from_value(vm, val))
}

pub(super) fn build_element_style_proxy(vm: &mut Vm, handle: ElementHandle) -> EcmaResult<Handle> {
    let key: WrapperCacheKey = (handle.doc_id, handle.slot, handle.generation);
    if let Some(root) = get_vm_data::<StyleProxyCacheRoot>(vm).copied()
        && let Some(cache) = vm.host_data::<EcmarWrapperCache>(root.0)
        && let Some(cached) = cache.get(&key)
    {
        return Ok(cached);
    }
    let shared = ensure_style_shared(vm)?;
    let target = install_host_data_object(
        vm,
        Some(shared.proto),
        StyleProxyData {
            element: handle.clone(),
            owner_wrapper: crate::js::ecmar_rt::get_cached_wrapper(vm, key),
        },
    )?;
    let proxy = vm.heap.alloc(HeapObject::Proxy(JsProxy {
        target: JsValue::from_handle(target),
        handler: JsValue::from_handle(shared.handler),
        revoked: false,
        callable: false,
        private_bag: None,
    }))?;
    let root = ensure_style_proxy_cache(vm)?;
    if let Some(cache) = vm.host_data_mut::<EcmarWrapperCache>(root)
        && (cache.len() < MAX_ELEMENT_WRAPPERS || cache.get(&key).is_some())
    {
        cache.insert(key, proxy);
    }
    Ok(proxy)
}

fn style_proxy_get(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let Some(target_obj) = target.as_handle() else {
        return Ok(js_undef());
    };
    let key_val = arg(args, 1);
    if let Some(h) = key_val.as_handle()
        && h.kind() == ecmar::HeapKind::Symbol
    {
        let receiver = args.get(2).copied().unwrap_or(target);
        let Some(sym) = vm.heap.symbol(h) else {
            return Ok(js_undef());
        };
        let sym_key = format!("\u{0001}__sym_{}", sym.id);
        return crate::js::ecmar_rt::get_property_with_receiver(vm, target_obj, &sym_key, receiver);
    }
    let prop_str = arg_str(vm, args, 1);
    if matches!(
        prop_str.as_str(),
        "getPropertyValue" | "setProperty" | "removeProperty" | "item" | "length"
    ) {
        return get_prop(vm, target_obj, &prop_str);
    }
    let Some(handle) = read_style_handle(vm, target) else {
        return Ok(js_undef());
    };
    if prop_str == "cssText" {
        let css = read_style_attr(vm, &handle);
        return js_str(vm, &css);
    }
    let kebab = camel_to_kebab(&prop_str);
    let val = get_style_prop(vm, &handle, &kebab);
    let val = if val.is_empty() && kebab.starts_with("padding") {
        "0px".to_owned()
    } else {
        val
    };
    js_str(vm, &val)
}

fn style_proxy_set(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let key_val = arg(args, 1);
    if let Some(h) = key_val.as_handle()
        && h.kind() == ecmar::HeapKind::Symbol
    {
        let Some(sym) = vm.heap.symbol(h) else {
            return Ok(js_bool(false));
        };
        let sym_key = format!("\u{0001}__sym_{}", sym.id);
        let val = arg(args, 2);
        vm.set_property(target, &sym_key, val)?;
        return Ok(js_bool(true));
    }
    let Some(handle) = read_style_handle(vm, target) else {
        return Ok(js_bool(false));
    };
    let prop_str = arg_str(vm, args, 1);
    let val_str = arg_str(vm, args, 2);
    if prop_str == "cssText" {
        write_style_attr(vm, &handle, val_str);
        return Ok(js_bool(true));
    }
    let kebab = camel_to_kebab(&prop_str);
    set_style_prop(vm, &handle, &kebab, &val_str);
    Ok(js_bool(true))
}

fn style_get_property_value(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(handle) = read_style_handle(vm, this) else {
        return js_str(vm, "");
    };
    let name = arg_str(vm, args, 0);
    let val = get_style_prop(vm, &handle, &name);
    js_str(vm, &val)
}

fn style_set_property(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(handle) = read_style_handle(vm, this) else {
        return Ok(js_undef());
    };
    let name = arg_str(vm, args, 0);
    let value = arg_str(vm, args, 1);
    set_style_prop(vm, &handle, &name, &value);
    Ok(js_undef())
}

fn style_remove_property(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(handle) = read_style_handle(vm, this) else {
        return js_str(vm, "");
    };
    let name = arg_str(vm, args, 0);
    let old = get_style_prop(vm, &handle, &name);
    set_style_prop(vm, &handle, &name, "");
    js_str(vm, &old)
}

fn style_item(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(handle) = read_style_handle(vm, this) else {
        return js_str(vm, "");
    };
    let raw_idx = arg(args, 0);
    let index = {
        let n = vm.to_number(raw_idx);
        if n.is_finite() && n >= 0.0 {
            n as usize
        } else {
            usize::MAX
        }
    };
    let css = read_style_attr(vm, &handle);
    let key = find_declaration_key(&css, index);
    js_str(vm, key)
}

fn read_style_attr(vm: &Vm, handle: &ElementHandle) -> String {
    with_doc_dom(vm, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|n| n.attr("style"))
            .unwrap_or("")
            .to_owned()
    })
    .unwrap_or_default()
}

fn write_style_attr(vm: &Vm, handle: &ElementHandle, css: String) {
    let _ = with_doc_dom(vm, handle.doc_id, |state| {
        if let Some(node) = state.dom.get_mut(handle.slot)
            && node.generation == handle.generation
        {
            node.set_attr("style", css);
            state.dom_mutated = true;
        }
    });
}

fn push_ascii_lowercase(out: &mut String, s: &str) {
    if s.bytes().any(|b| b.is_ascii_uppercase()) {
        for ch in s.chars() {
            out.push(ch.to_ascii_lowercase());
        }
    } else {
        out.push_str(s);
    }
}

fn find_declaration_key(css: &str, index: usize) -> &str {
    let mut seen = 0usize;
    for part in css.split(';') {
        let Some((k, v)) = part.trim().split_once(':') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        if key.is_empty() || val.is_empty() {
            continue;
        }
        if seen == index {
            return key;
        }
        seen = seen.saturating_add(1);
    }
    ""
}

fn get_style_prop(vm: &Vm, handle: &ElementHandle, name: &str) -> String {
    let key = name.trim();
    with_doc_dom(vm, handle.doc_id, |state| {
        let Some(css) = state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|n| n.attr("style"))
        else {
            return String::new();
        };
        for part in css.split(';').rev() {
            let Some((k, v)) = part.trim().split_once(':') else {
                continue;
            };
            let k = k.trim();
            let v = v.trim();
            if !k.is_empty() && !v.is_empty() && k.eq_ignore_ascii_case(key) {
                return v.to_owned();
            }
        }
        String::new()
    })
    .unwrap_or_default()
}

pub(crate) fn set_style_prop(vm: &Vm, handle: &ElementHandle, name: &str, value: &str) {
    let key = name.trim();
    let new_val = value.trim();
    let _ = with_doc_dom(vm, handle.doc_id, |state| {
        let Some(node) = state.dom.get_mut(handle.slot) else {
            return;
        };
        if node.generation != handle.generation {
            return;
        }
        let css = node.attr("style").unwrap_or("");
        let extra = if new_val.is_empty() {
            0
        } else {
            key.len() + new_val.len() + 4
        };
        let mut next = String::with_capacity(css.len() + extra);
        for part in css.split(';') {
            let Some((k, v)) = part.trim().split_once(':') else {
                continue;
            };
            let k = k.trim();
            let v = v.trim();
            if k.is_empty() || v.is_empty() || k.eq_ignore_ascii_case(key) {
                continue;
            }
            if !next.is_empty() {
                next.push_str("; ");
            }
            push_ascii_lowercase(&mut next, k);
            next.push_str(": ");
            next.push_str(v);
        }
        if !new_val.is_empty() {
            if !next.is_empty() {
                next.push_str("; ");
            }
            push_ascii_lowercase(&mut next, key);
            next.push_str(": ");
            next.push_str(new_val);
        }
        node.set_attr("style", next);
        state.dom_mutated = true;
    });
}

pub(crate) fn camel_to_kebab(name: &str) -> Cow<'_, str> {
    if !name.bytes().any(|b| b.is_ascii_uppercase()) {
        return Cow::Borrowed(name);
    }
    let mut out = String::with_capacity(name.len() + 4);
    for ch in name.chars() {
        if ch.is_ascii_uppercase() {
            out.push('-');
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    Cow::Owned(out)
}

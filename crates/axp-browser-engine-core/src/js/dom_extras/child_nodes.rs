//! Cached live `NodeList` proxy for `Node.prototype.childNodes`.

use std::any::Any;
use std::collections::HashMap;

use ecmar::heap::{HeapObject, JsProxy};
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::ecmar_rt::{
    MAX_ELEMENT_WRAPPERS, WrapperCacheKey, alloc_object, alloc_object_with_proto, arg, arg_str,
    define_method, get_prop, get_vm_data, install_host_data_object, js_bool, js_null, js_num,
    js_undef, pin_internal_gc_root, set_vm_data,
};
use crate::js::element::{ElementHandle, make_element_object, require_live_handle};
use crate::js::iframe::with_doc_dom;

#[derive(Default)]
struct ChildNodesProxyCache {
    entries: HashMap<WrapperCacheKey, Handle>,
}

impl HostData for ChildNodesProxyCache {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[derive(Clone, Copy)]
struct ChildNodesCacheRoot(Handle);

fn ensure_child_nodes_cache(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<ChildNodesCacheRoot>(vm).map(|r| r.0) {
        return Ok(root);
    }
    let root = install_host_data_object(vm, None, ChildNodesProxyCache::default())?;
    pin_internal_gc_root(vm, root);
    set_vm_data(vm, ChildNodesCacheRoot(root));
    Ok(root)
}

fn child_nodes_snapshot(vm: &mut Vm, h: &ElementHandle) -> EcmaResult<Vec<ElementHandle>> {
    with_doc_dom(vm, h.doc_id, |state| {
        let Some(node) = state.dom.get_checked(h.slot, h.generation) else {
            return Vec::new();
        };
        node.children
            .iter()
            .filter_map(|&idx| {
                let s = state.dom.get(idx)?;
                Some(ElementHandle {
                    slot: s.slot_index,
                    generation: s.generation,
                    doc_id: h.doc_id,
                })
            })
            .collect()
    })
}

fn build_child_nodes_proxy(vm: &mut Vm, handle: ElementHandle) -> EcmaResult<Handle> {
    let node_list_proto = vm
        .get_global("NodeList")
        .and_then(|v| v.as_handle())
        .and_then(|ctor| get_prop(vm, ctor, "prototype").ok())
        .and_then(|v| v.as_handle());
    let target = alloc_object_with_proto(vm, node_list_proto)?;
    let h_item = handle.clone();
    define_method(
        vm,
        target,
        "item",
        Box::new(move |vm, _this, args| {
            let idx = vm.to_number(arg(args, 0));
            if !idx.is_finite() || idx < 0.0 {
                return Ok(js_null());
            }
            let list = child_nodes_snapshot(vm, &h_item)?;
            match list.get(idx as usize).cloned() {
                Some(ch) => Ok(JsValue::from_handle(make_element_object(ch, vm)?)),
                None => Ok(js_null()),
            }
        }),
    )?;
    let h_for_each = handle.clone();
    define_method(
        vm,
        target,
        "forEach",
        Box::new(move |vm, this, args| {
            let cb = arg(args, 0);
            let this_arg = arg(args, 1);
            let list = child_nodes_snapshot(vm, &h_for_each)?;
            for (i, ch) in list.into_iter().enumerate() {
                let el = JsValue::from_handle(make_element_object(ch, vm)?);
                let _ = vm.call_value(cb, this_arg, &[el, js_num(i as f64), this])?;
            }
            Ok(js_undef())
        }),
    )?;
    let h_get = handle.clone();
    let h_has = handle;
    let handler = alloc_object(vm)?;
    define_method(
        vm,
        handler,
        "get",
        Box::new(move |vm, _this, args| {
            let target = arg(args, 0);
            let prop = arg_str(vm, args, 1);
            if prop == "length" {
                let len = child_nodes_snapshot(vm, &h_get)?.len();
                return Ok(js_num(len as f64));
            }
            if !prop.is_empty()
                && prop.bytes().all(|b| b.is_ascii_digit())
                && let Ok(idx) = prop.parse::<usize>()
            {
                let list = child_nodes_snapshot(vm, &h_get)?;
                return match list.get(idx).cloned() {
                    Some(ch) => Ok(JsValue::from_handle(make_element_object(ch, vm)?)),
                    None => Ok(js_undef()),
                };
            }
            vm.get_property(target, &prop)
        }),
    )?;
    define_method(
        vm,
        handler,
        "has",
        Box::new(move |vm, _this, args| {
            let target = arg(args, 0);
            let prop = arg_str(vm, args, 1);
            if prop == "length" {
                return Ok(js_bool(true));
            }
            if !prop.is_empty()
                && prop.bytes().all(|b| b.is_ascii_digit())
                && let Ok(idx) = prop.parse::<usize>()
            {
                let len = child_nodes_snapshot(vm, &h_has)?.len();
                return Ok(js_bool(idx < len));
            }
            let v = vm.get_property(target, &prop)?;
            Ok(js_bool(!v.is_undefined()))
        }),
    )?;
    vm.heap.alloc(HeapObject::Proxy(JsProxy {
        target: JsValue::from_handle(target),
        handler: JsValue::from_handle(handler),
        revoked: false,
        callable: false,
    }))
}

/// Return a cached live `NodeList` proxy for `this.childNodes`.
pub(crate) fn el_get_child_nodes(vm: &mut Vm, t: JsValue, _a: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, t)?;
    let key = (handle.doc_id, handle.slot, handle.generation);
    let root = ensure_child_nodes_cache(vm)?;
    if let Some(cached) = vm
        .host_data::<ChildNodesProxyCache>(root)
        .and_then(|c| c.entries.get(&key).copied())
    {
        return Ok(JsValue::from_handle(cached));
    }
    let proxy = build_child_nodes_proxy(vm, handle)?;
    if let Some(cache) = vm.host_data_mut::<ChildNodesProxyCache>(root)
        && (cache.entries.len() < MAX_ELEMENT_WRAPPERS || cache.entries.contains_key(&key))
    {
        cache.entries.insert(key, proxy);
    }
    Ok(JsValue::from_handle(proxy))
}

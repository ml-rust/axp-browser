//! Cached live `NodeList` proxy for `Node.prototype.childNodes`.

use std::any::Any;
use std::collections::HashMap;

use ecmar::heap::{HeapObject, JsProxy};
use ecmar::{EcmaResult, Handle, HeapKind, HostData, JsValue, Vm};

use crate::js::ecmar_rt::{
    MAX_ELEMENT_WRAPPERS, WrapperCacheKey, alloc_object, alloc_object_with_proto, arg, arg_str,
    define_method, define_symbol_iterator, get_prop, get_vm_data, install_host_data_object,
    js_bool, js_null, js_num, js_undef, pin_internal_gc_root, set_prop, set_vm_data,
};
use crate::js::element::{ElementHandle, make_element_object, require_live_handle};
use crate::js::iframe::with_doc_dom;

/// Allocate a GC-safe JS iterator yielding each `JsValue` in `items` sequentially.
pub(in crate::js::dom_extras) fn alloc_js_values_iterator(
    vm: &mut Vm,
    items: Vec<JsValue>,
) -> EcmaResult<JsValue> {
    struct ValueIterData {
        items: std::cell::RefCell<Vec<JsValue>>,
        idx: std::cell::Cell<usize>,
    }
    impl HostData for ValueIterData {
        fn as_any(&self) -> &dyn Any {
            self
        }
        fn as_any_mut(&mut self) -> &mut dyn Any {
            self
        }
        fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
            if let Ok(items) = self.items.try_borrow() {
                for &v in items.iter() {
                    visitor(v);
                }
            }
        }
    }
    let iter = install_host_data_object(
        vm,
        vm.object_proto(),
        ValueIterData {
            items: std::cell::RefCell::new(items),
            idx: std::cell::Cell::new(0),
        },
    )?;
    define_method(
        vm,
        iter,
        "next",
        Box::new(|vm, this, _args| {
            let res = alloc_object(vm)?;
            let next_val =
                crate::js::ecmar_rt::get_this_data::<ValueIterData>(vm, this).and_then(|data| {
                    let i = data.idx.get();
                    let items = data.items.try_borrow().ok()?;
                    let v = items.get(i).copied()?;
                    data.idx.set(i + 1);
                    Some(v)
                });
            match next_val {
                Some(v) => {
                    set_prop(vm, res, "value", v)?;
                    set_prop(vm, res, "done", js_bool(false))?;
                }
                None => {
                    set_prop(vm, res, "value", js_undef())?;
                    set_prop(vm, res, "done", js_bool(true))?;
                }
            }
            Ok(JsValue::from_handle(res))
        }),
    )?;
    define_symbol_iterator(vm, iter, Box::new(|_vm, this, _args| Ok(this)))?;
    Ok(JsValue::from_handle(iter))
}

fn is_symbol_key(key_val: JsValue) -> bool {
    key_val
        .as_handle()
        .is_some_and(|h| h.kind() == HeapKind::Symbol)
}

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

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for &handle in self.entries.values() {
            visitor(JsValue::from_handle(handle));
        }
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

fn build_child_nodes_handler(vm: &mut Vm, handle: ElementHandle) -> EcmaResult<Handle> {
    let h_get = handle.clone();
    let h_has = handle;
    let handler = alloc_object(vm)?;
    define_method(
        vm,
        handler,
        "get",
        Box::new(move |vm, _this, args| {
            let target = arg(args, 0);
            let key_val = arg(args, 1);
            if is_symbol_key(key_val) {
                if let Some(reflect) = vm.get_global("Reflect")
                    && let Ok(get_fn) = vm.get_property(reflect, "get")
                {
                    return vm.call_value(get_fn, reflect, &[target, key_val, target]);
                }
                return Ok(js_undef());
            }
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
            let key_val = arg(args, 1);
            if is_symbol_key(key_val) {
                if let Some(reflect) = vm.get_global("Reflect")
                    && let Ok(has_fn) = vm.get_property(reflect, "has")
                {
                    return vm.call_value(has_fn, reflect, &[target, key_val]);
                }
                return Ok(js_bool(false));
            }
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
    Ok(handler)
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
    let h_iter = handle.clone();
    let iter_fn = move |vm: &mut Vm, _this: JsValue, _args: &[JsValue]| {
        let list = child_nodes_snapshot(vm, &h_iter)?;
        let mut vals = Vec::with_capacity(list.len());
        for ch in list {
            vals.push(JsValue::from_handle(make_element_object(ch, vm)?));
        }
        alloc_js_values_iterator(vm, vals)
    };
    define_symbol_iterator(vm, target, Box::new(iter_fn))?;
    let h_vals = handle.clone();
    define_method(
        vm,
        target,
        "values",
        Box::new(move |vm, _this, _args| {
            let list = child_nodes_snapshot(vm, &h_vals)?;
            let mut vals = Vec::with_capacity(list.len());
            for ch in list {
                vals.push(JsValue::from_handle(make_element_object(ch, vm)?));
            }
            alloc_js_values_iterator(vm, vals)
        }),
    )?;
    let handler = build_child_nodes_handler(vm, handle)?;
    vm.heap.alloc(HeapObject::Proxy(JsProxy {
        target: JsValue::from_handle(target),
        handler: JsValue::from_handle(handler),
        revoked: false,
        callable: false,
        private_bag: None,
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

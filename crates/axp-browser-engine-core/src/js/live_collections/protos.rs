//! Captured collection intrinsics, `NodeList.prototype`, `HTMLCollection.prototype`,
//! and static collection allocators.

use std::any::Any;
use std::cell::{Cell, RefCell};

use ecmar::{EcmaResult, Handle, HeapKind, HostData, JsValue, PropertyAttributes, Vm};

use crate::js::ecmar_rt::{
    alloc_array, alloc_object, alloc_object_with_proto, arg, arg_str, define_method, get_this_data,
    get_vm_data, install_host_data_object, js_bool, js_null, js_num, js_str, js_undef,
    pin_internal_gc_root, set_prop, set_vm_data, type_error,
};
use crate::js::element::make_element_object;

use super::proxy::LiveCollectionSpec;
use super::queries::{find_named_handle, snapshot_handles};

/// `ecmar`'s internal prefix for encoded symbol property keys.
const SYMBOL_KEY_PREFIX: &str = "\u{0001}__sym_";

/// Realm-captured intrinsics for DOM collections.
///
/// Captured once during realm setup so page scripts overwriting or deleting
/// `Symbol`, `Reflect`, `NodeList`, or `HTMLCollection` cannot break collections.
pub(super) struct CollectionIntrinsics {
    pub(super) node_list_proto: Handle,
    pub(super) html_collection_proto: Handle,
    pub(super) shared_handler: Handle,
    pub(super) sym_iterator_val: Option<JsValue>,
    pub(super) sym_iterator_key: Option<String>,
    pub(super) sym_to_string_tag_val: Option<JsValue>,
}

impl HostData for CollectionIntrinsics {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        visitor(JsValue::from_handle(self.node_list_proto));
        visitor(JsValue::from_handle(self.html_collection_proto));
        visitor(JsValue::from_handle(self.shared_handler));
        if let Some(v) = self.sym_iterator_val {
            visitor(v);
        }
        if let Some(v) = self.sym_to_string_tag_val {
            visitor(v);
        }
    }
}

#[derive(Clone, Copy)]
struct CollectionIntrinsicsRoot(Handle);

pub(super) fn symbol_key_from_value(vm: &Vm, val: JsValue) -> Option<String> {
    let h = val.as_handle()?;
    if h.kind() != HeapKind::Symbol {
        return None;
    }
    let sym = vm.heap.symbol(h)?;
    Some(format!("{SYMBOL_KEY_PREFIX}{}", sym.id))
}

pub(super) fn is_symbol_value(val: JsValue) -> bool {
    val.as_handle()
        .is_some_and(|h| h.kind() == HeapKind::Symbol)
}

pub(super) fn collection_intrinsics(vm: &Vm) -> Option<&CollectionIntrinsics> {
    let root = get_vm_data::<CollectionIntrinsicsRoot>(vm)?.0;
    vm.host_data::<CollectionIntrinsics>(root)
}

pub(super) fn collection_node_list_proto(vm: &Vm) -> Option<Handle> {
    collection_intrinsics(vm).map(|i| i.node_list_proto)
}

pub(super) fn collection_html_collection_proto(vm: &Vm) -> Option<Handle> {
    collection_intrinsics(vm).map(|i| i.html_collection_proto)
}

pub(super) fn collection_shared_handler(vm: &Vm) -> Option<Handle> {
    collection_intrinsics(vm).map(|i| i.shared_handler)
}

fn capture_well_known_symbol(vm: &mut Vm, name: &str) -> (Option<JsValue>, Option<String>) {
    let Some(sym_ctor) = vm.get_global("Symbol") else {
        return (None, None);
    };
    let Ok(sym_val) = vm.get_property(sym_ctor, name) else {
        return (None, None);
    };
    let key = symbol_key_from_value(vm, sym_val);
    if key.is_some() {
        (Some(sym_val), key)
    } else {
        (None, None)
    }
}

fn is_callable(val: JsValue) -> bool {
    val.as_handle().is_some_and(|h| {
        matches!(
            h.kind(),
            HeapKind::Function | HeapKind::NativeFn | HeapKind::Proxy
        )
    })
}

/// Allocate a GC-safe JS iterator yielding each `JsValue` in `items` sequentially.
pub(crate) fn alloc_js_values_iterator(vm: &mut Vm, items: Vec<JsValue>) -> EcmaResult<JsValue> {
    struct ValueIterData {
        items: RefCell<Vec<JsValue>>,
        idx: Cell<usize>,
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
            items: RefCell::new(items),
            idx: Cell::new(0),
        },
    )?;
    define_method(
        vm,
        iter,
        "next",
        Box::new(|vm, this, _args| {
            let res = alloc_object(vm)?;
            let next_val = get_this_data::<ValueIterData>(vm, this).and_then(|data| {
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
    attach_symbol_iterator_self(vm, iter)?;
    Ok(JsValue::from_handle(iter))
}

fn attach_symbol_iterator_self(vm: &mut Vm, iter: Handle) -> EcmaResult<()> {
    let fn_val = vm.alloc_host_method(Box::new(|_vm, this, _args| Ok(this)))?;
    if let Some(key) = collection_intrinsics(vm).and_then(|i| i.sym_iterator_key.clone()) {
        vm.define_property(
            iter,
            &key,
            fn_val,
            PropertyAttributes::new(true, false, true),
        )?;
    } else {
        let _ = crate::js::ecmar_rt::define_symbol_iterator(
            vm,
            iter,
            Box::new(|_vm, this, _args| Ok(this)),
        );
    }
    Ok(())
}

fn snapshot_values_for_this(vm: &mut Vm, this: JsValue) -> EcmaResult<Vec<JsValue>> {
    if let Some(spec) = get_this_data::<LiveCollectionSpec>(vm, this).cloned() {
        let handles = snapshot_handles(vm, &spec)?;
        let mut vals = Vec::with_capacity(handles.len());
        for h in handles {
            vals.push(JsValue::from_handle(make_element_object(h, vm)?));
        }
        return Ok(vals);
    }
    let len_val = vm.get_property(this, "length")?;
    let len_f = vm.to_number(len_val);
    let len = if len_f.is_finite() && len_f > 0.0 {
        (len_f.trunc() as usize).min(65_535)
    } else {
        0
    };
    let mut vals = Vec::with_capacity(len);
    for i in 0..len {
        vals.push(vm.get_property(this, &i.to_string())?);
    }
    Ok(vals)
}

fn proto_collection_item(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let idx_f = vm.to_number(arg(args, 0));
    if !idx_f.is_finite() || idx_f < 0.0 {
        return Ok(js_null());
    }
    let idx = idx_f.trunc() as usize;
    if let Some(spec) = get_this_data::<LiveCollectionSpec>(vm, this).cloned() {
        let handles = snapshot_handles(vm, &spec)?;
        return match handles.get(idx).cloned() {
            Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
            None => Ok(js_null()),
        };
    }
    let val = vm.get_property(this, &idx.to_string())?;
    Ok(if val.is_undefined() { js_null() } else { val })
}

fn proto_html_collection_named_item(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let name = arg_str(vm, args, 0);
    if name.is_empty() {
        return Ok(js_null());
    }
    if let Some(spec) = get_this_data::<LiveCollectionSpec>(vm, this).cloned() {
        return match find_named_handle(vm, &spec, &name)? {
            Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
            None => Ok(js_null()),
        };
    }
    let val = vm.get_property(this, &name)?;
    Ok(if val.is_undefined() { js_null() } else { val })
}

fn proto_node_list_for_each(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let callback = arg(args, 0);
    if !is_callable(callback) {
        return Err(type_error(
            "NodeList.prototype.forEach callback must be a function",
        ));
    }
    let this_arg = arg(args, 1);
    let vals = snapshot_values_for_this(vm, this)?;
    for (idx, val) in vals.into_iter().enumerate() {
        let _ = vm.call_value(callback, this_arg, &[val, js_num(idx as f64), this])?;
    }
    Ok(js_undef())
}

fn proto_collection_values(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let vals = snapshot_values_for_this(vm, this)?;
    alloc_js_values_iterator(vm, vals)
}

fn proto_node_list_keys(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let vals = snapshot_values_for_this(vm, this)?;
    let keys: Vec<JsValue> = (0..vals.len()).map(|i| js_num(i as f64)).collect();
    alloc_js_values_iterator(vm, keys)
}

fn proto_node_list_entries(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let vals = snapshot_values_for_this(vm, this)?;
    let mut pairs = Vec::with_capacity(vals.len());
    for (i, v) in vals.into_iter().enumerate() {
        let pair = alloc_array(vm, vec![js_num(i as f64), v])?;
        pairs.push(JsValue::from_handle(pair));
    }
    alloc_js_values_iterator(vm, pairs)
}

fn install_node_list_proto_members(
    vm: &mut Vm,
    proto: Handle,
    sym_iter_key: Option<&str>,
    sym_tag_key: Option<&str>,
) -> EcmaResult<()> {
    let item_fn = vm.alloc_stateless_method(proto_collection_item)?;
    let for_each_fn = vm.alloc_stateless_method(proto_node_list_for_each)?;
    let keys_fn = vm.alloc_stateless_method(proto_node_list_keys)?;
    let values_fn = vm.alloc_stateless_method(proto_collection_values)?;
    let entries_fn = vm.alloc_stateless_method(proto_node_list_entries)?;
    let method_attrs = PropertyAttributes::new(true, false, true);
    vm.define_property(proto, "item", item_fn, method_attrs)?;
    vm.define_property(proto, "forEach", for_each_fn, method_attrs)?;
    vm.define_property(proto, "keys", keys_fn, method_attrs)?;
    vm.define_property(proto, "values", values_fn, method_attrs)?;
    vm.define_property(proto, "entries", entries_fn, method_attrs)?;
    if let Some(key) = sym_iter_key {
        // Per WebIDL, `NodeList.prototype[Symbol.iterator]` is the exact same function as `values`.
        vm.define_property(proto, key, values_fn, method_attrs)?;
    }
    if let Some(key) = sym_tag_key {
        let tag = js_str(vm, "NodeList")?;
        vm.define_property(proto, key, tag, PropertyAttributes::new(false, false, true))?;
    }
    Ok(())
}

fn install_html_collection_proto_members(
    vm: &mut Vm,
    proto: Handle,
    sym_iter_key: Option<&str>,
    sym_tag_key: Option<&str>,
) -> EcmaResult<()> {
    let item_fn = vm.alloc_stateless_method(proto_collection_item)?;
    let named_item_fn = vm.alloc_stateless_method(proto_html_collection_named_item)?;
    let iter_fn = vm.alloc_stateless_method(proto_collection_values)?;
    let method_attrs = PropertyAttributes::new(true, false, true);
    vm.define_property(proto, "item", item_fn, method_attrs)?;
    vm.define_property(proto, "namedItem", named_item_fn, method_attrs)?;
    if let Some(key) = sym_iter_key {
        vm.define_property(proto, key, iter_fn, method_attrs)?;
    }
    if let Some(key) = sym_tag_key {
        let tag = js_str(vm, "HTMLCollection")?;
        vm.define_property(proto, key, tag, PropertyAttributes::new(false, false, true))?;
    }
    Ok(())
}

/// Configure `NodeList.prototype` and `HTMLCollection.prototype`, capture realm
/// intrinsics (including `Symbol.iterator` and `Symbol.toStringTag`), and build
/// the single shared proxy handler used by all live collections.
pub(crate) fn install_collection_protos(
    vm: &mut Vm,
    node_list_proto: Option<Handle>,
    html_collection_proto: Option<Handle>,
) -> EcmaResult<()> {
    let nl_proto = match node_list_proto {
        Some(h) => h,
        None => alloc_object(vm)?,
    };
    let hc_proto = match html_collection_proto {
        Some(h) => h,
        None => alloc_object(vm)?,
    };
    let (sym_iterator_val, sym_iterator_key) = capture_well_known_symbol(vm, "iterator");
    let (sym_to_string_tag_val, sym_to_string_tag_key) =
        capture_well_known_symbol(vm, "toStringTag");
    install_node_list_proto_members(
        vm,
        nl_proto,
        sym_iterator_key.as_deref(),
        sym_to_string_tag_key.as_deref(),
    )?;
    install_html_collection_proto_members(
        vm,
        hc_proto,
        sym_iterator_key.as_deref(),
        sym_to_string_tag_key.as_deref(),
    )?;
    let shared_handler = super::proxy::build_shared_handler(vm)?;
    let holder = install_host_data_object(
        vm,
        None,
        CollectionIntrinsics {
            node_list_proto: nl_proto,
            html_collection_proto: hc_proto,
            shared_handler,
            sym_iterator_val,
            sym_iterator_key,
            sym_to_string_tag_val,
        },
    )?;
    pin_internal_gc_root(vm, holder);
    set_vm_data(vm, CollectionIntrinsicsRoot(holder));
    Ok(())
}

/// Allocate a static `NodeList` (e.g. for `querySelectorAll`) inheriting from
/// the captured `NodeList.prototype` with own numeric index properties and no
/// own methods.
pub(crate) fn alloc_static_node_list(vm: &mut Vm, vals: Vec<JsValue>) -> EcmaResult<Handle> {
    let proto = collection_node_list_proto(vm);
    let obj = alloc_object_with_proto(vm, proto)?;
    let len = vals.len();
    let idx_attrs = PropertyAttributes::new(false, true, true);
    for (i, val) in vals.into_iter().enumerate() {
        vm.define_property(obj, &i.to_string(), val, idx_attrs)?;
    }
    vm.define_property(
        obj,
        "length",
        js_num(len as f64),
        PropertyAttributes::new(false, false, true),
    )?;
    Ok(obj)
}

/// Allocate a static `HTMLCollection` snapshot inheriting from the captured
/// `HTMLCollection.prototype` with own numeric index properties and no own methods.
pub(crate) fn alloc_static_html_collection(vm: &mut Vm, vals: Vec<JsValue>) -> EcmaResult<Handle> {
    let proto = collection_html_collection_proto(vm);
    let obj = alloc_object_with_proto(vm, proto)?;
    let len = vals.len();
    let idx_attrs = PropertyAttributes::new(false, true, true);
    for (i, val) in vals.into_iter().enumerate() {
        vm.define_property(obj, &i.to_string(), val, idx_attrs)?;
    }
    vm.define_property(
        obj,
        "length",
        js_num(len as f64),
        PropertyAttributes::new(false, false, true),
    )?;
    Ok(obj)
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::{FetchCacheMap, FrameJsRealm};

    #[test]
    fn node_list_for_each_allows_nested_reentrant_calls() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><body><div class="a"></div><div class="a"></div><span class="b"></span><span class="b"></span><div id="out"></div></body>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var count = 0;
                var outer = document.querySelectorAll(".a");
                var inner = document.querySelectorAll(".b");
                outer.forEach(function() {
                    inner.forEach(function() {
                        count++;
                    });
                });
                document.getElementById("out").textContent = String(count);
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval nested NodeList.forEach");
        let out = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(dom.text_content(out.slot_index), "4");
    }
}

//! Shared Proxy handler and factory helpers for all live DOM collections.

use std::any::Any;
use std::cell::RefCell;
use std::collections::HashSet;

use ecmar::heap::{HeapObject, JsProxy};
use ecmar::{EcmaResult, Handle, HostCollection, HostData, JsValue, Vm};

use crate::js::ecmar_rt::{
    alloc_array, alloc_object, alloc_object_with_proto, arg, arg_str, define_stateless_method,
    js_bool, js_num, js_str, js_undef, set_prop, type_error,
};
use crate::js::element::{
    ElementHandle, make_element_object, read_element_handle, require_live_handle,
};
use crate::js::iframe::read_doc_id;

use super::cache::{get_cached, insert_cached};
use super::fast_queries::{fast_item_count, fast_nth_item};
use super::protos::{
    collection_html_collection_proto, collection_node_list_proto, collection_radio_node_list_proto,
    collection_shared_handler, is_symbol_value, symbol_key_from_value,
};
use super::queries::{
    DocCollectionKind, LiveCollectionKind, LiveCollectionSlot, collect_named_keys,
    find_named_form_controls, find_named_handle, select_selected_index, select_set_option_at,
    select_set_options_length, set_select_selected_index, snapshot_handles,
};

/// Backing specification stored as [`HostData`] on a live collection proxy's target object.
#[derive(Clone, Debug)]
pub(crate) struct LiveCollectionSpec {
    pub(crate) doc_id: Option<u32>,
    pub(crate) slot: u32,
    pub(crate) generation: u32,
    pub(crate) kind: LiveCollectionKind,
    /// Owner DOM node wrapper handle traced directly by GC.
    pub(crate) owner_wrapper: Option<Handle>,
    /// Expando property keys explicitly written by JS onto this collection object.
    expandos: RefCell<Vec<String>>,
}

impl LiveCollectionSpec {
    pub(crate) fn new(
        doc_id: Option<u32>,
        slot: u32,
        generation: u32,
        kind: LiveCollectionKind,
    ) -> Self {
        Self {
            doc_id,
            slot,
            generation,
            kind,
            owner_wrapper: None,
            expandos: RefCell::new(Vec::new()),
        }
    }

    fn record_expando(&self, key: &str) {
        if let Ok(mut list) = self.expandos.try_borrow_mut()
            && !list.iter().any(|k| k == key)
        {
            list.push(key.to_owned());
        }
    }

    fn remove_expando(&self, key: &str) {
        if let Ok(mut list) = self.expandos.try_borrow_mut() {
            list.retain(|k| k != key);
        }
    }

    fn expando_snapshot(&self) -> Vec<String> {
        self.expandos
            .try_borrow()
            .map(|l| l.clone())
            .unwrap_or_default()
    }
}

impl HostData for LiveCollectionSpec {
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

impl HostCollection for LiveCollectionSpec {
    fn supports_indexed(&self) -> bool {
        true
    }

    fn supports_named(&self) -> bool {
        false
    }

    fn length(&self, vm: &mut Vm, _this: Handle) -> EcmaResult<u32> {
        let len = match fast_item_count(vm, self.doc_id, self.slot, self.generation, &self.kind) {
            Some(res) => res?,
            None => snapshot_handles(vm, self)?.len(),
        };
        Ok(u32::try_from(len).unwrap_or(u32::MAX))
    }

    fn get_index(&self, vm: &mut Vm, _this: Handle, index: u32) -> EcmaResult<Option<JsValue>> {
        let idx = index as usize;
        let found =
            match fast_nth_item(vm, self.doc_id, self.slot, self.generation, &self.kind, idx) {
                Some(res) => res?,
                None => snapshot_handles(vm, self)?.get(idx).cloned(),
            };
        match found {
            Some(h) => Ok(Some(JsValue::from_handle(make_element_object(h, vm)?))),
            None => Ok(None),
        }
    }
}

fn spec_from_target(vm: &Vm, target: JsValue) -> Option<LiveCollectionSpec> {
    let h = target.as_handle()?;
    vm.host_data::<LiveCollectionSpec>(h).cloned()
}

fn record_expando_on_target(vm: &Vm, target: JsValue, key: &str) {
    if let Some(h) = target.as_handle()
        && let Some(spec) = vm.host_data::<LiveCollectionSpec>(h)
    {
        spec.record_expando(key);
    }
}

fn remove_expando_on_target(vm: &Vm, target: JsValue, key: &str) {
    if let Some(h) = target.as_handle()
        && let Some(spec) = vm.host_data::<LiveCollectionSpec>(h)
    {
        spec.remove_expando(key);
    }
}

#[inline]
fn parse_canonical_index(prop: &str) -> Option<usize> {
    let bytes = prop.as_bytes();
    let &first = bytes.first()?;
    if !first.is_ascii_digit() {
        return None;
    }
    if bytes.len() == 1 {
        return Some((first - b'0') as usize);
    }
    if first == b'0' {
        return None;
    }
    let mut acc = (first - b'0') as usize;
    for &b in &bytes[1..] {
        if !b.is_ascii_digit() {
            return None;
        }
        acc = acc.checked_mul(10)?.checked_add((b - b'0') as usize)?;
    }
    Some(acc)
}

fn has_own_prop(vm: &Vm, obj: Handle, key: &str) -> bool {
    vm.heap
        .get_property_descriptor(obj, key, &vm.shapes)
        .is_some()
}

fn has_prop_in_chain(vm: &Vm, mut cur: Handle, key: &str) -> bool {
    for _ in 0..64 {
        if has_own_prop(vm, cur, key) {
            return true;
        }
        let next = vm.heap.obj(cur).and_then(|o| o.proto());
        match next {
            Some(p) => cur = p,
            None => return false,
        }
    }
    false
}

fn trap_get_index(vm: &mut Vm, target_h: Handle, idx: usize) -> EcmaResult<JsValue> {
    let Some(spec_ref) = vm.host_data::<LiveCollectionSpec>(target_h) else {
        return Ok(js_undef());
    };
    let found = match fast_nth_item(
        vm,
        spec_ref.doc_id,
        spec_ref.slot,
        spec_ref.generation,
        &spec_ref.kind,
        idx,
    ) {
        Some(res) => res?,
        None => {
            let spec = spec_ref.clone();
            snapshot_handles(vm, &spec)?.get(idx).cloned()
        }
    };
    match found {
        Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
        None => Ok(js_undef()),
    }
}

fn trap_get(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let key_val = arg(args, 1);
    let receiver = args.get(2).copied().unwrap_or(target);
    let Some(target_h) = target.as_handle() else {
        return Ok(js_undef());
    };
    if is_symbol_value(key_val) {
        let Some(sym_key) = symbol_key_from_value(vm, key_val) else {
            return Ok(js_undef());
        };
        return crate::js::ecmar_rt::get_property_with_receiver(vm, target_h, &sym_key, receiver);
    }
    if let Some(n) = key_val.as_number()
        && n.is_finite()
        && n >= 0.0
        && n.fract() == 0.0
        && n <= 4_294_967_294.0
    {
        return trap_get_index(vm, target_h, n as usize);
    }
    let Some(spec_ref) = vm.host_data::<LiveCollectionSpec>(target_h) else {
        return Ok(js_undef());
    };
    let prop_cow = crate::js::web_apis::arg_str_cow(vm, args, 1);
    let prop = prop_cow.as_ref();
    if prop == "length" {
        let len = match fast_item_count(
            vm,
            spec_ref.doc_id,
            spec_ref.slot,
            spec_ref.generation,
            &spec_ref.kind,
        ) {
            Some(res) => res?,
            None => {
                let spec = spec_ref.clone();
                snapshot_handles(vm, &spec)?.len()
            }
        };
        return Ok(js_num(len as f64));
    }
    if matches!(spec_ref.kind, LiveCollectionKind::SelectOptions) && prop == "selectedIndex" {
        let spec = spec_ref.clone();
        let idx = select_selected_index(vm, &spec)?;
        return Ok(js_num(f64::from(idx)));
    }
    if let Some(idx) = parse_canonical_index(prop) {
        return trap_get_index(vm, target_h, idx);
    }
    let prop_owned = prop_cow.into_owned();
    let is_html_collection = spec_ref.kind.is_html_collection();
    let is_select_options = matches!(spec_ref.kind, LiveCollectionKind::SelectOptions);
    if is_select_options && prop_owned == "remove" {
        let fn_val = vm.alloc_stateless_method(select_options_remove)?;
        return Ok(fn_val);
    }
    let from_target =
        crate::js::ecmar_rt::get_property_with_receiver(vm, target_h, &prop_owned, receiver)?;
    if !from_target.is_undefined() {
        return Ok(from_target);
    }
    if is_html_collection && let Some(spec) = spec_from_target(vm, target) {
        if matches!(spec.kind, LiveCollectionKind::FormElements) {
            let matches = find_named_form_controls(vm, &spec, &prop_owned)?;
            return match matches.as_slice() {
                [] => Ok(js_undef()),
                [only] => Ok(JsValue::from_handle(make_element_object(only.clone(), vm)?)),
                _ => {
                    let rnl_spec = LiveCollectionSpec::new(
                        spec.doc_id,
                        spec.slot,
                        spec.generation,
                        LiveCollectionKind::FormNamedControls(prop_owned),
                    );
                    Ok(JsValue::from_handle(make_live_collection_proxy(
                        vm, rnl_spec,
                    )?))
                }
            };
        }
        return match find_named_handle(vm, &spec, &prop_owned)? {
            Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
            None => Ok(js_undef()),
        };
    }
    Ok(js_undef())
}

fn trap_set(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let key_val = arg(args, 1);
    let value = arg(args, 2);
    if is_symbol_value(key_val) {
        let Some(sym_key) = symbol_key_from_value(vm, key_val) else {
            return Ok(js_bool(false));
        };
        vm.set_property(target, &sym_key, value)?;
        return Ok(js_bool(true));
    }
    let Some(spec) = spec_from_target(vm, target) else {
        return Ok(js_bool(false));
    };
    let prop = arg_str(vm, args, 1);
    if matches!(spec.kind, LiveCollectionKind::SelectOptions) {
        if prop == "length" {
            let n = vm.to_number(value);
            select_set_options_length(vm, &spec, n)?;
            return Ok(js_bool(true));
        }
        if prop == "selectedIndex" {
            let n = vm.to_number(value);
            set_select_selected_index(vm, &spec, n)?;
            return Ok(js_bool(true));
        }
        if let Some(idx) = parse_canonical_index(&prop) {
            let opt = if value.is_null() || value.is_undefined() {
                None
            } else {
                let Some(h) = read_element_handle(vm, value) else {
                    return Err(type_error(
                        "Failed to set an indexed property on 'HTMLOptionsCollection': parameter 2 is not of type 'HTMLOptionElement'",
                    ));
                };
                Some(h)
            };
            let ok = select_set_option_at(vm, &spec, idx, opt)?;
            return Ok(js_bool(ok));
        }
    }
    if prop == "length" || parse_canonical_index(&prop).is_some() {
        return Ok(js_bool(false));
    }
    vm.set_property(target, &prop, value)?;
    record_expando_on_target(vm, target, &prop);
    Ok(js_bool(true))
}

fn trap_has(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let key_val = arg(args, 1);
    if is_symbol_value(key_val) {
        let Some(sym_key) = symbol_key_from_value(vm, key_val) else {
            return Ok(js_bool(false));
        };
        return Ok(js_bool(
            target
                .as_handle()
                .is_some_and(|h| has_prop_in_chain(vm, h, &sym_key)),
        ));
    }
    let Some(spec) = spec_from_target(vm, target) else {
        return Ok(js_bool(false));
    };
    let prop = arg_str(vm, args, 1);
    if prop == "length" {
        return Ok(js_bool(true));
    }
    if matches!(spec.kind, LiveCollectionKind::SelectOptions) && prop == "selectedIndex" {
        return Ok(js_bool(true));
    }
    if let Some(idx) = parse_canonical_index(&prop) {
        let len = snapshot_handles(vm, &spec)?.len();
        return Ok(js_bool(idx < len));
    }
    if target
        .as_handle()
        .is_some_and(|h| has_prop_in_chain(vm, h, &prop))
    {
        return Ok(js_bool(true));
    }
    if spec.kind.is_html_collection() {
        return Ok(js_bool(find_named_handle(vm, &spec, &prop)?.is_some()));
    }
    Ok(js_bool(false))
}

fn trap_delete_property(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let key_val = arg(args, 1);
    let Some(target_h) = target.as_handle() else {
        return Ok(js_bool(false));
    };
    if is_symbol_value(key_val) {
        let Some(sym_key) = symbol_key_from_value(vm, key_val) else {
            return Ok(js_bool(false));
        };
        let ok = vm
            .heap
            .remove_property(target_h, &sym_key, &mut vm.shapes)?;
        return Ok(js_bool(ok));
    }
    let Some(spec) = spec_from_target(vm, target) else {
        return Ok(js_bool(false));
    };
    let prop = arg_str(vm, args, 1);
    if prop == "length" {
        return Ok(js_bool(false));
    }
    if let Some(idx) = parse_canonical_index(&prop) {
        let len = snapshot_handles(vm, &spec)?.len();
        return Ok(js_bool(idx >= len));
    }
    if has_own_prop(vm, target_h, &prop) {
        let ok = vm.heap.remove_property(target_h, &prop, &mut vm.shapes)?;
        if ok {
            remove_expando_on_target(vm, target, &prop);
        }
        return Ok(js_bool(ok));
    }
    if spec.kind.is_html_collection() && find_named_handle(vm, &spec, &prop)?.is_some() {
        return Ok(js_bool(false));
    }
    Ok(js_bool(true))
}

fn build_data_descriptor(
    vm: &mut Vm,
    value: JsValue,
    writable: bool,
    enumerable: bool,
    configurable: bool,
) -> EcmaResult<JsValue> {
    let desc = alloc_object(vm)?;
    set_prop(vm, desc, "value", value)?;
    set_prop(vm, desc, "writable", js_bool(writable))?;
    set_prop(vm, desc, "enumerable", js_bool(enumerable))?;
    set_prop(vm, desc, "configurable", js_bool(configurable))?;
    Ok(JsValue::from_handle(desc))
}

fn trap_get_own_property_descriptor(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let key_val = arg(args, 1);
    let Some(target_h) = target.as_handle() else {
        return Ok(js_undef());
    };
    if is_symbol_value(key_val) {
        let Some(sym_key) = symbol_key_from_value(vm, key_val) else {
            return Ok(js_undef());
        };
        let Some((val, desc)) = vm
            .heap
            .get_property_descriptor(target_h, &sym_key, &vm.shapes)
        else {
            return Ok(js_undef());
        };
        return build_data_descriptor(
            vm,
            val,
            desc.attrs.writable,
            desc.attrs.enumerable,
            desc.attrs.configurable,
        );
    }
    let Some(spec) = spec_from_target(vm, target) else {
        return Ok(js_undef());
    };
    let prop = arg_str(vm, args, 1);
    if let Some(idx) = parse_canonical_index(&prop) {
        let list = snapshot_handles(vm, &spec)?;
        return match list.get(idx).cloned() {
            Some(h) => {
                let val = JsValue::from_handle(make_element_object(h, vm)?);
                build_data_descriptor(vm, val, false, true, true)
            }
            None => Ok(js_undef()),
        };
    }
    if let Some((val, desc)) = vm.heap.get_property_descriptor(target_h, &prop, &vm.shapes) {
        return build_data_descriptor(
            vm,
            val,
            desc.attrs.writable,
            desc.attrs.enumerable,
            desc.attrs.configurable,
        );
    }
    if spec.kind.is_html_collection()
        && let Some(h) = find_named_handle(vm, &spec, &prop)?
    {
        let val = JsValue::from_handle(make_element_object(h, vm)?);
        return build_data_descriptor(vm, val, false, false, true);
    }
    Ok(js_undef())
}

fn trap_own_keys(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let target = arg(args, 0);
    let Some(spec) = spec_from_target(vm, target) else {
        return Ok(JsValue::from_handle(alloc_array(vm, Vec::new())?));
    };
    let len = snapshot_handles(vm, &spec)?.len();
    let mut seen: HashSet<String> = HashSet::with_capacity(len);
    let mut keys: Vec<JsValue> = Vec::with_capacity(len);
    for i in 0..len {
        let k = i.to_string();
        if seen.insert(k.clone()) {
            keys.push(js_str(vm, &k)?);
        }
    }
    if spec.kind.is_html_collection() {
        for name in collect_named_keys(vm, &spec)? {
            if seen.insert(name.clone()) {
                keys.push(js_str(vm, &name)?);
            }
        }
    }
    for exp in spec.expando_snapshot() {
        if seen.insert(exp.clone()) {
            keys.push(js_str(vm, &exp)?);
        }
    }
    Ok(JsValue::from_handle(alloc_array(vm, keys)?))
}

fn select_options_remove(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(spec) = crate::js::ecmar_rt::get_this_data::<LiveCollectionSpec>(vm, this).cloned()
    else {
        return Ok(js_undef());
    };
    if !matches!(spec.kind, LiveCollectionKind::SelectOptions) {
        return Ok(js_undef());
    }
    let raw = crate::js::ecmar_rt::arg_f64(vm, args, 0).unwrap_or(0.0);
    let idx = if raw.is_finite() {
        raw.trunc() as isize
    } else {
        0
    };
    if idx >= 0 {
        let _ = select_set_option_at(vm, &spec, idx as usize, None)?;
    }
    Ok(js_undef())
}

/// Build the single shared proxy handler object used by every live collection proxy.
pub(super) fn build_shared_handler(vm: &mut Vm) -> EcmaResult<Handle> {
    let handler = alloc_object(vm)?;
    define_stateless_method(vm, handler, "get", trap_get)?;
    define_stateless_method(vm, handler, "set", trap_set)?;
    define_stateless_method(vm, handler, "has", trap_has)?;
    define_stateless_method(vm, handler, "deleteProperty", trap_delete_property)?;
    define_stateless_method(
        vm,
        handler,
        "getOwnPropertyDescriptor",
        trap_get_own_property_descriptor,
    )?;
    define_stateless_method(vm, handler, "ownKeys", trap_own_keys)?;
    Ok(handler)
}

/// Allocate an ordinary object backed by [`HostCollection`] for non-named `NodeList` collections.
///
/// Kept ready for activation once `ecmar`'s `has_own_prim_key_impl` queries `HostCollection`
/// virtual indexed properties (`Object.prototype.hasOwnProperty` / `Object.hasOwn`).
#[cfg(test)]
pub(super) fn make_node_list_host_collection(
    vm: &mut Vm,
    spec: LiveCollectionSpec,
) -> EcmaResult<Handle> {
    let proto = collection_node_list_proto(vm);
    let obj = alloc_object_with_proto(vm, proto)?;
    let coll: std::rc::Rc<dyn HostCollection> = std::rc::Rc::new(spec);
    vm.set_host_collection(obj, coll)?;
    Ok(obj)
}

/// Allocate a live `NodeList` or `HTMLCollection` backed by `spec`.
///
/// No own methods (`item`, `forEach`, `values`, `namedItem`, `[Symbol.iterator]`)
/// are attached to the target; all methods are inherited from the captured
/// `NodeList.prototype` or `HTMLCollection.prototype`.
pub(crate) fn make_live_collection_proxy(
    vm: &mut Vm,
    mut spec: LiveCollectionSpec,
) -> EcmaResult<Handle> {
    let proto = if matches!(spec.kind, LiveCollectionKind::FormNamedControls(_)) {
        collection_radio_node_list_proto(vm)
    } else if spec.kind.is_html_collection() {
        collection_html_collection_proto(vm)
    } else {
        collection_node_list_proto(vm)
    };
    let is_doc_collection = matches!(
        spec.kind,
        LiveCollectionKind::DocCollection(_) | LiveCollectionKind::DocumentChildren
    );
    if !is_doc_collection && spec.owner_wrapper.is_none() {
        spec.owner_wrapper =
            crate::js::ecmar_rt::get_cached_wrapper(vm, (spec.doc_id, spec.slot, spec.generation));
    }
    let target = alloc_object_with_proto(vm, proto)?;
    vm.set_host_data(target, Box::new(spec))?;
    let handler = match collection_shared_handler(vm) {
        Some(h) => h,
        None => build_shared_handler(vm)?,
    };
    let proxy = vm.heap.alloc(HeapObject::Proxy(JsProxy {
        target: JsValue::from_handle(target),
        handler: JsValue::from_handle(handler),
        revoked: false,
        callable: false,
        private_bag: None,
    }))?;
    Ok(proxy)
}

/// Return a `WeakMap`-cached live collection proxy for an element/node owner `this`.
pub(crate) fn get_element_collection_cached(
    vm: &mut Vm,
    this: JsValue,
    cache_slot: LiveCollectionSlot,
    kind: LiveCollectionKind,
) -> EcmaResult<JsValue> {
    let owner = this.as_handle();
    if let Some(owner_h) = owner
        && let Some(cached) = get_cached(vm, owner_h, cache_slot)
    {
        return Ok(JsValue::from_handle(cached));
    }
    let handle: ElementHandle = require_live_handle(vm, this)?;
    let spec = LiveCollectionSpec::new(handle.doc_id, handle.slot, handle.generation, kind);
    let proxy = make_live_collection_proxy(vm, spec)?;
    if let Some(owner_h) = owner {
        insert_cached(vm, owner_h, cache_slot, proxy)?;
    }
    Ok(JsValue::from_handle(proxy))
}

/// Return a `WeakMap`-cached live `HTMLCollection` proxy for a `Document` owner `this`.
pub(crate) fn get_doc_collection_cached(
    vm: &mut Vm,
    this: JsValue,
    kind: DocCollectionKind,
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let cache_slot = kind.cache_slot();
    let owner = this.as_handle();
    if let Some(owner_h) = owner
        && let Some(cached) = get_cached(vm, owner_h, cache_slot)
    {
        return Ok(JsValue::from_handle(cached));
    }
    let spec = LiveCollectionSpec::new(doc_id, 0, 0, LiveCollectionKind::DocCollection(kind));
    let proxy = make_live_collection_proxy(vm, spec)?;
    if let Some(owner_h) = owner {
        insert_cached(vm, owner_h, cache_slot, proxy)?;
    }
    Ok(JsValue::from_handle(proxy))
}

/// Return a `WeakMap`-cached live `HTMLCollection` proxy for `document.children`.
pub(crate) fn get_doc_children_cached(vm: &mut Vm, this: JsValue) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let cache_slot = LiveCollectionSlot::Children;
    let owner = this.as_handle();
    if let Some(owner_h) = owner
        && let Some(cached) = get_cached(vm, owner_h, cache_slot)
    {
        return Ok(JsValue::from_handle(cached));
    }
    let spec = LiveCollectionSpec::new(doc_id, 0, 0, LiveCollectionKind::DocumentChildren);
    let proxy = make_live_collection_proxy(vm, spec)?;
    if let Some(owner_h) = owner {
        insert_cached(vm, owner_h, cache_slot, proxy)?;
    }
    Ok(JsValue::from_handle(proxy))
}

//! Shared `HostCollection` backend and factory helpers for all live DOM collections.

use std::any::Any;
use std::cell::RefCell;
use std::rc::Rc;

use ecmar::{EcmaResult, Handle, HostCollection, HostData, JsValue, PropertyAttributes, Vm};

use crate::js::ecmar_rt::{alloc_object_with_proto, get_this_data, js_num, js_undef, type_error};
use crate::js::element::{
    ElementHandle, make_element_object, read_element_handle, require_live_handle,
};
use crate::js::iframe::read_doc_id;

use super::cache::{get_cached, insert_cached};
use super::fast_queries::{fast_item_count, fast_nth_item};
use super::protos::{
    collection_html_collection_proto, collection_node_list_proto, collection_radio_node_list_proto,
};
use super::queries::{
    DocCollectionKind, LiveCollectionKind, LiveCollectionSlot, collect_named_keys,
    find_named_form_controls, find_named_handle, select_selected_index, select_set_option_at,
    select_set_options_length, set_select_selected_index, with_snapshot,
};

type SnapshotCache = Rc<RefCell<Option<(u64, Vec<ElementHandle>)>>>;

/// Backing specification stored as [`HostCollection`] on a live collection object.
#[derive(Clone, Debug)]
pub(crate) struct LiveCollectionSpec {
    pub(crate) doc_id: Option<u32>,
    pub(crate) slot: u32,
    pub(crate) generation: u32,
    pub(crate) kind: LiveCollectionKind,
    /// Owner DOM node wrapper handle traced directly by GC.
    pub(crate) owner_wrapper: Option<Handle>,
    /// Snapshot cache keyed by `SlabDom::mutation_epoch()`.
    pub(crate) cache: SnapshotCache,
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
            cache: Rc::new(RefCell::new(None)),
        }
    }
}

#[inline]
fn is_array_index(name: &str) -> bool {
    let bytes = name.as_bytes();
    let Some(&first) = bytes.first() else {
        return false;
    };
    if !first.is_ascii_digit() {
        return false;
    }
    if bytes.len() == 1 {
        return true;
    }
    if first == b'0' {
        return false;
    }
    if !bytes[1..].iter().all(u8::is_ascii_digit) {
        return false;
    }
    name.parse::<u32>().is_ok_and(|n| n < u32::MAX)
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

    fn indexed_writable(&self) -> bool {
        matches!(self.kind, LiveCollectionKind::SelectOptions)
    }

    fn length(&self, vm: &mut Vm, _this: Handle) -> EcmaResult<u32> {
        let len = match fast_item_count(vm, self.doc_id, self.slot, self.generation, &self.kind) {
            Some(res) => res?,
            None => with_snapshot(vm, self, |_, items| items.len())?,
        };
        Ok(u32::try_from(len).unwrap_or(u32::MAX))
    }

    fn get_index(&self, vm: &mut Vm, _this: Handle, index: u32) -> EcmaResult<Option<JsValue>> {
        let idx = index as usize;
        let found =
            match fast_nth_item(vm, self.doc_id, self.slot, self.generation, &self.kind, idx) {
                Some(res) => res?,
                None => with_snapshot(vm, self, |_, items| items.get(idx).cloned())?,
            };
        match found {
            Some(h) => Ok(Some(JsValue::from_handle(make_element_object(h, vm)?))),
            None => Ok(None),
        }
    }

    fn set_index(
        &self,
        vm: &mut Vm,
        _this: Handle,
        index: u32,
        value: JsValue,
    ) -> EcmaResult<Option<bool>> {
        if !matches!(self.kind, LiveCollectionKind::SelectOptions) {
            return Ok(None);
        }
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
        let ok = select_set_option_at(vm, self, index as usize, opt)?;
        Ok(Some(ok))
    }

    fn supports_named(&self) -> bool {
        self.kind.is_html_collection()
    }

    fn has_named_properties(&self) -> bool {
        self.kind.is_html_collection()
    }

    fn named_enumerable(&self) -> bool {
        false
    }

    fn supported_names(&self, vm: &mut Vm, _this: Handle) -> EcmaResult<Vec<String>> {
        if !self.kind.is_html_collection() {
            return Ok(Vec::new());
        }
        collect_named_keys(vm, self)
    }

    fn get_named(&self, vm: &mut Vm, _this: Handle, name: &str) -> EcmaResult<Option<JsValue>> {
        if !self.kind.is_html_collection() || is_array_index(name) {
            return Ok(None);
        }
        if matches!(self.kind, LiveCollectionKind::FormElements) {
            let matches = find_named_form_controls(vm, self, name)?;
            return match matches.as_slice() {
                [] => Ok(None),
                [only] => Ok(Some(JsValue::from_handle(make_element_object(
                    only.clone(),
                    vm,
                )?))),
                _ => {
                    let rnl_spec = LiveCollectionSpec::new(
                        self.doc_id,
                        self.slot,
                        self.generation,
                        LiveCollectionKind::FormNamedControls(name.to_owned()),
                    );
                    Ok(Some(JsValue::from_handle(make_live_collection_proxy(
                        vm, rnl_spec,
                    )?)))
                }
            };
        }
        match find_named_handle(vm, self, name)? {
            Some(h) => Ok(Some(JsValue::from_handle(make_element_object(h, vm)?))),
            None => Ok(None),
        }
    }
}

fn select_options_get_length(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(spec) = get_this_data::<LiveCollectionSpec>(vm, this).cloned() else {
        return Ok(js_num(0.0));
    };
    let len = match fast_item_count(vm, spec.doc_id, spec.slot, spec.generation, &spec.kind) {
        Some(res) => res?,
        None => with_snapshot(vm, &spec, |_, items| items.len())?,
    };
    Ok(js_num(len as f64))
}

fn select_options_set_length(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(spec) = get_this_data::<LiveCollectionSpec>(vm, this).cloned() else {
        return Ok(js_undef());
    };
    let val = args.first().copied().unwrap_or_else(JsValue::undefined);
    let n = vm.to_number(val);
    select_set_options_length(vm, &spec, n)?;
    Ok(js_undef())
}

fn select_options_get_selected_index(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let Some(spec) = get_this_data::<LiveCollectionSpec>(vm, this).cloned() else {
        return Ok(js_num(-1.0));
    };
    let idx = select_selected_index(vm, &spec)?;
    Ok(js_num(f64::from(idx)))
}

fn select_options_set_selected_index(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let Some(spec) = get_this_data::<LiveCollectionSpec>(vm, this).cloned() else {
        return Ok(js_undef());
    };
    let val = args.first().copied().unwrap_or_else(JsValue::undefined);
    let n = vm.to_number(val);
    set_select_selected_index(vm, &spec, n)?;
    Ok(js_undef())
}

fn select_options_remove(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(spec) = get_this_data::<LiveCollectionSpec>(vm, this).cloned() else {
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

fn install_select_options_members(vm: &mut Vm, obj: Handle) -> EcmaResult<()> {
    let len_get = vm.alloc_stateless_method(select_options_get_length)?;
    let len_set = vm.alloc_stateless_method(select_options_set_length)?;
    vm.define_accessor(
        obj,
        "length",
        Some(len_get),
        Some(len_set),
        PropertyAttributes::new(false, false, true),
    )?;
    let si_get = vm.alloc_stateless_method(select_options_get_selected_index)?;
    let si_set = vm.alloc_stateless_method(select_options_set_selected_index)?;
    vm.define_accessor(
        obj,
        "selectedIndex",
        Some(si_get),
        Some(si_set),
        PropertyAttributes::new(false, false, true),
    )?;
    let rm_fn = vm.alloc_stateless_method(select_options_remove)?;
    vm.define_property(
        obj,
        "remove",
        rm_fn,
        PropertyAttributes::new(true, false, true),
    )?;
    Ok(())
}

/// Allocate an ordinary object backed by [`HostCollection`] for non-named `NodeList` collections.
#[cfg(test)]
pub(super) fn make_node_list_host_collection(
    vm: &mut Vm,
    spec: LiveCollectionSpec,
) -> EcmaResult<Handle> {
    let proto = collection_node_list_proto(vm);
    let obj = alloc_object_with_proto(vm, proto)?;
    let coll: Rc<dyn HostCollection> = Rc::new(spec);
    vm.set_host_collection(obj, coll)?;
    Ok(obj)
}

/// Allocate a live `NodeList`, `RadioNodeList`, or `HTMLCollection` backed by [`HostCollection`].
///
/// No own methods (`item`, `forEach`, `values`, `namedItem`, `[Symbol.iterator]`)
/// are attached to the object; all methods are inherited from the captured
/// `NodeList.prototype`, `RadioNodeList.prototype`, or `HTMLCollection.prototype`.
pub(crate) fn make_live_collection_proxy(
    vm: &mut Vm,
    mut spec: LiveCollectionSpec,
) -> EcmaResult<Handle> {
    let is_select_options = matches!(spec.kind, LiveCollectionKind::SelectOptions);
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
    let obj = alloc_object_with_proto(vm, proto)?;
    let coll: Rc<dyn HostCollection> = Rc::new(spec);
    vm.set_host_collection(obj, coll)?;
    if is_select_options {
        install_select_options_members(vm, obj)?;
    }
    Ok(obj)
}

/// Return a `WeakMap`-cached live collection for an element/node owner `this`.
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
    let obj = make_live_collection_proxy(vm, spec)?;
    if let Some(owner_h) = owner {
        insert_cached(vm, owner_h, cache_slot, obj)?;
    }
    Ok(JsValue::from_handle(obj))
}

/// Return a `WeakMap`-cached live document collection (`document.forms`, `document.links`, etc.).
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
    let obj = make_live_collection_proxy(vm, spec)?;
    if let Some(owner_h) = owner {
        insert_cached(vm, owner_h, cache_slot, obj)?;
    }
    Ok(JsValue::from_handle(obj))
}

/// Return a `WeakMap`-cached live `document.children` collection.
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
    let obj = make_live_collection_proxy(vm, spec)?;
    if let Some(owner_h) = owner {
        insert_cached(vm, owner_h, cache_slot, obj)?;
    }
    Ok(JsValue::from_handle(obj))
}

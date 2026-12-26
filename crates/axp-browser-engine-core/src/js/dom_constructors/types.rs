//! DOM constructor stubs and `document`/`window` lifecycle event dispatch.

use std::any::Any;
use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, HeapKind, HostData, HostMethodFn, JsValue, Vm};

use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::dom_constructors::ctor_table::DOM_CTORS;
use crate::js::dom_constructors::registry::{html_element_ctor, pop_upgrade_el};
use crate::js::ecmar_rt::{
    alloc_object, arg, arg_bool, arg_str, define_accessor, define_ctor_meta, define_readonly_prop,
    get_prop, get_vm_data, get_vm_data_mut, js_bool, js_num, js_str, js_undef,
    pin_internal_gc_root, range_error, set_prop, type_error,
};
use crate::js::element::{ElementHandle, require_live_handle};
use crate::js::events::{add_handle_listener, remove_handle_listener};
use crate::js::iframe::{read_doc_id, record_child_listener, with_doc_dom};
use crate::js::iframe_lifecycle::{active_doc_id, call_in_doc};

#[derive(Clone, Copy, PartialEq, Eq)]
enum LifecycleTarget {
    Document,
    Window,
}

#[derive(Clone)]
struct LifecycleListenerEntry {
    id: u64,
    doc_id: Option<u32>,
    target: LifecycleTarget,
    event_type: String,
    callback: JsValue,
}

#[derive(Default)]
struct LifecycleGcRoots {
    callbacks: HashMap<u64, JsValue>,
}

impl HostData for LifecycleGcRoots {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for &cb in self.callbacks.values() {
            visitor(cb);
        }
    }
}

/// Registry of `document` and `window` lifecycle event listeners stored on `Vm`.
#[derive(Default)]
pub(crate) struct LifecycleListenerStore {
    next_id: u64,
    entries: Vec<LifecycleListenerEntry>,
    gc_root: Option<Handle>,
}

fn ensure_lifecycle_gc_root(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<LifecycleListenerStore>(vm).and_then(|s| s.gc_root) {
        return Ok(root);
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::new(LifecycleGcRoots::default()))?;
    pin_internal_gc_root(vm, holder);
    if let Some(store) = get_vm_data_mut::<LifecycleListenerStore>(vm) {
        store.gc_root = Some(holder);
    }
    Ok(holder)
}

pub(super) fn is_callable(val: JsValue) -> bool {
    val.as_handle().is_some_and(|h| {
        matches!(
            h.kind(),
            HeapKind::Function | HeapKind::NativeFn | HeapKind::Proxy
        )
    })
}

pub(crate) fn illegal_dom_ctor(
    _vm: &mut Vm,
    _this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    Err(type_error("Illegal constructor"))
}

fn html_builtin_ctor(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    if let Some(el_obj) = pop_upgrade_el(vm) {
        return Ok(JsValue::from_handle(el_obj));
    }
    Err(type_error("Illegal constructor"))
}

pub(crate) fn event_target_ctor(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    if this
        .as_handle()
        .is_some_and(|h| h.kind() == HeapKind::Object)
    {
        return Ok(this);
    }
    let proto = crate::js::element::dom_prototypes(vm).map(|p| p.event_target_proto);
    let obj = vm.heap.alloc_object(proto)?;
    Ok(JsValue::from_handle(obj))
}

fn proto_get_value(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let value = with_doc_dom(vm, handle.doc_id, |state| {
        let node = state.dom.get_checked(handle.slot, handle.generation)?;
        if !node
            .tag()
            .is_some_and(|t| t.eq_ignore_ascii_case("input") || t.eq_ignore_ascii_case("textarea"))
        {
            return None;
        }
        Some(
            node.value
                .as_deref()
                .or_else(|| node.attr("value"))
                .unwrap_or_default()
                .to_owned(),
        )
    })?
    .ok_or_else(|| type_error("Illegal invocation"))?;
    js_str(vm, &value)
}

fn proto_set_value(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let value = arg_str(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&value, max_bytes, "value")?;
    let ok = with_doc_dom(vm, handle.doc_id, |state| {
        let valid = state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|n| n.tag())
            .is_some_and(|t| t.eq_ignore_ascii_case("input") || t.eq_ignore_ascii_case("textarea"));
        if valid && state.dom.set_value(handle.slot, value) {
            state.dom_mutated = true;
        }
        valid
    })?;
    if !ok {
        return Err(type_error("Illegal invocation"));
    }
    Ok(js_undef())
}

fn proto_get_checked(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let checked = with_doc_dom(vm, handle.doc_id, |state| {
        let node = state.dom.get_checked(handle.slot, handle.generation)?;
        if !node.tag().is_some_and(|t| t.eq_ignore_ascii_case("input")) {
            return None;
        }
        Some(node.attr("checked").is_some())
    })?
    .ok_or_else(|| type_error("Illegal invocation"))?;
    Ok(js_bool(checked))
}

fn proto_set_checked(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let checked = arg_bool(vm, args, 0);
    let ok = with_doc_dom(vm, handle.doc_id, |state| {
        let Some(n) = state.dom.get_mut(handle.slot) else {
            return false;
        };
        if n.generation != handle.generation
            || !n.tag().is_some_and(|t| t.eq_ignore_ascii_case("input"))
        {
            return false;
        }
        if checked {
            n.set_attr("checked", String::new());
        } else {
            n.remove_attr("checked");
        }
        state.dom_mutated = true;
        true
    })?;
    if !ok {
        return Err(type_error("Illegal invocation"));
    }
    Ok(js_undef())
}

/// Install DOM interface constructor stubs and prototype hierarchy on `window` and globals.
pub(crate) fn install_dom_constructors(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let dom_protos = crate::js::element::dom_prototypes(vm);
    let mut protos: HashMap<&'static str, Handle> = HashMap::with_capacity(DOM_CTORS.len());
    for &(name, parent_name) in DOM_CTORS {
        let shared = dom_protos.and_then(|dp| match name {
            "EventTarget" => Some((dp.event_target_ctor, dp.event_target_proto)),
            "Node" => Some((dp.node_ctor, dp.node_proto)),
            "Element" => Some((dp.element_ctor, dp.element_proto)),
            "HTMLElement" => Some((dp.html_element_ctor, dp.html_element_proto)),
            _ => None,
        });
        let (ctor, proto) = if let Some(pair) = shared {
            pair
        } else {
            let ctor_fn: HostMethodFn = match name {
                "HTMLElement" => Box::new(html_element_ctor),
                "EventTarget" => Box::new(event_target_ctor),
                "Document" => Box::new(super::interfaces::document_ctor),
                "DocumentFragment" => Box::new(super::interfaces::document_fragment_ctor),
                "Text" => Box::new(super::interfaces::text_ctor),
                "Comment" => Box::new(super::interfaces::comment_ctor),
                "Range" => Box::new(super::interfaces::range_ctor),
                "StaticRange" => Box::new(crate::js::focus_forms::static_range_ctor),
                _ if name.starts_with("HTML") => Box::new(html_builtin_ctor),
                _ => Box::new(illegal_dom_ctor),
            };
            vm.create_constructor(ctor_fn)?
        };
        let ctor_val = JsValue::from_handle(ctor);
        define_ctor_meta(vm, ctor, name, 0)?;
        let _ = vm.define_property(
            proto,
            "constructor",
            ctor_val,
            ecmar::PropertyAttributes::new(true, false, true),
        );
        if shared.is_none()
            && let Some(parent_proto) = parent_name.and_then(|p| protos.get(p).copied())
            && let Some(mut obj) = vm.heap.obj_mut(proto)
        {
            obj.set_proto(Some(parent_proto));
        }
        install_ctor_extras(vm, name, ctor, proto)?;
        protos.insert(name, proto);
        set_prop(vm, window, name, ctor_val)?;
        vm.set_global(name, ctor_val);
    }
    let (img_ctor, img_proto) = vm.create_constructor(Box::new(image_ctor))?;
    if let Some(&html_img_proto) = protos.get("HTMLImageElement")
        && let Some(mut obj) = vm.heap.obj_mut(img_proto)
    {
        obj.set_proto(Some(html_img_proto));
    } else if let Some(&html_el_proto) = protos.get("HTMLElement")
        && let Some(mut obj) = vm.heap.obj_mut(img_proto)
    {
        obj.set_proto(Some(html_el_proto));
    }
    let img_ctor_val = JsValue::from_handle(img_ctor);
    define_ctor_meta(vm, img_ctor, "Image", 0)?;
    pin_internal_gc_root(vm, img_proto);
    crate::js::ecmar_rt::set_vm_data(vm, ImageProto(img_proto));
    super::html_protos::store_html_element_protos(vm, &protos);
    super::interfaces::store_interface_protos(
        vm,
        super::interfaces::DomInterfaceProtos {
            dialog_proto: protos.get("HTMLDialogElement").copied(),
            text_proto: protos.get("Text").copied(),
            cdata_section_proto: protos.get("CDATASection").copied(),
            processing_instruction_proto: protos.get("ProcessingInstruction").copied(),
            comment_proto: protos.get("Comment").copied(),
            document_proto: protos.get("Document").copied(),
            doc_fragment_proto: protos.get("DocumentFragment").copied(),
            doc_type_proto: protos.get("DocumentType").copied(),
            node_list_proto: protos.get("NodeList").copied(),
            radio_node_list_proto: protos.get("RadioNodeList").copied(),
            html_collection_proto: protos.get("HTMLCollection").copied(),
        },
    );
    set_prop(vm, window, "Image", img_ctor_val)?;
    vm.set_global("Image", img_ctor_val);
    super::option_ctor::install_option_ctor(vm, window, &protos)?;
    Ok(())
}

#[derive(Clone, Copy)]
struct ImageProto(Handle);

fn image_dim_arg(vm: &Vm, args: &[JsValue], idx: usize) -> Option<u32> {
    let val = *args.get(idx)?;
    if val.is_undefined() {
        return None;
    }
    let n = vm.to_number(val);
    if !n.is_finite() {
        return Some(0);
    }
    let clamped = n.trunc().clamp(0.0, f64::from(u32::MAX));
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    Some(clamped as u32)
}

fn image_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = active_doc_id(vm);
    let width = image_dim_arg(vm, args, 0);
    let height = image_dim_arg(vm, args, 1);
    let mut attrs = Vec::new();
    if let Some(w) = width {
        attrs.push(("width".to_owned(), w.to_string()));
    }
    if let Some(h) = height {
        attrs.push(("height".to_owned(), h.to_string()));
    }
    let handle = with_doc_dom(vm, doc_id, |state| {
        let slot = state.dom.alloc_slot(
            crate::dom::NodeKind::Element {
                tag: "img".to_owned(),
            },
            attrs,
        );
        let generation = state.dom.get(slot).map_or(0, |n| n.generation);
        ElementHandle {
            slot,
            generation,
            doc_id,
        }
    })?;
    let obj = crate::js::element::make_element_object(handle, vm)?;
    if let Some(proto_h) = get_vm_data::<ImageProto>(vm).map(|p| p.0)
        && let Some(mut js_obj) = vm.heap.obj_mut(obj)
    {
        js_obj.set_proto(Some(proto_h));
    }
    Ok(JsValue::from_handle(obj))
}

/// All 12 standard DOM `Node` type constants.
pub(crate) const NODE_TYPE_CONSTANTS: &[(&str, f64)] = &[
    ("ELEMENT_NODE", 1.0),
    ("ATTRIBUTE_NODE", 2.0),
    ("TEXT_NODE", 3.0),
    ("CDATA_SECTION_NODE", 4.0),
    ("ENTITY_REFERENCE_NODE", 5.0),
    ("ENTITY_NODE", 6.0),
    ("PROCESSING_INSTRUCTION_NODE", 7.0),
    ("COMMENT_NODE", 8.0),
    ("DOCUMENT_NODE", 9.0),
    ("DOCUMENT_TYPE_NODE", 10.0),
    ("DOCUMENT_FRAGMENT_NODE", 11.0),
    ("NOTATION_NODE", 12.0),
];

/// All 6 standard DOM `Node.compareDocumentPosition` bitmask constants.
pub(crate) const DOCUMENT_POSITION_CONSTANTS: &[(&str, f64)] = &[
    ("DOCUMENT_POSITION_DISCONNECTED", 1.0),
    ("DOCUMENT_POSITION_PRECEDING", 2.0),
    ("DOCUMENT_POSITION_FOLLOWING", 4.0),
    ("DOCUMENT_POSITION_CONTAINS", 8.0),
    ("DOCUMENT_POSITION_CONTAINED_BY", 16.0),
    ("DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC", 32.0),
];

fn install_ctor_extras(vm: &mut Vm, name: &str, ctor: Handle, proto: Handle) -> EcmaResult<()> {
    match name {
        "Node" => {
            for &(k, v) in NODE_TYPE_CONSTANTS {
                define_readonly_prop(vm, ctor, k, js_num(v))?;
                define_readonly_prop(vm, proto, k, js_num(v))?;
            }
            for &(k, v) in DOCUMENT_POSITION_CONSTANTS {
                define_readonly_prop(vm, ctor, k, js_num(v))?;
                define_readonly_prop(vm, proto, k, js_num(v))?;
            }
        }
        "AbstractRange" => {
            crate::js::focus_forms::install_abstract_range_proto(vm, proto)?;
        }
        "StaticRange" => {
            crate::js::focus_forms::store_static_range_proto(vm, proto);
        }
        "HTMLInputElement" => {
            define_accessor(
                vm,
                proto,
                "value",
                Some(Box::new(proto_get_value)),
                Some(Box::new(proto_set_value)),
            )?;
            define_accessor(
                vm,
                proto,
                "checked",
                Some(Box::new(proto_get_checked)),
                Some(Box::new(proto_set_checked)),
            )?;
        }
        "HTMLTextAreaElement" => {
            define_accessor(
                vm,
                proto,
                "value",
                Some(Box::new(proto_get_value)),
                Some(Box::new(proto_set_value)),
            )?;
        }
        "HTMLDialogElement" => {
            super::interfaces::install_dialog_proto(vm, proto)?;
        }
        "CharacterData" => {
            super::interfaces::install_character_data_proto(vm, proto)?;
        }
        "ProcessingInstruction" => {
            super::interfaces::install_processing_instruction_proto(vm, proto)?;
        }
        "Range" => {
            crate::js::dom_ranges::install_range_proto(vm, proto)?;
            crate::js::focus_forms::install_range_constants(vm, ctor)?;
        }
        _ => {}
    }
    Ok(())
}

fn is_document_lifecycle_event(event_type: &str) -> bool {
    matches!(
        event_type.to_ascii_lowercase().as_str(),
        "domcontentloaded" | "load" | "readystatechange"
    )
}

fn document_element_handle(vm: &Vm, this: JsValue) -> EcmaResult<Option<ElementHandle>> {
    let doc_id = read_doc_id(vm, this);
    with_doc_dom(vm, doc_id, |state| {
        let slot = state.dom.document_slot();
        state.dom.get(slot).map(|node| ElementHandle {
            slot,
            generation: node.generation,
            doc_id,
        })
    })
}

/// Native `document.addEventListener(type, listener, options)`.
pub(crate) fn document_add_event_listener(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let event_type = arg_str(vm, args, 0);
    if is_document_lifecycle_event(&event_type) {
        if let Some(iframe_slot) = read_doc_id(vm, this) {
            let callback = arg(args, 1);
            if callback.is_nullish() {
                return Ok(js_undef());
            }
            if !crate::js::events::is_valid_listener(callback) {
                return Err(type_error("addEventListener requires a callable listener"));
            }
            record_child_listener(
                vm,
                iframe_slot,
                true,
                event_type.to_ascii_lowercase(),
                callback,
            );
            return Ok(js_undef());
        }
        return add_lifecycle_listener(vm, LifecycleTarget::Document, args);
    }
    if let Some(handle) = document_element_handle(vm, this)? {
        return add_handle_listener(vm, handle, args);
    }
    if let Some(iframe_slot) = read_doc_id(vm, this) {
        let callback = arg(args, 1);
        if callback.is_nullish() {
            return Ok(js_undef());
        }
        if !crate::js::events::is_valid_listener(callback) {
            return Err(type_error("addEventListener requires a callable listener"));
        }
        record_child_listener(
            vm,
            iframe_slot,
            true,
            event_type.to_ascii_lowercase(),
            callback,
        );
        return Ok(js_undef());
    }
    add_lifecycle_listener(vm, LifecycleTarget::Document, args)
}

/// Native `window.addEventListener(type, listener)`.
pub(crate) fn window_add_event_listener(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    if let Some(doc_id) = crate::js::dom_bridge::with_bridge(vm, |s| s.active_doc)
        .ok()
        .flatten()
    {
        let event_type = arg_str(vm, args, 0).to_ascii_lowercase();
        let callback = arg(args, 1);
        if callback.is_nullish() {
            return Ok(js_undef());
        }
        if !crate::js::events::is_valid_listener(callback) {
            return Err(type_error("addEventListener requires a callable listener"));
        }
        record_child_listener(vm, doc_id, false, event_type, callback);
        return Ok(js_undef());
    }
    add_lifecycle_listener(vm, LifecycleTarget::Window, args)
}

/// Native `document.removeEventListener(type, listener, options)`.
pub(crate) fn document_remove_event_listener(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let event_type = arg_str(vm, args, 0);
    if is_document_lifecycle_event(&event_type) {
        return remove_lifecycle_listener(vm, LifecycleTarget::Document, args);
    }
    if let Some(handle) = document_element_handle(vm, this)? {
        return remove_handle_listener(vm, handle, args);
    }
    remove_lifecycle_listener(vm, LifecycleTarget::Document, args)
}

/// Native `window.removeEventListener(type, listener)`.
pub(crate) fn window_remove_event_listener(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    if let Some(doc_id) = crate::js::dom_bridge::with_bridge(vm, |s| s.active_doc)
        .ok()
        .flatten()
    {
        let event_type = arg_str(vm, args, 0).to_ascii_lowercase();
        let callback = arg(args, 1);
        if let Some(store) = crate::js::iframe::child_window_store_mut(vm) {
            for ((d, _), list) in &mut store.listeners {
                if *d == doc_id {
                    list.retain(|e| {
                        e.is_document || e.event_type != event_type || e.callback != callback
                    });
                }
            }
        }
        return Ok(js_undef());
    }
    remove_lifecycle_listener(vm, LifecycleTarget::Window, args)
}

fn remove_lifecycle_listener(
    vm: &mut Vm,
    target: LifecycleTarget,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let event_type = arg_str(vm, args, 0).to_ascii_lowercase();
    let callback = arg(args, 1);
    if callback.as_handle().is_none() {
        return Ok(js_undef());
    }
    let (removed_ids, root) = {
        let Some(store) = get_vm_data_mut::<LifecycleListenerStore>(vm) else {
            return Ok(js_undef());
        };
        let mut removed = Vec::new();
        store.entries.retain(|e| {
            let drop = e.target == target && e.event_type == event_type && e.callback == callback;
            if drop {
                removed.push(e.id);
            }
            !drop
        });
        (removed, store.gc_root)
    };
    if let Some(root) = root
        && let Some(roots) = vm.host_data_mut::<LifecycleGcRoots>(root)
    {
        for id in removed_ids {
            roots.callbacks.remove(&id);
        }
    }
    Ok(js_undef())
}

/// Native `window.dispatchEvent(eventOrType)`.
pub(crate) fn window_dispatch_event(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    dispatch_lifecycle_target_event(vm, LifecycleTarget::Window, args)
}

/// Native `document.dispatchEvent(eventOrType)`.
pub(crate) fn document_dispatch_event(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let first = arg(args, 0);
    let event_name = match first.as_handle() {
        Some(obj) => {
            let type_val = get_prop(vm, obj, "type")?;
            vm.format_value(type_val)
        }
        None => vm.format_value(first),
    };
    if is_document_lifecycle_event(&event_name) {
        return dispatch_lifecycle_target_event(vm, LifecycleTarget::Document, args);
    }
    if let Some(handle) = document_element_handle(vm, this)? {
        let target_obj = crate::js::element::make_element_object(handle, vm)?;
        return crate::js::events::element_dispatch_event(
            vm,
            JsValue::from_handle(target_obj),
            args,
        );
    }
    dispatch_lifecycle_target_event(vm, LifecycleTarget::Document, args)
}

fn dispatch_lifecycle_target_event(
    vm: &mut Vm,
    target: LifecycleTarget,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let first = arg(args, 0);
    let (event_type, custom) = match first.as_handle() {
        Some(obj) => {
            let type_val = get_prop(vm, obj, "type")?;
            let name = vm.format_value(type_val);
            (name, Some(first))
        }
        None => (vm.format_value(first), None),
    };
    dispatch_to_target(vm, target, &event_type, custom)?;
    Ok(js_bool(true))
}

fn add_lifecycle_listener(
    vm: &mut Vm,
    target: LifecycleTarget,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let event_type = arg_str(vm, args, 0).to_ascii_lowercase();
    let (max_string, max_total) = with_bridge(vm, |state| {
        (
            state.limits.max_string_bytes,
            state.limits.max_event_listeners,
        )
    })?;
    check_string_limit(&event_type, max_string, "event type")?;
    let callback = arg(args, 1);
    if callback.is_nullish() {
        return Ok(js_undef());
    }
    if !crate::js::events::is_valid_listener(callback) {
        return Err(type_error("addEventListener requires a callable listener"));
    }
    let doc_id = active_doc_id(vm);
    let root = ensure_lifecycle_gc_root(vm)?;
    let store = get_vm_data_mut::<LifecycleListenerStore>(vm)
        .ok_or_else(|| type_error("lifecycle listener store not initialized"))?;
    if store.entries.len() >= max_total {
        return Err(range_error("maximum total event listeners exceeded"));
    }
    let id = store.next_id.wrapping_add(1);
    store.next_id = id;
    store.entries.push(LifecycleListenerEntry {
        id,
        doc_id,
        target,
        event_type,
        callback,
    });
    if let Some(roots) = vm.host_data_mut::<LifecycleGcRoots>(root) {
        roots.callbacks.insert(id, callback);
    }
    Ok(js_undef())
}

/// Dispatch a lifecycle event (such as `DOMContentLoaded`) to `document` then `window` listeners.
pub(crate) fn dispatch_lifecycle_event(vm: &mut Vm, event_type: &str) -> EcmaResult<()> {
    dispatch_to_target(vm, LifecycleTarget::Document, event_type, None)?;
    dispatch_to_target(vm, LifecycleTarget::Window, event_type, None)
}

/// Dispatch an explicit event object to registered `window` listeners for `event_type`.
pub(crate) fn dispatch_window_event_obj(
    vm: &mut Vm,
    event_type: &str,
    event_val: JsValue,
) -> EcmaResult<()> {
    dispatch_to_target(vm, LifecycleTarget::Window, event_type, Some(event_val))
}

fn dispatch_to_target(
    vm: &mut Vm,
    target: LifecycleTarget,
    event_name: &str,
    custom_event: Option<JsValue>,
) -> EcmaResult<()> {
    let normalized = event_name.to_ascii_lowercase();
    let listeners: Vec<(Option<u32>, JsValue)> = {
        let Some(store) = get_vm_data::<LifecycleListenerStore>(vm) else {
            return Ok(());
        };
        store
            .entries
            .iter()
            .filter(|entry| entry.target == target && entry.event_type == normalized)
            .map(|entry| (entry.doc_id, entry.callback))
            .collect()
    };
    let prop_name = match target {
        LifecycleTarget::Document => "document",
        LifecycleTarget::Window => "window",
    };
    let target_obj = vm.get_global(prop_name).unwrap_or_else(js_undef);
    let on_handler = if normalized != "load" {
        target_obj.as_handle().and_then(|h| {
            let on_prop = format!("on{normalized}");
            let val = vm.get_property(JsValue::from_handle(h), &on_prop).ok()?;
            let callable = val.as_handle().is_some_and(|ch| {
                matches!(
                    vm.heap.cell(ch),
                    Some(ecmar::heap::CellRef::Function(_) | ecmar::heap::CellRef::NativeFn(_))
                )
            });
            callable.then_some(val)
        })
    } else {
        None
    };
    if listeners.is_empty() && on_handler.is_none() {
        return Ok(());
    }
    let entered = with_bridge(vm, |state| {
        if state.event_dispatch_depth >= state.limits.max_event_dispatch_depth {
            return false;
        }
        state.event_dispatch_depth = state.event_dispatch_depth.saturating_add(1);
        true
    })?;
    if !entered {
        return Err(range_error("event dispatch re-entrancy depth exceeded"));
    }

    let event_obj = match custom_event {
        Some(ev) => ev,
        None => {
            let ev = alloc_object(vm)?;
            let name_val = js_str(vm, event_name)?;
            define_readonly_prop(vm, ev, "type", name_val)?;
            define_readonly_prop(vm, ev, "target", target_obj)?;
            JsValue::from_handle(ev)
        }
    };

    let mut call_result = Ok(());
    if let Some(handler) = on_handler {
        let active_doc = active_doc_id(vm);
        if let Err(err) = call_in_doc(vm, active_doc, handler, target_obj, &[event_obj]) {
            call_result = Err(err);
        }
    }
    if call_result.is_ok() {
        for (doc_id, listener) in listeners {
            if let Err(err) = crate::js::events::invoke_event_listener_in_doc(
                vm, doc_id, listener, target_obj, event_obj,
            ) {
                call_result = Err(err);
                break;
            }
        }
    }
    let _ = with_bridge(vm, |state| {
        state.event_dispatch_depth = state.event_dispatch_depth.saturating_sub(1);
    });
    call_result
}

//! DOM constructor stubs and `document`/`window` lifecycle event dispatch.

use std::any::Any;
use std::cell::RefCell;
use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, HeapKind, HeapObject, HostData, JsValue, Vm};

use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, arg_bool, arg_str, define_accessor, define_method,
    define_readonly_prop, dom_exception, get_prop, get_vm_data, get_vm_data_mut,
    install_host_data_object, js_bool, js_num, js_str, js_undef, make_pending_promise,
    make_rejected_promise, make_resolved_promise, range_error, set_prop, set_vm_data, type_error,
};
use crate::js::element::require_live_handle;
use crate::js::iframe::{read_doc_id, record_child_listener, with_doc_dom};

const MAX_CUSTOM_ELEMENTS: usize = 512;
const MAX_PENDING_CE_TAGS: usize = 512;
const MAX_PENDING_CE_WAITERS: usize = 32;
const LIFECYCLE_ROOTS_GLOBAL: &str = "__axp_lifecycle_roots";
const CE_ROOTS_GLOBAL: &str = "__axp_custom_element_roots";

#[derive(Clone, Copy, PartialEq, Eq)]
enum LifecycleTarget {
    Document,
    Window,
}

#[derive(Clone)]
struct LifecycleListenerEntry {
    id: u64,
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
    vm.set_global(LIFECYCLE_ROOTS_GLOBAL, JsValue::from_handle(holder));
    if let Some(store) = get_vm_data_mut::<LifecycleListenerStore>(vm) {
        store.gc_root = Some(holder);
    }
    Ok(holder)
}

fn is_callable(val: JsValue) -> bool {
    val.as_handle().is_some_and(|h| {
        matches!(
            h.kind(),
            HeapKind::Function | HeapKind::NativeFn | HeapKind::Proxy
        )
    })
}

fn illegal_dom_ctor(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Err(type_error("Illegal constructor"))
}

const DOM_CTORS: &[(&str, Option<&str>)] = &[
    ("EventTarget", None),
    ("Window", Some("EventTarget")),
    ("Node", Some("EventTarget")),
    ("Document", Some("Node")),
    ("DocumentFragment", Some("Node")),
    ("ShadowRoot", Some("Node")),
    ("Text", Some("Node")),
    ("Comment", Some("Node")),
    ("Element", Some("Node")),
    ("HTMLElement", Some("Element")),
    ("SVGElement", Some("Element")),
    ("HTMLInputElement", Some("HTMLElement")),
    ("HTMLTextAreaElement", Some("HTMLElement")),
    ("HTMLSelectElement", Some("HTMLElement")),
    ("HTMLOptionElement", Some("HTMLElement")),
    ("HTMLButtonElement", Some("HTMLElement")),
    ("HTMLFormElement", Some("HTMLElement")),
    ("HTMLAnchorElement", Some("HTMLElement")),
    ("HTMLIFrameElement", Some("HTMLElement")),
    ("HTMLCanvasElement", Some("HTMLElement")),
    ("HTMLImageElement", Some("HTMLElement")),
    ("HTMLScriptElement", Some("HTMLElement")),
    ("HTMLStyleElement", Some("HTMLElement")),
    ("HTMLDivElement", Some("HTMLElement")),
    ("HTMLSpanElement", Some("HTMLElement")),
    ("HTMLTemplateElement", Some("HTMLElement")),
    ("HTMLTableElement", Some("HTMLElement")),
    ("HTMLTableSectionElement", Some("HTMLElement")),
    ("HTMLTableRowElement", Some("HTMLElement")),
    ("HTMLTableCellElement", Some("HTMLElement")),
    ("HTMLUListElement", Some("HTMLElement")),
    ("HTMLLIElement", Some("HTMLElement")),
    ("HTMLLabelElement", Some("HTMLElement")),
    ("HTMLParagraphElement", Some("HTMLElement")),
    ("HTMLHeadingElement", Some("HTMLElement")),
    ("HTMLBodyElement", Some("HTMLElement")),
    ("HTMLHtmlElement", Some("HTMLElement")),
    ("HTMLHeadElement", Some("HTMLElement")),
    ("HTMLLinkElement", Some("HTMLElement")),
    ("NodeList", None),
    ("HTMLCollection", None),
    ("DOMTokenList", None),
    ("CSSStyleDeclaration", None),
    ("NamedNodeMap", None),
];

fn proto_get_value(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let value = with_doc_dom(vm, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|node| node.value.as_deref().or_else(|| node.attr("value")))
            .unwrap_or_default()
            .to_owned()
    })?;
    js_str(vm, &value)
}

fn proto_set_value(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let value = arg_str(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&value, max_bytes, "value")?;
    with_doc_dom(vm, handle.doc_id, |state| {
        if state
            .dom
            .get_checked(handle.slot, handle.generation)
            .is_some()
            && state.dom.set_value(handle.slot, value)
        {
            state.dom_mutated = true;
        }
    })?;
    Ok(js_undef())
}

fn proto_get_checked(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let checked = with_doc_dom(vm, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .is_some_and(|n| n.attr("checked").is_some())
    })?;
    Ok(js_bool(checked))
}

fn proto_set_checked(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let checked = arg_bool(vm, args, 0);
    with_doc_dom(vm, handle.doc_id, |state| {
        if let Some(n) = state.dom.get_mut(handle.slot)
            && n.generation == handle.generation
        {
            if checked {
                n.set_attr("checked", String::new());
            } else {
                n.remove_attr("checked");
            }
            state.dom_mutated = true;
        }
    })?;
    Ok(js_undef())
}

/// Install DOM interface constructor stubs and prototype hierarchy on `window` and globals.
pub(crate) fn install_dom_constructors(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let mut protos: HashMap<&'static str, Handle> = HashMap::with_capacity(DOM_CTORS.len());
    for &(name, parent_name) in DOM_CTORS {
        let (ctor, proto) = vm.create_constructor(Box::new(illegal_dom_ctor))?;
        let ctor_val = JsValue::from_handle(ctor);
        let _ = set_prop(vm, proto, "constructor", ctor_val);
        let _ = set_prop(vm, ctor, "prototype", JsValue::from_handle(proto));
        if let Some(parent_proto) = parent_name.and_then(|p| protos.get(p).copied())
            && let Some(HeapObject::Object(obj)) = vm.heap.get_mut(proto)
        {
            obj.proto = Some(parent_proto);
        }
        install_ctor_extras(vm, name, ctor, proto)?;
        protos.insert(name, proto);
        set_prop(vm, window, name, ctor_val)?;
        vm.set_global(name, ctor_val);
    }
    Ok(())
}

fn install_ctor_extras(vm: &mut Vm, name: &str, ctor: Handle, proto: Handle) -> EcmaResult<()> {
    match name {
        "Node" => {
            for (k, v) in [
                ("ELEMENT_NODE", 1.0),
                ("TEXT_NODE", 3.0),
                ("COMMENT_NODE", 8.0),
                ("DOCUMENT_NODE", 9.0),
                ("DOCUMENT_FRAGMENT_NODE", 11.0),
            ] {
                define_readonly_prop(vm, ctor, k, js_num(v))?;
            }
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
        _ => {}
    }
    Ok(())
}

/// Native `document.addEventListener(type, listener)`.
pub(crate) fn document_add_event_listener(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    if let Some(iframe_slot) = read_doc_id(vm, this) {
        let event_type = arg_str(vm, args, 0).to_ascii_lowercase();
        let callback = arg(args, 1);
        if !is_callable(callback) {
            return Err(type_error("addEventListener requires a callable listener"));
        }
        record_child_listener(vm, iframe_slot, true, event_type, callback);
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
    add_lifecycle_listener(vm, LifecycleTarget::Window, args)
}

/// Native `document.removeEventListener(type, listener)`.
pub(crate) fn document_remove_event_listener(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    remove_lifecycle_listener(vm, LifecycleTarget::Document, args)
}

/// Native `window.removeEventListener(type, listener)`.
pub(crate) fn window_remove_event_listener(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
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
    let first = arg(args, 0);
    let (event_type, custom) = match first.as_handle() {
        Some(obj) => {
            let type_val = get_prop(vm, obj, "type")?;
            let name = vm.format_value(type_val);
            (name, Some(first))
        }
        None => (vm.format_value(first), None),
    };
    dispatch_to_target(vm, LifecycleTarget::Window, &event_type, custom)?;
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
    if !is_callable(callback) {
        return Err(type_error("addEventListener requires a callable listener"));
    }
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
    let listeners: Vec<JsValue> = {
        let Some(store) = get_vm_data::<LifecycleListenerStore>(vm) else {
            return Ok(());
        };
        store
            .entries
            .iter()
            .filter(|entry| entry.target == target && entry.event_type == normalized)
            .map(|entry| entry.callback)
            .collect()
    };
    if listeners.is_empty() {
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

    let prop_name = match target {
        LifecycleTarget::Document => "document",
        LifecycleTarget::Window => "window",
    };
    let target_obj = vm.get_global(prop_name).unwrap_or_else(js_undef);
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
    for listener in listeners {
        if let Err(err) = vm.call_value(listener, target_obj, &[event_obj]) {
            call_result = Err(err);
            break;
        }
    }
    let _ = with_bridge(vm, |state| {
        state.event_dispatch_depth = state.event_dispatch_depth.saturating_sub(1);
    });
    call_result
}

#[derive(Default)]
struct CssStyleSheetData {
    #[allow(dead_code)]
    css_text: RefCell<String>,
}

impl HostData for CssStyleSheetData {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// Install the `CSSStyleSheet` constructor on `window` and the global scope.
pub(crate) fn install_css_stylesheet_api(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let (ctor, _proto) = vm.create_constructor(Box::new(css_stylesheet_ctor))?;
    let val = JsValue::from_handle(ctor);
    set_prop(vm, window, "CSSStyleSheet", val)?;
    vm.set_global("CSSStyleSheet", val);
    Ok(())
}

fn css_stylesheet_ctor(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let rules = alloc_array(vm, Vec::new())?;
    let obj = install_host_data_object(vm, vm.object_proto(), CssStyleSheetData::default())?;
    define_method(vm, obj, "replaceSync", Box::new(css_sheet_replace_sync))?;
    define_method(vm, obj, "replace", Box::new(css_sheet_replace))?;
    define_method(vm, obj, "insertRule", Box::new(css_sheet_insert_rule))?;
    define_method(vm, obj, "deleteRule", Box::new(css_sheet_delete_rule))?;
    define_readonly_prop(vm, obj, "cssRules", JsValue::from_handle(rules))?;
    Ok(JsValue::from_handle(obj))
}

fn css_sheet_replace_sync(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let text = arg_str(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&text, max_bytes, "CSSStyleSheet.replaceSync")?;
    if let Some(handle) = this.as_handle()
        && let Some(data) = vm.host_data::<CssStyleSheetData>(handle)
        && let Ok(mut buf) = data.css_text.try_borrow_mut()
    {
        *buf = text;
    }
    Ok(js_undef())
}

fn css_sheet_replace(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    css_sheet_replace_sync(vm, this, args)?;
    make_resolved_promise(vm, this)
}

fn css_sheet_insert_rule(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_num(0.0))
}

fn css_sheet_delete_rule(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_undef())
}

#[derive(Default)]
struct CustomElementGcRoots {
    values: Vec<JsValue>,
}

impl HostData for CustomElementGcRoots {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for &val in &self.values {
            visitor(val);
        }
    }
}

#[derive(Default)]
struct CustomElementRegistry {
    definitions: HashMap<String, JsValue>,
    pending: HashMap<String, Vec<(Handle, JsValue)>>,
    gc_root: Option<Handle>,
}

fn ensure_ce_gc_root(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<CustomElementRegistry>(vm).and_then(|s| s.gc_root) {
        return Ok(root);
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::new(CustomElementGcRoots::default()))?;
    vm.set_global(CE_ROOTS_GLOBAL, JsValue::from_handle(holder));
    if let Some(store) = get_vm_data_mut::<CustomElementRegistry>(vm) {
        store.gc_root = Some(holder);
    }
    Ok(holder)
}

/// Install `window.customElements` and `CSSStyleSheet` backed by a per-`Vm` registry.
pub(crate) fn install_custom_elements_api(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    set_vm_data(vm, CustomElementRegistry::default());
    let reg = alloc_object(vm)?;
    define_method(vm, reg, "define", Box::new(ce_define))?;
    define_method(vm, reg, "get", Box::new(ce_get))?;
    define_method(vm, reg, "whenDefined", Box::new(ce_when_defined))?;
    define_method(vm, reg, "upgrade", Box::new(ce_upgrade))?;
    let val = JsValue::from_handle(reg);
    set_prop(vm, window, "customElements", val)?;
    vm.set_global("customElements", val);
    install_css_stylesheet_api(vm, window)?;
    Ok(())
}

fn ce_define(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let lower = arg_str(vm, args, 0).to_ascii_lowercase();
    if lower.is_empty() || !lower.contains('-') {
        return Err(dom_exception(
            "SyntaxError",
            "customElements.define name must contain a hyphen '-'",
        ));
    }
    let ctor = arg(args, 1);
    if !is_callable(ctor) {
        return Err(type_error("customElements.define requires a constructor"));
    }
    let (already_defined, at_limit) =
        get_vm_data::<CustomElementRegistry>(vm).map_or((false, false), |reg| {
            let exists = reg.definitions.contains_key(&lower);
            (
                exists,
                !exists && reg.definitions.len() >= MAX_CUSTOM_ELEMENTS,
            )
        });
    if already_defined {
        return Err(dom_exception(
            "NotSupportedError",
            "custom element name is already defined",
        ));
    }
    if at_limit {
        return Err(range_error("customElements registry limit exceeded"));
    }
    let root = ensure_ce_gc_root(vm)?;
    let pending = {
        let Some(reg) = get_vm_data_mut::<CustomElementRegistry>(vm) else {
            return Ok(js_undef());
        };
        reg.definitions.insert(lower.clone(), ctor);
        reg.pending.remove(&lower).unwrap_or_default()
    };
    if let Some(roots) = vm.host_data_mut::<CustomElementGcRoots>(root) {
        roots.values.push(ctor);
    }
    for (_promise, resolve) in pending {
        let _ = vm.call_value(resolve, js_undef(), &[ctor]);
    }
    Ok(js_undef())
}

fn ce_get(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let lower = arg_str(vm, args, 0).to_ascii_lowercase();
    let found = get_vm_data::<CustomElementRegistry>(vm)
        .and_then(|reg| reg.definitions.get(&lower).copied());
    Ok(found.unwrap_or_else(js_undef))
}

fn ce_when_defined(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let lower = arg_str(vm, args, 0).to_ascii_lowercase();
    let existing = get_vm_data::<CustomElementRegistry>(vm)
        .and_then(|reg| reg.definitions.get(&lower).copied());
    if let Some(ctor) = existing {
        return make_resolved_promise(vm, ctor);
    }
    let over_limit = get_vm_data::<CustomElementRegistry>(vm).is_some_and(|reg| {
        reg.pending.get(&lower).map_or_else(
            || reg.pending.len() >= MAX_PENDING_CE_TAGS,
            |w| w.len() >= MAX_PENDING_CE_WAITERS,
        )
    });
    if over_limit {
        let reason = js_str(vm, "customElements pending waiter limit exceeded")?;
        return make_rejected_promise(vm, reason);
    }
    let (promise, resolve, _reject) = make_pending_promise(vm)?;
    let root = ensure_ce_gc_root(vm)?;
    if let Some(reg) = get_vm_data_mut::<CustomElementRegistry>(vm) {
        reg.pending
            .entry(lower)
            .or_default()
            .push((promise, resolve));
    }
    if let Some(roots) = vm.host_data_mut::<CustomElementGcRoots>(root) {
        roots.values.push(JsValue::from_handle(promise));
        roots.values.push(resolve);
    }
    Ok(JsValue::from_handle(promise))
}

fn ce_upgrade(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_undef())
}

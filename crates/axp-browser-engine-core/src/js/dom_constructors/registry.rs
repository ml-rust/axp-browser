//! Custom Elements registry (`window.customElements`), `HTMLElement` construction, and `CSSStyleSheet`.

use std::any::Any;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::dom::{NO_NODE, NodeKind, SlabDom};
use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::dom_constructors::types::is_callable;
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, arg_str, define_method, define_readonly_prop,
    define_stateless_method, dom_exception, get_prop, get_vm_data, get_vm_data_mut,
    install_host_data_object, js_num, js_str, js_undef, make_pending_promise,
    make_rejected_promise, make_resolved_promise, pin_internal_gc_root, range_error, set_prop,
    set_vm_data, type_error,
};
use crate::js::element::{ElementHandle, make_element_object, require_live_handle};
use crate::js::iframe::with_doc_dom;
use crate::js::iframe_lifecycle::{active_doc_id, call_in_doc};

const MAX_CUSTOM_ELEMENTS: usize = 512;
const MAX_PENDING_CE_TAGS: usize = 512;
const MAX_PENDING_CE_WAITERS: usize = 32;
const MAX_CE_TREE_DEPTH: usize = 512;
const MAX_CE_TREE_NODES: usize = 16_384;

/// Pop the element handle currently being upgraded for customized built-in `super()` calls.
pub(super) fn pop_upgrade_el(vm: &mut Vm) -> Option<Handle> {
    get_vm_data_mut::<CustomElementRegistry>(vm).and_then(|reg| reg.upgrade_stack.pop())
}

/// Native constructor for `HTMLElement`, supporting both element upgrades and direct subclass `new`.
pub(crate) fn html_element_ctor(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    if let Some(el_obj) = pop_upgrade_el(vm) {
        return Ok(JsValue::from_handle(el_obj));
    }
    construct_registered_custom_element(vm, this)
}

fn construct_registered_custom_element(vm: &mut Vm, this: JsValue) -> EcmaResult<JsValue> {
    let Some(this_h) = this.as_handle() else {
        return Err(type_error("Illegal constructor"));
    };
    let this_proto = vm.heap.obj(this_h).and_then(|o| o.proto());
    let Some(this_proto) = this_proto else {
        return Err(type_error("Illegal constructor"));
    };
    let doc_id = with_bridge(vm, |s| s.active_doc)?;
    let defs: Vec<(String, JsValue)> = get_vm_data::<CustomElementRegistry>(vm)
        .map(|reg| {
            reg.definitions
                .iter()
                .filter(|((d, _), _)| *d == doc_id)
                .map(|((_, tag), &ctor)| (tag.clone(), ctor))
                .collect()
        })
        .unwrap_or_default();
    let matched_tag = defs.into_iter().find_map(|(tag, ctor)| {
        let ctor_proto = ctor
            .as_handle()
            .and_then(|h| get_prop(vm, h, "prototype").ok())
            .and_then(|v| v.as_handle());
        if ctor_proto == Some(this_proto) {
            Some(tag)
        } else {
            None
        }
    });
    let Some(tag) = matched_tag else {
        return Err(type_error("Illegal constructor"));
    };
    if !crate::js::dom_bridge::ensure_dom_node_budget(vm, doc_id, 1)? {
        return Err(range_error("custom element allocation limit exceeded"));
    }
    let handle = with_doc_dom(vm, doc_id, |state| {
        state.dom_mutated = true;
        let slot = state.dom.alloc_slot(NodeKind::Element { tag }, Vec::new());
        let generation = state.dom.get(slot).map_or(0, |node| node.generation);
        ElementHandle {
            slot,
            generation,
            doc_id,
        }
    })?;
    vm.set_host_data(
        this_h,
        Box::new(crate::js::element::ElementWrapperData::new(handle.clone())),
    )?;
    crate::js::dom_bridge::cache_detached_element_wrapper(
        vm,
        handle.doc_id,
        handle.slot,
        handle.generation,
        this_h,
    )?;
    if let Some(reg) = get_vm_data_mut::<CustomElementRegistry>(vm) {
        reg.upgraded
            .insert((handle.doc_id, handle.slot, handle.generation));
    }
    Ok(this)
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
    let (ctor, proto) = vm.create_constructor(Box::new(css_stylesheet_ctor))?;
    crate::js::ecmar_rt::define_ctor_meta(vm, ctor, "CSSStyleSheet", 0)?;
    crate::js::ecmar_rt::define_to_string_tag(vm, proto, "CSSStyleSheet")?;
    let val = JsValue::from_handle(ctor);
    set_prop(vm, window, "CSSStyleSheet", val)?;
    vm.set_global("CSSStyleSheet", val);
    Ok(())
}

fn css_stylesheet_ctor(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let rules = crate::js::class_list::alloc_dom_collection(vm, Vec::new())?;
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

type UpgradedKey = (Option<u32>, u32, u32);
type RegistryKey = (Option<u32>, String);

#[derive(Default)]
struct CustomElementRegistry {
    definitions: HashMap<RegistryKey, JsValue>,
    extends: HashMap<RegistryKey, String>,
    pending: HashMap<RegistryKey, Vec<(Handle, JsValue)>>,
    upgraded: HashSet<UpgradedKey>,
    upgrade_stack: Vec<Handle>,
    gc_root: Option<Handle>,
}

/// Clear custom element definitions, pending promises, and upgrade marks for `doc_id`.
pub(crate) fn clear_doc_custom_elements(vm: &mut Vm, doc_id: u32) {
    let target = Some(doc_id);
    let sync = if let Some(reg) = get_vm_data_mut::<CustomElementRegistry>(vm) {
        let before = reg.definitions.len() + reg.pending.len();
        reg.definitions.retain(|(d, _), _| *d != target);
        reg.extends.retain(|(d, _), _| *d != target);
        reg.pending.retain(|(d, _), _| *d != target);
        reg.upgraded.retain(|(d, _, _)| *d != target);
        if reg.definitions.len() + reg.pending.len() == before {
            None
        } else {
            reg.gc_root.map(|root| {
                let mut vals = Vec::with_capacity(reg.definitions.len() + reg.pending.len() * 2);
                vals.extend(reg.definitions.values().copied());
                for list in reg.pending.values() {
                    for &(promise, resolve) in list {
                        vals.push(JsValue::from_handle(promise));
                        vals.push(resolve);
                    }
                }
                (root, vals)
            })
        }
    } else {
        None
    };
    if let Some((root, vals)) = sync
        && let Some(roots) = vm.host_data_mut::<CustomElementGcRoots>(root)
    {
        roots.values = vals;
    }
}

fn is_node_connected(dom: &SlabDom, slot: u32) -> bool {
    let doc_slot = dom.document_slot();
    let mut cur = slot;
    for _ in 0..MAX_CE_TREE_DEPTH {
        if cur == doc_slot {
            return true;
        }
        let Some(node) = dom.get(cur) else {
            return false;
        };
        if node.parent == NO_NODE {
            if let Some(host) = node.shadow_host {
                cur = host;
                continue;
            }
            return false;
        }
        cur = node.parent;
    }
    false
}

fn collect_matching_elements(
    dom: &SlabDom,
    root_slot: u32,
    doc_id: Option<u32>,
    match_name: Option<&str>,
    match_extends: Option<&str>,
) -> Vec<(ElementHandle, String)> {
    let mut out = Vec::new();
    let mut stack = vec![root_slot];
    let mut visited = 0usize;
    while let Some(slot) = stack.pop() {
        if visited >= MAX_CE_TREE_NODES {
            break;
        }
        visited += 1;
        let Some(node) = dom.get(slot) else { continue };
        if let Some(tag) = node.tag() {
            let lower = tag.to_ascii_lowercase();
            if lower == "template" {
                continue;
            }
            let is_attr = node.attr("is").map(str::to_ascii_lowercase);
            let matched = match (match_name, match_extends) {
                (Some(name), Some(ext)) => lower == ext && is_attr.as_deref() == Some(name),
                (Some(name), None) => lower == name,
                (None, _) => {
                    if lower.contains('-') {
                        true
                    } else {
                        is_attr.as_deref().is_some_and(|i| i.contains('-'))
                    }
                }
            };
            if matched {
                let ce_name = match_extends
                    .and(is_attr.as_deref())
                    .or_else(|| {
                        (!lower.contains('-'))
                            .then_some(is_attr.as_deref())
                            .flatten()
                    })
                    .unwrap_or(lower.as_str())
                    .to_owned();
                out.push((
                    ElementHandle {
                        slot,
                        generation: node.generation,
                        doc_id,
                    },
                    ce_name,
                ));
            }
        }
        if let Some(sr_slot) = node.shadow_root {
            stack.push(sr_slot);
        }
        for &child in node.children.iter().rev() {
            stack.push(child);
        }
    }
    out
}

fn set_object_proto(vm: &mut Vm, obj: Handle, ctor: JsValue) -> EcmaResult<()> {
    let Some(proto_val) = ctor
        .as_handle()
        .and_then(|h| get_prop(vm, h, "prototype").ok())
    else {
        return Ok(());
    };
    if let Some(proto_h) = proto_val.as_handle()
        && let Some(mut o) = vm.heap.obj_mut(obj)
    {
        o.set_proto(Some(proto_h));
    }
    Ok(())
}

fn invoke_connected_callback(vm: &mut Vm, doc_id: Option<u32>, el_obj: Handle) -> EcmaResult<()> {
    let cb = get_prop(vm, el_obj, "connectedCallback")?;
    if is_callable(cb) {
        let _ = call_in_doc(vm, doc_id, cb, JsValue::from_handle(el_obj), &[])?;
    }
    Ok(())
}

/// Invoke `attributeChangedCallback(name, oldVal, newVal)` on an upgraded custom
/// element when `name` is listed in its constructor's `observedAttributes`.
#[allow(dead_code)]
pub(crate) fn notify_custom_element_attribute_changed(
    vm: &mut Vm,
    handle: &ElementHandle,
    name: &str,
    old_val: Option<&str>,
    new_val: Option<&str>,
) -> EcmaResult<()> {
    if old_val == new_val {
        return Ok(());
    }
    let key = (handle.doc_id, handle.slot, handle.generation);
    let ctor = {
        let Some(reg) = get_vm_data::<CustomElementRegistry>(vm) else {
            return Ok(());
        };
        if !reg.upgraded.contains(&key) {
            return Ok(());
        }
        let tag = with_doc_dom(vm, handle.doc_id, |s| {
            s.dom
                .get_checked(handle.slot, handle.generation)
                .and_then(|n| n.tag())
                .map(str::to_ascii_lowercase)
        })?
        .unwrap_or_default();
        let Some(ctor) = reg.definitions.get(&(handle.doc_id, tag)).copied() else {
            return Ok(());
        };
        ctor
    };
    let observed = ctor
        .as_handle()
        .and_then(|h| get_prop(vm, h, "observedAttributes").ok())
        .and_then(|v| v.as_handle())
        .and_then(|arr_h| {
            let len = get_prop(vm, arr_h, "length").ok()?;
            let count = vm.to_number(len).max(0.0) as usize;
            let mut list = Vec::with_capacity(count.min(256));
            for i in 0..count.min(256) {
                if let Ok(item) = get_prop(vm, arr_h, &i.to_string()) {
                    list.push(vm.format_value(item).to_ascii_lowercase());
                }
            }
            Some(list)
        })
        .unwrap_or_default();
    let lower_name = name.to_ascii_lowercase();
    if !observed.iter().any(|a| a == &lower_name) {
        return Ok(());
    }
    let el_obj = make_element_object(handle.clone(), vm)?;
    let cb = get_prop(vm, el_obj, "attributeChangedCallback")?;
    if !is_callable(cb) {
        return Ok(());
    }
    let name_js = js_str(vm, name)?;
    let old_js = match old_val {
        Some(v) => js_str(vm, v)?,
        None => crate::js::ecmar_rt::js_null(),
    };
    let new_js = match new_val {
        Some(v) => js_str(vm, v)?,
        None => crate::js::ecmar_rt::js_null(),
    };
    let _ = call_in_doc(
        vm,
        handle.doc_id,
        cb,
        JsValue::from_handle(el_obj),
        &[name_js, old_js, new_js],
    )?;
    Ok(())
}

fn construct_custom_element(
    vm: &mut Vm,
    doc_id: Option<u32>,
    ctor: JsValue,
    el_obj: Handle,
) -> EcmaResult<JsValue> {
    if let Some(reflect_val) = vm.get_global("Reflect")
        && let Some(reflect_h) = reflect_val.as_handle()
        && let Ok(construct_fn) = get_prop(vm, reflect_h, "construct")
        && is_callable(construct_fn)
    {
        let empty = alloc_array(vm, Vec::new())?;
        return call_in_doc(
            vm,
            doc_id,
            construct_fn,
            reflect_val,
            &[ctor, JsValue::from_handle(empty)],
        )
        .map(|o| o.unwrap_or_else(js_undef));
    }
    call_in_doc(vm, doc_id, ctor, JsValue::from_handle(el_obj), &[])
        .map(|o| o.unwrap_or_else(js_undef))
}

fn upgrade_element_handle(
    vm: &mut Vm,
    handle: ElementHandle,
    ctor: JsValue,
    invoke_connected: bool,
) -> EcmaResult<()> {
    let key = (handle.doc_id, handle.slot, handle.generation);
    if get_vm_data::<CustomElementRegistry>(vm).is_some_and(|r| r.upgraded.contains(&key)) {
        return Ok(());
    }
    let el_obj = make_element_object(handle.clone(), vm)?;
    set_object_proto(vm, el_obj, ctor)?;
    {
        let Some(reg) = get_vm_data_mut::<CustomElementRegistry>(vm) else {
            return Ok(());
        };
        reg.upgraded.insert(key);
        reg.upgrade_stack.push(el_obj);
    }
    let call_res = construct_custom_element(vm, handle.doc_id, ctor, el_obj);
    if let Some(reg) = get_vm_data_mut::<CustomElementRegistry>(vm)
        && let Some(pos) = reg.upgrade_stack.iter().rposition(|&h| h == el_obj)
    {
        reg.upgrade_stack.remove(pos);
    }
    call_res?;
    if invoke_connected
        && with_doc_dom(vm, handle.doc_id, |s| {
            is_node_connected(&s.dom, handle.slot)
        })
        .unwrap_or(false)
    {
        invoke_connected_callback(vm, handle.doc_id, el_obj)?;
    }
    Ok(())
}

/// Upgrade `handle` if its tag (or customized built-in `is` attribute) is registered in `customElements`.
#[allow(dead_code)]
pub(crate) fn try_upgrade_custom_element(vm: &mut Vm, handle: ElementHandle) -> EcmaResult<()> {
    let (tag, is_attr) = with_doc_dom(vm, handle.doc_id, |state| {
        let Some(n) = state.dom.get_checked(handle.slot, handle.generation) else {
            return (String::new(), None);
        };
        let t = n.tag().map(str::to_ascii_lowercase).unwrap_or_default();
        let is_a = n.attr("is").map(str::to_ascii_lowercase);
        (t, is_a)
    })?;
    let Some(ctor) = get_vm_data::<CustomElementRegistry>(vm).and_then(|reg| {
        if let Some(ref is_name) = is_attr {
            let key = (handle.doc_id, is_name.clone());
            if reg.extends.get(&key).map(String::as_str) == Some(tag.as_str()) {
                return reg.definitions.get(&key).copied();
            }
        }
        if tag.contains('-') {
            let key = (handle.doc_id, tag);
            if !reg.extends.contains_key(&key) {
                return reg.definitions.get(&key).copied();
            }
        }
        None
    }) else {
        return Ok(());
    };
    upgrade_element_handle(vm, handle, ctor, false)
}

/// Upgrade all registered custom elements in `root`'s subtree without firing `connectedCallback`.
pub(crate) fn upgrade_custom_elements_in_subtree(
    vm: &mut Vm,
    root: ElementHandle,
) -> EcmaResult<()> {
    if !get_vm_data::<CustomElementRegistry>(vm)
        .is_some_and(|r| r.definitions.keys().any(|(d, _)| *d == root.doc_id))
    {
        return Ok(());
    }
    let targets = with_doc_dom(vm, root.doc_id, |s| {
        collect_matching_elements(&s.dom, root.slot, root.doc_id, None, None)
    })?;
    for (handle, lower) in targets {
        let Some(ctor) = get_vm_data::<CustomElementRegistry>(vm)
            .and_then(|r| r.definitions.get(&(handle.doc_id, lower)).copied())
        else {
            continue;
        };
        let key = (handle.doc_id, handle.slot, handle.generation);
        if !get_vm_data::<CustomElementRegistry>(vm).is_some_and(|r| r.upgraded.contains(&key)) {
            upgrade_element_handle(vm, handle, ctor, false)?;
        }
    }
    Ok(())
}

/// Upgrade and invoke `connectedCallback` on registered custom elements under `roots`.
pub(crate) fn notify_custom_elements_connected(
    vm: &mut Vm,
    parent: ElementHandle,
    roots: &[ElementHandle],
) -> EcmaResult<()> {
    let has_def = get_vm_data::<CustomElementRegistry>(vm).is_some_and(|r| {
        !r.definitions.is_empty() && r.definitions.keys().any(|(d, _)| *d == parent.doc_id)
    });
    if !has_def {
        return Ok(());
    }
    let connected = with_doc_dom(vm, parent.doc_id, |s| {
        is_node_connected(&s.dom, parent.slot)
    })?;
    if !connected {
        return Ok(());
    }
    let targets = with_doc_dom(vm, parent.doc_id, |s| {
        roots
            .iter()
            .flat_map(|r| collect_matching_elements(&s.dom, r.slot, r.doc_id, None, None))
            .collect::<Vec<_>>()
    })?;
    for (handle, lower) in targets {
        let Some(ctor) = get_vm_data::<CustomElementRegistry>(vm)
            .and_then(|r| r.definitions.get(&(handle.doc_id, lower)).copied())
        else {
            continue;
        };
        let key = (handle.doc_id, handle.slot, handle.generation);
        if get_vm_data::<CustomElementRegistry>(vm).is_some_and(|r| r.upgraded.contains(&key)) {
            let doc_id = handle.doc_id;
            let el_obj = make_element_object(handle, vm)?;
            invoke_connected_callback(vm, doc_id, el_obj)?;
        } else {
            upgrade_element_handle(vm, handle, ctor, true)?;
        }
    }
    Ok(())
}

fn ensure_ce_gc_root(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<CustomElementRegistry>(vm).and_then(|s| s.gc_root) {
        return Ok(root);
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::new(CustomElementGcRoots::default()))?;
    pin_internal_gc_root(vm, holder);
    if let Some(store) = get_vm_data_mut::<CustomElementRegistry>(vm) {
        store.gc_root = Some(holder);
    }
    Ok(holder)
}

/// Install `window.customElements`, `CustomElementRegistry`, and `CSSStyleSheet` backed by a per-`Vm` registry.
pub(crate) fn install_custom_elements_api(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    set_vm_data(vm, CustomElementRegistry::default());
    let (ce_ctor, ce_proto) =
        vm.create_constructor(Box::new(crate::js::dom_constructors::illegal_dom_ctor))?;
    crate::js::ecmar_rt::define_ctor_meta(vm, ce_ctor, "CustomElementRegistry", 0)?;
    crate::js::ecmar_rt::define_to_string_tag(vm, ce_proto, "CustomElementRegistry")?;
    let ce_ctor_val = JsValue::from_handle(ce_ctor);
    let _ = set_prop(vm, ce_proto, "constructor", ce_ctor_val);
    set_prop(vm, window, "CustomElementRegistry", ce_ctor_val)?;
    vm.set_global("CustomElementRegistry", ce_ctor_val);
    let reg = alloc_object(vm)?;
    if let Some(mut obj) = vm.heap.obj_mut(reg) {
        obj.set_proto(Some(ce_proto));
    }
    define_stateless_method(vm, reg, "define", ce_define)?;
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
    let extends_tag = arg(args, 2)
        .as_handle()
        .and_then(|o| get_prop(vm, o, "extends").ok())
        .filter(|v| !v.is_undefined() && !v.is_null())
        .map(|v| vm.format_value(v).to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let doc_id = active_doc_id(vm);
    let reg_key = (doc_id, lower.clone());
    let (already_defined, at_limit) =
        get_vm_data::<CustomElementRegistry>(vm).map_or((false, false), |reg| {
            let exists = reg.definitions.contains_key(&reg_key);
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
        reg.definitions.insert(reg_key.clone(), ctor);
        if let Some(ref ext) = extends_tag {
            reg.extends.insert(reg_key.clone(), ext.clone());
        }
        reg.pending.remove(&reg_key).unwrap_or_default()
    };
    if let Some(roots) = vm.host_data_mut::<CustomElementGcRoots>(root) {
        roots.values.push(ctor);
    }
    for (_promise, resolve) in pending {
        let _ = call_in_doc(vm, doc_id, resolve, js_undef(), &[ctor]);
    }
    let targets = with_doc_dom(vm, doc_id, |state| {
        collect_matching_elements(
            &state.dom,
            state.dom.document_slot(),
            doc_id,
            Some(&lower),
            extends_tag.as_deref(),
        )
    })?;
    for (handle, _) in targets {
        upgrade_element_handle(vm, handle, ctor, true)?;
    }
    Ok(js_undef())
}

fn ce_get(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = active_doc_id(vm);
    let lower = arg_str(vm, args, 0).to_ascii_lowercase();
    let found = get_vm_data::<CustomElementRegistry>(vm)
        .and_then(|reg| reg.definitions.get(&(doc_id, lower)).copied());
    Ok(found.unwrap_or_else(js_undef))
}

fn ce_when_defined(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = active_doc_id(vm);
    let lower = arg_str(vm, args, 0).to_ascii_lowercase();
    let reg_key = (doc_id, lower);
    let existing = get_vm_data::<CustomElementRegistry>(vm)
        .and_then(|reg| reg.definitions.get(&reg_key).copied());
    if let Some(ctor) = existing {
        return make_resolved_promise(vm, ctor);
    }
    let over_limit = get_vm_data::<CustomElementRegistry>(vm).is_some_and(|reg| {
        reg.pending
            .get(&reg_key)
            .map_or(reg.pending.len() >= MAX_PENDING_CE_TAGS, |w| {
                w.len() >= MAX_PENDING_CE_WAITERS
            })
    });
    if over_limit {
        let reason = js_str(vm, "customElements pending waiter limit exceeded")?;
        return make_rejected_promise(vm, reason);
    }
    let (promise, resolve, _reject) = make_pending_promise(vm)?;
    let root = ensure_ce_gc_root(vm)?;
    if let Some(reg) = get_vm_data_mut::<CustomElementRegistry>(vm) {
        reg.pending
            .entry(reg_key)
            .or_default()
            .push((promise, resolve));
    }
    if let Some(roots) = vm.host_data_mut::<CustomElementGcRoots>(root) {
        roots.values.push(JsValue::from_handle(promise));
        roots.values.push(resolve);
    }
    Ok(JsValue::from_handle(promise))
}

fn ce_upgrade(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Ok(root) = require_live_handle(vm, arg(args, 0)) else {
        return Ok(js_undef());
    };
    if !get_vm_data::<CustomElementRegistry>(vm)
        .is_some_and(|r| r.definitions.keys().any(|(d, _)| *d == root.doc_id))
    {
        return Ok(js_undef());
    }
    let targets = with_doc_dom(vm, root.doc_id, |state| {
        collect_matching_elements(&state.dom, root.slot, root.doc_id, None, None)
    })?;
    for (handle, lower) in targets {
        let Some(ctor) = get_vm_data::<CustomElementRegistry>(vm)
            .and_then(|r| r.definitions.get(&(handle.doc_id, lower)).copied())
        else {
            continue;
        };
        upgrade_element_handle(vm, handle, ctor, true)?;
    }
    Ok(js_undef())
}

#[cfg(test)]
mod tests {

    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::realm::FrameJsRealm;

    #[test]
    fn upgrades_custom_elements_in_detached_import_clone_and_inner_html() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body><template id="tpl"><my-widget></my-widget></template><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                class MyWidget extends HTMLElement {
                    constructor() {
                        super();
                        this.inited = true;
                    }
                    component() {
                        return 42;
                    }
                }
                customElements.define("my-widget", MyWidget);

                var tpl = document.getElementById("tpl");

                var h1 = document.createElement("div");
                var sr1 = h1.attachShadow({ mode: "open" });
                sr1.appendChild(document.importNode(tpl.content, true));
                var w1 = sr1.querySelector("my-widget");

                var h2 = document.createElement("div");
                var sr2 = h2.attachShadow({ mode: "open" });
                sr2.appendChild(tpl.content.cloneNode(true));
                var w2 = sr2.querySelector("my-widget");

                var h3 = document.createElement("div");
                var sr3 = h3.attachShadow({ mode: "open" });
                sr3.innerHTML = "<my-widget></my-widget>";
                var w3 = sr3.querySelector("my-widget");

                var div = document.createElement("div");
                div.innerHTML = "<my-widget></my-widget>";
                var w4 = div.querySelector("my-widget");

                var out = [
                    w1.component() === 42,
                    w1.inited === true,
                    w2.component() === 42,
                    w2.inited === true,
                    w3.component() === 42,
                    w3.inited === true,
                    w4.component() === 42,
                    w4.inited === true
                ].join("|");
                document.getElementById("out").textContent = out;
                "#,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .expect("eval detached custom element upgrade");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "true|true|true|true|true|true|true|true"
        );
    }

    #[test]
    fn custom_element_registry_global_and_illegal_ctor() {
        let mut dom =
            parse_html_chunked(r#"<!doctype html><html><body><div id="out"></div></body></html>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var ctorErr = "";
                try {
                    new CustomElementRegistry();
                } catch (e) {
                    ctorErr = e.name + ":" + e.message;
                }
                document.getElementById("out").textContent = [
                    typeof CustomElementRegistry,
                    window.customElements instanceof CustomElementRegistry,
                    ctorErr
                ].join("|");
                "#,
                JsLimits::default(),
                Some("http://127.0.0.1:8080/index.html"),
                None,
                &cache,
            )
            .expect("eval CustomElementRegistry");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "function|true|TypeError:Illegal constructor"
        );
    }
}

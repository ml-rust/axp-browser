//! DOM element traversal, form, table, dataset, and focus/scroll helpers.

use std::any::Any;
use std::borrow::Cow;
use std::collections::HashMap;

use ecmar::heap::{HeapObject, JsProxy};
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::css::selector_list_matches_with_scope;
use crate::dom::{NO_NODE, NodeKind, NodeSlot};
use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::dom_index::{
    find_descendants, try_descendants_by_name_indexed, try_descendants_list_indexed,
    try_descendants_simple_indexed,
};
use crate::js::ecmar_rt::{
    MAX_ELEMENT_WRAPPERS, WrapperCacheKey, alloc_object, arg, arg_bool, arg_str, define_method,
    dom_exception, get_vm_data, install_host_data_object, js_bool, js_null, js_num, js_str,
    js_undef, pin_internal_gc_root, set_vm_data, type_error,
};
use crate::js::element::{
    ElementHandle, is_ancestor_or_too_deep, make_element_object, read_handle_from_value,
    require_live_handle, with_live_handle, with_live_handle_mut,
};
use crate::js::iframe::{get_or_create_child_document, with_doc_dom};
use crate::js::iframe_globals::{cleanup_removed_iframes, collect_removed_iframes};
use crate::js::observer_proto::static_upper_tag;
use crate::js::web_apis::{
    arg_str_cow, classify_simple_selector, parse_selector_cached, simple_selector_matches,
};

#[derive(Clone, Copy)]
struct DatasetSharedRoot(Handle);

#[derive(Clone, Copy)]
struct DatasetProxyCacheRoot(Handle);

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

const MAX_DESCENDANT_RESULTS: usize = 4_096;
const MAX_ANCESTOR_HOPS: usize = 512;
fn tag_ns(tag: &str) -> Option<&'static str> {
    if tag.eq_ignore_ascii_case("math") {
        return Some("http://www.w3.org/1998/Math/MathML");
    }
    let mut buf = [0u8; 16];
    let bytes = tag.as_bytes();
    if bytes.len() > buf.len() {
        return None;
    }
    for (dst, &src) in buf.iter_mut().zip(bytes) {
        *dst = src.to_ascii_lowercase();
    }
    match &buf[..bytes.len()] {
        b"svg" | b"g" | b"path" | b"rect" | b"circle" | b"line" | b"polyline" | b"polygon"
        | b"ellipse" | b"text" | b"tspan" | b"defs" | b"clippath" | b"mask" | b"lineargradient"
        | b"radialgradient" | b"stop" | b"use" | b"symbol" | b"title" | b"desc"
        | b"foreignobject" | b"marker" | b"pattern" | b"filter" | b"image" => {
            Some("http://www.w3.org/2000/svg")
        }
        _ => None,
    }
}

fn el_child_handles_array(
    vm: &mut Vm,
    this: JsValue,
    tag_filter: Option<&str>,
) -> EcmaResult<JsValue> {
    let list = with_live_handle(vm, this, |st, h, n| {
        n.children
            .iter()
            .filter_map(|&idx| {
                let c = st.dom.get(idx)?;
                let keep =
                    tag_filter.is_none_or(|t| c.tag().is_some_and(|x| x.eq_ignore_ascii_case(t)));
                keep.then_some(ElementHandle {
                    slot: c.slot_index,
                    generation: c.generation,
                    doc_id: h.doc_id,
                })
            })
            .collect()
    })?;
    handles_to_js_array(vm, list)
}

fn handle_to_js_or_null(vm: &mut Vm, found: Option<ElementHandle>) -> EcmaResult<JsValue> {
    match found {
        Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
        None => Ok(js_null()),
    }
}

pub(super) fn el_noop(_vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_undef())
}
pub(super) fn el_get_scroll_top(_: &mut Vm, _: JsValue, _: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_num(0.0))
}
pub(super) fn el_set_scroll_top(_: &mut Vm, _: JsValue, _: &[JsValue]) -> EcmaResult<JsValue> {
    Ok(js_undef())
}

pub(super) fn el_get_checked(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let checked = with_live_handle(vm, this, |_state, _handle, n| n.attr("checked").is_some())?;
    Ok(js_bool(checked))
}

pub(super) fn el_set_checked(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let checked = arg_bool(vm, args, 0);
    with_live_handle_mut(vm, this, |st, h| {
        let cur = st
            .dom
            .get(h.slot)
            .is_some_and(|n| n.attr("checked").is_some());
        if cur != checked
            && let Some(n) = st.dom.get_mut(h.slot)
        {
            if checked {
                n.set_attr("checked", String::new());
            } else {
                n.remove_attr("checked");
            }
            st.dom_mutated = true;
        }
    })?;
    Ok(js_undef())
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

fn dataset_get(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(h) = read_handle_from_value(vm, arg(args, 0)) else {
        return Ok(js_undef());
    };
    let attr = data_attr_key(&arg_str(vm, args, 1));
    let val = with_doc_dom(vm, h.doc_id, |st| {
        st.dom
            .get_checked(h.slot, h.generation)
            .and_then(|n| n.attr(&attr))
            .map(str::to_owned)
    })?;
    match val {
        Some(v) => js_str(vm, &v),
        None => Ok(js_undef()),
    }
}

fn dataset_set(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(h) = read_handle_from_value(vm, arg(args, 0)) else {
        return Ok(js_bool(false));
    };
    let (attr, val) = (data_attr_key(&arg_str(vm, args, 1)), arg_str(vm, args, 2));
    with_doc_dom(vm, h.doc_id, |st| {
        let diff = st
            .dom
            .get_checked(h.slot, h.generation)
            .is_some_and(|n| n.attr(&attr) != Some(&val));
        if diff && let Some(n) = st.dom.get_mut(h.slot) {
            n.set_attr(&attr, val);
            st.dom_mutated = true;
        }
    })?;
    Ok(js_bool(true))
}

fn ensure_dataset_handler(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<DatasetSharedRoot>(vm).copied() {
        return Ok(root.0);
    }
    let handler = alloc_object(vm)?;
    define_method(vm, handler, "get", Box::new(dataset_get))?;
    define_method(vm, handler, "set", Box::new(dataset_set))?;
    pin_internal_gc_root(vm, handler);
    set_vm_data(vm, DatasetSharedRoot(handler));
    Ok(handler)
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

/// Evict cached `dataset` proxies belonging to child iframe `doc_id`.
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
    let target = install_host_data_object(vm, vm.object_proto(), handle)?;
    let handler = ensure_dataset_handler(vm)?;
    let proxy = vm.heap.alloc(HeapObject::Proxy(JsProxy {
        target: JsValue::from_handle(target),
        handler: JsValue::from_handle(handler),
        revoked: false,
        callable: false,
        private_bag: None,
    }))?;
    let root = ensure_dataset_proxy_cache(vm)?;
    if let Some(cache) = vm.host_data_mut::<DatasetProxyCache>(root)
        && (cache.entries.len() < MAX_ELEMENT_WRAPPERS || cache.entries.contains_key(&key))
    {
        cache.entries.insert(key, proxy);
    }
    Ok(JsValue::from_handle(proxy))
}

pub(crate) fn el_replace_child(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let new_c = read_handle_from_value(vm, arg(args, 0))
        .ok_or_else(|| type_error("replaceChild requires newChild node"))?;
    let old_val = arg(args, 1);
    let old_c = read_handle_from_value(vm, old_val)
        .ok_or_else(|| type_error("replaceChild requires oldChild node"))?;
    let (parent_doc_id, removed_iframes) = with_live_handle_mut(vm, this, |st, parent| {
        if st
            .dom
            .get_checked(old_c.slot, old_c.generation)
            .is_none_or(|n| n.parent != parent.slot)
        {
            return (parent.doc_id, None);
        }
        let iframes = if !st.child_frames.is_empty() && new_c.slot != old_c.slot {
            collect_removed_iframes(&st.dom, &[old_c.slot])
        } else {
            Vec::new()
        };
        st.dom.insert_before(parent.slot, new_c.slot, old_c.slot);
        st.dom.detach(old_c.slot);
        st.dom_mutated = true;
        (parent.doc_id, Some(iframes))
    })?;
    let Some(removed_iframes) = removed_iframes else {
        return Err(dom_exception("NotFoundError", "oldChild not found"));
    };
    if !removed_iframes.is_empty() {
        cleanup_removed_iframes(vm, parent_doc_id, &removed_iframes);
    }
    Ok(old_val)
}

pub(super) fn el_get_tbodies(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    el_child_handles_array(vm, this, Some("tbody"))
}

fn el_insert_row_or_cell(vm: &mut Vm, this: JsValue, tag: &str) -> EcmaResult<JsValue> {
    let h = with_live_handle_mut(vm, this, |st, parent| {
        let slot = st.dom.alloc_slot(
            NodeKind::Element {
                tag: tag.to_owned(),
            },
            Vec::new(),
        );
        let generation = st.dom.get(slot).map_or(0, |n| n.generation);
        st.dom.append_child(parent.slot, slot);
        st.dom_mutated = true;
        ElementHandle {
            slot,
            generation,
            doc_id: parent.doc_id,
        }
    })?;
    Ok(JsValue::from_handle(make_element_object(h, vm)?))
}

pub(super) fn el_insert_row(vm: &mut Vm, this: JsValue, _a: &[JsValue]) -> EcmaResult<JsValue> {
    el_insert_row_or_cell(vm, this, "tr")
}
pub(super) fn el_insert_cell(vm: &mut Vm, this: JsValue, _a: &[JsValue]) -> EcmaResult<JsValue> {
    el_insert_row_or_cell(vm, this, "td")
}

fn el_sibling_step(
    vm: &mut Vm,
    this: JsValue,
    forward: bool,
    el_only: bool,
) -> EcmaResult<JsValue> {
    let step = |n: &NodeSlot| {
        if forward {
            n.next_sibling
        } else {
            n.prev_sibling
        }
    };
    let found = with_live_handle(vm, this, |st, handle, node| {
        let mut cur = step(node);
        while cur != NO_NODE {
            let s = st.dom.get(cur)?;
            if !el_only || matches!(s.kind, NodeKind::Element { .. }) {
                return Some(ElementHandle {
                    slot: s.slot_index,
                    generation: s.generation,
                    doc_id: handle.doc_id,
                });
            }
            cur = step(s);
        }
        None
    })?;
    handle_to_js_or_null(vm, found)
}

pub(super) fn el_get_next_el_sib(vm: &mut Vm, t: JsValue, _a: &[JsValue]) -> EcmaResult<JsValue> {
    el_sibling_step(vm, t, true, true)
}
pub(super) fn el_get_prev_el_sib(vm: &mut Vm, t: JsValue, _a: &[JsValue]) -> EcmaResult<JsValue> {
    el_sibling_step(vm, t, false, true)
}
pub(super) fn el_get_next_sib(vm: &mut Vm, t: JsValue, _a: &[JsValue]) -> EcmaResult<JsValue> {
    el_sibling_step(vm, t, true, false)
}
pub(super) fn el_get_prev_sib(vm: &mut Vm, t: JsValue, _a: &[JsValue]) -> EcmaResult<JsValue> {
    el_sibling_step(vm, t, false, false)
}

fn el_last_child_step(vm: &mut Vm, this: JsValue, elements_only: bool) -> EcmaResult<JsValue> {
    let found = with_live_handle(vm, this, |st, h, node| {
        node.children.iter().rev().find_map(|&idx| {
            let s = st.dom.get(idx)?;
            (!elements_only || matches!(s.kind, NodeKind::Element { .. })).then_some(
                ElementHandle {
                    slot: s.slot_index,
                    generation: s.generation,
                    doc_id: h.doc_id,
                },
            )
        })
    })?;
    handle_to_js_or_null(vm, found)
}

pub(super) fn el_get_last_child(vm: &mut Vm, t: JsValue, _a: &[JsValue]) -> EcmaResult<JsValue> {
    el_last_child_step(vm, t, false)
}
pub(super) fn el_get_last_el_child(vm: &mut Vm, t: JsValue, _a: &[JsValue]) -> EcmaResult<JsValue> {
    el_last_child_step(vm, t, true)
}
pub(crate) fn el_get_child_nodes(vm: &mut Vm, t: JsValue, _a: &[JsValue]) -> EcmaResult<JsValue> {
    el_child_handles_array(vm, t, None)
}

pub(super) fn el_get_node_type(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let nt = with_live_handle(vm, this, |_st, _h, n| match &n.kind {
        NodeKind::Element { tag } if tag == "#fragment" => 11.0,
        NodeKind::Element { tag } if tag == "#doctype" => 10.0,
        NodeKind::Element { .. } => 1.0,
        NodeKind::Text(_) => 3.0,
        NodeKind::CDataSection(_) => 4.0,
        NodeKind::ProcessingInstruction { .. } => 7.0,
        NodeKind::Document => 9.0,
        NodeKind::ShadowRoot(_) => 11.0,
        _ => 8.0,
    })?;
    Ok(js_num(nt))
}

pub(super) fn el_get_node_name(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let name = with_live_handle(vm, this, |st, h, n| {
        let is_xml = st.xml_docs.contains(&h.doc_id);
        match &n.kind {
            NodeKind::Element { tag } if tag == "#fragment" => Cow::Borrowed("#document-fragment"),
            NodeKind::Element { tag } if tag == "#doctype" => {
                Cow::Owned(n.attr("name").unwrap_or("").to_owned())
            }
            NodeKind::Element { tag } if is_xml || tag.contains(':') => Cow::Owned(tag.clone()),
            NodeKind::Element { tag } => static_upper_tag(tag)
                .map(Cow::Borrowed)
                .unwrap_or_else(|| Cow::Owned(tag.to_ascii_uppercase())),
            NodeKind::Text(_) => Cow::Borrowed("#text"),
            NodeKind::CDataSection(_) => Cow::Borrowed("#cdata-section"),
            NodeKind::ProcessingInstruction { target, .. } => Cow::Owned(target.clone()),
            NodeKind::Document => Cow::Borrowed("#document"),
            NodeKind::ShadowRoot(_) => Cow::Borrowed("#document-fragment"),
            _ => Cow::Borrowed("#comment"),
        }
    })?;
    js_str(vm, &name)
}

pub(super) fn el_get_owner_doc(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    if let Ok(handle) = require_live_handle(vm, this)
        && let Some(doc_id) = handle.doc_id
    {
        let frame_gen =
            with_bridge(vm, |st| st.child_frames.get(&doc_id).map(|c| c.generation))?.unwrap_or(0);
        let doc = get_or_create_child_document(vm, doc_id, frame_gen)?;
        return Ok(JsValue::from_handle(doc));
    }
    Ok(vm.get_global("document").unwrap_or_else(js_null))
}

fn el_parent_step(vm: &mut Vm, this: JsValue, elements_only: bool) -> EcmaResult<JsValue> {
    let (is_doc_parent, found) = with_live_handle(vm, this, |st, h, node| {
        if node.parent == NO_NODE {
            return (false, None);
        }
        let Some(parent) = st.dom.get(node.parent) else {
            return (false, None);
        };
        if !elements_only && matches!(parent.kind, NodeKind::Document) {
            return (true, None);
        }
        let out = (!elements_only || matches!(parent.kind, NodeKind::Element { .. })).then_some(
            ElementHandle {
                slot: parent.slot_index,
                generation: parent.generation,
                doc_id: h.doc_id,
            },
        );
        (false, out)
    })?;
    if is_doc_parent {
        return el_get_owner_doc(vm, this, &[]);
    }
    handle_to_js_or_null(vm, found)
}

pub(super) fn el_get_parent_element(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    el_parent_step(vm, this, true)
}

pub(super) fn el_get_is_connected(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let connected = with_live_handle(vm, this, |st, h, _n| {
        let doc_slot = st.dom.document_slot();
        let mut cur = h.slot;
        for _ in 0..MAX_ANCESTOR_HOPS {
            if cur == doc_slot {
                return true;
            }
            let Some(n) = st.dom.get(cur) else {
                return false;
            };
            cur = if n.parent == NO_NODE {
                let Some(host) = n.shadow_host else {
                    return false;
                };
                host
            } else {
                n.parent
            };
        }
        false
    })?;
    Ok(js_bool(connected))
}

pub(super) fn el_get_local_name(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let tag: Option<String> =
        with_live_handle(vm, this, |_, _, node| node.tag().map(str::to_owned))?;
    match tag {
        Some(t) => js_str(vm, &t),
        None => Ok(js_null()),
    }
}

pub(super) fn el_get_namespace_uri(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let ns: Option<String> = with_live_handle(vm, this, |st, h, node| {
        let NodeKind::Element { tag } = &node.kind else {
            return None;
        };
        if tag == "#fragment" {
            return None;
        }
        if let Some(explicit) = st.element_namespaces.get(&(h.doc_id, h.slot, h.generation)) {
            return explicit.clone();
        }
        if let Some(uri) = tag_ns(tag) {
            return Some(uri.to_owned());
        }
        let mut cur = node.parent;
        for _ in 0..MAX_ANCESTOR_HOPS {
            let Some(anc) = st.dom.get(cur) else { break };
            if let Some(t) = anc.tag() {
                if t.eq_ignore_ascii_case("foreignobject") {
                    return Some("http://www.w3.org/1999/xhtml".to_owned());
                }
                if let Some(uri) = tag_ns(t) {
                    return Some(uri.to_owned());
                }
            }
            cur = anc.parent;
        }
        Some("http://www.w3.org/1999/xhtml".to_owned())
    })?;
    ns.map_or_else(|| Ok(js_null()), |uri| js_str(vm, &uri))
}

fn check_arg_cow<'a>(vm: &'a Vm, args: &[JsValue], label: &str) -> EcmaResult<Cow<'a, str>> {
    let raw = arg_str_cow(vm, args, 0);
    let max_bytes = with_bridge(vm, |st| st.limits.max_string_bytes)?;
    check_string_limit(&raw, max_bytes, label)?;
    Ok(raw)
}

pub(super) fn el_has_attribute(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let name = arg_str_cow(vm, args, 0);
    let has = with_live_handle(vm, this, |st, _h, n| {
        check_string_limit(&name, st.limits.max_string_bytes, "attribute name")?;
        EcmaResult::Ok(n.attr(&name).is_some())
    })??;
    Ok(js_bool(has))
}

fn handles_to_js_array(vm: &mut Vm, handles: Vec<ElementHandle>) -> EcmaResult<JsValue> {
    let mut vals = Vec::with_capacity(handles.len());
    for h in handles {
        vals.push(JsValue::from_handle(make_element_object(h, vm)?));
    }
    Ok(JsValue::from_handle(
        crate::js::class_list::alloc_dom_collection(vm, vals)?,
    ))
}

fn query_selector_handles(
    vm: &Vm,
    this: JsValue,
    args: &[JsValue],
    limit: usize,
) -> EcmaResult<Vec<ElementHandle>> {
    let handle = require_live_handle(vm, this)?;
    let selector = check_arg_cow(vm, args, "selector")?;
    if let Some(simple) = classify_simple_selector(&selector) {
        return with_doc_dom(vm, handle.doc_id, |st| {
            try_descendants_simple_indexed(st, handle.slot, handle.doc_id, simple, limit)
                .unwrap_or_else(|| {
                    find_descendants(&st.dom, handle.slot, handle.doc_id, limit, |slot| {
                        simple_selector_matches(slot, simple)
                    })
                })
        });
    }
    let list = parse_selector_cached(&selector)
        .map_err(|()| dom_exception("SyntaxError", "invalid selector"))?;
    with_doc_dom(vm, handle.doc_id, |st| {
        try_descendants_list_indexed(st, handle.slot, handle.doc_id, &list, limit).unwrap_or_else(
            || {
                find_descendants(&st.dom, handle.slot, handle.doc_id, limit, |slot| {
                    selector_list_matches_with_scope(
                        &st.dom,
                        slot.slot_index,
                        &list,
                        Some(handle.slot),
                    )
                })
            },
        )
    })
}

pub(crate) fn el_query_selector(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let found = query_selector_handles(vm, this, args, 1)?
        .into_iter()
        .next();
    handle_to_js_or_null(vm, found)
}

pub(crate) fn el_query_selector_all(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handles = query_selector_handles(vm, this, args, MAX_DESCENDANT_RESULTS)?;
    handles_to_js_array(vm, handles)
}

fn el_matching_descendants(
    vm: &Vm,
    this: JsValue,
    args: &[JsValue],
    label: &str,
    by_class: bool,
) -> EcmaResult<Vec<ElementHandle>> {
    let handle = require_live_handle(vm, this)?;
    let raw = check_arg_cow(vm, args, label)?;
    let wanted: Vec<&str> = if by_class {
        raw.split_ascii_whitespace().collect()
    } else {
        Vec::new()
    };
    if by_class && wanted.is_empty() {
        return Ok(Vec::new());
    }
    let match_all = !by_class && raw.as_ref() == "*";
    with_doc_dom(vm, handle.doc_id, |st| {
        if !match_all
            && let Some(indexed) = try_descendants_by_name_indexed(
                st,
                handle.slot,
                handle.doc_id,
                raw.as_ref(),
                &wanted,
                by_class,
                MAX_DESCENDANT_RESULTS,
            )
        {
            return indexed;
        }
        find_descendants(
            &st.dom,
            handle.slot,
            handle.doc_id,
            MAX_DESCENDANT_RESULTS,
            |slot| {
                if by_class {
                    slot.attr("class").is_some_and(|cls| {
                        wanted
                            .iter()
                            .all(|w| cls.split_ascii_whitespace().any(|c| c == *w))
                    })
                } else {
                    match_all || slot.tag().is_some_and(|t| t.eq_ignore_ascii_case(&raw))
                }
            },
        )
    })
}

pub(super) fn el_get_elements_by_tag_name(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handles = el_matching_descendants(vm, this, args, "tag name", false)?;
    handles_to_js_array(vm, handles)
}

pub(super) fn el_get_elements_by_class_name(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handles = el_matching_descendants(vm, this, args, "class name", true)?;
    handles_to_js_array(vm, handles)
}

pub(super) fn el_replace_children(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let _ = require_live_handle(vm, this)?;
    let parent_handle = require_live_handle(vm, this)?;
    let max_bytes = with_bridge(vm, |st| st.limits.max_string_bytes)?;
    let mut new_items: Vec<(Option<ElementHandle>, Option<String>)> =
        Vec::with_capacity(args.len());
    for &item in args {
        if let Some(child) = read_handle_from_value(vm, item) {
            let adopted =
                crate::js::dom_ranges::adopt_node_into_doc(vm, item, child, parent_handle.doc_id)?;
            new_items.push((Some(adopted), None));
        } else {
            let text = vm.format_value(item);
            check_string_limit(&text, max_bytes, "replaceChildren text")?;
            new_items.push((None, Some(text)));
        }
    }
    let (parent_doc_id, removed_iframes) = with_live_handle_mut(vm, this, |st, parent| {
        for (handle_opt, _) in &new_items {
            if let Some(child) = handle_opt
                && (child.doc_id != parent.doc_id
                    || st.dom.get_checked(child.slot, child.generation).is_none()
                    || is_ancestor_or_too_deep(&st.dom, child.slot, parent.slot))
            {
                return (parent.doc_id, None);
            }
        }
        let existing = st
            .dom
            .get_checked(parent.slot, parent.generation)
            .map(|n| n.children.clone())
            .unwrap_or_default();
        let iframes = if !st.child_frames.is_empty() {
            let kept_slots: Vec<u32> = new_items
                .iter()
                .filter_map(|(h, _)| h.as_ref().map(|el| el.slot))
                .collect();
            let dropped: Vec<u32> = existing
                .iter()
                .copied()
                .filter(|s| !kept_slots.contains(s))
                .collect();
            collect_removed_iframes(&st.dom, &dropped)
        } else {
            Vec::new()
        };
        for child in existing {
            st.dom.detach(child);
        }
        for (handle_opt, text_opt) in new_items {
            if let Some(child) = handle_opt {
                st.dom.append_child(parent.slot, child.slot);
            } else if let Some(text) = text_opt {
                let txt_slot = st.dom.alloc_slot(NodeKind::Text(text), Vec::new());
                st.dom.append_child(parent.slot, txt_slot);
            }
        }
        st.dom_mutated = true;
        (parent.doc_id, Some(iframes))
    })?;
    let Some(removed_iframes) = removed_iframes else {
        return Err(dom_exception(
            "HierarchyRequestError",
            "invalid child node in replaceChildren",
        ));
    };
    if !removed_iframes.is_empty() {
        cleanup_removed_iframes(vm, parent_doc_id, &removed_iframes);
    }
    Ok(js_undef())
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;
    use crate::js::{FetchCacheMap, FrameJsRealm, JsLimits};

    #[test]
    fn query_selector_all_supports_scope_direct_child_and_matches() {
        let mut dom = parse_html_chunked(
            r#"<!doctype html><html><body>
                <div id="region">
                    <div id="d1" data-region-item="first"></div>
                    <div id="wrap"><div id="d2" data-region-item="nested"></div></div>
                    <div id="d3" data-region-item="second"></div>
                </div>
                <div id="out"></div>
            </body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = FetchCacheMap::default();
        realm
            .eval_script(
                &mut dom,
                r#"
                var region = document.getElementById("region");
                var items = [...region.querySelectorAll(":scope > [data-region-item]")].map(function(el) {
                    return el.dataset.regionItem;
                });
                var docRootScope = document.querySelector(":scope") === document.documentElement;
                document.getElementById("out").textContent = [
                    items.join(","),
                    region.matches(":scope"),
                    region.closest(":scope") === region,
                    docRootScope,
                ].join("|");
                "#,
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("eval :scope queries");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "first,second|true|true|true"
        );
    }
}

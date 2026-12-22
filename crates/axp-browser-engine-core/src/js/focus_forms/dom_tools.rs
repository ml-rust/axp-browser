//! `TreeWalker`, `Selection`, `XMLSerializer`, and `NodeFilter` DOM APIs.

use std::any::Any;
use std::cell::RefCell;

use ecmar::{EcmaResult, Handle, HeapKind, HostData, JsValue, Vm};

use super::forms::attach_range_rect_methods;
use crate::dom::{NO_NODE, NodeKind, SlabDom};
use crate::js::dom_ranges::{
    RangeInner, clamp_node_offset, document_create_range, make_range_object, parse_offset_arg,
};
use crate::js::ecmar_rt::{
    alloc_object, arg, define_accessor, define_method, define_readonly_prop, dom_exception,
    get_prop, get_this_data, get_vm_data, install_host_data_object, js_bool, js_null, js_num,
    js_str, js_undef, set_prop, set_vm_data, type_error,
};
use crate::js::element::{
    ElementHandle, make_element_object, read_handle_from_value, require_live_handle,
};
use crate::js::iframe::{DocumentHandle, with_doc_dom};

const MAX_WALKER_STEPS: usize = 65_536;
const MAX_SERIALIZE_DEPTH: usize = 128;
const MAX_SERIALIZE_NODES: usize = 16_384;
const MAX_ANCESTOR_HOPS: usize = 512;
const SELECTION_ROOT_GLOBAL: &str = "__axp_selection_root";

const SHOW_ALL: u32 = 0xFFFF_FFFF;
const SHOW_ELEMENT: u32 = 0x1;
const SHOW_TEXT: u32 = 0x4;
const SHOW_COMMENT: u32 = 0x80;
const FILTER_ACCEPT: u8 = 1;
const FILTER_REJECT: u8 = 2;
const FILTER_SKIP: u8 = 3;

struct TreeWalkerState {
    root: Option<ElementHandle>,
    current: RefCell<Option<ElementHandle>>,
    what_to_show: u32,
    filter: JsValue,
}

impl HostData for TreeWalkerState {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        visitor(self.filter);
    }
}

fn node_show_mask(kind: &NodeKind) -> u32 {
    match kind {
        NodeKind::Element { .. } => SHOW_ELEMENT,
        NodeKind::Text(_) => SHOW_TEXT,
        NodeKind::Comment(_) => SHOW_COMMENT,
        NodeKind::Document => 0x100,
        NodeKind::ShadowRoot(_) => 0x200,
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

fn walker_accepts(
    vm: &mut Vm,
    what_to_show: u32,
    filter: JsValue,
    candidate: &ElementHandle,
) -> EcmaResult<u8> {
    let mask = with_doc_dom(vm, candidate.doc_id, |state| {
        state
            .dom
            .get_checked(candidate.slot, candidate.generation)
            .map(|n| node_show_mask(&n.kind))
    })?;
    let Some(bit) = mask else {
        return Ok(FILTER_SKIP);
    };
    if (what_to_show & bit) == 0 {
        return Ok(FILTER_SKIP);
    }
    let Some(fh) = filter.as_handle() else {
        return Ok(FILTER_ACCEPT);
    };
    let node_val = JsValue::from_handle(make_element_object(candidate.clone(), vm)?);
    let res = if is_callable(filter) {
        vm.call_value(filter, js_undef(), &[node_val])?
    } else if let Ok(accept_fn) = get_prop(vm, fh, "acceptNode")
        && is_callable(accept_fn)
    {
        vm.call_value(accept_fn, filter, &[node_val])?
    } else {
        return Ok(FILTER_ACCEPT);
    };
    Ok(match vm.to_number(res) as i32 {
        1 => FILTER_ACCEPT,
        2 => FILTER_REJECT,
        _ => FILTER_SKIP,
    })
}

fn read_walker_meta(
    vm: &Vm,
    this: JsValue,
) -> EcmaResult<(Option<ElementHandle>, Option<ElementHandle>, u32, JsValue)> {
    let st = get_this_data::<TreeWalkerState>(vm, this)
        .ok_or_else(|| type_error("invalid TreeWalker handle"))?;
    Ok((
        st.root.clone(),
        st.current.borrow().clone(),
        st.what_to_show,
        st.filter,
    ))
}

fn set_walker_current(vm: &Vm, this: JsValue, next: ElementHandle) -> EcmaResult<()> {
    let st = get_this_data::<TreeWalkerState>(vm, this)
        .ok_or_else(|| type_error("invalid TreeWalker handle"))?;
    *st.current.borrow_mut() = Some(next);
    Ok(())
}

fn walker_get_current(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (_, cur, _, _) = read_walker_meta(vm, this)?;
    match cur {
        Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
        None => Ok(js_null()),
    }
}

fn read_node_or_doc_handle(vm: &Vm, val: JsValue) -> Option<ElementHandle> {
    if let Some(h) = read_handle_from_value(vm, val) {
        return Some(h);
    }
    let doc_id = get_this_data::<DocumentHandle>(vm, val)?.doc_id;
    with_doc_dom(vm, doc_id, |state| {
        let slot = state.dom.document_slot();
        let generation = state.dom.get(slot).map_or(0, |n| n.generation);
        ElementHandle {
            slot,
            generation,
            doc_id,
        }
    })
    .ok()
}

fn walker_set_current(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let val = arg(args, 0);
    let handle = if get_this_data::<DocumentHandle>(vm, val).is_some() {
        read_node_or_doc_handle(vm, val)
            .ok_or_else(|| type_error("TreeWalker.currentNode requires a live DOM node"))?
    } else {
        require_live_handle(vm, val)?
    };
    set_walker_current(vm, this, handle)?;
    Ok(js_undef())
}

fn next_sibling_or_climb(
    vm: &Vm,
    start: &ElementHandle,
    root: &ElementHandle,
) -> EcmaResult<Option<ElementHandle>> {
    let mut cursor = start.clone();
    for _ in 0..MAX_ANCESTOR_HOPS {
        if cursor == *root {
            return Ok(None);
        }
        let step = with_doc_dom(vm, cursor.doc_id, |state| {
            let parent = state.dom.get(cursor.slot)?.parent;
            if parent == NO_NODE {
                return None;
            }
            let pslot = state.dom.get(parent)?;
            let pos = pslot.children.iter().position(|&c| c == cursor.slot)?;
            if let Some(&sib) = pslot.children.get(pos + 1) {
                let g = state.dom.get(sib)?.generation;
                return Some((
                    true,
                    ElementHandle {
                        slot: sib,
                        generation: g,
                        doc_id: cursor.doc_id,
                    },
                ));
            }
            Some((
                false,
                ElementHandle {
                    slot: parent,
                    generation: pslot.generation,
                    doc_id: cursor.doc_id,
                },
            ))
        })?;
        match step {
            Some((true, sib)) => return Ok(Some(sib)),
            Some((false, parent)) => cursor = parent,
            None => return Ok(None),
        }
    }
    Ok(None)
}

fn walker_next_node(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (Some(root), Some(mut node), what_to_show, filter) = read_walker_meta(vm, this)? else {
        return Ok(js_null());
    };
    let mut result = FILTER_ACCEPT;
    for _ in 0..MAX_WALKER_STEPS {
        if result != FILTER_REJECT
            && let Some(first) = with_doc_dom(vm, node.doc_id, |state| {
                let c = state.dom.get(node.slot)?.children.first().copied()?;
                let g = state.dom.get(c)?.generation;
                Some(ElementHandle {
                    slot: c,
                    generation: g,
                    doc_id: node.doc_id,
                })
            })?
        {
            node = first;
        } else if let Some(next) = next_sibling_or_climb(vm, &node, &root)? {
            node = next;
        } else {
            return Ok(js_null());
        }
        result = walker_accepts(vm, what_to_show, filter, &node)?;
        if result == FILTER_ACCEPT {
            set_walker_current(vm, this, node.clone())?;
            return Ok(JsValue::from_handle(make_element_object(node, vm)?));
        }
    }
    Ok(js_null())
}

fn walker_prev_node(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (Some(root), Some(mut node), what_to_show, filter) = read_walker_meta(vm, this)? else {
        return Ok(js_null());
    };
    for _ in 0..MAX_WALKER_STEPS {
        if node == root {
            return Ok(js_null());
        }
        let next = with_doc_dom(vm, node.doc_id, |state| {
            let parent = state.dom.get(node.slot)?.parent;
            if parent == NO_NODE {
                return None;
            }
            let pslot = state.dom.get(parent)?;
            let pos = pslot.children.iter().position(|&c| c == node.slot)?;
            if pos == 0 {
                return Some(ElementHandle {
                    slot: parent,
                    generation: pslot.generation,
                    doc_id: node.doc_id,
                });
            }
            let mut cur = pslot.children[pos - 1];
            for _ in 0..MAX_ANCESTOR_HOPS {
                match state.dom.get(cur)?.children.last().copied() {
                    Some(c) => cur = c,
                    None => break,
                }
            }
            let g = state.dom.get(cur)?.generation;
            Some(ElementHandle {
                slot: cur,
                generation: g,
                doc_id: node.doc_id,
            })
        })?;
        let Some(cand) = next else {
            return Ok(js_null());
        };
        node = cand;
        if node == root {
            return Ok(js_null());
        }
        if walker_accepts(vm, what_to_show, filter, &node)? == FILTER_ACCEPT {
            set_walker_current(vm, this, node.clone())?;
            return Ok(JsValue::from_handle(make_element_object(node, vm)?));
        }
    }
    Ok(js_null())
}

fn walker_edge_child(vm: &mut Vm, this: JsValue, first: bool) -> EcmaResult<JsValue> {
    let (_, Some(cur), what_to_show, filter) = read_walker_meta(vm, this)? else {
        return Ok(js_null());
    };
    let mut children = with_doc_dom(vm, cur.doc_id, |state| {
        state
            .dom
            .get(cur.slot)
            .map(|n| {
                n.children
                    .iter()
                    .filter_map(|&c| {
                        Some(ElementHandle {
                            slot: c,
                            generation: state.dom.get(c)?.generation,
                            doc_id: cur.doc_id,
                        })
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    })?;
    if !first {
        children.reverse();
    }
    for cand in children {
        if walker_accepts(vm, what_to_show, filter, &cand)? == FILTER_ACCEPT {
            set_walker_current(vm, this, cand.clone())?;
            return Ok(JsValue::from_handle(make_element_object(cand, vm)?));
        }
    }
    Ok(js_null())
}

fn walker_first_child(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    walker_edge_child(vm, this, true)
}

fn walker_last_child(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    walker_edge_child(vm, this, false)
}

fn walker_parent_node(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let (Some(root), Some(mut cur), what_to_show, filter) = read_walker_meta(vm, this)? else {
        return Ok(js_null());
    };
    for _ in 0..MAX_ANCESTOR_HOPS {
        if cur == root {
            return Ok(js_null());
        }
        let parent = with_doc_dom(vm, cur.doc_id, |state| {
            let p = state.dom.get(cur.slot)?.parent;
            if p == NO_NODE {
                return None;
            }
            Some(ElementHandle {
                slot: p,
                generation: state.dom.get(p)?.generation,
                doc_id: cur.doc_id,
            })
        })?;
        let Some(p) = parent else {
            return Ok(js_null());
        };
        if p == root {
            return Ok(js_null());
        }
        cur = p;
        if walker_accepts(vm, what_to_show, filter, &cur)? == FILTER_ACCEPT {
            set_walker_current(vm, this, cur.clone())?;
            return Ok(JsValue::from_handle(make_element_object(cur, vm)?));
        }
    }
    Ok(js_null())
}

fn walker_sibling(vm: &mut Vm, this: JsValue, next: bool) -> EcmaResult<JsValue> {
    let (Some(root), Some(mut cur), what_to_show, filter) = read_walker_meta(vm, this)? else {
        return Ok(js_null());
    };
    if cur == root {
        return Ok(js_null());
    }
    for _ in 0..MAX_WALKER_STEPS {
        let sib = with_doc_dom(vm, cur.doc_id, |state| {
            let parent = state.dom.get(cur.slot)?.parent;
            if parent == NO_NODE {
                return None;
            }
            let pslot = state.dom.get(parent)?;
            let pos = pslot.children.iter().position(|&c| c == cur.slot)?;
            let idx = if next {
                pos.checked_add(1)?
            } else {
                pos.checked_sub(1)?
            };
            let s = *pslot.children.get(idx)?;
            Some(ElementHandle {
                slot: s,
                generation: state.dom.get(s)?.generation,
                doc_id: cur.doc_id,
            })
        })?;
        let Some(s) = sib else {
            return Ok(js_null());
        };
        cur = s;
        if walker_accepts(vm, what_to_show, filter, &cur)? == FILTER_ACCEPT {
            set_walker_current(vm, this, cur.clone())?;
            return Ok(JsValue::from_handle(make_element_object(cur, vm)?));
        }
    }
    Ok(js_null())
}

fn walker_next_sibling(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    walker_sibling(vm, this, true)
}

fn walker_prev_sibling(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    walker_sibling(vm, this, false)
}

/// Native `document.createTreeWalker(root, whatToShow?, filter?)`.
pub(crate) fn document_create_tree_walker(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let root_val = arg(args, 0);
    let root_handle = read_node_or_doc_handle(vm, root_val);
    let what_to_show = args
        .get(1)
        .copied()
        .map(|v| vm.to_number(v))
        .filter(|n| n.is_finite())
        .map_or(SHOW_ALL, |n| n as u32);
    let raw_filter = arg(args, 2);
    let filter = if raw_filter.is_nullish() {
        js_null()
    } else {
        raw_filter
    };
    let obj = install_host_data_object(
        vm,
        vm.object_proto(),
        TreeWalkerState {
            root: root_handle.clone(),
            current: RefCell::new(root_handle),
            what_to_show,
            filter,
        },
    )?;
    define_readonly_prop(vm, obj, "root", root_val)?;
    define_readonly_prop(vm, obj, "whatToShow", js_num(f64::from(what_to_show)))?;
    define_readonly_prop(vm, obj, "filter", filter)?;
    define_accessor(
        vm,
        obj,
        "currentNode",
        Some(Box::new(walker_get_current)),
        Some(Box::new(walker_set_current)),
    )?;
    define_method(vm, obj, "nextNode", Box::new(walker_next_node))?;
    define_method(vm, obj, "previousNode", Box::new(walker_prev_node))?;
    define_method(vm, obj, "firstChild", Box::new(walker_first_child))?;
    define_method(vm, obj, "lastChild", Box::new(walker_last_child))?;
    define_method(vm, obj, "parentNode", Box::new(walker_parent_node))?;
    define_method(vm, obj, "nextSibling", Box::new(walker_next_sibling))?;
    define_method(vm, obj, "previousSibling", Box::new(walker_prev_sibling))?;
    Ok(JsValue::from_handle(obj))
}

#[derive(Default)]
pub(super) struct SelectionState {
    pub(super) ranges: Vec<JsValue>,
}

impl HostData for SelectionState {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for &r in &self.ranges {
            visitor(r);
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct SelectionRoot(pub(super) Handle);

fn ensure_selection_root(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<SelectionRoot>(vm) {
        return Ok(root.0);
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::new(SelectionState::default()))?;
    vm.set_global(SELECTION_ROOT_GLOBAL, JsValue::from_handle(holder));
    set_vm_data(vm, SelectionRoot(holder));
    Ok(holder)
}

fn sel_range_count(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let root = ensure_selection_root(vm)?;
    let count = vm
        .host_data::<SelectionState>(root)
        .map_or(0, |s| s.ranges.len());
    Ok(js_num(count as f64))
}

fn sel_is_collapsed(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let root = ensure_selection_root(vm)?;
    let first = vm
        .host_data::<SelectionState>(root)
        .and_then(|s| s.ranges.first().copied());
    let Some(first_val) = first else {
        return Ok(js_bool(true));
    };
    let collapsed = first_val
        .as_handle()
        .and_then(|h| get_prop(vm, h, "collapsed").ok())
        .is_some_and(|v| vm.is_truthy(v));
    Ok(js_bool(collapsed))
}

fn sel_anchor_or_focus(vm: &mut Vm, key: &str) -> EcmaResult<JsValue> {
    let root = ensure_selection_root(vm)?;
    let first = vm
        .host_data::<SelectionState>(root)
        .and_then(|s| s.ranges.first().copied());
    match first.and_then(|v| v.as_handle()) {
        Some(h) => get_prop(vm, h, key).or_else(|_| Ok(js_null())),
        None => Ok(js_null()),
    }
}

fn sel_anchor_node(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    sel_anchor_or_focus(vm, "startContainer")
}

fn sel_focus_node(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    sel_anchor_or_focus(vm, "endContainer")
}

fn sel_add_range(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let range_val = arg(args, 0);
    if range_val.as_handle().is_none() {
        return Err(type_error("addRange requires a Range object"));
    }
    let root = ensure_selection_root(vm)?;
    if let Some(st) = vm.host_data_mut::<SelectionState>(root)
        && !st.ranges.contains(&range_val)
    {
        st.ranges.push(range_val);
    }
    Ok(js_undef())
}

fn sel_remove_all_ranges(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let root = ensure_selection_root(vm)?;
    if let Some(st) = vm.host_data_mut::<SelectionState>(root) {
        st.ranges.clear();
    }
    Ok(js_undef())
}

fn sel_get_range_at(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let idx = parse_offset_arg(vm, args, 0);
    let root = ensure_selection_root(vm)?;
    let found = vm
        .host_data::<SelectionState>(root)
        .and_then(|s| s.ranges.get(idx).copied());
    found.ok_or_else(|| dom_exception("IndexSizeError", "range index out of bounds"))
}

fn sel_collapse(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let node_val = arg(args, 0);
    let root = ensure_selection_root(vm)?;
    if node_val.is_nullish() {
        if let Some(st) = vm.host_data_mut::<SelectionState>(root) {
            st.ranges.clear();
        }
        return Ok(js_undef());
    }
    let node = require_live_handle(vm, node_val)?;
    let offset = clamp_node_offset(vm, &node, parse_offset_arg(vm, args, 1));
    let range = make_range_object(
        vm,
        RangeInner {
            start_container: Some(node.clone()),
            start_offset: offset,
            end_container: Some(node.clone()),
            end_offset: offset,
            doc_id: node.doc_id,
        },
    )?;
    attach_range_rect_methods(vm, range)?;
    if let Some(st) = vm.host_data_mut::<SelectionState>(root) {
        st.ranges.clear();
        st.ranges.push(JsValue::from_handle(range));
    }
    Ok(js_undef())
}

fn sel_to_string(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let root = ensure_selection_root(vm)?;
    let ranges = vm
        .host_data::<SelectionState>(root)
        .map(|s| s.ranges.clone())
        .unwrap_or_default();
    let mut out = String::new();
    for r in ranges {
        if let Some(h) = r.as_handle()
            && let Ok(ts) = get_prop(vm, h, "toString")
            && let Ok(val) = vm.call_value(ts, r, &[])
        {
            out.push_str(&vm.format_value(val));
        }
    }
    js_str(vm, &out)
}

pub(crate) fn get_selection(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let _ = ensure_selection_root(vm)?;
    let obj = alloc_object(vm)?;
    define_accessor(vm, obj, "rangeCount", Some(Box::new(sel_range_count)), None)?;
    define_accessor(
        vm,
        obj,
        "isCollapsed",
        Some(Box::new(sel_is_collapsed)),
        None,
    )?;
    define_accessor(vm, obj, "anchorNode", Some(Box::new(sel_anchor_node)), None)?;
    define_accessor(vm, obj, "focusNode", Some(Box::new(sel_focus_node)), None)?;
    define_method(vm, obj, "addRange", Box::new(sel_add_range))?;
    define_method(vm, obj, "removeAllRanges", Box::new(sel_remove_all_ranges))?;
    define_method(vm, obj, "getRangeAt", Box::new(sel_get_range_at))?;
    define_method(vm, obj, "collapse", Box::new(sel_collapse))?;
    define_method(vm, obj, "toString", Box::new(sel_to_string))?;
    Ok(JsValue::from_handle(obj))
}

fn escape_xml(input: &str, attr: bool) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if attr => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
    out
}

fn serialize_node(dom: &SlabDom, slot: u32, out: &mut String, depth: usize, visited: &mut usize) {
    if depth > MAX_SERIALIZE_DEPTH || *visited >= MAX_SERIALIZE_NODES {
        return;
    }
    let Some(node) = dom.get(slot) else {
        return;
    };
    *visited = visited.saturating_add(1);
    match &node.kind {
        NodeKind::Text(t) => out.push_str(&escape_xml(t, false)),
        NodeKind::Comment(c) => {
            out.push_str("<!--");
            out.push_str(c);
            out.push_str("-->");
        }
        NodeKind::Document | NodeKind::ShadowRoot(_) => {
            for &child in &node.children {
                serialize_node(dom, child, out, depth.saturating_add(1), visited);
            }
        }
        NodeKind::Element { tag } if tag == "#fragment" => {
            for &child in &node.children {
                serialize_node(dom, child, out, depth.saturating_add(1), visited);
            }
        }
        NodeKind::Element { tag } => {
            out.push('<');
            out.push_str(tag);
            for (k, v) in &node.attrs {
                out.push(' ');
                out.push_str(k);
                out.push_str("=\"");
                out.push_str(&escape_xml(v, true));
                out.push('"');
            }
            if node.children.is_empty() {
                out.push_str("/>");
            } else {
                out.push('>');
                for &child in &node.children {
                    serialize_node(dom, child, out, depth.saturating_add(1), visited);
                }
                out.push_str("</");
                out.push_str(tag);
                out.push('>');
            }
        }
    }
}

fn xml_serialize_to_string(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = read_handle_from_value(vm, arg(args, 0))
        .ok_or_else(|| type_error("serializeToString requires a DOM node"))?;
    let serialized = with_doc_dom(vm, handle.doc_id, |state| {
        let mut out = String::new();
        let mut visited = 0usize;
        serialize_node(&state.dom, handle.slot, &mut out, 0, &mut visited);
        out
    })?;
    js_str(vm, &serialized)
}

fn xml_serializer_ctor(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let obj = alloc_object(vm)?;
    define_method(
        vm,
        obj,
        "serializeToString",
        Box::new(xml_serialize_to_string),
    )?;
    Ok(JsValue::from_handle(obj))
}

fn range_ctor(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let obj = make_range_object(vm, RangeInner::default())?;
    attach_range_rect_methods(vm, obj)?;
    Ok(JsValue::from_handle(obj))
}

/// Install `Range`, `XMLSerializer`, `NodeFilter`, `window.getSelection`, and `document.getSelection`.
pub(crate) fn install_dom_ranges_globals(
    vm: &mut Vm,
    window: Handle,
    doc: Handle,
) -> EcmaResult<()> {
    for (name, ctor_fn) in [
        (
            "Range",
            range_ctor as fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>,
        ),
        ("XMLSerializer", xml_serializer_ctor),
    ] {
        let (c, _) = vm.create_constructor(Box::new(ctor_fn))?;
        let val = JsValue::from_handle(c);
        set_prop(vm, window, name, val)?;
        vm.set_global(name, val);
    }
    let nf = alloc_object(vm)?;
    for (k, v) in [
        ("SHOW_ALL", f64::from(SHOW_ALL)),
        ("SHOW_ELEMENT", f64::from(SHOW_ELEMENT)),
        ("SHOW_TEXT", f64::from(SHOW_TEXT)),
        ("SHOW_COMMENT", f64::from(SHOW_COMMENT)),
        ("FILTER_ACCEPT", f64::from(FILTER_ACCEPT)),
        ("FILTER_REJECT", f64::from(FILTER_REJECT)),
        ("FILTER_SKIP", f64::from(FILTER_SKIP)),
    ] {
        define_readonly_prop(vm, nf, k, js_num(v))?;
    }
    let nf_val = JsValue::from_handle(nf);
    set_prop(vm, window, "NodeFilter", nf_val)?;
    vm.set_global("NodeFilter", nf_val);
    define_method(vm, window, "getSelection", Box::new(get_selection))?;
    define_method(vm, doc, "getSelection", Box::new(get_selection))?;
    vm.register_host_fn(
        "getSelection",
        Box::new(|vm, a| get_selection(vm, js_undef(), a)),
    )?;
    define_method(vm, doc, "createRange", Box::new(document_create_range))?;
    define_method(
        vm,
        doc,
        "createTreeWalker",
        Box::new(document_create_tree_walker),
    )?;
    Ok(())
}

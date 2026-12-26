//! DOM `Selection` API (`window.getSelection()` / `document.getSelection()`).

use std::any::Any;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use super::dom_tools::attach_range_rect_methods;
use super::range_ops::range_delete_contents;
use crate::dom::{NO_NODE, NodeKind, SlabDom};
use crate::js::dom_ranges::{
    RangeInner, clamp_node_offset, make_range_object, node_handle_to_js, parse_offset_arg,
    read_range,
};
use crate::js::ecmar_rt::{
    alloc_object, arg, arg_bool, define_accessor, define_method, dom_exception, get_prop,
    get_vm_data, js_bool, js_null, js_num, js_str, js_undef, pin_internal_gc_root, set_vm_data,
    type_error,
};
use crate::js::element::{ElementHandle, require_live_handle};
use crate::js::iframe::with_doc_dom;

const MAX_ANCESTOR_HOPS: usize = 512;

/// Internal `Selection` state rooted on the VM.
#[derive(Default)]
pub(crate) struct SelectionState {
    pub(crate) ranges: Vec<JsValue>,
    /// When `true`, `anchor` is the range's end boundary and `focus` is its start boundary.
    pub(crate) anchor_at_end: bool,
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

/// VM slot storing the GC-pinned handle hosting [`SelectionState`].
#[derive(Clone, Copy)]
pub(crate) struct SelectionRoot(pub(crate) Handle);

pub(crate) fn ensure_selection_root(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<SelectionRoot>(vm) {
        return Ok(root.0);
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::new(SelectionState::default()))?;
    pin_internal_gc_root(vm, holder);
    set_vm_data(vm, SelectionRoot(holder));
    Ok(holder)
}

/// Return a snapshot of the first active selection range, if any.
pub(crate) fn active_selection_range(vm: &mut Vm) -> Option<RangeInner> {
    let root = get_vm_data::<SelectionRoot>(vm).map(|r| r.0)?;
    let first = vm
        .host_data::<SelectionState>(root)
        .and_then(|s| s.ranges.first().copied())?;
    read_range(vm, first).ok()
}

/// Replace all selection ranges with a single new `Range` built from `inner`.
pub(crate) fn set_selection_range(vm: &mut Vm, inner: RangeInner) -> EcmaResult<()> {
    let range = make_range_object(vm, inner)?;
    attach_range_rect_methods(vm, range)?;
    let root = ensure_selection_root(vm)?;
    if let Some(st) = vm.host_data_mut::<SelectionState>(root) {
        st.ranges.clear();
        st.ranges.push(JsValue::from_handle(range));
        st.anchor_at_end = false;
    }
    Ok(())
}

fn first_range_and_dir(vm: &mut Vm) -> EcmaResult<Option<(JsValue, bool)>> {
    let root = ensure_selection_root(vm)?;
    Ok(vm
        .host_data::<SelectionState>(root)
        .and_then(|s| s.ranges.first().copied().map(|r| (r, s.anchor_at_end))))
}

fn ancestor_chain(dom: &SlabDom, slot: u32) -> Vec<u32> {
    let mut chain = Vec::new();
    let mut cur = slot;
    for _ in 0..MAX_ANCESTOR_HOPS {
        let Some(node) = dom.get(cur) else {
            break;
        };
        chain.push(cur);
        if node.parent == NO_NODE {
            break;
        }
        cur = node.parent;
    }
    chain.reverse();
    chain
}

/// Compare two DOM boundary points `(a_slot, a_off)` and `(b_slot, b_off)` in document order.
fn compare_positions(dom: &SlabDom, a_slot: u32, a_off: usize, b_slot: u32, b_off: usize) -> i8 {
    if a_slot == b_slot {
        return match a_off.cmp(&b_off) {
            std::cmp::Ordering::Less => -1,
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => 1,
        };
    }
    let a_chain = ancestor_chain(dom, a_slot);
    let b_chain = ancestor_chain(dom, b_slot);
    if a_chain.first() != b_chain.first() {
        return 0;
    }
    let min_len = a_chain.len().min(b_chain.len());
    let mut diverge = min_len;
    for i in 0..min_len {
        if a_chain[i] != b_chain[i] {
            diverge = i;
            break;
        }
    }
    if diverge == a_chain.len() {
        let idx = dom
            .get(a_slot)
            .and_then(|n| n.children.iter().position(|&c| c == b_chain[diverge]))
            .unwrap_or(0);
        return if a_off <= idx { -1 } else { 1 };
    }
    if diverge == b_chain.len() {
        let idx = dom
            .get(b_slot)
            .and_then(|n| n.children.iter().position(|&c| c == a_chain[diverge]))
            .unwrap_or(0);
        return if b_off <= idx { 1 } else { -1 };
    }
    let Some(parent) = dom.get(a_chain[diverge - 1]) else {
        return 0;
    };
    let pos_a = parent.children.iter().position(|&c| c == a_chain[diverge]);
    let pos_b = parent.children.iter().position(|&c| c == b_chain[diverge]);
    match (pos_a, pos_b) {
        (Some(pa), Some(pb)) if pa < pb => -1,
        (Some(pa), Some(pb)) if pa > pb => 1,
        _ => 0,
    }
}

fn node_max_offset_in_dom(dom: &SlabDom, slot: u32) -> usize {
    match dom.get(slot).map(|n| &n.kind) {
        Some(
            NodeKind::Text(t)
            | NodeKind::Comment(t)
            | NodeKind::CDataSection(t)
            | NodeKind::ProcessingInstruction { data: t, .. },
        ) => t.encode_utf16().count(),
        Some(NodeKind::Element { .. } | NodeKind::Document | NodeKind::ShadowRoot(_)) => {
            dom.get(slot).map_or(0, |n| n.children.len())
        }
        None => 0,
    }
}

fn set_range_from_anchor_focus(
    vm: &mut Vm,
    anchor: ElementHandle,
    anchor_off: usize,
    focus: ElementHandle,
    focus_off: usize,
) -> EcmaResult<()> {
    let a_off = clamp_node_offset(vm, &anchor, anchor_off);
    let f_off = clamp_node_offset(vm, &focus, focus_off);
    let reversed = if anchor.doc_id == focus.doc_id {
        with_doc_dom(vm, anchor.doc_id, |state| {
            compare_positions(&state.dom, anchor.slot, a_off, focus.slot, f_off) > 0
        })
        .unwrap_or(false)
    } else {
        false
    };
    let (sc, so, ec, eo) = if reversed {
        (focus.clone(), f_off, anchor.clone(), a_off)
    } else {
        (anchor.clone(), a_off, focus.clone(), f_off)
    };
    let range = make_range_object(
        vm,
        RangeInner {
            start_container: Some(sc),
            start_offset: so,
            end_container: Some(ec),
            end_offset: eo,
            doc_id: anchor.doc_id,
        },
    )?;
    attach_range_rect_methods(vm, range)?;
    let root = ensure_selection_root(vm)?;
    if let Some(st) = vm.host_data_mut::<SelectionState>(root) {
        st.ranges.clear();
        st.ranges.push(JsValue::from_handle(range));
        st.anchor_at_end = reversed;
    }
    Ok(())
}

fn sel_range_count(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let root = ensure_selection_root(vm)?;
    let count = vm
        .host_data::<SelectionState>(root)
        .map_or(0, |s| s.ranges.len());
    Ok(js_num(count as f64))
}

fn sel_is_collapsed(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some((first_val, _)) = first_range_and_dir(vm)? else {
        return Ok(js_bool(true));
    };
    let collapsed = first_val
        .as_handle()
        .and_then(|h| get_prop(vm, h, "collapsed").ok())
        .is_some_and(|v| vm.is_truthy(v));
    Ok(js_bool(collapsed))
}

fn sel_boundary_node(vm: &mut Vm, is_anchor: bool) -> EcmaResult<JsValue> {
    let Some((first, anchor_at_end)) = first_range_and_dir(vm)? else {
        return Ok(js_null());
    };
    let use_end = if is_anchor {
        anchor_at_end
    } else {
        !anchor_at_end
    };
    let Ok(r) = read_range(vm, first) else {
        return Ok(js_null());
    };
    let container = if use_end {
        r.end_container
    } else {
        r.start_container
    };
    match container {
        Some(h) => node_handle_to_js(vm, h),
        None => Ok(js_null()),
    }
}

fn sel_boundary_offset(vm: &mut Vm, is_anchor: bool) -> EcmaResult<JsValue> {
    let Some((first, anchor_at_end)) = first_range_and_dir(vm)? else {
        return Ok(js_num(0.0));
    };
    let use_end = if is_anchor {
        anchor_at_end
    } else {
        !anchor_at_end
    };
    let Ok(r) = read_range(vm, first) else {
        return Ok(js_num(0.0));
    };
    let offset = if use_end {
        r.end_offset
    } else {
        r.start_offset
    };
    Ok(js_num(offset as f64))
}

fn sel_anchor_node(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    sel_boundary_node(vm, true)
}

fn sel_anchor_offset(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    sel_boundary_offset(vm, true)
}

fn sel_focus_node(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    sel_boundary_node(vm, false)
}

fn sel_focus_offset(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    sel_boundary_offset(vm, false)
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

fn sel_remove_range(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let range_val = arg(args, 0);
    let root = ensure_selection_root(vm)?;
    let removed = vm.host_data_mut::<SelectionState>(root).is_some_and(|st| {
        let Some(pos) = st.ranges.iter().position(|&r| r == range_val) else {
            return false;
        };
        st.ranges.remove(pos);
        if st.ranges.is_empty() {
            st.anchor_at_end = false;
        }
        true
    });
    if !removed {
        return Err(dom_exception(
            "NotFoundError",
            "range is not in the selection",
        ));
    }
    Ok(js_undef())
}

fn sel_remove_all_ranges(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let root = ensure_selection_root(vm)?;
    if let Some(st) = vm.host_data_mut::<SelectionState>(root) {
        st.ranges.clear();
        st.anchor_at_end = false;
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
            st.anchor_at_end = false;
        }
        return Ok(js_undef());
    }
    let node = require_live_handle(vm, node_val)?;
    let offset = clamp_node_offset(vm, &node, parse_offset_arg(vm, args, 1));
    set_selection_range(
        vm,
        RangeInner {
            start_container: Some(node.clone()),
            start_offset: offset,
            end_container: Some(node.clone()),
            end_offset: offset,
            doc_id: node.doc_id,
        },
    )?;
    Ok(js_undef())
}

fn sel_collapse_edge(vm: &mut Vm, to_end: bool) -> EcmaResult<JsValue> {
    let Some((first, _)) = first_range_and_dir(vm)? else {
        return Err(dom_exception(
            "InvalidStateError",
            "there is no selection to collapse",
        ));
    };
    let r = read_range(vm, first)?;
    let (container, offset) = if to_end {
        (r.end_container, r.end_offset)
    } else {
        (r.start_container, r.start_offset)
    };
    let Some(node) = container else {
        return Ok(js_undef());
    };
    set_selection_range(
        vm,
        RangeInner {
            start_container: Some(node.clone()),
            start_offset: offset,
            end_container: Some(node.clone()),
            end_offset: offset,
            doc_id: node.doc_id,
        },
    )?;
    Ok(js_undef())
}

fn sel_collapse_to_start(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    sel_collapse_edge(vm, false)
}

fn sel_collapse_to_end(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    sel_collapse_edge(vm, true)
}

fn sel_extend(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some((first, anchor_at_end)) = first_range_and_dir(vm)? else {
        return Err(dom_exception(
            "InvalidStateError",
            "there is no selection to extend",
        ));
    };
    let r = read_range(vm, first)?;
    let (anchor_node, anchor_off) = if anchor_at_end {
        (r.end_container, r.end_offset)
    } else {
        (r.start_container, r.start_offset)
    };
    let Some(anchor) = anchor_node else {
        return Err(dom_exception(
            "InvalidStateError",
            "selection anchor is unavailable",
        ));
    };
    let focus = require_live_handle(vm, arg(args, 0))?;
    let focus_off = parse_offset_arg(vm, args, 1);
    set_range_from_anchor_focus(vm, anchor, anchor_off, focus, focus_off)?;
    Ok(js_undef())
}

fn sel_select_all_children(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let node = require_live_handle(vm, arg(args, 0))?;
    let end_off = with_doc_dom(vm, node.doc_id, |state| {
        node_max_offset_in_dom(&state.dom, node.slot)
    })?;
    set_selection_range(
        vm,
        RangeInner {
            start_container: Some(node.clone()),
            start_offset: 0,
            end_container: Some(node.clone()),
            end_offset: end_off,
            doc_id: node.doc_id,
        },
    )?;
    Ok(js_undef())
}

fn sel_set_base_and_extent(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let anchor = require_live_handle(vm, arg(args, 0))?;
    let anchor_off = parse_offset_arg(vm, args, 1);
    let focus = require_live_handle(vm, arg(args, 2))?;
    let focus_off = parse_offset_arg(vm, args, 3);
    set_range_from_anchor_focus(vm, anchor, anchor_off, focus, focus_off)?;
    Ok(js_undef())
}

fn sel_delete_from_document(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let root = ensure_selection_root(vm)?;
    let ranges = vm
        .host_data::<SelectionState>(root)
        .map(|s| s.ranges.clone())
        .unwrap_or_default();
    for r in ranges {
        let _ = range_delete_contents(vm, r, &[]);
    }
    Ok(js_undef())
}

fn node_in_range(dom: &SlabDom, node_slot: u32, r: &RangeInner, partial: bool) -> bool {
    let (Some(start), Some(end)) = (&r.start_container, &r.end_container) else {
        return false;
    };
    let node_len = node_max_offset_in_dom(dom, node_slot);
    let start_vs_node_start = compare_positions(dom, start.slot, r.start_offset, node_slot, 0);
    let end_vs_node_start = compare_positions(dom, end.slot, r.end_offset, node_slot, 0);
    let start_vs_node_end = compare_positions(dom, start.slot, r.start_offset, node_slot, node_len);
    let end_vs_node_end = compare_positions(dom, end.slot, r.end_offset, node_slot, node_len);
    if partial {
        start_vs_node_end <= 0 && end_vs_node_start >= 0
    } else {
        start_vs_node_start <= 0 && end_vs_node_end >= 0
    }
}

fn sel_contains_node(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let node_val = arg(args, 0);
    if node_val.is_nullish() {
        return Ok(js_bool(false));
    }
    let Ok(node) = require_live_handle(vm, node_val) else {
        return Ok(js_bool(false));
    };
    let partial = arg_bool(vm, args, 1);
    let root = ensure_selection_root(vm)?;
    let ranges = vm
        .host_data::<SelectionState>(root)
        .map(|s| s.ranges.clone())
        .unwrap_or_default();
    for r_val in ranges {
        let Ok(r) = read_range(vm, r_val) else {
            continue;
        };
        if r.doc_id != node.doc_id {
            continue;
        }
        let hit = with_doc_dom(vm, node.doc_id, |state| {
            node_in_range(&state.dom, node.slot, &r, partial)
        })
        .unwrap_or(false);
        if hit {
            return Ok(js_bool(true));
        }
    }
    Ok(js_bool(false))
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

/// Native `window.getSelection()` / `document.getSelection()`.
pub(crate) fn get_selection(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let _ = ensure_selection_root(vm)?;
    let obj = alloc_object(vm)?;
    crate::js::idl_core_ctors::set_instance_proto(vm, obj, "Selection");
    define_accessor(vm, obj, "rangeCount", Some(Box::new(sel_range_count)), None)?;
    define_accessor(
        vm,
        obj,
        "isCollapsed",
        Some(Box::new(sel_is_collapsed)),
        None,
    )?;
    define_accessor(vm, obj, "anchorNode", Some(Box::new(sel_anchor_node)), None)?;
    define_accessor(
        vm,
        obj,
        "anchorOffset",
        Some(Box::new(sel_anchor_offset)),
        None,
    )?;
    define_accessor(vm, obj, "focusNode", Some(Box::new(sel_focus_node)), None)?;
    define_accessor(
        vm,
        obj,
        "focusOffset",
        Some(Box::new(sel_focus_offset)),
        None,
    )?;
    define_method(vm, obj, "addRange", Box::new(sel_add_range))?;
    define_method(vm, obj, "removeRange", Box::new(sel_remove_range))?;
    define_method(vm, obj, "removeAllRanges", Box::new(sel_remove_all_ranges))?;
    define_method(vm, obj, "getRangeAt", Box::new(sel_get_range_at))?;
    define_method(vm, obj, "collapse", Box::new(sel_collapse))?;
    define_method(vm, obj, "collapseToStart", Box::new(sel_collapse_to_start))?;
    define_method(vm, obj, "collapseToEnd", Box::new(sel_collapse_to_end))?;
    define_method(vm, obj, "extend", Box::new(sel_extend))?;
    define_method(
        vm,
        obj,
        "selectAllChildren",
        Box::new(sel_select_all_children),
    )?;
    define_method(
        vm,
        obj,
        "setBaseAndExtent",
        Box::new(sel_set_base_and_extent),
    )?;
    define_method(
        vm,
        obj,
        "deleteFromDocument",
        Box::new(sel_delete_from_document),
    )?;
    define_method(vm, obj, "containsNode", Box::new(sel_contains_node))?;
    define_method(vm, obj, "toString", Box::new(sel_to_string))?;
    Ok(JsValue::from_handle(obj))
}

#[cfg(test)]
mod tests {
    use crate::dom::{SlabDom, parse_html_chunked};
    use crate::js::{FetchCacheMap, JsLimits, eval_script_on_dom_with_fetch};

    fn run(html: &str, script: &str) -> SlabDom {
        let mut dom = parse_html_chunked(html);
        let cache = FetchCacheMap::default();
        let (_out, err) = eval_script_on_dom_with_fetch(
            &mut dom,
            script,
            Some("https://example.test/"),
            JsLimits::default(),
            &cache,
            None,
        );
        assert!(err.is_none(), "script failed: {err:?}");
        dom
    }

    fn text_of(dom: &SlabDom, id: &str) -> String {
        let slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some(id))
            .expect("element present")
            .slot_index;
        dom.text_content(slot)
    }

    #[test]
    fn selection_offsets_extend_collapse_and_set_base_and_extent() {
        let dom = run(
            "<html><body><p id='p'>hello world</p><div id='out'></div></body></html>",
            r#"
            const p = document.getElementById('p');
            const t = p.firstChild;
            const sel = window.getSelection();
            sel.collapse(t, 2);
            const a0 = sel.anchorOffset + ':' + sel.focusOffset + ':' + sel.isCollapsed;
            sel.extend(t, 7);
            const a1 = sel.anchorOffset + ':' + sel.focusOffset + ':' + sel.toString();
            sel.collapseToEnd();
            const a2 = sel.anchorOffset + ':' + sel.focusOffset + ':' + sel.isCollapsed;
            sel.setBaseAndExtent(t, 8, t, 3);
            const a3 = sel.anchorOffset + ':' + sel.focusOffset + ':' + sel.toString();
            sel.collapseToStart();
            const a4 = sel.anchorOffset + ':' + sel.focusOffset;
            document.getElementById('out').textContent = [a0, a1, a2, a3, a4].join('|');
            "#,
        );
        assert_eq!(
            text_of(&dom, "out"),
            "2:2:true|2:7:llo w|7:7:true|8:3:lo wo|3:3"
        );
    }

    #[test]
    fn selection_select_all_contains_remove_and_delete() {
        let dom = run(
            "<html><body><div id='ed' contenteditable='true'><span id='s1'>foo</span><span id='s2'>bar</span></div><div id='out'></div></body></html>",
            r#"
            const ed = document.getElementById('ed');
            const s1 = document.getElementById('s1');
            const sel = window.getSelection();
            sel.selectAllChildren(ed);
            const c1 = sel.containsNode(s1, false);
            const c2 = sel.containsNode(document.getElementById('out'), true);
            const r = sel.getRangeAt(0);
            sel.removeRange(r);
            const rc = sel.rangeCount;
            sel.selectAllChildren(s1);
            sel.deleteFromDocument();
            document.getElementById('out').textContent = [c1, c2, rc, ed.textContent].join('|');
            "#,
        );
        assert_eq!(text_of(&dom, "out"), "true|false|0|bar");
    }
}

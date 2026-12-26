//! HTML Table DOM APIs (`caption`, `tHead`, `tFoot`, `tBodies`, `rows`,
//! `insertRow`/`deleteRow`, and `tr.rowIndex`/`sectionRowIndex`/`cells`/`insertCell`/`deleteCell`).

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::dom::{NO_NODE, NodeKind, SlabDom};
use crate::js::ecmar_rt::{
    arg, arg_f64, define_stateless_accessor, define_stateless_method, dom_exception, js_null,
    js_num, js_undef,
};
use crate::js::element::{
    ElementHandle, make_element_object, read_handle_from_value, require_live_handle,
};
use crate::js::iframe::with_doc_dom;

/// Install HTML table DOM APIs onto `HTMLTableElement`, `HTMLTableSectionElement`,
/// and `HTMLTableRowElement` prototypes.
pub(crate) fn install_html_table_apis(vm: &mut Vm, _el_proto: Handle) -> EcmaResult<()> {
    use crate::js::dom_constructors::html_proto_for_ctor;

    if let Some(proto) = html_proto_for_ctor(vm, "HTMLTableElement") {
        define_stateless_accessor(
            vm,
            proto,
            "caption",
            Some(table_get_caption),
            Some(table_set_caption),
        )?;
        define_stateless_method(vm, proto, "createCaption", table_create_caption)?;
        define_stateless_method(vm, proto, "deleteCaption", table_delete_caption)?;

        define_stateless_accessor(
            vm,
            proto,
            "tHead",
            Some(table_get_thead),
            Some(table_set_thead),
        )?;
        define_stateless_method(vm, proto, "createTHead", table_create_thead)?;
        define_stateless_method(vm, proto, "deleteTHead", table_delete_thead)?;

        define_stateless_accessor(
            vm,
            proto,
            "tFoot",
            Some(table_get_tfoot),
            Some(table_set_tfoot),
        )?;
        define_stateless_method(vm, proto, "createTFoot", table_create_tfoot)?;
        define_stateless_method(vm, proto, "deleteTFoot", table_delete_tfoot)?;

        define_stateless_accessor(vm, proto, "tBodies", Some(table_get_tbodies), None)?;
    }

    for ctor in ["HTMLTableElement", "HTMLTableSectionElement"] {
        if let Some(proto) = html_proto_for_ctor(vm, ctor) {
            define_stateless_accessor(vm, proto, "rows", Some(table_get_rows), None)?;
            define_stateless_method(vm, proto, "insertRow", table_insert_row)?;
            define_stateless_method(vm, proto, "deleteRow", table_delete_row)?;
        }
    }

    if let Some(proto) = html_proto_for_ctor(vm, "HTMLTableRowElement") {
        define_stateless_accessor(vm, proto, "rowIndex", Some(tr_get_row_index), None)?;
        define_stateless_accessor(
            vm,
            proto,
            "sectionRowIndex",
            Some(tr_get_section_row_index),
            None,
        )?;
        define_stateless_accessor(vm, proto, "cells", Some(tr_get_cells), None)?;
        define_stateless_method(vm, proto, "insertCell", tr_insert_cell)?;
        define_stateless_method(vm, proto, "deleteCell", tr_delete_cell)?;
    }
    Ok(())
}

pub(super) fn has_tag(dom: &SlabDom, slot: u32, tag: &str) -> bool {
    dom.get(slot)
        .and_then(|n| n.tag())
        .is_some_and(|t| t.eq_ignore_ascii_case(tag))
}

fn is_table_section_tag(tag: &str) -> bool {
    tag.eq_ignore_ascii_case("thead")
        || tag.eq_ignore_ascii_case("tbody")
        || tag.eq_ignore_ascii_case("tfoot")
}

pub(super) fn make_handle(dom: &SlabDom, slot: u32, doc_id: Option<u32>) -> ElementHandle {
    ElementHandle {
        slot,
        generation: dom.get(slot).map_or(0, |n| n.generation),
        doc_id,
    }
}

fn find_direct_child_tag(dom: &SlabDom, parent: u32, tag: &str) -> Option<u32> {
    dom.get(parent)?
        .children
        .iter()
        .copied()
        .find(|&c| has_tag(dom, c, tag))
}

fn direct_children_by_pred(
    dom: &SlabDom,
    parent: u32,
    doc_id: Option<u32>,
    mut pred: impl FnMut(&str) -> bool,
) -> Vec<ElementHandle> {
    let Some(node) = dom.get(parent) else {
        return Vec::new();
    };
    node.children
        .iter()
        .copied()
        .filter(|&c| dom.get(c).and_then(|n| n.tag()).is_some_and(&mut pred))
        .map(|c| make_handle(dom, c, doc_id))
        .collect()
}

fn insert_as_first_child(dom: &mut SlabDom, parent: u32, child: u32) {
    let first = dom.get(parent).and_then(|n| n.children.first().copied());
    match first {
        Some(f) if f != child => {
            dom.insert_before(parent, child, f);
        }
        Some(_) => {}
        None => dom.append_child(parent, child),
    }
}

fn insert_thead_slot(dom: &mut SlabDom, table: u32, thead: u32) {
    let before = dom.get(table).and_then(|t| {
        t.children
            .iter()
            .copied()
            .find(|&c| c != thead && !has_tag(dom, c, "caption") && !has_tag(dom, c, "colgroup"))
    });
    match before {
        Some(ref_slot) => {
            dom.insert_before(table, thead, ref_slot);
        }
        None => dom.append_child(table, thead),
    }
}

fn table_get_section(vm: &mut Vm, this: JsValue, tag: &str) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let found = with_doc_dom(vm, handle.doc_id, |state| {
        if !state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|n| n.tag())
            .is_some_and(|t| t.eq_ignore_ascii_case("table"))
        {
            return None;
        }
        Some(
            find_direct_child_tag(&state.dom, handle.slot, tag)
                .map(|c| make_handle(&state.dom, c, handle.doc_id)),
        )
    })?;
    match found {
        None => Ok(js_undef()),
        Some(None) => Ok(js_null()),
        Some(Some(h)) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
    }
}

fn table_set_section(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
    tag: &str,
    insert_fn: fn(&mut SlabDom, u32, u32),
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let val = arg(args, 0);
    if val.is_null() || val.is_undefined() {
        return table_delete_section(vm, &handle, tag);
    }
    let Some(new_h) = read_handle_from_value(vm, val) else {
        return Err(dom_exception(
            "HierarchyRequestError",
            "expected element node",
        ));
    };
    let ok = with_doc_dom(vm, handle.doc_id, |state| {
        if !has_tag(&state.dom, handle.slot, "table") {
            return Ok(());
        }
        if new_h.doc_id != handle.doc_id || !has_tag(&state.dom, new_h.slot, tag) {
            return Err("invalid table section element");
        }
        if let Some(existing) = find_direct_child_tag(&state.dom, handle.slot, tag)
            && existing != new_h.slot
        {
            state.dom.detach(existing);
        }
        insert_fn(&mut state.dom, handle.slot, new_h.slot);
        state.dom_mutated = true;
        Ok(())
    })?;
    ok.map_err(|msg| dom_exception("HierarchyRequestError", msg))?;
    Ok(js_undef())
}

fn table_create_section(
    vm: &mut Vm,
    this: JsValue,
    tag: &str,
    insert_fn: fn(&mut SlabDom, u32, u32),
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let created = with_doc_dom(vm, handle.doc_id, |state| {
        if !has_tag(&state.dom, handle.slot, "table") {
            return None;
        }
        if let Some(existing) = find_direct_child_tag(&state.dom, handle.slot, tag) {
            return Some(make_handle(&state.dom, existing, handle.doc_id));
        }
        let slot = state.dom.alloc_slot(
            NodeKind::Element {
                tag: tag.to_owned(),
            },
            Vec::new(),
        );
        insert_fn(&mut state.dom, handle.slot, slot);
        state.dom_mutated = true;
        Some(make_handle(&state.dom, slot, handle.doc_id))
    })?;
    match created {
        None => Ok(js_undef()),
        Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
    }
}

fn table_delete_section(vm: &mut Vm, handle: &ElementHandle, tag: &str) -> EcmaResult<JsValue> {
    with_doc_dom(vm, handle.doc_id, |state| {
        if has_tag(&state.dom, handle.slot, "table")
            && let Some(existing) = find_direct_child_tag(&state.dom, handle.slot, tag)
        {
            state.dom.detach(existing);
            state.dom_mutated = true;
        }
    })?;
    Ok(js_undef())
}

fn table_get_caption(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    table_get_section(vm, this, "caption")
}
fn table_set_caption(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    table_set_section(vm, this, args, "caption", insert_as_first_child)
}
fn table_create_caption(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    table_create_section(vm, this, "caption", insert_as_first_child)
}
fn table_delete_caption(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    table_delete_section(vm, &handle, "caption")
}

fn table_get_thead(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    table_get_section(vm, this, "thead")
}
fn table_set_thead(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    table_set_section(vm, this, args, "thead", insert_thead_slot)
}
fn table_create_thead(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    table_create_section(vm, this, "thead", insert_thead_slot)
}
fn table_delete_thead(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    table_delete_section(vm, &handle, "thead")
}

fn table_get_tfoot(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    table_get_section(vm, this, "tfoot")
}
fn table_set_tfoot(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    table_set_section(vm, this, args, "tfoot", SlabDom::append_child)
}
fn table_create_tfoot(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    table_create_section(vm, this, "tfoot", SlabDom::append_child)
}
fn table_delete_tfoot(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    table_delete_section(vm, &handle, "tfoot")
}

fn table_get_tbodies(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    crate::js::live_collections::get_element_collection_cached(
        vm,
        this,
        crate::js::live_collections::LiveCollectionSlot::TableTBodies,
        crate::js::live_collections::LiveCollectionKind::TableTBodies,
    )
}

fn collect_ordered_table_rows(
    dom: &SlabDom,
    table_slot: u32,
    doc_id: Option<u32>,
) -> Vec<ElementHandle> {
    let Some(table) = dom.get(table_slot) else {
        return Vec::new();
    };
    let mut head_rows = Vec::new();
    let mut body_rows = Vec::new();
    let mut foot_rows = Vec::new();
    for &child in &table.children {
        let Some(tag) = dom.get(child).and_then(|n| n.tag()) else {
            continue;
        };
        if tag.eq_ignore_ascii_case("thead") {
            head_rows.extend(direct_children_by_pred(dom, child, doc_id, |t| {
                t.eq_ignore_ascii_case("tr")
            }));
        } else if tag.eq_ignore_ascii_case("tbody") {
            body_rows.extend(direct_children_by_pred(dom, child, doc_id, |t| {
                t.eq_ignore_ascii_case("tr")
            }));
        } else if tag.eq_ignore_ascii_case("tr") {
            body_rows.push(make_handle(dom, child, doc_id));
        } else if tag.eq_ignore_ascii_case("tfoot") {
            foot_rows.extend(direct_children_by_pred(dom, child, doc_id, |t| {
                t.eq_ignore_ascii_case("tr")
            }));
        }
    }
    head_rows.extend(body_rows);
    head_rows.extend(foot_rows);
    head_rows
}

fn collect_rows_for_target(dom: &SlabDom, slot: u32, doc_id: Option<u32>) -> Vec<ElementHandle> {
    if has_tag(dom, slot, "table") {
        collect_ordered_table_rows(dom, slot, doc_id)
    } else {
        direct_children_by_pred(dom, slot, doc_id, |t| t.eq_ignore_ascii_case("tr"))
    }
}

pub(super) fn table_get_rows(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let is_table_or_section = with_doc_dom(vm, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|n| n.tag())
            .is_some_and(|t| t.eq_ignore_ascii_case("table") || is_table_section_tag(t))
    })?;
    if !is_table_or_section {
        return Err(crate::js::ecmar_rt::type_error("Illegal invocation"));
    }
    crate::js::live_collections::get_element_collection_cached(
        vm,
        this,
        crate::js::live_collections::LiveCollectionSlot::TableRows,
        crate::js::live_collections::LiveCollectionKind::TableRows,
    )
}

fn parse_index_arg(vm: &Vm, args: &[JsValue]) -> isize {
    arg_f64(vm, args, 0).map_or(-1, |n| {
        if n.is_finite() {
            n.trunc() as isize
        } else {
            -1
        }
    })
}

fn table_insert_row(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let is_valid = with_doc_dom(vm, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|n| n.tag())
            .is_some_and(|t| t.eq_ignore_ascii_case("table") || is_table_section_tag(t))
    })?;
    if !is_valid {
        return Err(crate::js::ecmar_rt::type_error("Illegal invocation"));
    }
    let idx = parse_index_arg(vm, args);
    let outcome = with_doc_dom(vm, handle.doc_id, |state| {
        let is_table = has_tag(&state.dom, handle.slot, "table");
        let existing = collect_rows_for_target(&state.dom, handle.slot, handle.doc_id);
        let len = existing.len() as isize;
        if idx < -1 || idx > len {
            return Err("row index out of bounds");
        }
        let tr = state.dom.alloc_slot(
            NodeKind::Element {
                tag: "tr".to_owned(),
            },
            Vec::new(),
        );
        if idx == -1 || idx == len {
            let parent_slot = if let Some(last) = existing.last() {
                state
                    .dom
                    .get(last.slot)
                    .map(|n| n.parent)
                    .filter(|&p| p != NO_NODE)
                    .unwrap_or(handle.slot)
            } else if is_table {
                find_or_create_last_tbody(&mut state.dom, handle.slot)
            } else {
                handle.slot
            };
            state.dom.append_child(parent_slot, tr);
        } else {
            let ref_slot = existing[idx as usize].slot;
            let ref_parent = state
                .dom
                .get(ref_slot)
                .map(|n| n.parent)
                .filter(|&p| p != NO_NODE)
                .unwrap_or(handle.slot);
            state.dom.insert_before(ref_parent, tr, ref_slot);
        }
        state.dom_mutated = true;
        Ok(make_handle(&state.dom, tr, handle.doc_id))
    })?;
    let new_row = outcome.map_err(|msg| dom_exception("IndexSizeError", msg))?;
    Ok(JsValue::from_handle(make_element_object(new_row, vm)?))
}

fn find_or_create_last_tbody(dom: &mut SlabDom, table_slot: u32) -> u32 {
    if let Some(tb) = dom.get(table_slot).and_then(|t| {
        t.children
            .iter()
            .rev()
            .copied()
            .find(|&c| has_tag(dom, c, "tbody"))
    }) {
        return tb;
    }
    let tb = dom.alloc_slot(
        NodeKind::Element {
            tag: "tbody".to_owned(),
        },
        Vec::new(),
    );
    dom.append_child(table_slot, tb);
    tb
}

fn table_delete_row(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let raw_idx = parse_index_arg(vm, args);
    let ok = with_doc_dom(vm, handle.doc_id, |state| {
        let rows = collect_rows_for_target(&state.dom, handle.slot, handle.doc_id);
        let target_idx = resolve_delete_index(raw_idx, rows.len())?;
        state.dom.detach(rows[target_idx].slot);
        state.dom_mutated = true;
        Some(())
    })?;
    if ok.is_none() {
        return Err(dom_exception("IndexSizeError", "row index out of bounds"));
    }
    Ok(js_undef())
}

fn resolve_delete_index(raw_idx: isize, len: usize) -> Option<usize> {
    if raw_idx == -1 {
        len.checked_sub(1)
    } else if raw_idx >= 0 && (raw_idx as usize) < len {
        Some(raw_idx as usize)
    } else {
        None
    }
}

fn tr_get_row_index(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let idx = with_doc_dom(vm, handle.doc_id, |state| {
        if !has_tag(&state.dom, handle.slot, "tr") {
            return None;
        }
        let parent = state.dom.get(handle.slot)?.parent;
        if parent == NO_NODE {
            return Some(-1.0);
        }
        let table_slot = if has_tag(&state.dom, parent, "table") {
            Some(parent)
        } else if state
            .dom
            .get(parent)
            .and_then(|n| n.tag())
            .is_some_and(is_table_section_tag)
        {
            let gp = state.dom.get(parent).map(|n| n.parent).unwrap_or(NO_NODE);
            (gp != NO_NODE && has_tag(&state.dom, gp, "table")).then_some(gp)
        } else {
            None
        };
        let Some(t_slot) = table_slot else {
            return Some(-1.0);
        };
        let rows = collect_ordered_table_rows(&state.dom, t_slot, handle.doc_id);
        let pos = rows.iter().position(|r| r.slot == handle.slot);
        Some(pos.map_or(-1.0, |i| i as f64))
    })?;
    Ok(idx.map_or_else(js_undef, js_num))
}

fn tr_get_section_row_index(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let idx = with_doc_dom(vm, handle.doc_id, |state| {
        if !has_tag(&state.dom, handle.slot, "tr") {
            return None;
        }
        let parent = state.dom.get(handle.slot)?.parent;
        if parent == NO_NODE {
            return Some(-1.0);
        }
        let rows = direct_children_by_pred(&state.dom, parent, handle.doc_id, |t| {
            t.eq_ignore_ascii_case("tr")
        });
        let pos = rows.iter().position(|r| r.slot == handle.slot);
        Some(pos.map_or(-1.0, |i| i as f64))
    })?;
    Ok(idx.map_or_else(js_undef, js_num))
}

fn collect_tr_cells(dom: &SlabDom, tr_slot: u32, doc_id: Option<u32>) -> Vec<ElementHandle> {
    direct_children_by_pred(dom, tr_slot, doc_id, |t| {
        t.eq_ignore_ascii_case("td") || t.eq_ignore_ascii_case("th")
    })
}

fn tr_get_cells(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    crate::js::live_collections::get_element_collection_cached(
        vm,
        this,
        crate::js::live_collections::LiveCollectionSlot::TrCells,
        crate::js::live_collections::LiveCollectionKind::TrCells,
    )
}

fn tr_insert_cell(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let is_tr = with_doc_dom(vm, handle.doc_id, |state| {
        has_tag(&state.dom, handle.slot, "tr")
    })?;
    if !is_tr {
        return Err(crate::js::ecmar_rt::type_error("Illegal invocation"));
    }
    let idx = parse_index_arg(vm, args);
    let outcome = with_doc_dom(vm, handle.doc_id, |state| {
        let cells = collect_tr_cells(&state.dom, handle.slot, handle.doc_id);
        let len = cells.len() as isize;
        if idx < -1 || idx > len {
            return Err("cell index out of bounds");
        }
        let td = state.dom.alloc_slot(
            NodeKind::Element {
                tag: "td".to_owned(),
            },
            Vec::new(),
        );
        if idx == -1 || idx == len {
            state.dom.append_child(handle.slot, td);
        } else {
            state
                .dom
                .insert_before(handle.slot, td, cells[idx as usize].slot);
        }
        state.dom_mutated = true;
        Ok(make_handle(&state.dom, td, handle.doc_id))
    })?;
    let cell = outcome.map_err(|msg| dom_exception("IndexSizeError", msg))?;
    Ok(JsValue::from_handle(make_element_object(cell, vm)?))
}

fn tr_delete_cell(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let raw_idx = parse_index_arg(vm, args);
    let ok = with_doc_dom(vm, handle.doc_id, |state| {
        let cells = collect_tr_cells(&state.dom, handle.slot, handle.doc_id);
        let target_idx = resolve_delete_index(raw_idx, cells.len())?;
        state.dom.detach(cells[target_idx].slot);
        state.dom_mutated = true;
        Some(())
    })?;
    if ok.is_none() {
        return Err(dom_exception("IndexSizeError", "cell index out of bounds"));
    }
    Ok(js_undef())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::rc::Rc;

    use ecmar::Realm;

    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::dom_bridge::{DomBridgeState, install_dom_globals};

    fn run_table_test(html: &str, script: &str) -> String {
        let dom = parse_html_chunked(html);
        let state = Rc::new(RefCell::new(DomBridgeState::new(
            dom,
            JsLimits::default(),
            Some("http://127.0.0.1:8080/index.html".to_owned()),
            crate::js::FetchCacheMap::default(),
            HashMap::new(),
            HashMap::new(),
        )));
        let mut realm = Realm::new().unwrap();
        let vm = realm.vm_mut();
        let _window = install_dom_globals(vm, Rc::clone(&state)).unwrap();
        let val = vm.eval_source(script).unwrap();
        vm.format_value(val)
    }

    #[test]
    fn table_sections_rows_and_cells() {
        let out = run_table_test(
            r#"<!doctype html><html><body><table id="t"></table></body></html>"#,
            r#"
            var t = document.getElementById("t");
            var cap = t.createCaption();
            var capSame = t.createCaption() === cap && t.caption === cap;
            var th = t.createTHead();
            var thSame = t.createTHead() === th && t.tHead === th;
            var tf = t.createTFoot();
            var tfSame = t.createTFoot() === tf && t.tFoot === tf;
            var rBody = t.insertRow(-1);
            var rFoot = tf.insertRow(0);
            var rHead = th.insertRow(0);
            var c0 = rBody.insertCell(0);
            var c1 = rBody.insertCell(1);
            var order = [rHead.rowIndex, rBody.rowIndex, rFoot.rowIndex, t.rows.length].join(",");
            var sec = [rHead.sectionRowIndex, rBody.sectionRowIndex, rFoot.sectionRowIndex].join(",");
            var cells = rBody.cells.length;
            rBody.deleteCell(0);
            var cellsAfter = rBody.cells.length;
            t.deleteCaption();
            t.deleteTHead();
            t.deleteTFoot();
            var cleared = t.caption === null && t.tHead === null && t.tFoot === null;
            [capSame, thSame, tfSame, t.tBodies.length, order, sec, cells, cellsAfter, cleared].join("|");
            "#,
        );
        assert_eq!(out, "true|true|true|1|0,1,2,3|0,0,0|2|1|true");
    }
}

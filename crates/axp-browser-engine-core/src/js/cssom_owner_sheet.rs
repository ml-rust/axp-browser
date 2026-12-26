//! `<style>.sheet` / `<link rel="stylesheet">.sheet` owner sheet helpers and `document.styleSheets`.

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::js::doc_layout_cache::invalidate_doc_layout_cache;
use crate::js::ecmar_rt::{get_this_data, js_null, js_undef};
use crate::js::element::{ElementHandle, read_handle_from_value};
use crate::js::iframe::{read_doc_id, with_doc_dom};

use super::cssom_sheet::{
    AdoptedSheetsGcRoot, CssStyleSheetData, build_css_stylesheet, ensure_adopted_gc_root,
    opt_handle_to_js, split_top_level_rules,
};

pub(super) fn get_or_create_owner_sheet(
    vm: &mut Vm,
    owner: ElementHandle,
    css: &str,
) -> EcmaResult<Handle> {
    let key = (owner.doc_id, owner.slot, owner.generation);
    let root = ensure_adopted_gc_root(vm)?;
    let existing = vm
        .host_data::<AdoptedSheetsGcRoot>(root)
        .and_then(|gc| gc.owner_sheets.get(&key).copied());
    let parsed = split_top_level_rules(css);
    if let Some(sheet_h) = existing
        && let Some(data) = vm.host_data_mut::<CssStyleSheetData>(sheet_h)
    {
        data.rules = parsed;
        return Ok(sheet_h);
    }
    let sheet_h = build_css_stylesheet(vm, parsed, Some(owner))?;
    if let Some(gc) = vm.host_data_mut::<AdoptedSheetsGcRoot>(root) {
        gc.owner_sheets.insert(key, sheet_h);
    }
    Ok(sheet_h)
}

pub(super) fn sync_owner_style_element(
    vm: &mut Vm,
    owner: Option<ElementHandle>,
    css: &str,
) -> EcmaResult<()> {
    let Some(owner) = owner else {
        return Ok(());
    };
    with_doc_dom(vm, owner.doc_id, |st| {
        let is_style = st
            .dom
            .get_checked(owner.slot, owner.generation)
            .and_then(|n| n.tag())
            .is_some_and(|t| t.eq_ignore_ascii_case("style"));
        if is_style
            && crate::js::element::set_text_content(&mut st.dom, owner.clone(), css.to_owned())
        {
            st.dom.mark_style_dirty(owner.slot);
            let _ = st.dom.get_mut(owner.slot);
            st.dom.bump_mutation_epoch();
            st.dom_mutated = true;
        }
    })?;
    if let Some(doc_id) = owner.doc_id {
        invalidate_doc_layout_cache(vm, doc_id);
    }
    Ok(())
}

pub(super) fn sheet_get_owner_node(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    opt_handle_to_js(
        vm,
        get_this_data::<CssStyleSheetData>(vm, this).and_then(|d| d.owner.clone()),
    )
}

pub(super) fn el_get_sheet(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(handle) = read_handle_from_value(vm, this) else {
        return Ok(js_undef());
    };
    let info = with_doc_dom(vm, handle.doc_id, |st| {
        let node = st.dom.get_checked(handle.slot, handle.generation)?;
        let tag = node.tag()?;
        if tag.eq_ignore_ascii_case("style") {
            return Some(
                st.dom
                    .is_connected(handle.slot)
                    .then(|| st.dom.text_content(handle.slot)),
            );
        }
        if tag.eq_ignore_ascii_case("link") {
            let is_sheet = node.attr("rel").is_some_and(|r| {
                r.split_ascii_whitespace()
                    .any(|w| w.eq_ignore_ascii_case("stylesheet"))
            });
            return Some((is_sheet && st.dom.is_connected(handle.slot)).then(String::new));
        }
        None
    })?;
    match info {
        Some(Some(css)) => Ok(JsValue::from_handle(get_or_create_owner_sheet(
            vm, handle, &css,
        )?)),
        Some(None) => Ok(js_null()),
        None => Ok(js_undef()),
    }
}

pub(super) fn doc_get_stylesheets(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let entries = with_doc_dom(vm, doc_id, |st| {
        st.dom
            .iter_slots()
            .filter(|s| s.tag().is_some_and(|t| t.eq_ignore_ascii_case("style")))
            .map(|s| {
                let handle = ElementHandle {
                    slot: s.slot_index,
                    generation: s.generation,
                    doc_id,
                };
                (handle, st.dom.text_content(s.slot_index))
            })
            .collect::<Vec<_>>()
    })?;
    let mut vals = Vec::with_capacity(entries.len());
    for (handle, css) in entries {
        vals.push(JsValue::from_handle(get_or_create_owner_sheet(
            vm, handle, &css,
        )?));
    }
    Ok(JsValue::from_handle(
        crate::js::idl_core_ctors::alloc_dom_list(vm, vals, "StyleSheetList")?,
    ))
}

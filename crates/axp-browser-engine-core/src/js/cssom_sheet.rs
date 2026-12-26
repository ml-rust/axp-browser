//! CSSOM (`CSSStyleSheet`, `adoptedStyleSheets`, real `getComputedStyle` serialization),
//! CSSOM View layout geometry (`getBoundingClientRect`, `offset*`, `client*`, `scroll*`,
//! `elementFromPoint`, `elementsFromPoint`), and `document.fonts` (`FontFaceSet` / `FontFace`).

use std::any::Any;
use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::dom::SlabDom;
use crate::font_face::{FontFaceLoadState, FontFaceRegistry, FontFaceRule, FontFaceSrc};
use crate::js::doc_layout_cache::{compute_doc_layout, invalidate_doc_layout_cache};
use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, arg_str, define_accessor, define_method, define_readonly_prop,
    dom_exception, get_prop, get_this_data, get_this_data_mut, get_vm_data,
    install_host_data_object, js_bool, js_null, js_num, js_str, js_undef, make_resolved_promise,
    pin_internal_gc_root, range_error, set_prop, set_vm_data, type_error,
};
use crate::js::element::{ElementHandle, make_element_object, require_live_handle};
use crate::js::iframe::read_doc_id;

use super::cssom_owner_sheet::{
    doc_get_stylesheets, el_get_sheet, sheet_get_owner_node, sync_owner_style_element,
};

const MAX_CSS_RULES: usize = 4_096;
const MAX_ADOPTED_SHEETS: usize = 64;

/// Host data attached to each `CSSStyleSheet` JS object.
#[derive(Debug, Default)]
pub(super) struct CssStyleSheetData {
    pub(super) rules: Vec<String>,
    disabled: bool,
    pub(super) owner: Option<ElementHandle>,
}

impl HostData for CssStyleSheetData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[derive(Default)]
pub(super) struct AdoptedSheetsGcRoot {
    sheets: HashMap<Option<u32>, Vec<Handle>>,
    pub(super) owner_sheets: HashMap<(Option<u32>, u32, u32), Handle>,
}

impl HostData for AdoptedSheetsGcRoot {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for h in self.sheets.values().flatten() {
            visitor(JsValue::from_handle(*h));
        }
        for h in self.owner_sheets.values() {
            visitor(JsValue::from_handle(*h));
        }
    }
}

#[derive(Default)]
struct AdoptedSheetsState {
    gc_root: Option<Handle>,
}

#[derive(Default)]
struct FontSetState {
    registry: FontFaceRegistry,
}

impl HostData for FontSetState {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

struct FontFaceData {
    rule: FontFaceRule,
}

impl HostData for FontFaceData {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// Install `CSSStyleSheet`, `document.adoptedStyleSheets`, real layout geometry getters/methods,
/// `document.elementFromPoint` / `elementsFromPoint`, and `document.fonts` / `FontFace`.
pub(crate) fn install_cssom_and_geometry_apis(
    vm: &mut Vm,
    window: Handle,
    doc: Handle,
    el_proto: Handle,
) -> EcmaResult<()> {
    ensure_adopted_gc_root(vm)?;
    let (ctor, proto) = vm.create_constructor(Box::new(|vm, _, _| {
        build_css_stylesheet(vm, Vec::new(), None).map(JsValue::from_handle)
    }))?;
    pin_internal_gc_root(vm, proto);
    set_vm_data(vm, CssStyleSheetProto(proto));
    let val = JsValue::from_handle(ctor);
    set_prop(vm, window, "CSSStyleSheet", val)?;
    vm.set_global("CSSStyleSheet", val);
    install_adopted_stylesheets_accessor(vm, doc)?;
    for ctor in ["HTMLLinkElement", "HTMLStyleElement"] {
        if let Some(proto) = crate::js::dom_constructors::html_proto_for_ctor(vm, ctor) {
            define_accessor(vm, proto, "sheet", Some(Box::new(el_get_sheet)), None)?;
        }
    }
    install_geometry_apis(vm, doc, el_proto)?;
    install_font_apis(vm, window, doc)
}

/// Return active (non-disabled) CSS rule texts from `document.adoptedStyleSheets` for `doc_id`.
#[must_use]
pub(crate) fn active_adopted_css_for_doc(vm: &Vm, doc_id: Option<u32>) -> Vec<String> {
    let Some(handles) = adopted_gc_root(vm).and_then(|gc| gc.sheets.get(&doc_id)) else {
        return Vec::new();
    };
    handles
        .iter()
        .filter_map(|&h| vm.host_data::<CssStyleSheetData>(h))
        .filter(|s| !s.disabled && !s.rules.is_empty())
        .map(|s| s.rules.join("\n"))
        .collect()
}

fn adopted_gc_root(vm: &Vm) -> Option<&AdoptedSheetsGcRoot> {
    let root = get_vm_data::<AdoptedSheetsState>(vm)?.gc_root?;
    vm.host_data::<AdoptedSheetsGcRoot>(root)
}

fn slot_to_el_handle(dom: &SlabDom, slot: u32, doc_id: Option<u32>) -> Option<ElementHandle> {
    let node = dom.get(slot)?;
    Some(ElementHandle {
        slot: node.slot_index,
        generation: node.generation,
        doc_id,
    })
}

/// Remove adopted stylesheets and cached layout tree belonging to child iframe `doc_id`.
pub(crate) fn cleanup_doc_cssom(vm: &mut Vm, doc_id: u32) {
    if let Some(root) = get_vm_data::<AdoptedSheetsState>(vm).and_then(|s| s.gc_root)
        && let Some(gc) = vm.host_data_mut::<AdoptedSheetsGcRoot>(root)
    {
        gc.sheets.remove(&Some(doc_id));
        gc.owner_sheets.retain(|(d, _, _), _| *d != Some(doc_id));
    }
    invalidate_doc_layout_cache(vm, doc_id);
}

pub(super) fn ensure_adopted_gc_root(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<AdoptedSheetsState>(vm).and_then(|s| s.gc_root) {
        return Ok(root);
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::new(AdoptedSheetsGcRoot::default()))?;
    pin_internal_gc_root(vm, holder);
    set_vm_data(
        vm,
        AdoptedSheetsState {
            gc_root: Some(holder),
        },
    );
    Ok(holder)
}

#[derive(Clone, Copy)]
struct CssStyleSheetProto(Handle);

pub(super) fn build_css_stylesheet(
    vm: &mut Vm,
    rules: Vec<String>,
    owner: Option<ElementHandle>,
) -> EcmaResult<Handle> {
    let proto = get_vm_data::<CssStyleSheetProto>(vm)
        .map(|p| p.0)
        .or_else(|| vm.object_proto());
    let obj = install_host_data_object(
        vm,
        proto,
        CssStyleSheetData {
            rules,
            disabled: false,
            owner,
        },
    )?;
    define_method(vm, obj, "replaceSync", Box::new(sheet_replace_sync))?;
    define_method(vm, obj, "replace", Box::new(sheet_replace))?;
    define_method(vm, obj, "insertRule", Box::new(sheet_insert_rule))?;
    define_method(vm, obj, "deleteRule", Box::new(sheet_delete_rule))?;
    define_accessor(vm, obj, "cssRules", Some(Box::new(sheet_get_rules)), None)?;
    define_accessor(
        vm,
        obj,
        "ownerNode",
        Some(Box::new(sheet_get_owner_node)),
        None,
    )?;
    define_accessor(
        vm,
        obj,
        "disabled",
        Some(Box::new(sheet_get_disabled)),
        Some(Box::new(sheet_set_disabled)),
    )?;
    Ok(obj)
}

pub(super) fn split_top_level_rules(css: &str) -> Vec<String> {
    let mut rules = Vec::new();
    let mut push = |raw: &str| {
        let s = raw.trim();
        if !s.is_empty() && rules.len() < MAX_CSS_RULES {
            rules.push(s.to_owned());
        }
    };
    let (mut start, mut depth) = (0usize, 0usize);
    for (idx, ch) in css.char_indices() {
        match ch {
            '{' => depth = depth.saturating_add(1),
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    push(&css[start..=idx]);
                    start = idx + 1;
                }
            }
            ';' if depth == 0 => {
                push(&css[start..=idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    push(&css[start..]);
    rules
}

fn extract_selector_text(rule: &str) -> &str {
    rule.split_once('{').map_or("", |(sel, _)| sel.trim())
}

fn sheet_replace_sync(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let css = arg_str(vm, args, 0);
    let max_bytes = with_bridge(vm, |s| s.limits.max_string_bytes).unwrap_or(65_536);
    check_string_limit(&css, max_bytes, "CSSStyleSheet.replaceSync")?;
    let parsed = split_top_level_rules(&css);
    let (owner, joined) = {
        let Some(data) = get_this_data_mut::<CssStyleSheetData>(vm, this) else {
            return Err(type_error("invalid CSSStyleSheet instance"));
        };
        data.rules = parsed;
        let joined = data.owner.is_some().then(|| data.rules.join("\n"));
        (data.owner.clone(), joined)
    };
    if let Some(css) = joined {
        sync_owner_style_element(vm, owner, &css)?;
    }
    Ok(js_undef())
}

fn sheet_replace(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let _ = sheet_replace_sync(vm, this, args)?;
    make_resolved_promise(vm, this)
}

fn sheet_insert_rule(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let rule = arg_str(vm, args, 0).trim().to_owned();
    let parsed_idx = match args.get(1).copied() {
        Some(v) if !v.is_undefined() => Some(vm.to_number(v)),
        _ => None,
    };
    let (idx, owner, joined) = {
        let Some(data) = get_this_data_mut::<CssStyleSheetData>(vm, this) else {
            return Err(type_error("invalid CSSStyleSheet instance"));
        };
        if data.rules.len() >= MAX_CSS_RULES {
            return Err(range_error("CSSStyleSheet rule limit exceeded"));
        }
        let idx = match parsed_idx {
            Some(n) => {
                if !n.is_finite() || n < 0.0 || (n as usize) > data.rules.len() {
                    return Err(dom_exception("IndexSizeError", "rule index out of range"));
                }
                n as usize
            }
            None => 0,
        };
        data.rules.insert(idx, rule);
        let joined = data.owner.is_some().then(|| data.rules.join("\n"));
        (idx, data.owner.clone(), joined)
    };
    if let Some(css) = joined {
        sync_owner_style_element(vm, owner, &css)?;
    }
    Ok(js_num(idx as f64))
}

fn sheet_delete_rule(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let n = vm.to_number(arg(args, 0));
    let (owner, joined) = {
        let Some(data) = get_this_data_mut::<CssStyleSheetData>(vm, this) else {
            return Err(type_error("invalid CSSStyleSheet instance"));
        };
        if !n.is_finite() || n < 0.0 || (n as usize) >= data.rules.len() {
            return Err(dom_exception("IndexSizeError", "rule index out of range"));
        }
        data.rules.remove(n as usize);
        let joined = data.owner.is_some().then(|| data.rules.join("\n"));
        (data.owner.clone(), joined)
    };
    if let Some(css) = joined {
        sync_owner_style_element(vm, owner, &css)?;
    }
    Ok(js_undef())
}

fn sheet_get_rules(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let rules = get_this_data::<CssStyleSheetData>(vm, this)
        .map(|d| d.rules.clone())
        .unwrap_or_default();
    let mut items = Vec::with_capacity(rules.len());
    for css_text in rules {
        let obj = alloc_object(vm)?;
        let sel = extract_selector_text(&css_text).to_owned();
        let css_val = js_str(vm, &css_text)?;
        let sel_val = js_str(vm, &sel)?;
        define_readonly_prop(vm, obj, "cssText", css_val)?;
        define_readonly_prop(vm, obj, "selectorText", sel_val)?;
        items.push(JsValue::from_handle(obj));
    }
    let arr = crate::js::class_list::alloc_dom_collection(vm, items)?;
    Ok(JsValue::from_handle(arr))
}

fn sheet_get_disabled(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let disabled = get_this_data::<CssStyleSheetData>(vm, this).is_some_and(|d| d.disabled);
    Ok(js_bool(disabled))
}

fn sheet_set_disabled(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let val = vm.is_truthy(arg(args, 0));
    if let Some(data) = get_this_data_mut::<CssStyleSheetData>(vm, this) {
        data.disabled = val;
    }
    Ok(js_undef())
}

fn install_adopted_stylesheets_accessor(vm: &mut Vm, doc: Handle) -> EcmaResult<()> {
    define_accessor(
        vm,
        doc,
        "adoptedStyleSheets",
        Some(Box::new(doc_get_adopted_sheets)),
        Some(Box::new(doc_set_adopted_sheets)),
    )?;
    define_accessor(
        vm,
        doc,
        "styleSheets",
        Some(Box::new(doc_get_stylesheets)),
        None,
    )
}

fn doc_get_adopted_sheets(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let handles = adopted_gc_root(vm)
        .and_then(|gc| gc.sheets.get(&doc_id))
        .cloned()
        .unwrap_or_default();
    let vals = handles.into_iter().map(JsValue::from_handle).collect();
    Ok(JsValue::from_handle(
        crate::js::class_list::alloc_dom_collection(vm, vals)?,
    ))
}

fn doc_set_adopted_sheets(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let list_val = arg(args, 0);
    let Some(list_h) = list_val.as_handle() else {
        return Err(type_error(
            "adoptedStyleSheets must be an array of CSSStyleSheet objects",
        ));
    };
    let len_num = get_prop(vm, list_h, "length")
        .map(|v| vm.to_number(v))
        .unwrap_or(0.0);
    let len = if len_num.is_finite() && len_num >= 0.0 {
        (len_num as usize).min(MAX_ADOPTED_SHEETS)
    } else {
        0
    };
    let mut sheets = Vec::with_capacity(len);
    for idx in 0..len {
        let item = get_prop(vm, list_h, &idx.to_string())?;
        let Some(h) = item.as_handle() else {
            return Err(type_error("adoptedStyleSheets item is not a CSSStyleSheet"));
        };
        if vm.host_data::<CssStyleSheetData>(h).is_none() {
            return Err(type_error("adoptedStyleSheets item is not a CSSStyleSheet"));
        }
        sheets.push(h);
    }
    let root = ensure_adopted_gc_root(vm)?;
    if let Some(gc) = vm.host_data_mut::<AdoptedSheetsGcRoot>(root) {
        gc.sheets.insert(doc_id, sheets);
    }
    Ok(js_undef())
}

fn install_geometry_apis(vm: &mut Vm, doc: Handle, el_proto: Handle) -> EcmaResult<()> {
    define_method(vm, el_proto, "getBoundingClientRect", Box::new(el_get_bcr))?;
    define_accessor(
        vm,
        el_proto,
        "offsetParent",
        Some(Box::new(el_offset_parent)),
        None,
    )?;
    for (name, kind) in [
        ("offsetTop", 0u8),
        ("offsetLeft", 1),
        ("offsetWidth", 2),
        ("offsetHeight", 3),
        ("clientTop", 4),
        ("clientLeft", 5),
        ("clientWidth", 6),
        ("clientHeight", 7),
        ("scrollWidth", 8),
        ("scrollHeight", 9),
    ] {
        define_accessor(
            vm,
            el_proto,
            name,
            Some(Box::new(move |vm, this, _| el_metric(vm, this, kind))),
            None,
        )?;
    }
    define_method(
        vm,
        doc,
        "elementFromPoint",
        Box::new(doc_element_from_point),
    )?;
    define_method(
        vm,
        doc,
        "elementsFromPoint",
        Box::new(doc_elements_from_point),
    )?;
    Ok(())
}

fn el_get_bcr(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let (sx, sy) = with_bridge(vm, |s| s.scroll_to.unwrap_or((0.0, 0.0))).unwrap_or((0.0, 0.0));
    let (x, y, w, h) = compute_doc_layout(vm, handle.doc_id, |_dom, tree| {
        let (rx, ry, rw, rh) = tree
            .bounding_client_rect(handle.slot, sx, sy)
            .map_or((0.0, 0.0, 0.0, 0.0), |r| (r.x, r.y, r.width, r.height));
        (f64::from(rx), f64::from(ry), f64::from(rw), f64::from(rh))
    })?;
    let obj = alloc_object(vm)?;
    for (k, v) in [
        ("x", x),
        ("y", y),
        ("top", y),
        ("left", x),
        ("right", x + w),
        ("bottom", y + h),
        ("width", w),
        ("height", h),
    ] {
        define_readonly_prop(vm, obj, k, js_num(v))?;
    }
    Ok(JsValue::from_handle(obj))
}

fn el_metric(vm: &mut Vm, this: JsValue, kind: u8) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let val = compute_doc_layout(vm, handle.doc_id, |_dom, tree| {
        match kind {
            0 => tree.offset_metrics(handle.slot).map(|m| m.offset_top),
            1 => tree.offset_metrics(handle.slot).map(|m| m.offset_left),
            2 => tree.offset_metrics(handle.slot).map(|m| m.offset_width),
            3 => tree.offset_metrics(handle.slot).map(|m| m.offset_height),
            4 => tree.client_metrics(handle.slot).map(|m| m.client_top),
            5 => tree.client_metrics(handle.slot).map(|m| m.client_left),
            6 => tree.client_metrics(handle.slot).map(|m| m.client_width),
            7 => tree.client_metrics(handle.slot).map(|m| m.client_height),
            8 => tree.scroll_metrics(handle.slot).map(|m| m.scroll_width),
            _ => tree.scroll_metrics(handle.slot).map(|m| m.scroll_height),
        }
        .unwrap_or(0.0)
    })?;
    Ok(js_num(f64::from(val)))
}

pub(super) fn opt_handle_to_js(vm: &mut Vm, hit: Option<ElementHandle>) -> EcmaResult<JsValue> {
    match hit {
        Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
        None => Ok(js_null()),
    }
}

fn el_offset_parent(vm: &mut Vm, this: JsValue, _a: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let parent = compute_doc_layout(vm, handle.doc_id, |dom, tree| {
        let pslot = tree.offset_metrics(handle.slot)?.offset_parent_slot?;
        slot_to_el_handle(dom, pslot, handle.doc_id)
    })?;
    opt_handle_to_js(vm, parent)
}

fn doc_element_from_point(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let (x, y) = (
        vm.to_number(arg(args, 0)) as f32,
        vm.to_number(arg(args, 1)) as f32,
    );
    let hit = compute_doc_layout(vm, doc_id, |dom, tree| {
        slot_to_el_handle(dom, tree.element_from_point(x, y)?, doc_id)
    })?;
    opt_handle_to_js(vm, hit)
}

fn doc_elements_from_point(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let (x, y) = (
        vm.to_number(arg(args, 0)) as f32,
        vm.to_number(arg(args, 1)) as f32,
    );
    let hits = compute_doc_layout(vm, doc_id, |dom, tree| {
        tree.elements_from_point(x, y)
            .into_iter()
            .filter_map(|slot| slot_to_el_handle(dom, slot, doc_id))
            .collect::<Vec<_>>()
    })?;
    let mut vals = Vec::with_capacity(hits.len());
    for h in hits {
        vals.push(JsValue::from_handle(make_element_object(h, vm)?));
    }
    Ok(JsValue::from_handle(
        crate::js::class_list::alloc_dom_collection(vm, vals)?,
    ))
}

fn install_font_apis(vm: &mut Vm, window: Handle, doc: Handle) -> EcmaResult<()> {
    let (ctor, _proto) = vm.create_constructor(Box::new(font_face_ctor))?;
    let ctor_val = JsValue::from_handle(ctor);
    set_prop(vm, window, "FontFace", ctor_val)?;
    vm.set_global("FontFace", ctor_val);

    let set_obj = install_host_data_object(vm, vm.object_proto(), FontSetState::default())?;
    define_accessor(vm, set_obj, "size", Some(Box::new(fonts_get_size)), None)?;
    define_accessor(
        vm,
        set_obj,
        "status",
        Some(Box::new(fonts_get_status)),
        None,
    )?;
    define_accessor(vm, set_obj, "ready", Some(Box::new(fonts_get_ready)), None)?;
    define_method(vm, set_obj, "check", Box::new(fonts_check))?;
    define_method(vm, set_obj, "load", Box::new(fonts_load))?;
    define_method(vm, set_obj, "add", Box::new(fonts_add))?;
    define_readonly_prop(vm, doc, "fonts", JsValue::from_handle(set_obj))?;
    Ok(())
}

fn build_font_face_object(vm: &mut Vm, rule: FontFaceRule) -> EcmaResult<Handle> {
    let family = rule.family.clone();
    let obj = install_host_data_object(vm, vm.object_proto(), FontFaceData { rule })?;
    let fam_val = js_str(vm, &family)?;
    define_readonly_prop(vm, obj, "family", fam_val)?;
    define_accessor(
        vm,
        obj,
        "status",
        Some(Box::new(font_face_get_status)),
        None,
    )?;
    define_method(vm, obj, "load", Box::new(font_face_load))?;
    Ok(obj)
}

fn font_face_ctor(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let family = arg_str(vm, args, 0)
        .trim()
        .trim_matches(['"', '\''])
        .to_owned();
    let source = arg_str(vm, args, 1);
    if family.is_empty() {
        return Err(type_error("FontFace requires a font family name"));
    }
    let rule = FontFaceRule {
        family,
        sources: vec![FontFaceSrc::Url {
            url: source,
            format: None,
        }],
        weight_min: 400,
        weight_max: 400,
        italic: false,
        stretch_min: 100.0,
        stretch_max: 100.0,
        unicode_ranges: Vec::new(),
        load_state: FontFaceLoadState::Loaded,
        bytes: None,
    };
    Ok(JsValue::from_handle(build_font_face_object(vm, rule)?))
}

fn font_face_get_status(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let status =
        get_this_data::<FontFaceData>(vm, this).map_or("unloaded", |d| match d.rule.load_state {
            FontFaceLoadState::Loaded => "loaded",
            FontFaceLoadState::Loading => "loading",
            FontFaceLoadState::Error => "error",
        });
    js_str(vm, status)
}

fn font_face_load(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    if let Some(d) = get_this_data_mut::<FontFaceData>(vm, this) {
        d.rule.load_state = FontFaceLoadState::Loaded;
    }
    make_resolved_promise(vm, this)
}

fn fonts_get_size(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let len = get_this_data::<FontSetState>(vm, this).map_or(0, |s| s.registry.faces().len());
    Ok(js_num(len as f64))
}

fn fonts_get_status(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let loading = get_this_data::<FontSetState>(vm, this).is_some_and(|s| {
        s.registry
            .faces()
            .iter()
            .any(|f| f.load_state == FontFaceLoadState::Loading)
    });
    js_str(vm, if loading { "loading" } else { "loaded" })
}

fn fonts_get_ready(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    make_resolved_promise(vm, this)
}

fn fonts_check(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let spec = arg_str(vm, args, 0);
    let lower = spec.to_ascii_lowercase();
    let ok = get_this_data::<FontSetState>(vm, this).is_some_and(|s| {
        s.registry.faces().iter().any(|f| {
            f.load_state == FontFaceLoadState::Loaded
                && lower.contains(&f.family.to_ascii_lowercase())
        })
    });
    Ok(js_bool(ok))
}

fn fonts_load(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let lower = arg_str(vm, args, 0).to_ascii_lowercase();
    let mut matched = Vec::new();
    if let Some(state) = get_this_data_mut::<FontSetState>(vm, this) {
        for face in state.registry.faces_mut() {
            if lower.contains(&face.family.to_ascii_lowercase()) {
                face.load_state = FontFaceLoadState::Loaded;
                matched.push(face.clone());
            }
        }
    }
    let mut items = Vec::with_capacity(matched.len());
    for rule in matched {
        items.push(JsValue::from_handle(build_font_face_object(vm, rule)?));
    }
    let arr = alloc_array(vm, items)?;
    make_resolved_promise(vm, JsValue::from_handle(arr))
}

fn fonts_add(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let face_val = arg(args, 0);
    let Some(rule) = get_this_data::<FontFaceData>(vm, face_val).map(|d| d.rule.clone()) else {
        return Err(type_error(
            "document.fonts.add requires a FontFace instance",
        ));
    };
    if let Some(state) = get_this_data_mut::<FontSetState>(vm, this) {
        state.registry.register(rule);
    }
    Ok(this)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::rc::Rc;

    use ecmar::Realm;

    use crate::css::ColorScheme;
    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::dom_bridge::{DomBridgeState, install_dom_globals};
    use crate::js::dom_extras::{notify_media_query_changes, set_viewport_media};
    use crate::js::ecmar_rt::make_vm_config;
    use crate::js::element::dom_prototypes;

    use super::*;

    fn setup_realm(html: &str) -> (Realm, Rc<RefCell<DomBridgeState>>) {
        let dom = parse_html_chunked(html);
        let state = Rc::new(RefCell::new(DomBridgeState::new(
            dom,
            JsLimits::default(),
            Some("http://127.0.0.1:8080/".to_owned()),
            crate::js::FetchCacheMap::default(),
            HashMap::new(),
            HashMap::new(),
        )));
        let mut realm = Realm::with_config(make_vm_config(JsLimits::default())).unwrap();
        let vm = realm.vm_mut();
        let window = install_dom_globals(vm, Rc::clone(&state)).unwrap();
        let doc = vm
            .get_global("document")
            .and_then(|v| v.as_handle())
            .unwrap();
        let el_proto = dom_prototypes(vm).unwrap().element_proto;
        install_cssom_and_geometry_apis(vm, window, doc, el_proto).unwrap();
        (realm, state)
    }

    #[test]
    fn stylesheet_adopted_and_get_computed_style_cascade() {
        let (mut realm, _state) = setup_realm(
            r#"<!doctype html><html><head><style>
                #box { display: flex; color: #112233; --accent: #abcdef; }
            </style></head><body><div id="box">hi</div></body></html>"#,
        );
        let out = realm
            .eval(
                r##"
                var sheet = new CSSStyleSheet();
                sheet.replaceSync("#box { opacity: 0.5; z-index: 7; }");
                sheet.insertRule("#box { background-color: red; }", 1);
                var countBefore = sheet.cssRules.length;
                sheet.insertRule(".tmp { display: none; }", 0);
                sheet.deleteRule(0);
                document.adoptedStyleSheets = [sheet];
                var cs = window.getComputedStyle(document.getElementById("box"));
                [
                    countBefore,
                    sheet.cssRules.length,
                    cs.display,
                    cs.color,
                    cs.backgroundColor,
                    cs.opacity,
                    cs.zIndex,
                    cs.getPropertyValue("--accent"),
                ].join("|");
                "##,
            )
            .unwrap();
        assert_eq!(
            realm.format_value(out),
            "2|2|flex|rgb(17, 34, 51)|rgb(255, 0, 0)|0.5|7|#abcdef"
        );
    }

    #[test]
    fn match_media_fires_change_on_viewport_update() {
        let (mut realm, _state) = setup_realm("<!doctype html><html><body></body></html>");
        realm
            .eval(
                r#"
                var events = [];
                var mql = window.matchMedia("(max-width: 800px)");
                mql.addEventListener("change", function(e) { events.push(e.matches + ":" + e.type); });
                mql.onchange = function(e) { events.push("on:" + e.matches); };
                var initial = mql.matches;
                "#,
            )
            .unwrap();
        set_viewport_media(realm.vm_mut(), 600.0, 900.0, ColorScheme::Dark).unwrap();
        notify_media_query_changes(realm.vm_mut()).unwrap();
        let res = realm
            .eval("[initial, mql.matches, events.join(',')].join('|')")
            .unwrap();
        assert_eq!(realm.format_value(res), "false|true|on:true,true:change");
    }

    #[test]
    fn layout_geometry_and_hit_testing() {
        let (mut realm, _state) = setup_realm(
            r#"<!doctype html><html><body style="margin:0;padding:0;">
                <div id="p" style="position:relative;left:20px;top:10px;width:200px;height:100px;border:4px solid #000;">
                    <div id="c" style="position:absolute;left:30px;top:15px;width:260px;height:180px;"></div>
                </div>
            </body></html>"#,
        );
        let out = realm
            .eval(
                r#"
                var p = document.getElementById("p");
                var c = document.getElementById("c");
                var r = p.getBoundingClientRect();
                var hit = document.elementFromPoint(40, 30);
                var stack = document.elementsFromPoint(40, 30);
                [
                    r.width, r.height,
                    p.clientWidth, p.clientHeight,
                    p.clientTop, p.clientLeft,
                    c.offsetParent === p,
                    p.scrollWidth >= 260,
                    hit !== null,
                    stack.length >= 2
                ].join("|");
                "#,
            )
            .unwrap();
        assert_eq!(
            realm.format_value(out),
            "200|100|192|92|4|4|true|true|true|true"
        );
    }

    #[test]
    fn flex_column_full_height_map_client_height() {
        let (mut realm, _state) = setup_realm(
            r#"<!doctype html><html><head><style>
                html, body { height: 100%; margin: 0; }
                body { display: flex; flex-direction: column; }
                #header { height: 55px; }
                #map { flex-grow: 1; }
            </style></head><body>
                <div id="header"></div>
                <div id="map"></div>
            </body></html>"#,
        );
        let out = realm
            .eval(
                r#"
                var map = document.getElementById("map");
                var detached = document.createElement("div");
                detached.setAttribute("width", "500");
                detached.setAttribute("height", "400");
                var dr = detached.getBoundingClientRect();
                [map.clientHeight > 600, dr.width, dr.height].join("|");
                "#,
            )
            .unwrap();
        assert_eq!(realm.format_value(out), "true|0|0");
    }

    #[test]
    fn document_fonts_registers_and_checks_faces() {
        let (mut realm, _state) = setup_realm("<!doctype html><html><body></body></html>");
        let out = realm
            .eval(
                r#"
                var ff = new FontFace("BrandSans", "url(/brand.woff2)");
                document.fonts.add(ff);
                [
                    document.fonts.size,
                    document.fonts.status,
                    document.fonts.check("16px BrandSans"),
                    document.fonts.check("16px UnknownFont"),
                    ff.family,
                    ff.status
                ].join("|");
                "#,
            )
            .unwrap();
        assert_eq!(
            realm.format_value(out),
            "1|loaded|true|false|BrandSans|loaded"
        );
    }

    #[test]
    fn document_fonts_load_returns_promise_resolving_to_array() {
        let (mut realm, _state) = setup_realm("<!doctype html><html><body></body></html>");
        realm
            .eval(
                r#"
                var loadedResult = "pending";
                var emptyResult = "pending";
                var ff = new FontFace("Material Symbols Outlined", "url(/icons.woff2)");
                document.fonts.add(ff);
                var p1 = document.fonts.load('normal 1px "Material Symbols Outlined"');
                var p2 = document.fonts.load('16px "NonExistentFont"');
                var isPromise = typeof p1.then === "function";
                p1.then(function(list) {
                    loadedResult = Array.isArray(list) + ":" + list.length + ":" + (list[0] && list[0].family);
                });
                p2.then(function(list) {
                    emptyResult = Array.isArray(list) + ":" + list.length;
                });
                "#,
            )
            .unwrap();
        let _ = realm.drain_microtasks();
        let out = realm
            .eval("[isPromise, loadedResult, emptyResult].join('|')")
            .unwrap();
        assert_eq!(
            realm.format_value(out),
            "true|true:1:Material Symbols Outlined|true:0"
        );
    }

    #[test]
    fn document_stylesheets_exposes_style_elements() {
        let (mut realm, _state) = setup_realm(
            r#"<!doctype html><html><head><style>.a { color: red; }</style></head><body></body></html>"#,
        );
        let out = realm
            .eval("document.styleSheets.length + '|' + document.styleSheets[0].cssRules[0].cssText")
            .unwrap();
        assert_eq!(realm.format_value(out), "1|.a { color: red; }");
    }

    #[test]
    fn style_element_sheet_insert_and_delete_updates_text_content() {
        let (mut realm, _state) = setup_realm(
            r#"<!doctype html><html><head><style id="s"></style></head><body><div id="t"></div></body></html>"#,
        );
        let out = realm
            .eval(
                r##"
                var s = document.getElementById("s");
                var detached = document.createElement("style");
                var div = document.getElementById("t");
                var idx = s.sheet.insertRule("#t { color: red; }", 0);
                var afterInsert = s.textContent + "|" + s.sheet.cssRules.length + "|" + s.sheet.cssRules[0].selectorText;
                var csColor = window.getComputedStyle(div).color;
                s.sheet.deleteRule(0);
                [
                    idx,
                    s.sheet === s.sheet,
                    detached.sheet === null,
                    div.sheet === undefined,
                    afterInsert,
                    csColor,
                    s.sheet.cssRules.length,
                    s.textContent
                ].join("|");
                "##,
            )
            .unwrap();
        assert_eq!(
            realm.format_value(out),
            "0|true|true|true|#t { color: red; }|1|#t|rgb(255, 0, 0)|0|"
        );
    }
}

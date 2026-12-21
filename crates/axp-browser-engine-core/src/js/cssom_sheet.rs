//! CSSOM (`CSSStyleSheet`, `adoptedStyleSheets`, real `getComputedStyle` serialization),
//! CSSOM View layout geometry (`getBoundingClientRect`, `offset*`, `client*`, `scroll*`,
//! `elementFromPoint`, `elementsFromPoint`), and `document.fonts` (`FontFaceSet` / `FontFace`).

use std::any::Any;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::css::{ColorScheme, MediaEnv, compute_styles_with_media_and_extra};
use crate::dom::{NodeKind, SlabDom};
use crate::font_face::{FontFaceLoadState, FontFaceRegistry, FontFaceRule, FontFaceSrc};
use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::dom_extras::current_media_env;
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, arg_str, define_accessor, define_method, define_readonly_prop,
    dom_exception, get_prop, get_this_data, get_this_data_mut, get_vm_data, get_vm_data_mut,
    install_host_data_object, js_bool, js_null, js_num, js_str, js_undef, make_resolved_promise,
    range_error, set_prop, set_vm_data, type_error,
};
use crate::js::element::{ElementHandle, make_element_object, require_live_handle};
use crate::js::iframe::{read_doc_id, with_doc_dom};
use crate::layout::{LayoutTree, Viewport, compute_layout};

const ADOPTED_ROOTS_GLOBAL: &str = "__axp_adopted_sheets_root";
const MAX_CSS_RULES: usize = 4_096;
const MAX_ADOPTED_SHEETS: usize = 64;
const MAX_LAYOUT_CACHE_DOCS: usize = 16;

/// Host data attached to each `CSSStyleSheet` JS object.
#[derive(Debug, Default)]
struct CssStyleSheetData {
    rules: Vec<String>,
    disabled: bool,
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
struct AdoptedSheetsGcRoot {
    sheets: HashMap<Option<u32>, Vec<Handle>>,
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
    family_raw: String,
    source_raw: String,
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
    install_css_stylesheet_ctor(vm, window)?;
    install_adopted_stylesheets_accessor(vm, doc)?;
    install_geometry_apis(vm, doc, el_proto)?;
    install_font_apis(vm, window, doc)?;
    Ok(())
}

/// Return active (non-disabled) CSS rule texts from `document.adoptedStyleSheets` for `doc_id`.
#[must_use]
pub(crate) fn active_adopted_css_for_doc(vm: &Vm, doc_id: Option<u32>) -> Vec<String> {
    let Some(root) = get_vm_data::<AdoptedSheetsState>(vm).and_then(|s| s.gc_root) else {
        return Vec::new();
    };
    let Some(gc) = vm.host_data::<AdoptedSheetsGcRoot>(root) else {
        return Vec::new();
    };
    let Some(handles) = gc.sheets.get(&doc_id) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for &h in handles {
        if let Some(sheet) = vm.host_data::<CssStyleSheetData>(h)
            && !sheet.disabled
            && !sheet.rules.is_empty()
        {
            out.push(sheet.rules.join("\n"));
        }
    }
    out
}

fn ensure_adopted_gc_root(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<AdoptedSheetsState>(vm).and_then(|s| s.gc_root) {
        return Ok(root);
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::new(AdoptedSheetsGcRoot::default()))?;
    vm.set_global(ADOPTED_ROOTS_GLOBAL, JsValue::from_handle(holder));
    set_vm_data(
        vm,
        AdoptedSheetsState {
            gc_root: Some(holder),
        },
    );
    Ok(holder)
}

fn install_css_stylesheet_ctor(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    let (ctor, _proto) = vm.create_constructor(Box::new(css_stylesheet_ctor))?;
    let val = JsValue::from_handle(ctor);
    set_prop(vm, window, "CSSStyleSheet", val)?;
    vm.set_global("CSSStyleSheet", val);
    Ok(())
}

fn css_stylesheet_ctor(vm: &mut Vm, _this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let obj = install_host_data_object(vm, vm.object_proto(), CssStyleSheetData::default())?;
    define_method(vm, obj, "replaceSync", Box::new(sheet_replace_sync))?;
    define_method(vm, obj, "replace", Box::new(sheet_replace))?;
    define_method(vm, obj, "insertRule", Box::new(sheet_insert_rule))?;
    define_method(vm, obj, "deleteRule", Box::new(sheet_delete_rule))?;
    define_accessor(vm, obj, "cssRules", Some(Box::new(sheet_get_rules)), None)?;
    define_accessor(
        vm,
        obj,
        "disabled",
        Some(Box::new(sheet_get_disabled)),
        Some(Box::new(sheet_set_disabled)),
    )?;
    Ok(JsValue::from_handle(obj))
}

fn split_top_level_rules(css: &str) -> Vec<String> {
    let mut rules = Vec::new();
    let mut start = 0usize;
    let mut depth = 0usize;
    for (idx, ch) in css.char_indices() {
        match ch {
            '{' => depth = depth.saturating_add(1),
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    let rule = css[start..=idx].trim();
                    if !rule.is_empty() && rules.len() < MAX_CSS_RULES {
                        rules.push(rule.to_owned());
                    }
                    start = idx + 1;
                }
            }
            ';' if depth == 0 => {
                let stmt = css[start..=idx].trim();
                if !stmt.is_empty() && rules.len() < MAX_CSS_RULES {
                    rules.push(stmt.to_owned());
                }
                start = idx + 1;
            }
            _ => {}
        }
    }
    let tail = css[start..].trim();
    if !tail.is_empty() && rules.len() < MAX_CSS_RULES {
        rules.push(tail.to_owned());
    }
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
    let Some(data) = get_this_data_mut::<CssStyleSheetData>(vm, this) else {
        return Err(type_error("invalid CSSStyleSheet instance"));
    };
    data.rules = parsed;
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
    Ok(js_num(idx as f64))
}

fn sheet_delete_rule(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let n = vm.to_number(arg(args, 0));
    let Some(data) = get_this_data_mut::<CssStyleSheetData>(vm, this) else {
        return Err(type_error("invalid CSSStyleSheet instance"));
    };
    if !n.is_finite() || n < 0.0 || (n as usize) >= data.rules.len() {
        return Err(dom_exception("IndexSizeError", "rule index out of range"));
    }
    data.rules.remove(n as usize);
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
    let arr = alloc_array(vm, items)?;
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
    )
}

fn doc_get_adopted_sheets(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let handles = get_vm_data::<AdoptedSheetsState>(vm)
        .and_then(|s| s.gc_root)
        .and_then(|r| vm.host_data::<AdoptedSheetsGcRoot>(r))
        .and_then(|gc| gc.sheets.get(&doc_id))
        .cloned()
        .unwrap_or_default();
    let vals = handles.into_iter().map(JsValue::from_handle).collect();
    let arr = alloc_array(vm, vals)?;
    Ok(JsValue::from_handle(arr))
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

/// Run `f` against `doc_id`'s DOM with active adopted stylesheets appended as a synthetic `<style>`.
pub(crate) fn with_adopted_dom<R>(
    vm: &Vm,
    doc_id: Option<u32>,
    f: impl FnOnce(&SlabDom, &[String]) -> R,
) -> EcmaResult<R> {
    let adopted = active_adopted_css_for_doc(vm, doc_id);
    with_doc_dom(vm, doc_id, |state| {
        if adopted.is_empty() {
            return f(&state.dom, &adopted);
        }
        let mut cloned = state.dom.clone();
        let style_slot = cloned.alloc_slot(
            NodeKind::Element {
                tag: "style".to_owned(),
            },
            Vec::new(),
        );
        let txt_slot = cloned.alloc_slot(NodeKind::Text(adopted.join("\n")), Vec::new());
        cloned.append_child(style_slot, txt_slot);
        let doc_slot = cloned.document_slot();
        cloned.append_child(doc_slot, style_slot);
        f(&cloned, &adopted)
    })
}

#[derive(PartialEq, Eq)]
struct LayoutCacheKey {
    epoch: u64,
    vw: u32,
    vh: u32,
    media: u64,
    adopted: u64,
}

#[derive(Default)]
struct DocLayoutCache {
    entries: HashMap<Option<u32>, (LayoutCacheKey, Arc<LayoutTree>)>,
}

fn layout_cache_key(env: &MediaEnv, adopted: &[String], epoch: u64) -> LayoutCacheKey {
    let mut mh = DefaultHasher::new();
    env.viewport_width.to_bits().hash(&mut mh);
    env.viewport_height.to_bits().hash(&mut mh);
    u8::from(matches!(env.color_scheme, ColorScheme::Dark)).hash(&mut mh);
    let mut ah = DefaultHasher::new();
    adopted.hash(&mut ah);
    LayoutCacheKey {
        epoch,
        vw: env.viewport_width.to_bits(),
        vh: env.viewport_height.to_bits(),
        media: mh.finish(),
        adopted: ah.finish(),
    }
}

fn store_doc_layout_cache(
    vm: &mut Vm,
    doc_id: Option<u32>,
    key: LayoutCacheKey,
    layout: Arc<LayoutTree>,
) {
    if let Some(cache) = get_vm_data_mut::<DocLayoutCache>(vm) {
        if cache.entries.len() >= MAX_LAYOUT_CACHE_DOCS
            && !cache.entries.contains_key(&doc_id)
            && let Some(evict) = cache.entries.keys().next().copied()
        {
            cache.entries.remove(&evict);
        }
        cache.entries.insert(doc_id, (key, layout));
        return;
    }
    let mut cache = DocLayoutCache::default();
    cache.entries.insert(doc_id, (key, layout));
    set_vm_data(vm, cache);
}

fn compute_doc_layout<R>(
    vm: &mut Vm,
    doc_id: Option<u32>,
    f: impl FnOnce(&SlabDom, &LayoutTree) -> R,
) -> EcmaResult<R> {
    let env = current_media_env(vm);
    let adopted = active_adopted_css_for_doc(vm, doc_id);
    let hit_or_miss = with_doc_dom(vm, doc_id, |state| {
        let key = layout_cache_key(&env, &adopted, state.dom.mutation_epoch());
        if let Some((_, tree)) = get_vm_data::<DocLayoutCache>(vm)
            .and_then(|c| c.entries.get(&doc_id))
            .filter(|(k, _)| *k == key)
        {
            return Ok(f(&state.dom, tree));
        }
        let vp = Viewport {
            width: env.viewport_width,
            height: env.viewport_height,
            scroll_x: 0.0,
            scroll_y: 0.0,
        };
        let extra: Vec<&str> = adopted.iter().map(String::as_str).collect();
        let styles = compute_styles_with_media_and_extra(&state.dom, &env, &extra);
        let tree = Arc::new(compute_layout(&state.dom, &styles, vp));
        let out = f(&state.dom, &tree);
        Err((key, tree, out))
    })?;
    match hit_or_miss {
        Ok(out) => Ok(out),
        Err((key, tree, out)) => {
            store_doc_layout_cache(vm, doc_id, key, tree);
            Ok(out)
        }
    }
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
    let env = current_media_env(vm);
    let (sx, sy) = with_bridge(vm, |s| s.scroll_to.unwrap_or((0.0, 0.0))).unwrap_or((0.0, 0.0));
    let (x, y, w, h) = compute_doc_layout(vm, handle.doc_id, |dom, tree| {
        let (rx, ry, mut rw, mut rh) = tree
            .bounding_client_rect(handle.slot, sx, sy)
            .map_or((0.0, 0.0, 0.0, 0.0), |r| (r.x, r.y, r.width, r.height));
        if let Some(node) = dom.get(handle.slot) {
            rw = rw.max(fallback_dim(node, true, &env));
            rh = rh.max(fallback_dim(node, false, &env));
        }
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

fn is_root_box(node: &crate::dom::NodeSlot) -> bool {
    node.tag()
        .is_some_and(|t| t.eq_ignore_ascii_case("body") || t.eq_ignore_ascii_case("html"))
}

fn fallback_dim(node: &crate::dom::NodeSlot, is_width: bool, env: &crate::css::MediaEnv) -> f32 {
    let attr_name = if is_width { "width" } else { "height" };
    if let Some(attr_px) = node
        .attr(attr_name)
        .and_then(|s| s.trim().trim_end_matches("px").parse::<f32>().ok())
        .filter(|&v| v > 0.0)
    {
        return attr_px;
    }
    if is_root_box(node) {
        return if is_width {
            env.viewport_width
        } else {
            env.viewport_height
        };
    }
    0.0
}

fn el_metric(vm: &mut Vm, this: JsValue, kind: u8) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let env = current_media_env(vm);
    let val = compute_doc_layout(vm, handle.doc_id, |dom, tree| {
        let raw = match kind {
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
        .unwrap_or(0.0);
        if !matches!(kind, 2 | 3 | 6 | 7 | 8 | 9) {
            return raw;
        }
        let is_width = matches!(kind, 2 | 6 | 8);
        dom.get(handle.slot)
            .map_or(raw, |node| raw.max(fallback_dim(node, is_width, &env)))
    })?;
    Ok(js_num(f64::from(val)))
}

fn el_offset_parent(vm: &mut Vm, this: JsValue, _a: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let parent = compute_doc_layout(vm, handle.doc_id, |dom, tree| {
        let pslot = tree.offset_metrics(handle.slot)?.offset_parent_slot?;
        let node = dom.get(pslot)?;
        Some(ElementHandle {
            slot: node.slot_index,
            generation: node.generation,
            doc_id: handle.doc_id,
        })
    })?;
    match parent {
        Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
        None => Ok(js_null()),
    }
}

fn doc_element_from_point(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let x = vm.to_number(arg(args, 0)) as f32;
    let y = vm.to_number(arg(args, 1)) as f32;
    let hit = compute_doc_layout(vm, doc_id, |dom, tree| {
        let slot = tree.element_from_point(x, y)?;
        let node = dom.get(slot)?;
        Some(ElementHandle {
            slot: node.slot_index,
            generation: node.generation,
            doc_id,
        })
    })?;
    match hit {
        Some(h) => Ok(JsValue::from_handle(make_element_object(h, vm)?)),
        None => Ok(js_null()),
    }
}

fn doc_elements_from_point(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let x = vm.to_number(arg(args, 0)) as f32;
    let y = vm.to_number(arg(args, 1)) as f32;
    let hits = compute_doc_layout(vm, doc_id, |dom, tree| {
        tree.elements_from_point(x, y)
            .into_iter()
            .filter_map(|slot| {
                let node = dom.get(slot)?;
                Some(ElementHandle {
                    slot: node.slot_index,
                    generation: node.generation,
                    doc_id,
                })
            })
            .collect::<Vec<_>>()
    })?;
    let mut vals = Vec::with_capacity(hits.len());
    for h in hits {
        vals.push(JsValue::from_handle(make_element_object(h, vm)?));
    }
    Ok(JsValue::from_handle(alloc_array(vm, vals)?))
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
    define_method(vm, set_obj, "add", Box::new(fonts_add))?;
    define_readonly_prop(vm, doc, "fonts", JsValue::from_handle(set_obj))?;
    Ok(())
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
        family: family.clone(),
        sources: vec![FontFaceSrc::Url {
            url: source.clone(),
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
    let obj = install_host_data_object(
        vm,
        vm.object_proto(),
        FontFaceData {
            rule,
            family_raw: family.clone(),
            source_raw: source,
        },
    )?;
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
    Ok(JsValue::from_handle(obj))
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
        let _ = (&d.family_raw, &d.source_raw);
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
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
        )));
        let mut realm = Realm::with_config(make_vm_config(JsLimits::default(), None)).unwrap();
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
}

//! CSS media query evaluation and `window.matchMedia` / `MediaQueryList` state.

use std::any::Any;
use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, HeapKind, HostData, JsValue, Vm};

use crate::css::{ColorScheme, MediaEnv};
use crate::js::ecmar_rt::{
    alloc_object, arg, arg_str, define_accessor, define_method, define_readonly_prop, get_prop,
    get_this_data, get_vm_data, get_vm_data_mut, install_host_data_object, js_bool, js_null,
    js_str, js_undef, pin_internal_gc_root, set_prop, set_vm_data,
};
use crate::js::iframe_lifecycle::{active_doc_id, call_in_doc};

pub(super) const DEFAULT_VIEWPORT_WIDTH: f64 = 1280.0;
pub(super) const DEFAULT_VIEWPORT_HEIGHT: f64 = 720.0;
const MAX_MQL_ENTRIES: usize = 256;
const MAX_MQL_LISTENERS: usize = 64;

#[derive(Default)]
struct MqlGcRoots {
    objects: HashMap<u64, JsValue>,
    listeners: Vec<JsValue>,
}

impl HostData for MqlGcRoots {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for &obj in self.objects.values() {
            visitor(obj);
        }
        for &cb in &self.listeners {
            visitor(cb);
        }
    }
}

struct MqlEntry {
    id: u64,
    doc_id: Option<u32>,
    media: String,
    matches: bool,
    listeners: Vec<JsValue>,
}

struct MediaQueryStore {
    viewport_width: f64,
    viewport_height: f64,
    color_scheme: ColorScheme,
    next_id: u64,
    entries: Vec<MqlEntry>,
    gc_root: Option<Handle>,
}

impl Default for MediaQueryStore {
    fn default() -> Self {
        Self {
            viewport_width: DEFAULT_VIEWPORT_WIDTH,
            viewport_height: DEFAULT_VIEWPORT_HEIGHT,
            color_scheme: ColorScheme::Light,
            next_id: 1,
            entries: Vec::new(),
            gc_root: None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct MqlHandle {
    id: u64,
}

impl HostData for MqlHandle {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

pub(super) fn ensure_mql_store(vm: &mut Vm) {
    if get_vm_data::<MediaQueryStore>(vm).is_none() {
        set_vm_data(vm, MediaQueryStore::default());
    }
}

fn ensure_mql_gc_root(vm: &mut Vm) -> EcmaResult<Handle> {
    ensure_mql_store(vm);
    if let Some(root) = get_vm_data::<MediaQueryStore>(vm).and_then(|s| s.gc_root) {
        return Ok(root);
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::new(MqlGcRoots::default()))?;
    pin_internal_gc_root(vm, holder);
    if let Some(store) = get_vm_data_mut::<MediaQueryStore>(vm) {
        store.gc_root = Some(holder);
    }
    Ok(holder)
}

fn sync_mql_gc_listeners(vm: &mut Vm) {
    let Some(store) = get_vm_data::<MediaQueryStore>(vm) else {
        return;
    };
    let Some(root) = store.gc_root else {
        return;
    };
    let all_listeners: Vec<JsValue> = store
        .entries
        .iter()
        .flat_map(|e| e.listeners.iter().copied())
        .collect();
    if let Some(roots) = vm.host_data_mut::<MqlGcRoots>(root) {
        roots.listeners = all_listeners;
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

/// Evict `MediaQueryList` entries and listener GC roots belonging to child iframe `doc_id`.
pub(crate) fn evict_doc_media_queries(vm: &mut Vm, doc_id: u32) {
    let (removed_ids, remaining_listeners, gc_root) = {
        let Some(store) = get_vm_data_mut::<MediaQueryStore>(vm) else {
            return;
        };
        let mut removed = Vec::new();
        store.entries.retain(|e| {
            if e.doc_id == Some(doc_id) {
                removed.push(e.id);
                false
            } else {
                true
            }
        });
        if removed.is_empty() {
            return;
        }
        let listeners: Vec<JsValue> = store
            .entries
            .iter()
            .flat_map(|e| e.listeners.iter().copied())
            .collect();
        (removed, listeners, store.gc_root)
    };
    if let Some(root) = gc_root
        && let Some(roots) = vm.host_data_mut::<MqlGcRoots>(root)
    {
        for id in removed_ids {
            roots.objects.remove(&id);
        }
        roots.listeners = remaining_listeners;
    }
}

/// Return the active document's viewport `(width, height)` in CSS pixels.
#[must_use]
pub(crate) fn active_viewport_size(vm: &Vm) -> (f64, f64) {
    let from_tree = crate::js::dom_bridge::with_bridge(vm, |state| {
        let fid = state
            .frame_tree
            .frame_id_for_doc(state.active_doc)
            .unwrap_or_else(|| state.frame_tree.root_frame_id());
        state.frame_tree.node(fid).map(|n| n.viewport_size)
    })
    .ok()
    .flatten();
    if let Some((w, h)) = from_tree
        && w > 0
        && h > 0
    {
        return (f64::from(w), f64::from(h));
    }
    let store = get_vm_data::<MediaQueryStore>(vm);
    let w = store.map_or(DEFAULT_VIEWPORT_WIDTH, |s| s.viewport_width);
    let h = store.map_or(DEFAULT_VIEWPORT_HEIGHT, |s| s.viewport_height);
    (w, h)
}

/// Synchronize bare global `innerWidth`, `innerHeight`, `outerWidth`, and `outerHeight`
/// with the active document's viewport size.
pub(crate) fn sync_active_viewport_globals(vm: &mut Vm) {
    let (w, h) = active_viewport_size(vm);
    let wv = crate::js::ecmar_rt::js_num(w);
    let hv = crate::js::ecmar_rt::js_num(h);
    vm.set_global("innerWidth", wv);
    vm.set_global("innerHeight", hv);
    vm.set_global("outerWidth", wv);
    vm.set_global("outerHeight", hv);
}

/// Return the current viewport and color-scheme [`MediaEnv`] for `vm`.
#[must_use]
pub(crate) fn current_media_env(vm: &Vm) -> MediaEnv {
    let (w, h) = active_viewport_size(vm);
    let store = get_vm_data::<MediaQueryStore>(vm);
    MediaEnv {
        viewport_width: w as f32,
        viewport_height: h as f32,
        color_scheme: store.map_or(ColorScheme::Light, |s| s.color_scheme),
    }
}

/// Update viewport dimensions and color scheme, then fire `change` events on flipped queries.
#[allow(dead_code)]
pub(crate) fn set_viewport_media(
    vm: &mut Vm,
    width: f64,
    height: f64,
    color_scheme: ColorScheme,
) -> EcmaResult<()> {
    ensure_mql_store(vm);
    let w = if width.is_finite() && width > 0.0 {
        width
    } else {
        DEFAULT_VIEWPORT_WIDTH
    };
    let h = if height.is_finite() && height > 0.0 {
        height
    } else {
        DEFAULT_VIEWPORT_HEIGHT
    };
    if let Some(store) = get_vm_data_mut::<MediaQueryStore>(vm) {
        store.viewport_width = w;
        store.viewport_height = h;
        store.color_scheme = color_scheme;
    }
    let _ = crate::js::dom_bridge::with_bridge(vm, |state| {
        let fid = state
            .frame_tree
            .frame_id_for_doc(state.active_doc)
            .unwrap_or_else(|| state.frame_tree.root_frame_id());
        state
            .frame_tree
            .set_viewport_size(fid, (w.round() as u32, h.round() as u32));
    });
    sync_active_viewport_globals(vm);
    notify_media_query_changes(vm)
}

type MediaQueryChange = (
    u64,
    Option<u32>,
    String,
    bool,
    Vec<JsValue>,
    Option<JsValue>,
);

/// Re-evaluate all registered `MediaQueryList` objects and dispatch `change` events on flips.
pub(crate) fn notify_media_query_changes(vm: &mut Vm) -> EcmaResult<()> {
    let env = current_media_env(vm);
    let mut changed: Vec<MediaQueryChange> = Vec::new();
    let root = {
        let Some(store) = get_vm_data_mut::<MediaQueryStore>(vm) else {
            return Ok(());
        };
        let w = f64::from(env.viewport_width);
        let h = f64::from(env.viewport_height);
        for entry in &mut store.entries {
            let now = eval_media_query(&entry.media, w, h, env.color_scheme);
            if now != entry.matches {
                entry.matches = now;
                changed.push((
                    entry.id,
                    entry.doc_id,
                    entry.media.clone(),
                    now,
                    entry.listeners.clone(),
                    None,
                ));
            }
        }
        store.gc_root
    };
    if let Some(root_handle) = root
        && let Some(roots) = vm.host_data::<MqlGcRoots>(root_handle)
    {
        for item in &mut changed {
            item.5 = roots.objects.get(&item.0).copied();
        }
    }
    for (_id, doc_id, media, matches, listeners, mql_opt) in changed {
        let ev = alloc_object(vm)?;
        let type_val = js_str(vm, "change")?;
        let media_val = js_str(vm, &media)?;
        define_readonly_prop(vm, ev, "type", type_val)?;
        define_readonly_prop(vm, ev, "media", media_val)?;
        define_readonly_prop(vm, ev, "matches", js_bool(matches))?;
        let this_val = mql_opt.unwrap_or_else(js_undef);
        if let Some(mql_val) = mql_opt {
            define_readonly_prop(vm, ev, "target", mql_val)?;
            define_readonly_prop(vm, ev, "currentTarget", mql_val)?;
            if let Some(mql_h) = mql_val.as_handle()
                && let Ok(onchange) = get_prop(vm, mql_h, "onchange")
                && is_callable(onchange)
            {
                let _ = call_in_doc(vm, doc_id, onchange, this_val, &[JsValue::from_handle(ev)])?;
            }
        }
        for cb in listeners {
            if is_callable(cb) {
                crate::js::events::invoke_event_listener_in_doc(
                    vm,
                    doc_id,
                    cb,
                    this_val,
                    JsValue::from_handle(ev),
                )?;
            }
        }
    }
    Ok(())
}

/// Evaluate a CSS media query list against viewport dimensions and color scheme.
fn eval_media_query(query: &str, width: f64, height: f64, scheme: ColorScheme) -> bool {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() || q == "all" || q == "screen" {
        return true;
    }
    q.split(',')
        .map(str::trim)
        .any(|branch| eval_media_branch(branch, width, height, scheme))
}

fn eval_media_branch(branch: &str, width: f64, height: f64, scheme: ColorScheme) -> bool {
    if branch.is_empty() {
        return false;
    }
    let (negated, rest) = match branch.strip_prefix("not ") {
        Some(r) => (true, r.trim()),
        None => (false, branch),
    };
    let rest = rest.strip_prefix("only ").map_or(rest, str::trim);
    let mut matched = true;
    for part in rest.split(" and ").map(str::trim) {
        if part.is_empty() {
            continue;
        }
        let atom_ok = match part {
            "all" | "screen" => true,
            "print" => false,
            _ => eval_media_feature(part, width, height, scheme),
        };
        if !atom_ok {
            matched = false;
            break;
        }
    }
    if negated { !matched } else { matched }
}

fn eval_media_feature(part: &str, width: f64, height: f64, scheme: ColorScheme) -> bool {
    let inner = part.trim_start_matches('(').trim_end_matches(')').trim();
    let Some((feature, raw_val)) = inner.split_once(':') else {
        return false;
    };
    let feature = feature.trim();
    let val = raw_val.trim();
    match feature {
        "orientation" => match val {
            "landscape" => width >= height,
            "portrait" => height > width,
            _ => false,
        },
        "max-width" | "max-device-width" => parse_px(val).is_some_and(|limit| width <= limit),
        "min-width" | "min-device-width" => parse_px(val).is_some_and(|limit| width >= limit),
        "max-height" | "max-device-height" => parse_px(val).is_some_and(|limit| height <= limit),
        "min-height" | "min-device-height" => parse_px(val).is_some_and(|limit| height >= limit),
        "prefers-reduced-motion" => val == "no-preference",
        "prefers-color-scheme" => match val {
            "light" => scheme == ColorScheme::Light,
            "dark" => scheme == ColorScheme::Dark,
            _ => false,
        },
        _ => false,
    }
}

fn parse_px(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    if let Some(em) = trimmed
        .strip_suffix("rem")
        .or_else(|| trimmed.strip_suffix("em"))
    {
        return em
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .map(|v| v * 16.0);
    }
    trimmed
        .trim_end_matches("px")
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
}

pub(super) fn window_match_media(
    vm: &mut Vm,
    _this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let media = arg_str(vm, args, 0);
    let env = current_media_env(vm);
    let matches = eval_media_query(
        &media,
        f64::from(env.viewport_width),
        f64::from(env.viewport_height),
        env.color_scheme,
    );
    let root = ensure_mql_gc_root(vm)?;
    let active_doc = active_doc_id(vm);
    let id = match get_vm_data_mut::<MediaQueryStore>(vm) {
        Some(store) => {
            let id = store.next_id;
            store.next_id = store.next_id.saturating_add(1);
            if store.entries.len() < MAX_MQL_ENTRIES {
                store.entries.push(MqlEntry {
                    id,
                    doc_id: active_doc,
                    media: media.clone(),
                    matches,
                    listeners: Vec::new(),
                });
            }
            id
        }
        None => 0,
    };

    let media_val = js_str(vm, &media)?;
    let mql_proto = crate::js::idl_core_ctors::core_iface_proto(vm, "MediaQueryList")
        .or_else(|| vm.object_proto());
    let mql = install_host_data_object(vm, mql_proto, MqlHandle { id })?;
    define_readonly_prop(vm, mql, "media", media_val)?;
    define_accessor(vm, mql, "matches", Some(Box::new(mql_get_matches)), None)?;
    set_prop(vm, mql, "onchange", js_null())?;
    define_method(vm, mql, "addListener", Box::new(mql_add_listener))?;
    define_method(vm, mql, "removeListener", Box::new(mql_remove_listener))?;
    define_method(
        vm,
        mql,
        "addEventListener",
        Box::new(mql_add_event_listener),
    )?;
    define_method(
        vm,
        mql,
        "removeEventListener",
        Box::new(mql_remove_event_listener),
    )?;
    let mql_val = JsValue::from_handle(mql);
    if id != 0
        && let Some(roots) = vm.host_data_mut::<MqlGcRoots>(root)
    {
        roots.objects.insert(id, mql_val);
    }
    Ok(mql_val)
}

fn mql_get_matches(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let Some(handle) = get_this_data::<MqlHandle>(vm, this) else {
        return Ok(js_bool(false));
    };
    let matches = get_vm_data::<MediaQueryStore>(vm)
        .and_then(|s| s.entries.iter().find(|e| e.id == handle.id))
        .is_some_and(|e| e.matches);
    Ok(js_bool(matches))
}

fn add_mql_cb(vm: &mut Vm, this: JsValue, cb: JsValue) {
    if cb.is_nullish() || !crate::js::events::is_valid_listener(cb) {
        return;
    }
    let Some(id) = get_this_data::<MqlHandle>(vm, this).map(|h| h.id) else {
        return;
    };
    if let Some(store) = get_vm_data_mut::<MediaQueryStore>(vm)
        && let Some(entry) = store.entries.iter_mut().find(|e| e.id == id)
        && entry.listeners.len() < MAX_MQL_LISTENERS
        && !entry.listeners.contains(&cb)
    {
        entry.listeners.push(cb);
    }
    sync_mql_gc_listeners(vm);
}

fn remove_mql_cb(vm: &mut Vm, this: JsValue, cb: JsValue) {
    let Some(id) = get_this_data::<MqlHandle>(vm, this).map(|h| h.id) else {
        return;
    };
    if let Some(store) = get_vm_data_mut::<MediaQueryStore>(vm)
        && let Some(entry) = store.entries.iter_mut().find(|e| e.id == id)
    {
        entry.listeners.retain(|existing| *existing != cb);
    }
    sync_mql_gc_listeners(vm);
}

fn mql_add_listener(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    add_mql_cb(vm, this, arg(args, 0));
    Ok(js_undef())
}

fn mql_remove_listener(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    remove_mql_cb(vm, this, arg(args, 0));
    Ok(js_undef())
}

fn mql_add_event_listener(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    if arg_str(vm, args, 0) == "change" {
        add_mql_cb(vm, this, arg(args, 1));
    }
    Ok(js_undef())
}

fn mql_remove_event_listener(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    if arg_str(vm, args, 0) == "change" {
        remove_mql_cb(vm, this, arg(args, 1));
    }
    Ok(js_undef())
}

//! Child `<iframe>` window-global swap and restore for isolated script evaluation.

use std::any::Any;
use std::collections::HashSet;

use ecmar::heap::CellRef;
use ecmar::{EcmaResult, Handle, HostData, JsValue, PropertyDescriptor, PropertyKind, Vm};

use crate::dom::SlabDom;
use crate::js::blob::evict_doc_blobs;
use crate::js::class_list::evict_doc_class_lists;
use crate::js::cssom_sheet::cleanup_doc_cssom;
use crate::js::dom_bridge::with_bridge;
use crate::js::dom_constructors::clear_doc_custom_elements;
use crate::js::dom_extras::{
    evict_doc_dataset_proxies, evict_doc_media_queries, evict_doc_style_proxies,
    invalidate_computed_style_cache,
};
use crate::js::ecmar_rt::{evict_wrappers_where, get_prop, get_vm_data, set_vm_data};
use crate::js::events::remove_doc_listeners;
use crate::js::fetch_api::cancel_doc_fetches;
use crate::js::focus_forms::{
    cancel_doc_idle_callbacks, evict_doc_focus, evict_doc_form_control_state, evict_doc_selection,
};
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::iframe::{
    child_window_store, child_window_store_mut, ensure_child_frame_doc,
    get_or_create_child_document, get_or_create_child_window, is_iframe_tag, swap_active_doc,
};
use crate::js::iframe_nav::wrap_frame_window_proxy;
use crate::js::observer::remove_doc_observers;
use crate::js::web_apis::cancel_doc_timers;
use crate::js::web_std::{cancel_doc_raf_and_microtasks, evict_doc_canvas_contexts};

const MAX_REMOVED_SCAN_NODES: usize = 65_536;
const PRISTINE_PROTOTYPES_GLOBAL: &str = "__axp_pristine_prototypes";
const PRISTINE_PROTO_CTORS: &str = "\
    Object Function Array String Number Boolean Error RegExp Date Map Set \
    EventTarget Node Element HTMLElement Document Window CharacterData Text \
    DocumentFragment ShadowRoot Event CustomEvent Promise XMLHttpRequest \
    MutationObserver ResizeObserver IntersectionObserver AbortSignal MessagePort WebSocket";

const PRISTINE_STATIC_PROPS: &[(&str, &str)] = &[
    ("Date", "now parse UTC"),
    ("Math", "random"),
    (
        "Promise",
        "resolve reject all race allSettled any withResolvers",
    ),
    (
        "Object",
        "defineProperty defineProperties create assign keys values entries getOwnPropertyDescriptor getPrototypeOf setPrototypeOf",
    ),
    ("Array", "from isArray of"),
    ("JSON", "parse stringify"),
    (
        "Reflect",
        "get set apply construct defineProperty deleteProperty",
    ),
];

struct PristinePrototypesRoot(Handle);

#[derive(Clone)]
struct ProtoSnapshotEntry {
    handle: Handle,
    props: Vec<(String, JsValue, PropertyDescriptor)>,
    frozen: bool,
    extensible: bool,
}

fn own_keys_of(vm: &Vm, handle: Handle) -> Vec<String> {
    let Some(obj) = vm.heap.obj(handle) else {
        return Vec::new();
    };
    if let Some(dict) = obj.dict() {
        return dict
            .entries
            .iter()
            .filter(|(k, _, _)| !k.is_private())
            .map(|(k, _, _)| vm.shapes.key_name(*k).into_owned())
            .collect();
    }
    vm.shapes
        .keys(obj.shape())
        .iter()
        .filter(|k| !k.is_private())
        .map(|k| vm.shapes.key_name(*k).into_owned())
        .collect()
}

fn trace_descriptor(desc: &PropertyDescriptor, visitor: &mut dyn FnMut(JsValue)) {
    if let PropertyKind::Accessor { getter, setter } = desc.kind {
        if let Some(g) = getter {
            visitor(g);
        }
        if let Some(s) = setter {
            visitor(s);
        }
    }
}

struct PristinePrototypes {
    entries: Vec<ProtoSnapshotEntry>,
    static_props: Vec<(JsValue, &'static str, JsValue)>,
}

impl HostData for PristinePrototypes {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for entry in &self.entries {
            visitor(JsValue::from_handle(entry.handle));
            for (_, val, desc) in &entry.props {
                visitor(*val);
                trace_descriptor(desc, visitor);
            }
        }
        for &(owner, _, val) in &self.static_props {
            visitor(owner);
            visitor(val);
        }
    }
}

/// Capture GC-rooted snapshots of intrinsic DOM and Web API prototypes before page scripts run.
pub(crate) fn snapshot_pristine_prototypes(vm: &mut Vm) -> EcmaResult<()> {
    let mut seen = HashSet::new();
    let mut entries = Vec::with_capacity(32);
    for ctor_name in PRISTINE_PROTO_CTORS.split_ascii_whitespace() {
        let Some(ctor_val) = vm.get_global(ctor_name) else {
            continue;
        };
        if ctor_val.as_handle().is_none() {
            continue;
        }
        let Ok(proto_val) = vm.get_property(ctor_val, "prototype") else {
            continue;
        };
        let Some(proto_handle) = proto_val.as_handle() else {
            continue;
        };
        if !seen.insert(proto_handle) {
            continue;
        }
        let Some((frozen, extensible)) = vm
            .heap
            .obj(proto_handle)
            .map(|obj| (obj.frozen(), obj.extensible()))
        else {
            continue;
        };
        let keys = own_keys_of(vm, proto_handle);
        let mut props = Vec::with_capacity(keys.len());
        for key in keys {
            if let Some((val, desc)) =
                vm.heap
                    .get_property_descriptor(proto_handle, &key, &vm.shapes)
            {
                props.push((key, val, desc));
            }
        }
        entries.push(ProtoSnapshotEntry {
            handle: proto_handle,
            props,
            frozen,
            extensible,
        });
    }
    let mut static_props = Vec::new();
    for &(global_name, prop_list) in PRISTINE_STATIC_PROPS {
        let Some(owner) = vm.get_global(global_name) else {
            continue;
        };
        if owner.as_handle().is_none() {
            continue;
        }
        for prop_name in prop_list.split_ascii_whitespace() {
            if let Ok(val) = vm.get_property(owner, prop_name)
                && !val.is_undefined()
            {
                static_props.push((owner, prop_name, val));
            }
        }
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(
        holder,
        Box::new(PristinePrototypes {
            entries,
            static_props,
        }),
    )?;
    vm.set_global(PRISTINE_PROTOTYPES_GLOBAL, JsValue::from_handle(holder));
    set_vm_data(vm, PristinePrototypesRoot(holder));
    Ok(())
}

/// Restore snapshotted intrinsic prototypes to discard monkey-patches from torn-down iframes.
pub(crate) fn restore_pristine_prototypes(vm: &mut Vm) {
    let Some(root) = get_vm_data::<PristinePrototypesRoot>(vm).map(|r| r.0) else {
        return;
    };
    let Some((entries, static_props)) = vm
        .host_data::<PristinePrototypes>(root)
        .map(|store| (store.entries.clone(), store.static_props.clone()))
    else {
        return;
    };
    for (owner, prop_name, orig_val) in static_props {
        let _ = vm.set_property(owner, prop_name, orig_val);
    }
    for entry in entries {
        if let Some(mut obj) = vm.heap.obj_mut(entry.handle) {
            obj.set_frozen(false);
            obj.set_extensible(true);
        } else {
            continue;
        }
        let saved_keys: HashSet<&str> = entry.props.iter().map(|(k, _, _)| k.as_str()).collect();
        for key in own_keys_of(vm, entry.handle) {
            if !saved_keys.contains(key.as_str()) {
                let _ = vm.heap.remove_property(entry.handle, &key, &mut vm.shapes);
            }
        }
        for (key, val, desc) in entry.props {
            let _ = vm
                .heap
                .define_property(entry.handle, &key, val, desc, &mut vm.shapes);
        }
        if let Some(mut obj) = vm.heap.obj_mut(entry.handle) {
            obj.set_frozen(entry.frozen);
            obj.set_extensible(entry.extensible);
        }
    }
}

/// Mirror a child `window`/`globalThis` property assignment onto the parent VM global
/// scope while recording the original parent value for later restoration.
pub(crate) fn mirror_child_global_set(
    vm: &mut Vm,
    target_doc_id: Option<u32>,
    key: String,
    val: JsValue,
) {
    if key.starts_with("__axp_") {
        return;
    }
    if let Some(doc_id) = target_doc_id {
        let prev = vm.get_global(&key).filter(|v| !v.is_undefined());
        record_child_owned_global(vm, doc_id, key.clone(), prev);
    }
    vm.set_global(key, val);
}

/// Record a parent-VM global written by child iframe `doc_id` so it can be restored
/// or cleared when the iframe navigates or is torn down.
pub(crate) fn record_child_owned_global(
    vm: &mut Vm,
    doc_id: u32,
    key: String,
    prev: Option<JsValue>,
) {
    if is_fixed_child_prop(&key) {
        return;
    }
    if let Some(store) = child_window_store_mut(vm) {
        store
            .owned_globals
            .entry(doc_id)
            .or_default()
            .entry(key)
            .or_insert(prev);
    }
}

/// Restore or clear all parent-VM globals previously written by child iframe `doc_id`.
pub(crate) fn restore_child_owned_globals(vm: &mut Vm, doc_id: u32) {
    let owned = child_window_store_mut(vm).and_then(|s| s.owned_globals.remove(&doc_id));
    if let Some(owned) = owned {
        for (key, prev) in owned {
            restore_global(vm, &key, prev);
        }
    }
}

/// Evict wrappers, timers, rAF/microtasks, DOM listeners, custom elements, and cached
/// window/document objects belonging to child iframe `doc_id`, and restore pristine prototypes.
pub(crate) fn cleanup_child_frame_state(vm: &mut Vm, doc_id: u32) {
    restore_child_owned_globals(vm, doc_id);
    evict_wrappers_where(vm, |(d, _, _)| *d == Some(doc_id));
    evict_doc_class_lists(vm, doc_id);
    evict_doc_style_proxies(vm, doc_id);
    evict_doc_dataset_proxies(vm, doc_id);
    evict_doc_media_queries(vm, doc_id);
    evict_doc_canvas_contexts(vm, doc_id);
    evict_doc_form_control_state(vm, doc_id);
    evict_doc_blobs(vm, doc_id);
    evict_doc_focus(vm, doc_id);
    evict_doc_selection(vm, doc_id);
    remove_doc_observers(vm, doc_id);
    cleanup_doc_cssom(vm, doc_id);
    invalidate_computed_style_cache(vm, doc_id);
    cancel_doc_timers(vm, doc_id);
    cancel_doc_raf_and_microtasks(vm, doc_id);
    crate::js::web_xr::evict_doc_xr_sessions(vm, doc_id);
    cancel_doc_idle_callbacks(vm, doc_id);
    cancel_doc_fetches(vm, doc_id);
    remove_doc_listeners(vm, doc_id);
    clear_doc_custom_elements(vm, doc_id);
    let _ = with_bridge(vm, |state| {
        state.dom_indices.remove(&Some(doc_id));
        state
            .element_namespaces
            .retain(|(d, _, _), _| *d != Some(doc_id));
    });
    let removed_window = if let Some(store) = child_window_store_mut(vm) {
        let win = store.windows.remove(&doc_id).map(|(_, h)| h);
        let proxy = store.window_proxies.remove(&doc_id).map(|(_, h)| h);
        store.documents.remove(&doc_id);
        proxy.or(win)
    } else {
        None
    };
    #[cfg(debug_assertions)]
    if let Some(win_handle) = removed_window {
        crate::js::iframe_leak_check::record_removed_iframe_window(
            vm,
            doc_id,
            String::new(),
            win_handle,
        );
    }
    #[cfg(not(debug_assertions))]
    let _ = removed_window;
    let _ = vm.evict_modules_with_prefix(&format!("axp-frame://{doc_id}/"));
    restore_pristine_prototypes(vm);
}

/// Collect `(slot, generation)` for every `<iframe>` element inside `roots` (inclusive).
pub(crate) fn collect_removed_iframes(dom: &SlabDom, roots: &[u32]) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    let mut stack: Vec<u32> = roots.to_vec();
    let mut visited = 0usize;
    while let Some(slot) = stack.pop() {
        if visited >= MAX_REMOVED_SCAN_NODES {
            break;
        }
        visited = visited.saturating_add(1);
        let Some(node) = dom.get(slot) else {
            continue;
        };
        if node.tag().is_some_and(is_iframe_tag) {
            out.push((slot, node.generation));
        }
        if let Some(sr) = node.shadow_root {
            stack.push(sr);
        }
        stack.extend(node.children.iter().copied());
    }
    out
}

/// Collect and tear down any `<iframe>` elements inside `roots` (inclusive) in `doc_id`.
pub(crate) fn cleanup_iframes_in_subtree(vm: &mut Vm, doc_id: Option<u32>, roots: &[u32]) {
    let Ok(iframes) = with_bridge(vm, |state| {
        if state.child_frames.is_empty() {
            return Vec::new();
        }
        let prev = swap_active_doc(state, doc_id);
        let found = collect_removed_iframes(&state.dom, roots);
        let _ = swap_active_doc(state, prev);
        found
    }) else {
        return;
    };
    cleanup_removed_iframes(vm, doc_id, &iframes);
}

/// Collect and tear down any `<iframe>` elements among `parent`'s descendants in `doc_id`.
pub(crate) fn cleanup_iframes_in_children(vm: &mut Vm, doc_id: Option<u32>, parent: u32) {
    let Ok(iframes) = with_bridge(vm, |state| {
        if state.child_frames.is_empty() {
            return Vec::new();
        }
        let prev = swap_active_doc(state, doc_id);
        let kids = state
            .dom
            .get(parent)
            .map_or_else(Vec::new, |n| n.children.clone());
        let found = collect_removed_iframes(&state.dom, &kids);
        let _ = swap_active_doc(state, prev);
        found
    }) else {
        return;
    };
    cleanup_removed_iframes(vm, doc_id, &iframes);
}

/// Tear down child browsing context state for removed `<iframe>` elements and descendants.
pub(crate) fn cleanup_removed_iframes(
    vm: &mut Vm,
    parent_doc_id: Option<u32>,
    iframes: &[(u32, u32)],
) {
    if iframes.is_empty() {
        return;
    }
    let mut queue: Vec<(u32, Option<u32>)> = Vec::with_capacity(iframes.len());
    for &(slot, generation) in iframes {
        let doc_id = match parent_doc_id {
            None => Some(slot),
            Some(pid) => child_window_store_mut(vm).and_then(|s| s.nested_ids.remove(&(pid, slot))),
        };
        if let Some(id) = doc_id {
            queue.push((id, Some(generation)));
        }
    }
    let mut visited = HashSet::new();
    while let Some((doc_id, expected_gen)) = queue.pop() {
        if !visited.insert(doc_id) {
            continue;
        }
        let removed_frame = with_bridge(vm, |state| {
            let matches = state
                .child_frames
                .get(&doc_id)
                .is_some_and(|c| expected_gen.is_none_or(|g| c.generation == g));
            if matches {
                state.child_frames.remove(&doc_id);
                state.dom_indices.remove(&Some(doc_id));
            }
            matches
        })
        .unwrap_or(false);
        if !removed_frame && expected_gen.is_some() {
            continue;
        }
        let nested_children = if let Some(store) = child_window_store_mut(vm) {
            store.frame_origins.remove(&doc_id);
            store.onload_handlers.remove(&doc_id);
            store.onerror_handlers.remove(&doc_id);
            store.listeners.retain(|(d, _), _| *d != doc_id);
            store
                .executed_script_counts
                .retain(|(d, _), _| *d != doc_id);
            store.nested_ids.retain(|(pid, _), _| *pid != doc_id);
            store.synthetic_doc_owners.remove(&doc_id);
            let mut kids: Vec<u32> = store
                .frame_origins
                .iter()
                .filter_map(|(&cid, &(p, _))| (p == Some(doc_id)).then_some(cid))
                .collect();
            kids.extend(
                store
                    .synthetic_doc_owners
                    .iter()
                    .filter_map(|(&sid, &owner)| (owner == Some(doc_id)).then_some(sid)),
            );
            kids
        } else {
            Vec::new()
        };
        cleanup_child_frame_state(vm, doc_id);
        for cid in nested_children {
            queue.push((cid, None));
        }
    }
}

const PATCHABLE_GLOBALS: &[&str] = &[
    "Promise",
    "setTimeout",
    "clearTimeout",
    "setInterval",
    "clearInterval",
    "requestAnimationFrame",
    "cancelAnimationFrame",
    "queueMicrotask",
    "fetch",
    "XMLHttpRequest",
    "MutationObserver",
    "ResizeObserver",
    "EventTarget",
    "addEventListener",
    "removeEventListener",
    "onerror",
    "onunhandledrejection",
    "Zone",
];

fn is_fixed_child_prop(k: &str) -> bool {
    k.starts_with("__axp_")
        || matches!(
            k,
            "document"
                | "location"
                | "window"
                | "self"
                | "globalThis"
                | "parent"
                | "top"
                | "frameElement"
                | "eval"
                | "addEventListener"
                | "removeEventListener"
                | "dispatchEvent"
        )
}

fn unwrap_window_target(vm: &Vm, mut val: JsValue) -> Option<Handle> {
    for _ in 0..8 {
        let h = val.as_handle()?;
        match vm.heap.cell(h) {
            Some(CellRef::Proxy(p)) if !p.revoked => val = p.target,
            Some(CellRef::Proxy(_)) => return None,
            _ => return Some(h),
        }
    }
    None
}

struct ExtraGlobalEntry {
    key: String,
    prev: Option<JsValue>,
    pushed: Option<JsValue>,
    write_back: bool,
    is_decl: bool,
}

/// Snapshot of parent window globals saved by [`swap_window_globals`].
pub(crate) struct SavedWindowGlobals {
    prev_doc_id: Option<u32>,
    target_doc_id: Option<u32>,
    prev_base_url: Option<String>,
    fixed: [(&'static str, Option<JsValue>); 5],
    target_child_win: Option<Handle>,
    extra: Vec<ExtraGlobalEntry>,
    gc_root_mark: usize,
}

fn restore_global(vm: &mut Vm, key: &str, prev: Option<JsValue>) {
    match prev {
        Some(val) => vm.set_global(key.to_owned(), val),
        None => vm.remove_global(key),
    }
}

fn collect_child_win_keys(vm: &Vm, child_win: Handle) -> Vec<String> {
    let Some(obj) = vm.heap.obj(child_win) else {
        return Vec::new();
    };
    if let Some(dict) = obj.dict() {
        return dict
            .entries
            .iter()
            .filter(|(k, _, _)| !k.is_private())
            .map(|(k, _, _)| vm.shapes.key_name(*k).into_owned())
            .filter(|k| !is_fixed_child_prop(k))
            .collect();
    }
    vm.shapes
        .keys(obj.shape())
        .iter()
        .filter(|k| !k.is_private())
        .map(|k| vm.shapes.key_name(*k).into_owned())
        .filter(|k| !is_fixed_child_prop(k))
        .collect()
}

fn collect_swap_extras(vm: &mut Vm, child_win: Handle) -> Vec<ExtraGlobalEntry> {
    let child_keys = collect_child_win_keys(vm, child_win);
    let mut extra = Vec::with_capacity(child_keys.len() + PATCHABLE_GLOBALS.len());
    let mut seen_patchable = [false; PATCHABLE_GLOBALS.len()];
    for key in child_keys {
        if let Some(idx) = PATCHABLE_GLOBALS.iter().position(|&p| p == key) {
            seen_patchable[idx] = true;
        }
        let prev = vm.get_global(&key).filter(|v| !v.is_undefined());
        let child_val = get_prop(vm, child_win, &key).ok();
        if let Some(v) = child_val
            && prev != Some(v)
        {
            vm.set_global(key.clone(), v);
        }
        extra.push(ExtraGlobalEntry {
            key,
            prev,
            pushed: child_val,
            write_back: true,
            is_decl: false,
        });
    }
    for (idx, &key) in PATCHABLE_GLOBALS.iter().enumerate() {
        if !seen_patchable[idx] {
            let prev = vm.get_global(key);
            extra.push(ExtraGlobalEntry {
                key: key.to_owned(),
                prev,
                pushed: prev,
                write_back: !is_fixed_child_prop(key),
                is_decl: false,
            });
        }
    }
    extra
}

pub(crate) fn record_decl_globals(
    vm: &mut Vm,
    saved: &mut SavedWindowGlobals,
    decl_names: &[String],
) {
    for name in decl_names {
        if is_fixed_child_prop(name) {
            continue;
        }
        if let Some(existing) = saved.extra.iter_mut().find(|e| e.key == *name) {
            existing.is_decl = true;
        } else {
            let prev = vm.get_global(name).filter(|v| !v.is_undefined());
            if let Some(v) = prev {
                push_gc_root(vm, v);
            }
            saved.extra.push(ExtraGlobalEntry {
                key: name.clone(),
                prev,
                pushed: None,
                write_back: true,
                is_decl: true,
            });
        }
    }
}

pub(crate) fn swap_window_globals(
    vm: &mut Vm,
    target_doc_id: Option<u32>,
    target_win: JsValue,
    target_doc: JsValue,
    target_loc: JsValue,
) -> EcmaResult<SavedWindowGlobals> {
    let (prev_doc_id, prev_base_url, replaced_id) = with_bridge(vm, |state| {
        let prev_base_url = state.base_url.clone();
        let mut replaced_id = None;
        if let Some(id) = target_doc_id {
            if let Some(g) = state.child_frames.get(&id).map(|c| c.generation)
                && ensure_child_frame_doc(state, id, g)
            {
                replaced_id = Some(id);
            }
            if let Some(child_url) = state
                .child_frames
                .get(&id)
                .map(|c| c.url.as_str())
                .filter(|u| !u.is_empty())
            {
                state.base_url = Some(child_url.to_owned());
            }
        }
        (
            swap_active_doc(state, target_doc_id),
            prev_base_url,
            replaced_id,
        )
    })?;
    if let Some(id) = replaced_id {
        cleanup_child_frame_state(vm, id);
    }
    let gc_root_mark = save_gc_roots(vm);
    let fixed =
        ["document", "location", "window", "self", "globalThis"].map(|k| (k, vm.get_global(k)));
    for &(_, prev) in &fixed {
        if let Some(v) = prev {
            push_gc_root(vm, v);
        }
    }
    for (k, v) in [
        ("document", target_doc),
        ("location", target_loc),
        ("window", target_win),
        ("self", target_win),
        ("globalThis", target_win),
    ] {
        vm.set_global(k, v);
    }
    let (target_child_win, extra) = if let Some(doc_id) = target_doc_id
        && prev_doc_id != Some(doc_id)
    {
        match unwrap_window_target(vm, target_win) {
            Some(child_win) => (Some(child_win), collect_swap_extras(vm, child_win)),
            None => (None, Vec::new()),
        }
    } else {
        (None, Vec::new())
    };
    if let Some(child_win) = target_child_win {
        push_gc_root(vm, JsValue::from_handle(child_win));
    }
    for entry in &extra {
        if let Some(v) = entry.prev {
            push_gc_root(vm, v);
        }
        if let Some(v) = entry.pushed {
            push_gc_root(vm, v);
        }
    }
    Ok(SavedWindowGlobals {
        prev_doc_id,
        target_doc_id,
        prev_base_url,
        fixed,
        target_child_win,
        extra,
        gc_root_mark,
    })
}

pub(crate) fn sync_window_globals_to_child(vm: &mut Vm, saved: &SavedWindowGlobals) {
    let Some(win_val) = saved.target_child_win.map(JsValue::from_handle) else {
        return;
    };
    for entry in &saved.extra {
        if entry.write_back
            && let Some(after) = vm.get_global(&entry.key)
            && (entry.is_decl || entry.pushed != Some(after))
        {
            let _ = vm.set_property(win_val, &entry.key, after);
        }
    }
}

pub(crate) fn restore_window_globals(vm: &mut Vm, saved: SavedWindowGlobals) {
    sync_window_globals_to_child(vm, &saved);
    for entry in saved.extra {
        if !entry.is_decl || entry.prev.is_some() {
            restore_global(vm, &entry.key, entry.prev);
        } else if let Some(doc_id) = saved.target_doc_id {
            record_child_owned_global(vm, doc_id, entry.key, None);
        }
    }
    if let Some(doc_id) = saved.target_doc_id
        && saved.prev_doc_id != Some(doc_id)
    {
        let parent_restores: Vec<(String, Option<JsValue>)> = child_window_store(vm)
            .and_then(|s| s.owned_globals.get(&doc_id))
            .filter(|owned| !owned.is_empty())
            .map(|owned| {
                owned
                    .iter()
                    .filter(|(k, v)| {
                        v.is_some_and(|val| !val.is_undefined())
                            || PATCHABLE_GLOBALS.contains(&k.as_str())
                    })
                    .map(|(k, &v)| (k.clone(), v.filter(|val| !val.is_undefined())))
                    .collect()
            })
            .unwrap_or_default();
        for (key, prev) in parent_restores {
            restore_global(vm, &key, prev);
        }
    }
    for (name, prev) in saved.fixed {
        restore_global(vm, name, prev);
    }
    let _ = with_bridge(vm, |state| {
        let _ = swap_active_doc(state, saved.prev_doc_id);
        state.base_url = saved.prev_base_url;
    });
    restore_gc_roots(vm, saved.gc_root_mark);
}

pub(crate) fn enter_child_frame_globals(
    vm: &mut Vm,
    doc_id: u32,
    generation: u32,
) -> EcmaResult<(Handle, Handle, SavedWindowGlobals)> {
    let child_win = get_or_create_child_window(vm, doc_id, generation)?;
    let child_doc = get_or_create_child_document(vm, doc_id, generation)?;
    let child_loc = get_prop(vm, child_win, "location")?;
    let child_win_proxy = wrap_frame_window_proxy(vm, child_win, Some(doc_id))?;
    let saved = swap_window_globals(
        vm,
        Some(doc_id),
        child_win_proxy,
        JsValue::from_handle(child_doc),
        child_loc,
    )?;
    Ok((child_win, child_doc, saved))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::realm::FrameJsRealm;

    #[test]
    fn iframe_window_globals_sync_and_isolate_parent() {
        let mut dom = parse_html_chunked(
            r#"<html><body><iframe id="f"></iframe><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = HashMap::new();
        let script = r#"
            const parentPromise = Promise;
            const frame = document.getElementById('f');
            const cw = frame.contentWindow;
            cw.eval('function CustomPromise() {} window.Promise = CustomPromise; window.Zone = { current: 1 };');
            const insideOk = cw.eval('Promise === window.Promise && Promise === CustomPromise && Zone.current === 1');
            const parentPromiseOk = Promise === parentPromise;
            const parentZoneOk = typeof Zone === 'undefined';
            document.getElementById('out').textContent =
                String(insideOk) + ':' + String(parentPromiseOk) + ':' + String(parentZoneOk);
        "#;
        realm
            .eval_script(&mut dom, script, JsLimits::default(), None, None, &cache)
            .expect("eval script");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(dom.text_content(out_slot.slot_index), "true:true:true");
    }

    #[test]
    fn removed_and_replaced_iframe_cleans_up_wrappers_timers_raf_and_listeners() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="host"></div><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = HashMap::new();
        let script = r#"
            var fired = [];
            var host = document.getElementById('host');

            var f1 = document.createElement('iframe');
            host.appendChild(f1);
            var w1 = f1.contentWindow;
            var d1 = f1.contentDocument;
            d1.body.leaked = 'stale-expando';
            d1.body.addEventListener('ping', function() { fired.push('listener'); });
            w1.setTimeout(function() { fired.push('timer'); }, 0);
            w1.requestAnimationFrame(function() { fired.push('raf'); });

            host.removeChild(f1);

            var f2 = document.createElement('iframe');
            host.appendChild(f2);
            var d2 = f2.contentDocument;
            var noExpando = d2.body.leaked === undefined;
            var ev = new Event('ping');
            d2.body.dispatchEvent(ev);
            document.getElementById('out').textContent = String(noExpando) + '|' + fired.join(',');
        "#;
        realm
            .eval_script(&mut dom, script, JsLimits::default(), None, None, &cache)
            .expect("eval script");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(dom.text_content(out_slot.slot_index), "true|");
    }

    #[test]
    fn two_iframes_scope_custom_elements_independently() {
        let mut dom = parse_html_chunked(
            r#"<html><body><iframe id="a"></iframe><iframe id="b"></iframe><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = HashMap::new();
        let script = r#"
            var fa = document.getElementById('a');
            var fb = document.getElementById('b');
            fa.contentWindow.eval('class A extends HTMLElement { label() { return "A"; } } customElements.define("x-test", A);');
            fb.contentWindow.eval('class B extends HTMLElement { label() { return "B"; } } customElements.define("x-test", B);');
            var da = fa.contentDocument.createElement('x-test');
            var db = fb.contentDocument.createElement('x-test');
            var parentDef = customElements.get('x-test') === undefined;
            document.getElementById('out').textContent =
                da.label() + '|' + db.label() + '|' + String(parentDef);
        "#;
        realm
            .eval_script(&mut dom, script, JsLimits::default(), None, None, &cache)
            .expect("eval script");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(dom.text_content(out_slot.slot_index), "A|B|true");
    }

    #[test]
    fn removing_iframe_restores_pristine_event_target_prototype() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="host"></div><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = HashMap::new();
        let script = r#"
            var origAdd = EventTarget.prototype.addEventListener;
            var host = document.getElementById('host');

            var f1 = document.createElement('iframe');
            host.appendChild(f1);
            f1.contentWindow.eval('window.Zone = { current: "z1" }; EventTarget.prototype.__zone_symbol__test = 1; EventTarget.prototype.addEventListener = function() { return Zone.current; };');

            host.removeChild(f1);

            var f2 = document.createElement('iframe');
            host.appendChild(f2);
            var restoredRef = EventTarget.prototype.addEventListener === origAdd;
            var symbolRemoved = EventTarget.prototype.__zone_symbol__test === undefined;
            var fired = false;
            f2.contentDocument.body.addEventListener('ok', function() { fired = true; });
            f2.contentDocument.body.dispatchEvent(new Event('ok'));
            document.getElementById('out').textContent =
                String(restoredRef) + ':' + String(symbolRemoved) + ':' + String(fired);
        "#;
        realm
            .eval_script(&mut dom, script, JsLimits::default(), None, None, &cache)
            .expect("eval script");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(dom.text_content(out_slot.slot_index), "true:true:true");
    }

    #[test]
    fn removed_iframe_clears_child_globals_from_parent_vm() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="host"></div><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = HashMap::new();
        let script = r#"
            var host = document.getElementById('host');
            var f1 = document.createElement('iframe');
            host.appendChild(f1);
            f1.contentWindow.eval('var app = { id: 1 }; globalThis.__unctx__ = { active: true };');
            host.removeChild(f1);

            var f2 = document.createElement('iframe');
            host.appendChild(f2);
            var clean = f2.contentWindow.eval('String(typeof app) + ":" + String(globalThis.__unctx__ === undefined)');
            document.getElementById('out').textContent = clean;
        "#;
        realm
            .eval_script(&mut dom, script, JsLimits::default(), None, None, &cache)
            .expect("eval script");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(dom.text_content(out_slot.slot_index), "undefined:true");
    }

    #[test]
    fn removing_iframe_restores_pristine_date_now() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="host"></div><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = HashMap::new();
        let script = r#"
            var origNow = Date.now;
            var host = document.getElementById('host');
            var f1 = document.createElement('iframe');
            host.appendChild(f1);
            f1.contentWindow.eval('Date.now = function() { return 1683880500000; };');
            var mocked = Date.now() === 1683880500000;
            host.removeChild(f1);
            var restored = Date.now === origNow && Date.now() !== 1683880500000;
            document.getElementById('out').textContent = String(mocked) + ':' + String(restored);
        "#;
        realm
            .eval_script(&mut dom, script, JsLimits::default(), None, None, &cache)
            .expect("eval script");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("out div");
        assert_eq!(dom.text_content(out_slot.slot_index), "true:true");
    }

    #[test]
    fn replace_child_teardown_reclaims_dom_indices_synthetic_docs_observers_blobs_forms_and_focus()
    {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="host"></div><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = HashMap::new();
        let script = r#"
            var host = document.getElementById('host');
            var f1 = document.createElement('iframe');
            host.appendChild(f1);
            f1.contentWindow.eval(`
                var d = document.createElement('div');
                d.id = 'probe';
                document.body.appendChild(d);
                document.getElementById('probe');
                var syn = document.implementation.createHTMLDocument('s');
                syn.body.appendChild(syn.createElement('span'));
                new MutationObserver(function() {});
                URL.createObjectURL(new Blob(['hello'], { type: 'text/plain' }));
                var tpl = document.createElement('template');
                document.body.appendChild(tpl);
                void tpl.content;
                var inp = document.createElement('input');
                document.body.appendChild(inp);
                inp.setCustomValidity('invalid');
                inp.focus();
            `);
            var repl = document.createElement('div');
            host.replaceChild(repl, f1);
            document.getElementById('out').textContent = 'ok';
        "#;
        realm
            .eval_script(&mut dom, script, JsLimits::default(), None, None, &cache)
            .expect("eval teardown script");
        let bridge = realm.bridge_state.as_ref().expect("bridge").borrow();
        assert!(
            bridge.child_frames.is_empty(),
            "child iframe and synthetic createHTMLDocument should be torn down"
        );
        assert!(
            bridge.dom_indices.keys().all(Option::is_none),
            "child dom_indices entries should be evicted"
        );
        let vm = realm.realm.as_ref().expect("realm").vm();
        assert!(
            crate::js::iframe::child_window_store(vm)
                .is_none_or(|s| s.synthetic_doc_owners.is_empty()),
            "synthetic_doc_owners should be empty after parent iframe teardown"
        );
        assert!(
            crate::js::ecmar_rt::get_vm_data::<crate::js::observer::ObserverStore>(vm)
                .is_none_or(|s| s.entries.is_empty()),
            "un-observed MutationObserver should be dropped on iframe teardown"
        );
        assert!(
            crate::js::blob::snapshot_blobs(vm).is_empty(),
            "child iframe blob URLs should be revoked on teardown"
        );
        assert_eq!(
            crate::js::focus_forms::form_control_state_counts(vm),
            (0, 0),
            "FormControlState template_fragments and custom_validity should be evicted"
        );
        assert_eq!(
            crate::js::focus_forms::focus_active_count(vm),
            0,
            "FocusState.active should not retain torn-down child iframe"
        );
    }

    #[test]
    fn reset_iframe_for_src_reclaims_dom_indices_observers_and_blobs() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="host"></div><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = HashMap::new();
        let script = r#"
            var host = document.getElementById('host');
            var f = document.createElement('iframe');
            host.appendChild(f);
            f.contentWindow.eval(`
                var el = document.createElement('div');
                el.id = 'k';
                document.body.appendChild(el);
                document.getElementById('k');
                new MutationObserver(function() {});
                URL.createObjectURL(new Blob(['abc']));
                var inp = document.createElement('input');
                document.body.appendChild(inp);
                inp.setCustomValidity('x');
                inp.focus();
            `);
            f.src = 'about:blank';
        "#;
        realm
            .eval_script(&mut dom, script, JsLimits::default(), None, None, &cache)
            .expect("eval iframe src reset");
        let bridge = realm.bridge_state.as_ref().expect("bridge").borrow();
        assert!(
            bridge.dom_indices.keys().all(Option::is_none),
            "reset_iframe_for_src should evict child dom_indices"
        );
        let vm = realm.realm.as_ref().expect("realm").vm();
        assert!(
            crate::js::ecmar_rt::get_vm_data::<crate::js::observer::ObserverStore>(vm)
                .is_none_or(|s| s.entries.is_empty()),
            "reset_iframe_for_src should drop un-observed MutationObserver"
        );
        assert!(
            crate::js::blob::snapshot_blobs(vm).is_empty(),
            "reset_iframe_for_src should revoke child blob URLs"
        );
        assert_eq!(
            crate::js::focus_forms::form_control_state_counts(vm),
            (0, 0),
            "reset_iframe_for_src should evict FormControlState"
        );
        assert_eq!(
            crate::js::focus_forms::focus_active_count(vm),
            0,
            "reset_iframe_for_src should evict FocusState"
        );
    }
}

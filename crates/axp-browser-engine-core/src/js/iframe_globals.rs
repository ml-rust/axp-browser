//! Child `<iframe>` window-global swap and restore for isolated script evaluation.

use std::borrow::Cow;
use std::collections::HashSet;

use ecmar::heap::CellRef;
use ecmar::{EcmaResult, Handle, JsValue, Vm};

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
use crate::js::ecmar_rt::{evict_wrappers_where, get_prop};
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
pub(crate) use crate::js::iframe_prototypes::{
    ensure_pristine_prototypes_snapshot, parent_window_handles, record_added_child_globals,
    record_builtin_global_names, record_parent_window_handles, release_pristine_prototypes_for_doc,
    snapshot_global_names,
};
use crate::js::observer::remove_doc_observers;
use crate::js::web_apis::cancel_doc_timers;
use crate::js::web_std::{cancel_doc_raf_and_microtasks, evict_doc_canvas_contexts};

const MAX_REMOVED_SCAN_NODES: usize = 65_536;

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
///
/// Removes the cached `WindowProxy` entry so torn-down or replaced `<iframe>` elements do not
/// leak their proxy handles.
pub(crate) fn cleanup_child_frame_state(vm: &mut Vm, doc_id: u32) {
    cleanup_child_frame_state_inner(vm, doc_id, false);
}

/// Evict child iframe execution state across a navigation (`src`, `srcdoc`, or `location`) while
/// preserving the `WindowProxy` identity in `store.window_proxies` per the HTML standard.
pub(crate) fn cleanup_child_frame_state_for_nav(vm: &mut Vm, doc_id: u32) {
    cleanup_child_frame_state_inner(vm, doc_id, true);
}

fn cleanup_child_frame_state_inner(vm: &mut Vm, doc_id: u32, keep_window_proxy: bool) {
    restore_child_owned_globals(vm, doc_id);
    evict_wrappers_where(vm, |(d, _, _)| *d == Some(doc_id));
    evict_doc_class_lists(vm, doc_id);
    evict_doc_style_proxies(vm, doc_id);
    evict_doc_dataset_proxies(vm, doc_id);
    evict_doc_media_queries(vm, doc_id);
    evict_doc_canvas_contexts(vm, doc_id);
    evict_doc_form_control_state(vm, doc_id);
    crate::js::select_proxy::evict_doc_select_state(vm, doc_id);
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
    crate::js::history::evict_doc_history(vm, doc_id);
    crate::js::dom_extras::evict_doc_inline_scripts(vm, doc_id);
    let removed_fids = with_bridge(vm, |state| {
        state.dom_indices.remove(&Some(doc_id));
        state
            .element_namespaces
            .retain(|(d, _, _), _| *d != Some(doc_id));
        if !keep_window_proxy {
            let removed = state.frame_tree.remove_doc(doc_id);
            state.removed_frame_ids.extend(removed.iter().copied());
            removed
        } else {
            Vec::new()
        }
    })
    .unwrap_or_default();
    if !removed_fids.is_empty() {
        crate::js::remote_window::evict_remote_windows(vm, &removed_fids);
    }
    let removed_window = if let Some(store) = child_window_store_mut(vm) {
        let win = store.windows.remove(&doc_id).map(|(_, h)| h);
        let proxy = if keep_window_proxy {
            None
        } else {
            store.onload_handlers.remove(&doc_id);
            store.onerror_handlers.remove(&doc_id);
            store.listeners.retain(|&(d, _), _| d != doc_id);
            store
                .executed_script_counts
                .retain(|&(d, _), _| d != doc_id);
            store.window_proxies.remove(&doc_id).map(|(_, h)| h)
        };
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
    release_pristine_prototypes_for_doc(vm, doc_id);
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
        if state.child_frames.is_empty()
            && state
                .frame_tree
                .children_of(state.frame_tree.root_frame_id())
                .is_empty()
        {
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
        if state.child_frames.is_empty()
            && state
                .frame_tree
                .children_of(state.frame_tree.root_frame_id())
                .is_empty()
        {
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
            Some(pid) => with_bridge(vm, |s| s.frame_tree.doc_id_for_parent_slot(Some(pid), slot))
                .ok()
                .flatten(),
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
                if state.active_doc == Some(doc_id) {
                    let _ = swap_active_doc(state, None);
                }
                state.child_frames.remove(&doc_id);
                state.dom_indices.remove(&Some(doc_id));
                return true;
            }
            // Cross-origin iframes live in AgentPool rather than child_frames; detach them from frame_tree.
            if let Some(fid) = state
                .frame_tree
                .frame_id_for_parent_slot(parent_doc_id, doc_id)
                && let Some(removed) = state.frame_tree.remove_frame_by_id(fid)
            {
                state.removed_frame_ids.extend(removed);
                return true;
            }
            false
        })
        .unwrap_or(false);
        if !removed_frame && expected_gen.is_some() {
            continue;
        }
        let mut nested_children: Vec<u32> = with_bridge(vm, |state| {
            let Some(fid) = state.frame_tree.frame_id_for_doc(Some(doc_id)) else {
                return Vec::new();
            };
            state
                .frame_tree
                .children_of(fid)
                .iter()
                .filter_map(|&cid| state.frame_tree.doc_id_for_frame(cid).flatten())
                .collect()
        })
        .unwrap_or_default();
        if let Some(store) = child_window_store_mut(vm) {
            store.onload_handlers.remove(&doc_id);
            store.onerror_handlers.remove(&doc_id);
            store.listeners.retain(|(d, _), _| *d != doc_id);
            store
                .executed_script_counts
                .retain(|(d, _), _| *d != doc_id);
            store.synthetic_doc_owners.remove(&doc_id);
            nested_children.extend(
                store
                    .synthetic_doc_owners
                    .iter()
                    .filter_map(|(&sid, &owner)| (owner == Some(doc_id)).then_some(sid)),
            );
        }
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
    "onmessage",
    "onload",
    "onerror",
    "onunhandledrejection",
    "Zone",
];

#[inline]
fn patchable_global_index(k: &str) -> Option<usize> {
    match k {
        "Promise" => Some(0),
        "setTimeout" => Some(1),
        "clearTimeout" => Some(2),
        "setInterval" => Some(3),
        "clearInterval" => Some(4),
        "requestAnimationFrame" => Some(5),
        "cancelAnimationFrame" => Some(6),
        "queueMicrotask" => Some(7),
        "fetch" => Some(8),
        "XMLHttpRequest" => Some(9),
        "MutationObserver" => Some(10),
        "ResizeObserver" => Some(11),
        "EventTarget" => Some(12),
        "addEventListener" => Some(13),
        "removeEventListener" => Some(14),
        "onmessage" => Some(15),
        "onload" => Some(16),
        "onerror" => Some(17),
        "onunhandledrejection" => Some(18),
        "Zone" => Some(19),
        _ => None,
    }
}

#[inline]
fn patchable_global_static(k: &str) -> Option<&'static str> {
    patchable_global_index(k).map(|i| PATCHABLE_GLOBALS[i])
}

const CHILD_EVENT_HANDLER_GLOBALS: &[&str] =
    &["onmessage", "onload", "onerror", "onunhandledrejection"];

pub(crate) fn is_fixed_child_prop(k: &str) -> bool {
    k.starts_with("__axp_")
        || matches!(
            k,
            "document"
                | "location"
                | "origin"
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
    key: Cow<'static, str>,
    prev: Option<JsValue>,
    pushed: Option<JsValue>,
    write_back: bool,
    is_decl: bool,
}

/// Snapshot of parent window globals saved by [`swap_window_globals`].
pub(crate) struct SavedWindowGlobals {
    skipped: bool,
    prev_doc_id: Option<u32>,
    target_doc_id: Option<u32>,
    prev_base_url: Option<String>,
    fixed: [(&'static str, Option<JsValue>); 14],
    target_child_win: Option<Handle>,
    extra: Vec<ExtraGlobalEntry>,
    gc_root_mark: usize,
}

impl SavedWindowGlobals {
    fn noop() -> Self {
        Self {
            skipped: true,
            prev_doc_id: None,
            target_doc_id: None,
            prev_base_url: None,
            fixed: [("", None); 14],
            target_child_win: None,
            extra: Vec::new(),
            gc_root_mark: 0,
        }
    }
}

fn restore_global(vm: &mut Vm, key: &str, prev: Option<JsValue>) {
    match prev {
        Some(val) => {
            if vm.get_global(key) != Some(val) {
                vm.set_global(key.to_owned(), val);
            }
        }
        None => vm.remove_global(key),
    }
}

fn collect_child_win_keys(vm: &Vm, child_win: Handle) -> Vec<Cow<'static, str>> {
    let Some(obj) = vm.heap.obj(child_win) else {
        return Vec::new();
    };
    let map_key = |k: &str| -> Option<Cow<'static, str>> {
        if is_fixed_child_prop(k) {
            return None;
        }
        if let Some(static_k) = patchable_global_static(k) {
            return Some(Cow::Borrowed(static_k));
        }
        Some(Cow::Owned(k.to_owned()))
    };
    if let Some(dict) = obj.dict() {
        return dict
            .entries
            .iter()
            .filter(|(k, _, _)| !k.is_private())
            .filter_map(|(k, _, _)| map_key(&vm.shapes.key_name(*k)))
            .collect();
    }
    vm.shapes
        .keys(obj.shape())
        .iter()
        .filter(|k| !k.is_private())
        .filter_map(|k| map_key(&vm.shapes.key_name(*k)))
        .collect()
}

fn collect_swap_extras(vm: &mut Vm, child_win: Handle) -> Vec<ExtraGlobalEntry> {
    let child_keys = collect_child_win_keys(vm, child_win);
    let root_win =
        crate::js::ecmar_rt::get_vm_data::<crate::js::dom_bridge::RootWindowRef>(vm).map(|r| r.0);
    let mut extra = Vec::with_capacity(child_keys.len() + PATCHABLE_GLOBALS.len());
    let mut seen_patchable = [false; PATCHABLE_GLOBALS.len()];
    for key in child_keys {
        if let Some(idx) = patchable_global_index(key.as_ref()) {
            seen_patchable[idx] = true;
        }
        let prev = vm
            .get_global(&key)
            .or_else(|| root_win.and_then(|rw| get_prop(vm, rw, &key).ok()))
            .filter(|v| !v.is_undefined());
        let child_val = get_prop(vm, child_win, &key).ok();
        if let Some(v) = child_val
            && prev != Some(v)
        {
            vm.set_global(key.as_ref().to_owned(), v);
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
            let pushed = if CHILD_EVENT_HANDLER_GLOBALS.contains(&key) {
                let null_val = JsValue::null();
                if prev != Some(null_val) {
                    vm.set_global(key.to_owned(), null_val);
                }
                Some(null_val)
            } else {
                prev
            };
            extra.push(ExtraGlobalEntry {
                key: Cow::Borrowed(key),
                prev,
                pushed,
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
        if let Some(existing) = saved.extra.iter_mut().find(|e| e.key.as_ref() == name) {
            existing.is_decl = true;
        } else {
            let prev = vm.get_global(name).filter(|v| !v.is_undefined());
            if let Some(v) = prev {
                push_gc_root(vm, v);
            }
            saved.extra.push(ExtraGlobalEntry {
                key: Cow::Owned(name.clone()),
                prev,
                pushed: None,
                write_back: true,
                is_decl: true,
            });
        }
    }
}

fn apply_target_window_globals(
    vm: &mut Vm,
    target_doc_id: Option<u32>,
    target_win: JsValue,
    target_doc: JsValue,
    target_loc: JsValue,
) {
    let unwrapped_target = unwrap_window_target(vm, target_win);
    let (target_parent, target_top, target_frame_el) = if target_doc_id.is_some()
        && let Some(cw) = unwrapped_target
    {
        (
            get_prop(vm, cw, "parent").unwrap_or(target_win),
            get_prop(vm, cw, "top").unwrap_or(target_win),
            get_prop(vm, cw, "frameElement").unwrap_or_else(|_| JsValue::null()),
        )
    } else {
        (target_win, target_win, JsValue::null())
    };
    for (k, v) in [
        ("document", target_doc),
        ("location", target_loc),
        ("window", target_win),
        ("self", target_win),
        ("globalThis", target_win),
        ("parent", target_parent),
        ("top", target_top),
        ("frameElement", target_frame_el),
        ("frames", target_win),
    ] {
        vm.set_global(k, v);
    }
    crate::js::dom_extras::sync_active_viewport_globals(vm);
    crate::js::location::sync_active_origin_global(vm);
}

pub(crate) fn swap_window_globals(
    vm: &mut Vm,
    target_doc_id: Option<u32>,
    target_win: JsValue,
    target_doc: JsValue,
    target_loc: JsValue,
) -> EcmaResult<SavedWindowGlobals> {
    let noop = target_doc_id.is_none()
        && with_bridge(vm, |state| {
            state.child_frames.is_empty() && state.active_doc.is_none()
        })
        .unwrap_or(false);
    if noop {
        return Ok(SavedWindowGlobals::noop());
    }
    let (prev_doc_id, prev_base_url, replaced_id) = with_bridge(vm, |state| {
        let prev_base_url = state.base_url.clone();
        let mut replaced_id = None;
        if let Some(id) = target_doc_id
            && let Some(g) = state.child_frames.get(&id).map(|c| c.generation)
            && ensure_child_frame_doc(state, id, g)
        {
            replaced_id = Some(id);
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
    if let Some(doc_id) = target_doc_id {
        ensure_pristine_prototypes_snapshot(vm, doc_id)?;
    }
    let gc_root_mark = save_gc_roots(vm);
    let fixed = [
        "document",
        "location",
        "origin",
        "window",
        "self",
        "globalThis",
        "parent",
        "top",
        "frameElement",
        "frames",
        "innerWidth",
        "innerHeight",
        "outerWidth",
        "outerHeight",
    ]
    .map(|k| (k, vm.get_global(k)));
    for &(_, prev) in &fixed {
        if let Some(v) = prev {
            push_gc_root(vm, v);
        }
    }
    apply_target_window_globals(vm, target_doc_id, target_win, target_doc, target_loc);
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
        skipped: false,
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
    if saved.skipped {
        return;
    }
    sync_window_globals_to_child(vm, &saved);
    for entry in saved.extra {
        if !entry.is_decl || entry.prev.is_some() {
            restore_global(vm, &entry.key, entry.prev);
        } else if let Some(doc_id) = saved.target_doc_id {
            record_child_owned_global(vm, doc_id, entry.key.into_owned(), None);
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
                    .filter_map(|(k, &v)| {
                        let is_patchable = patchable_global_index(k).is_some();
                        let prev = v.filter(|val| !val.is_undefined());
                        if prev.is_none() && !is_patchable {
                            return None;
                        }
                        (vm.get_global(k) != prev).then(|| (k.clone(), prev))
                    })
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
    let child_loc = vm
        .host_data::<crate::js::iframe::ChildWindowHandle>(child_win)
        .and_then(|h| h.location)
        .map_or_else(JsValue::undefined, JsValue::from_handle);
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
        let cache = crate::js::FetchCacheMap::default();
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
        let cache = crate::js::FetchCacheMap::default();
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
        let cache = crate::js::FetchCacheMap::default();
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
        let cache = crate::js::FetchCacheMap::default();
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
        let cache = crate::js::FetchCacheMap::default();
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
        let cache = crate::js::FetchCacheMap::default();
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
        let cache = crate::js::FetchCacheMap::default();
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
        let cache = crate::js::FetchCacheMap::default();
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

    #[test]
    fn iframe_removal_restores_function_prototype_to_string() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="host"></div><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        let script = r#"
            var origToString = Function.prototype.toString;
            var host = document.getElementById('host');
            var f = document.createElement('iframe');
            host.appendChild(f);
            f.contentWindow.eval(
                'Function.prototype.toString = function patched() { return "patched"; };'
            );
            f.remove();
            document.getElementById('out').textContent =
                String(Function.prototype.toString === origToString);
        "#;
        realm
            .eval_script(&mut dom, script, JsLimits::default(), None, None, &cache)
            .expect("eval iframe Function.prototype.toString test");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("#out");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "true",
            "parent Function.prototype.toString must be restored after iframe removal"
        );
    }

    #[test]
    fn iframe_removal_preserves_parent_added_array_prototype_method() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="host"></div><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        let script = r#"
            Array.prototype.parentHelper = function() { return this.length * 10; };
            var host = document.getElementById('host');
            var f = document.createElement('iframe');
            host.appendChild(f);
            f.contentWindow.eval('var x = 1;');
            f.remove();
            var kind = typeof Array.prototype.parentHelper;
            var val = kind === 'function' ? [1, 2, 3].parentHelper() : 'missing';
            document.getElementById('out').textContent = kind + ':' + String(val);
        "#;
        realm
            .eval_script(&mut dom, script, JsLimits::default(), None, None, &cache)
            .expect("eval iframe Array.prototype parent method test");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("#out");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "function:30",
            "parent-added Array.prototype method must survive iframe removal"
        );
    }

    #[test]
    fn two_iframes_open_at_once_closed_fifo_restores_on_last_close() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="host"></div><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        let script = r#"
            var origToString = Function.prototype.toString;
            Array.prototype.parentTag = function() { return 'parent'; };
            var host = document.getElementById('host');
            var f1 = document.createElement('iframe');
            var f2 = document.createElement('iframe');
            host.appendChild(f1);
            host.appendChild(f2);
            f1.contentWindow.eval('Function.prototype.toString = function p1() { return "p1"; };');
            f2.contentWindow.eval('Array.prototype.child2 = function() { return "c2"; };');
            f1.remove();
            var midKept = (Function.prototype.toString !== origToString)
                && (typeof Array.prototype.child2 === 'function');
            f2.remove();
            var endRestored = (Function.prototype.toString === origToString)
                && (Array.prototype.child2 === undefined)
                && ([].parentTag() === 'parent');
            document.getElementById('out').textContent =
                String(midKept) + ':' + String(endRestored);
        "#;
        realm
            .eval_script(&mut dom, script, JsLimits::default(), None, None, &cache)
            .expect("eval two iframes FIFO test");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("#out");
        assert_eq!(dom.text_content(out_slot.slot_index), "true:true");
    }

    #[test]
    fn two_iframes_open_at_once_closed_lifo_restores_on_last_close() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="host"></div><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        let script = r#"
            var origToString = Function.prototype.toString;
            Array.prototype.parentTag = function() { return 'parent'; };
            var host = document.getElementById('host');
            var f1 = document.createElement('iframe');
            var f2 = document.createElement('iframe');
            host.appendChild(f1);
            host.appendChild(f2);
            f1.contentWindow.eval('Function.prototype.toString = function p1() { return "p1"; };');
            f2.contentWindow.eval('Array.prototype.child2 = function() { return "c2"; };');
            f2.remove();
            var midKept = (Function.prototype.toString !== origToString)
                && (typeof Array.prototype.child2 === 'function');
            f1.remove();
            var endRestored = (Function.prototype.toString === origToString)
                && (Array.prototype.child2 === undefined)
                && ([].parentTag() === 'parent');
            document.getElementById('out').textContent =
                String(midKept) + ':' + String(endRestored);
        "#;
        realm
            .eval_script(&mut dom, script, JsLimits::default(), None, None, &cache)
            .expect("eval two iframes LIFO test");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("#out");
        assert_eq!(dom.text_content(out_slot.slot_index), "true:true");
    }

    #[test]
    fn iframe_navigation_to_new_src_restores_patched_prototypes() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="host"></div><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        let script = r#"
            var origToString = Function.prototype.toString;
            var origDateNow = Date.now;
            Array.prototype.parentTag = function() { return 'parent'; };
            var host = document.getElementById('host');
            var f = document.createElement('iframe');
            host.appendChild(f);
            f.contentWindow.eval(`
                Function.prototype.toString = function patched() { return "patched"; };
                Date.now = function() { return 12345; };
                Array.prototype.childOnly = 1;
            `);
            f.src = 'about:blank';
            var restored = (Function.prototype.toString === origToString)
                && (Date.now === origDateNow)
                && (Array.prototype.childOnly === undefined)
                && ([].parentTag() === 'parent');
            document.getElementById('out').textContent = String(restored);
        "#;
        realm
            .eval_script(&mut dom, script, JsLimits::default(), None, None, &cache)
            .expect("eval iframe navigation restore test");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("#out");
        assert_eq!(dom.text_content(out_slot.slot_index), "true");
    }

    #[test]
    fn iframe_removal_restores_patched_custom_elements_define() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="host"></div><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        let script = r#"
            var origDefine = customElements.define;
            var host = document.getElementById('host');
            var f = document.createElement('iframe');
            host.appendChild(f);
            f.contentWindow.eval(
                'customElements.define = function patchedDefine() { return "patched"; };'
            );
            f.remove();
            document.getElementById('out').textContent =
                String(customElements.define === origDefine);
        "#;
        realm
            .eval_script(&mut dom, script, JsLimits::default(), None, None, &cache)
            .expect("eval customElements.define restore test");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("#out");
        assert_eq!(dom.text_content(out_slot.slot_index), "true");
    }

    #[test]
    fn iframe_removal_restores_patched_history_replace_state() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="host"></div><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        let script = r#"
            var origReplaceState = history.replaceState;
            var host = document.getElementById('host');
            var f = document.createElement('iframe');
            host.appendChild(f);
            f.contentWindow.eval(
                'history.replaceState = function patchedReplace() { return "patched"; };'
            );
            f.remove();
            document.getElementById('out').textContent =
                String(history.replaceState === origReplaceState);
        "#;
        realm
            .eval_script(&mut dom, script, JsLimits::default(), None, None, &cache)
            .expect("eval history.replaceState restore test");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("#out");
        assert_eq!(dom.text_content(out_slot.slot_index), "true");
    }

    #[test]
    fn iframe_removal_clears_top_level_var_and_function() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="host"></div><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        let script = r#"
            var host = document.getElementById('host');
            var f = document.createElement('iframe');
            host.appendChild(f);
            f.contentWindow.eval('var app = { init: function() {} }; function childHelper() { return 1; }');
            f.remove();
            document.getElementById('out').textContent =
                String(typeof app) + ':' + String(typeof childHelper);
        "#;
        realm
            .eval_script(&mut dom, script, JsLimits::default(), None, None, &cache)
            .expect("eval top-level var/function cleanup test");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("#out");
        assert_eq!(dom.text_content(out_slot.slot_index), "undefined:undefined");
    }

    #[test]
    fn close_html_iframe_self_removal_restores_console_performance_and_parent_dom() {
        let mut dom = parse_html_chunked(
            r#"<!DOCTYPE html><html><head><title>parent</title></head><body><button id="close">x</button><div id="host"></div><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        let script = r#"
            var seen = 'listener not run', D = document;
            document.getElementById('close').addEventListener('click', function() {
                seen = (document === D) ? 'ok' : 'wrong:' + document.title;
                document.querySelector('iframe').remove();
            });
            var f = document.createElement('iframe');
            document.getElementById('host').appendChild(f);
            f.contentWindow.eval(`
                var p = document.createElement('p');
                p.id = 'inchild';
                p.textContent = 'child';
                document.body.appendChild(p);
                setTimeout(function() {
                    parent.document.getElementById('close').click();
                    window.afterClick = 1;
                }, 10);
            `);
            setTimeout(function() {
                var c = document.createElement('i');
                c.id = 'later';
                document.body.appendChild(c);
                var g = document.createElement('iframe');
                document.body.appendChild(g);
                g.contentWindow.eval('console.info = function iframeInfo() {}; performance.now = function iframeNow() { return -1; };');
                g.remove();
                document.getElementById('out').textContent = [
                    seen === 'ok',
                    document.querySelectorAll('iframe').length === 0,
                    Boolean(document.getElementById('host')),
                    !document.getElementById('inchild'),
                    Boolean(document.getElementById('later')),
                    console.info.name !== 'iframeInfo',
                    performance.now() !== -1,
                ].join(',');
            }, 50);
        "#;
        realm
            .eval_script(&mut dom, script, JsLimits::default(), None, None, &cache)
            .expect("eval close.html scenario");
        let (_, err1) = realm.tick_frame(&mut dom, 20, JsLimits::default(), None, None, &cache);
        assert!(err1.is_none(), "tick 1 error: {err1:?}");
        let (_, err2) = realm.tick_frame(&mut dom, 50, JsLimits::default(), None, None, &cache);
        assert!(err2.is_none(), "tick 2 error: {err2:?}");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("#out");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "true,true,true,true,true,true,true"
        );
    }

    #[test]
    fn iframe_close_preserves_parent_storage_location_and_survives_hijacked_get_own_prop_names() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="host"></div><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        let base = Some("http://127.0.0.1:8080/parent.html");
        let mut local_storage = HashMap::new();
        let mut session_storage = HashMap::new();
        realm
            .eval_script(
                &mut dom,
                r#"
                    Object.getOwnPropertyNames = function() { throw new Error('hijacked'); };
                    var host = document.getElementById('host');
                    var f = document.createElement('iframe');
                    host.appendChild(f);
                    f.contentWindow.eval('var childOnly = 1;');
                    localStorage.setItem('k1', 'v1');
                    localStorage.direct = 'd';
                    sessionStorage.setItem('s1', 'v1');
                    history.pushState({ a: 1 }, '', '?pushed=1');
                    window.duringOpen = 'D';
                    customElements.define('p-el', class extends HTMLElement {});
                    window.onresize = function() {};
                    window.parentListener = 0;
                    window.addEventListener('ping', function() { window.parentListener++; });
                    f.remove();
                    window.dispatchEvent(new Event('ping'));
                    document.getElementById('out').textContent = [
                        window.duringOpen === 'D',
                        typeof childOnly === 'undefined',
                        localStorage.getItem('k1') === 'v1',
                        localStorage.direct === 'd',
                        sessionStorage.getItem('s1') === 'v1',
                        location.search === '?pushed=1',
                        history.state && history.state.a === 1,
                        Boolean(customElements.get('p-el')),
                        typeof window.onresize === 'function',
                        window.parentListener === 1,
                    ].join(',');
                "#,
                JsLimits::default(),
                base,
                Some((&mut local_storage, &mut session_storage)),
                &cache,
            )
            .expect("eval parent state test");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("#out");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "true,true,true,true,true,true,true,true,true,true"
        );
    }

    #[test]
    fn event_dispatch_parent_to_iframe_and_back_preserves_active_window() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="host"></div><div id="pbtn"></div><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        let script = r#"
            var log = [];
            var pbtn = document.getElementById('pbtn');
            var parentDoc = document;
            pbtn.addEventListener('back', function() {
                log.push('parent:' + String(document === parentDoc));
            });
            var f = document.createElement('iframe');
            document.getElementById('host').appendChild(f);
            var childDoc = f.contentDocument;
            f.contentWindow.eval(`
                var cbtn = document.createElement('button');
                cbtn.id = 'cbtn';
                document.body.appendChild(cbtn);
                cbtn.addEventListener('go', function() {
                    parent.log.push('child:' + String(document !== parent.document));
                    parent.document.getElementById('pbtn').dispatchEvent(new Event('back'));
                    parent.log.push('childAfter:' + String(document !== parent.document));
                });
            `);
            childDoc.getElementById('cbtn').dispatchEvent(new Event('go'));
            log.push('endParent:' + String(document === parentDoc));
            document.getElementById('out').textContent = log.join(',');
        "#;
        realm
            .eval_script(&mut dom, script, JsLimits::default(), None, None, &cache)
            .expect("eval parent-iframe-parent dispatch");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("#out");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "child:true,parent:true,childAfter:true,endParent:true"
        );
    }

    #[test]
    fn event_dispatch_nested_throwing_and_self_removing_iframe_listeners() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="host"></div><div id="out"></div></body></html>"#,
        );
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        let script = r#"
            var parentDoc = document;
            var host = document.getElementById('host');
            var nestedLog = [];

            // 1. Nested dispatch inside same window (no swap needed)
            var a = document.createElement('div');
            var b = document.createElement('div');
            host.appendChild(a);
            host.appendChild(b);
            a.addEventListener('outer', function() {
                nestedLog.push('outer-start');
                b.dispatchEvent(new Event('inner'));
                nestedLog.push('outer-end');
            });
            b.addEventListener('inner', function() { nestedLog.push('inner'); });
            a.dispatchEvent(new Event('outer'));

            // 2. Listener that throws inside an iframe restores parent window cleanly
            var f1 = document.createElement('iframe');
            host.appendChild(f1);
            f1.contentWindow.eval(`
                var el = document.createElement('div');
                el.id = 'boom';
                document.body.appendChild(el);
                el.addEventListener('fail', function() { throw new Error('boom'); });
            `);
            var threw = false;
            try {
                f1.contentDocument.getElementById('boom').dispatchEvent(new Event('fail'));
            } catch (e) {
                threw = true;
            }
            var afterThrowParent = (document === parentDoc);
            f1.remove();

            // 3. Iframe removed by its own event listener restores parent window cleanly
            var f2 = document.createElement('iframe');
            f2.id = 'selfrm';
            host.appendChild(f2);
            f2.contentWindow.eval(`
                var el = document.createElement('div');
                el.id = 'rm';
                document.body.appendChild(el);
                el.addEventListener('bye', function() {
                    parent.document.getElementById('selfrm').remove();
                });
            `);
            f2.contentDocument.getElementById('rm').dispatchEvent(new Event('bye'));
            var afterSelfRemoveParent = (document === parentDoc)
                && (document.getElementById('selfrm') === null);

            document.getElementById('out').textContent =
                nestedLog.join('>') + '|' + String(threw) + '|' + String(afterThrowParent) + '|' + String(afterSelfRemoveParent);
        "#;
        realm
            .eval_script(&mut dom, script, JsLimits::default(), None, None, &cache)
            .expect("eval nested/throwing/self-removing dispatch");
        let out_slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some("out"))
            .expect("#out");
        assert_eq!(
            dom.text_content(out_slot.slot_index),
            "outer-start>inner>outer-end|true|true|true"
        );
    }
}

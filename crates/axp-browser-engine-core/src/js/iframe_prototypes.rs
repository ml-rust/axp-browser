//! Lazy built-in prototype and global-object snapshot/restore across active child `<iframe>`s.

use std::any::Any;
use std::collections::HashSet;

use ecmar::{EcmaResult, Handle, HostData, JsValue, OwnPropertySnapshot, Vm};

use crate::js::ecmar_rt::{get_prop, get_vm_data, set_vm_data};
use crate::js::iframe_globals::{is_fixed_child_prop, record_child_owned_global};

const PRISTINE_PROTOTYPES_GLOBAL: &str = "__axp_pristine_prototypes";

struct PristinePrototypesRoot(Handle);

#[derive(Default)]
struct PristinePrototypes {
    window_obj: Option<Handle>,
    parent_win_proxy: Option<JsValue>,
    parent_doc: Option<JsValue>,
    parent_loc: Option<JsValue>,
    native_get_own_prop_names: Option<JsValue>,
    builtin_names: Vec<String>,
    active_docs: HashSet<u32>,
    snapshots: Vec<OwnPropertySnapshot>,
}

impl HostData for PristinePrototypes {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        if let Some(win) = self.window_obj {
            visitor(JsValue::from_handle(win));
        }
        for val in [
            self.parent_win_proxy,
            self.parent_doc,
            self.parent_loc,
            self.native_get_own_prop_names,
        ]
        .into_iter()
        .flatten()
        {
            visitor(val);
        }
        for snap in &self.snapshots {
            snap.trace(&mut *visitor);
        }
    }
}

fn ensure_pristine_prototypes_root(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<PristinePrototypesRoot>(vm) {
        return Ok(root.0);
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::new(PristinePrototypes::default()))?;
    vm.set_global(PRISTINE_PROTOTYPES_GLOBAL, JsValue::from_handle(holder));
    set_vm_data(vm, PristinePrototypesRoot(holder));
    Ok(holder)
}

fn is_skipped_builtin_global(name: &str) -> bool {
    name.starts_with("__axp_")
        || matches!(
            name,
            "window"
                | "parent"
                | "top"
                | "self"
                | "globalThis"
                | "document"
                | "location"
                | "localStorage"
                | "sessionStorage"
                | "indexedDB"
                | "cookieStore"
                | "caches"
        )
}

fn collect_all_global_names(
    vm: &mut Vm,
    window_obj: Handle,
    native_get_names: Option<JsValue>,
) -> Vec<String> {
    let prev_gt = vm.get_global("globalThis");
    vm.set_global("globalThis", JsValue::from_handle(window_obj));
    let mut names = Vec::new();
    let get_names_fn = native_get_names.or_else(|| {
        let obj_ctor = vm.get_global("Object")?;
        vm.get_property(obj_ctor, "getOwnPropertyNames").ok()
    });
    if let Some(fn_val) = get_names_fn
        && let Ok(arr_val) = vm.call_value(
            fn_val,
            JsValue::undefined(),
            &[JsValue::from_handle(window_obj)],
        )
        && let Some(arr_h) = arr_val.as_handle()
        && let Some(items) = vm.heap.array(arr_h)
    {
        let values: Vec<JsValue> = items.to_vec();
        names.reserve(values.len());
        for elem in values {
            let name = vm.format_value(elem);
            if !is_skipped_builtin_global(&name) {
                names.push(name);
            }
        }
    }
    if let Some(gt) = prev_gt {
        vm.set_global("globalThis", gt);
    }
    names
}

/// Snapshot the current set of global names in `vm` before evaluating a child script.
pub(crate) fn snapshot_global_names(vm: &mut Vm) -> HashSet<String> {
    let Some(root) = get_vm_data::<PristinePrototypesRoot>(vm).map(|r| r.0) else {
        return HashSet::new();
    };
    let Some((window_obj, native_fn)) = vm
        .host_data::<PristinePrototypes>(root)
        .and_then(|s| Some((s.window_obj?, s.native_get_own_prop_names)))
    else {
        return HashSet::new();
    };
    collect_all_global_names(vm, window_obj, native_fn)
        .into_iter()
        .collect()
}

/// Record any global names added to `vm` since `before` as owned by child `doc_id`
/// and mirror them onto `child_win` so they are removed when the iframe closes.
pub(crate) fn record_added_child_globals(
    vm: &mut Vm,
    doc_id: u32,
    child_win: Handle,
    before: &HashSet<String>,
) {
    if before.is_empty() {
        return;
    }
    let Some(root) = get_vm_data::<PristinePrototypesRoot>(vm).map(|r| r.0) else {
        return;
    };
    let Some((window_obj, native_fn)) = vm
        .host_data::<PristinePrototypes>(root)
        .and_then(|s| Some((s.window_obj?, s.native_get_own_prop_names)))
    else {
        return;
    };
    let after = collect_all_global_names(vm, window_obj, native_fn);
    let win_val = JsValue::from_handle(child_win);
    for key in after {
        if before.contains(&key) || is_fixed_child_prop(&key) {
            continue;
        }
        record_child_owned_global(vm, doc_id, key.clone(), None);
        if let Some(val) = vm.get_global(&key) {
            let _ = vm.set_property(win_val, &key, val);
        }
    }
}

/// Record the parent window proxy, document, and location for fast cross-frame swaps.
pub(crate) fn record_parent_window_handles(
    vm: &mut Vm,
    win_proxy: JsValue,
    doc: JsValue,
    loc: JsValue,
) {
    if let Some(root) = get_vm_data::<PristinePrototypesRoot>(vm).map(|r| r.0)
        && let Some(store) = vm.host_data_mut::<PristinePrototypes>(root)
    {
        store.parent_win_proxy = Some(win_proxy);
        store.parent_doc = Some(doc);
        store.parent_loc = Some(loc);
    }
}

/// Return the parent `(window_proxy, document, location)` handles recorded at startup.
pub(crate) fn parent_window_handles(vm: &Vm) -> Option<(JsValue, JsValue, JsValue)> {
    let root = get_vm_data::<PristinePrototypesRoot>(vm)?.0;
    let store = vm.host_data::<PristinePrototypes>(root)?;
    Some((
        store.parent_win_proxy?,
        store.parent_doc?,
        store.parent_loc?,
    ))
}

/// Return the names of all current globals that are NOT in the startup built-in list.
pub(crate) fn non_builtin_global_names(vm: &mut Vm) -> Vec<String> {
    let Some(root) = get_vm_data::<PristinePrototypesRoot>(vm).map(|r| r.0) else {
        return Vec::new();
    };
    let Some((window_obj, native_fn, builtins)) =
        vm.host_data::<PristinePrototypes>(root).and_then(|s| {
            Some((
                s.window_obj?,
                s.native_get_own_prop_names,
                s.builtin_names.clone(),
            ))
        })
    else {
        return Vec::new();
    };
    collect_all_global_names(vm, window_obj, native_fn)
        .into_iter()
        .filter(|name| !builtins.contains(name))
        .collect()
}

/// Record the names of all built-in globals at startup before any page scripts run.
pub(crate) fn record_builtin_global_names(vm: &mut Vm, window_obj: Handle) -> EcmaResult<()> {
    let root = ensure_pristine_prototypes_root(vm)?;
    let native_fn = vm
        .get_global("Object")
        .and_then(|obj_ctor| vm.get_property(obj_ctor, "getOwnPropertyNames").ok());
    let names = collect_all_global_names(vm, window_obj, native_fn);
    if let Some(store) = vm.host_data_mut::<PristinePrototypes>(root) {
        store.window_obj = Some(window_obj);
        store.native_get_own_prop_names = native_fn;
        store.builtin_names = names;
    }
    Ok(())
}

fn snapshot_object_and_protos(
    vm: &mut Vm,
    handle: Handle,
    seen: &mut HashSet<Handle>,
    snapshots: &mut Vec<OwnPropertySnapshot>,
) {
    if seen.insert(handle)
        && let Ok(snap) = vm.own_property_snapshot(handle)
    {
        let direct_proto = snap.proto();
        snapshots.push(snap);
        if let Some(proto_h) = direct_proto
            && seen.insert(proto_h)
            && let Ok(psnap) = vm.own_property_snapshot(proto_h)
        {
            snapshots.push(psnap);
        }
    }
    if let Ok(proto_val) = vm.get_property(JsValue::from_handle(handle), "prototype")
        && let Some(proto_h) = proto_val.as_handle()
        && seen.insert(proto_h)
        && let Ok(psnap) = vm.own_property_snapshot(proto_h)
    {
        snapshots.push(psnap);
    }
}

fn snapshot_navigator_subobjects(
    vm: &mut Vm,
    nav_handle: Handle,
    seen: &mut HashSet<Handle>,
    snapshots: &mut Vec<OwnPropertySnapshot>,
) {
    for sub in [
        "geolocation",
        "clipboard",
        "mediaDevices",
        "permissions",
        "storage",
        "xr",
        "locks",
        "credentials",
        "serviceWorker",
    ] {
        if let Ok(val) = vm.get_property(JsValue::from_handle(nav_handle), sub)
            && let Some(sub_h) = val.as_handle()
        {
            snapshot_object_and_protos(vm, sub_h, seen, snapshots);
        }
    }
}

fn collect_pristine_snapshots(
    vm: &mut Vm,
    window_obj: Option<Handle>,
    builtin_names: &[String],
) -> Vec<OwnPropertySnapshot> {
    let mut seen = HashSet::new();
    let mut snapshots = Vec::with_capacity(builtin_names.len() * 2);
    for name in builtin_names {
        let val = vm.get_global(name).or_else(|| {
            window_obj.and_then(|w| get_prop(vm, w, name).ok().filter(|v| !v.is_undefined()))
        });
        let Some(handle) = val.and_then(|v| v.as_handle()) else {
            continue;
        };
        snapshot_object_and_protos(vm, handle, &mut seen, &mut snapshots);
        if name == "navigator" {
            snapshot_navigator_subobjects(vm, handle, &mut seen, &mut snapshots);
        }
    }
    snapshots
}

/// Capture GC-rooted snapshots of all built-in globals and their prototypes just before
/// the first script of an open iframe runs. If another iframe is already open, keep
/// the first snapshot and register `doc_id` as an active iframe.
pub(crate) fn ensure_pristine_prototypes_snapshot(vm: &mut Vm, doc_id: u32) -> EcmaResult<()> {
    let root = ensure_pristine_prototypes_root(vm)?;
    let snapshot_inputs = vm.host_data::<PristinePrototypes>(root).and_then(|s| {
        s.active_docs
            .is_empty()
            .then(|| (s.window_obj, s.builtin_names.clone()))
    });
    if let Some((window_obj, builtin_names)) = snapshot_inputs {
        let snapshots = collect_pristine_snapshots(vm, window_obj, &builtin_names);
        if let Some(store) = vm.host_data_mut::<PristinePrototypes>(root) {
            store.snapshots = snapshots;
            store.active_docs.insert(doc_id);
        }
    } else if let Some(store) = vm.host_data_mut::<PristinePrototypes>(root) {
        store.active_docs.insert(doc_id);
    }
    Ok(())
}

/// Release `doc_id` from the active iframe set and restore the snapshotted intrinsic
/// prototypes once the last open iframe closes or navigates away.
pub(crate) fn release_pristine_prototypes_for_doc(vm: &mut Vm, doc_id: u32) {
    let Some(root) = get_vm_data::<PristinePrototypesRoot>(vm).map(|r| r.0) else {
        return;
    };
    let to_restore = vm
        .host_data_mut::<PristinePrototypes>(root)
        .and_then(|store| {
            let was_active = store.active_docs.remove(&doc_id);
            (was_active && store.active_docs.is_empty())
                .then(|| std::mem::take(&mut store.snapshots))
        });
    let Some(snapshots) = to_restore else {
        return;
    };
    for snap in &snapshots {
        let _ = vm.restore_own_properties(snap);
    }
}

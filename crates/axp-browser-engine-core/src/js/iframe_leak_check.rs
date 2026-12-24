//! Debug-only removed-iframe window leak checker.
//!
//! Holds a GC-weak [`JsWeakRef`] to each removed child iframe's `window` object
//! without keeping the window alive. After the final removal, runs two full GCs,
//! reports how many removed windows survived, and prints the retaining path of
//! the oldest surviving window.

use std::any::Any;

use ecmar::heap::{HeapObject, JsWeakRef};
use ecmar::{Handle, HostData, JsValue, Realm, Vm};

use crate::js::ecmar_rt::{get_vm_data, install_host_data_object, set_vm_data};

const LEAK_TRACKER_GLOBAL: &str = "__axp_removed_iframe_leak_tracker__";

#[derive(Debug, Clone, Copy)]
struct RemovedIframeTrackerRoot(Handle);

struct RemovedWindowEntry {
    doc_id: u32,
    url: String,
    weak_ref: Handle,
}

#[derive(Default)]
struct RemovedIframeTracker {
    entries: Vec<RemovedWindowEntry>,
}

impl HostData for RemovedIframeTracker {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        // Trace only the WeakRef shell; `JsWeakRef::target` is weak so GC can
        // collect the removed iframe window and clear `target` to `None`.
        for entry in &self.entries {
            visitor(JsValue::from_handle(entry.weak_ref));
        }
    }
}

fn ensure_tracker_root(vm: &mut Vm) -> Option<Handle> {
    if let Some(root) = get_vm_data::<RemovedIframeTrackerRoot>(vm) {
        return Some(root.0);
    }
    let root =
        install_host_data_object(vm, vm.object_proto(), RemovedIframeTracker::default()).ok()?;
    vm.set_global(LEAK_TRACKER_GLOBAL, JsValue::from_handle(root));
    set_vm_data(vm, RemovedIframeTrackerRoot(root));
    Some(root)
}

/// Record a weak reference to a removed iframe's `window` handle.
///
/// The weak reference never keeps `win_handle` alive across GC.
pub(crate) fn record_removed_iframe_window(
    vm: &mut Vm,
    doc_id: u32,
    url: String,
    win_handle: Handle,
) {
    let Some(root) = ensure_tracker_root(vm) else {
        return;
    };
    let Ok(weak_ref) = vm.heap.alloc(HeapObject::WeakRef(JsWeakRef {
        target: Some(win_handle),
    })) else {
        return;
    };
    if let Some(tracker) = vm.host_data_mut::<RemovedIframeTracker>(root) {
        tracker.entries.push(RemovedWindowEntry {
            doc_id,
            url,
            weak_ref,
        });
    }
}

/// Run two full GCs, count surviving removed iframe windows, and print the
/// retaining paths of the oldest and newest surviving windows.
pub(crate) fn check_removed_iframe_leaks(realm: &mut Realm) {
    let (root, total_removed) = {
        let vm = realm.vm();
        let Some(root) = get_vm_data::<RemovedIframeTrackerRoot>(vm).map(|r| r.0) else {
            return;
        };
        let total = vm
            .host_data::<RemovedIframeTracker>(root)
            .map_or(0, |t| t.entries.len());
        (root, total)
    };
    if total_removed == 0 {
        return;
    }

    let _ = realm.collect_garbage();
    let _ = realm.collect_garbage();

    let snapshot: Vec<(u32, String, Handle)> = realm
        .vm()
        .host_data::<RemovedIframeTracker>(root)
        .map(|t| {
            t.entries
                .iter()
                .map(|e| (e.doc_id, e.url.clone(), e.weak_ref))
                .collect()
        })
        .unwrap_or_default();

    let mut alive_count = 0usize;
    let mut oldest_alive: Option<(u32, String, Handle)> = None;
    let mut newest_alive: Option<(u32, String, Handle)> = None;
    for (doc_id, url, weak_ref) in snapshot {
        if let Some(target) = realm.vm().heap.weak_ref(weak_ref).and_then(|w| w.target) {
            alive_count += 1;
            if oldest_alive.is_none() {
                oldest_alive = Some((doc_id, url.clone(), target));
            }
            newest_alive = Some((doc_id, url, target));
        }
    }

    eprintln!("[IFRAME_LEAK_CHECK] removed={total_removed} alive={alive_count}");
    if let Some((doc_id, ref url, handle)) = oldest_alive {
        print_retaining_path(realm, "oldest_alive", doc_id, url, handle);
    }
    if let Some((doc_id, ref url, handle)) = newest_alive {
        let same_as_oldest = oldest_alive
            .as_ref()
            .is_some_and(|(_, _, old_h)| *old_h == handle);
        if !same_as_oldest {
            print_retaining_path(realm, "newest_alive", doc_id, url, handle);
        }
    }
}

fn print_retaining_path(realm: &Realm, label: &str, doc_id: u32, url: &str, target: Handle) {
    let formatted = match realm.retaining_path(JsValue::from_handle(target)) {
        Some(path) => ecmar::format_retaining_path(&path),
        None => "<no retaining path found>".to_owned(),
    };
    eprintln!(
        "[IFRAME_LEAK_PATH] {label} doc_id={doc_id} url={url} handle={target:?}\n{formatted}"
    );
}

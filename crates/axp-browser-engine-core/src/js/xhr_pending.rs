//! Pending asynchronous `XMLHttpRequest` tracking and `request_id`-based settlement.

use std::any::Any;
use std::cell::RefCell;
use std::rc::Rc;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::js::dom_bridge::with_bridge;
use crate::js::ecmar_rt::{get_vm_data, set_vm_data};
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::xhr::{XhrInner, complete_xhr_failure, complete_xhr_success};

const MAX_PENDING_XHR_REQUESTS: usize = 512;
const PENDING_XHR_GLOBAL: &str = "__axp_pending_xhrs";

struct PendingXhrEntry {
    request_id: u64,
    xhr_handle: Handle,
    inner_rc: Rc<RefCell<XhrInner>>,
    method: String,
    doc_id: Option<u32>,
}

#[derive(Default)]
struct PendingXhrRequests {
    entries: Vec<PendingXhrEntry>,
}

impl HostData for PendingXhrRequests {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for entry in &self.entries {
            visitor(JsValue::from_handle(entry.xhr_handle));
        }
    }
}

#[derive(Clone, Copy)]
struct PendingXhrRoot(Handle);

fn ensure_pending_xhrs(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<PendingXhrRoot>(vm) {
        return Ok(root.0);
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::new(PendingXhrRequests::default()))?;
    vm.set_global(PENDING_XHR_GLOBAL, JsValue::from_handle(holder));
    set_vm_data(vm, PendingXhrRoot(holder));
    Ok(holder)
}

/// Queue an in-flight `XMLHttpRequest` waiting for `request_id`. Returns `false` if the cap is reached.
pub(crate) fn enqueue_pending_xhr(
    vm: &mut Vm,
    request_id: u64,
    xhr_handle: Handle,
    inner_rc: Rc<RefCell<XhrInner>>,
    method: String,
) -> EcmaResult<bool> {
    let root = ensure_pending_xhrs(vm)?;
    let doc_id = with_bridge(vm, |state| state.active_doc)?;
    if let Some(store) = vm.host_data_mut::<PendingXhrRequests>(root)
        && store.entries.len() < MAX_PENDING_XHR_REQUESTS
    {
        store.entries.push(PendingXhrEntry {
            request_id,
            xhr_handle,
            inner_rc,
            method,
            doc_id,
        });
        return Ok(true);
    }
    Ok(false)
}

/// Cancel any pending `XMLHttpRequest` entries associated with `xhr_handle` and queue
/// host-side network cancellation for their `request_id`s.
pub(crate) fn cancel_pending_xhr(vm: &mut Vm, xhr_handle: Handle) {
    let mut cancelled = Vec::new();
    if let Some(root) = get_vm_data::<PendingXhrRoot>(vm).copied()
        && let Some(store) = vm.host_data_mut::<PendingXhrRequests>(root.0)
    {
        store.entries.retain(|e| {
            if e.xhr_handle == xhr_handle {
                cancelled.push(e.request_id);
                false
            } else {
                true
            }
        });
    }
    crate::js::fetch_api::record_cancelled_fetches(vm, &cancelled);
}

/// Settle any pending `XMLHttpRequest` instances whose unique `request_id` response has arrived.
pub(crate) fn resolve_pending_xhr_requests(vm: &mut Vm) -> EcmaResult<usize> {
    let Some(root) = get_vm_data::<PendingXhrRoot>(vm).copied() else {
        return Ok(0);
    };
    let drained: Vec<PendingXhrEntry> = vm
        .host_data_mut::<PendingXhrRequests>(root.0)
        .map(|store| std::mem::take(&mut store.entries))
        .unwrap_or_default();
    if drained.is_empty() {
        return Ok(0);
    }
    let mut ready = Vec::new();
    let mut still_pending = Vec::new();
    for entry in drained {
        let lookup = with_bridge(vm, |state| {
            state.take_fetch_response_by_id(entry.request_id)
        })?;
        match lookup {
            Some(resp) => ready.push((entry, resp)),
            None => still_pending.push(entry),
        }
    }
    if let Some(store) = vm.host_data_mut::<PendingXhrRequests>(root.0) {
        store.entries = still_pending;
    }
    let count = ready.len();
    let mark = save_gc_roots(vm);
    for (entry, _) in &ready {
        push_gc_root(vm, JsValue::from_handle(entry.xhr_handle));
    }
    let res = (|| -> EcmaResult<()> {
        for (entry, resp) in ready {
            let _ =
                crate::js::iframe_lifecycle::with_child_frame_globals(vm, entry.doc_id, |vm| {
                    if resp.timed_out {
                        complete_xhr_failure(
                            vm,
                            entry.xhr_handle,
                            &entry.inner_rc,
                            "ontimeout",
                            "timeout",
                        )?;
                    } else if resp.status != 0 {
                        complete_xhr_success(
                            vm,
                            entry.xhr_handle,
                            &entry.inner_rc,
                            resp,
                            &entry.method,
                        )?;
                    } else {
                        complete_xhr_failure(
                            vm,
                            entry.xhr_handle,
                            &entry.inner_rc,
                            "onerror",
                            "error",
                        )?;
                    }
                    let _ = vm.drain_microtasks();
                    Ok(())
                })?;
        }
        Ok(())
    })();
    restore_gc_roots(vm, mark);
    res?;
    Ok(count)
}

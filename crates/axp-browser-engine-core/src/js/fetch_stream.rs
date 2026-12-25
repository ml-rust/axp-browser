//! Incremental streaming `Response.body` delivery for host-brokered `fetch()` responses.

use std::any::Any;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use super::take_pending_fetch_entry;
use crate::js::ecmar_rt::{get_vm_data, pin_internal_gc_root, set_vm_data};
use crate::js::fetch_response::{StreamingBodyState, alloc_uint8_array, make_streaming_response};
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::streams::{ReadableInner, close_readable_inner, enqueue_into_inner};

const MAX_STREAMING_FETCHES: usize = 64;

#[derive(Clone)]
struct StreamingFetchEntry {
    doc_id: Option<u32>,
    inner: Rc<RefCell<ReadableInner>>,
    body: Rc<RefCell<StreamingBodyState>>,
}

#[derive(Default)]
struct StreamingFetchMap {
    active: HashMap<u64, StreamingFetchEntry>,
}

impl HostData for StreamingFetchMap {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for entry in self.active.values() {
            if let Ok(body) = entry.body.try_borrow() {
                body.trace(visitor);
            }
        }
    }
}

#[derive(Clone, Copy)]
struct StreamingFetchRoot(Handle);

fn ensure_streaming_map(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<StreamingFetchRoot>(vm) {
        return Ok(root.0);
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::new(StreamingFetchMap::default()))?;
    pin_internal_gc_root(vm, holder);
    set_vm_data(vm, StreamingFetchRoot(holder));
    Ok(holder)
}

/// Run `f` scoped to `target_doc_id`'s globals without draining microtasks.
///
/// Streaming fetch frames arrive outside a DOM/storage turn swap, so draining microtasks
/// here would execute `.then()` handlers against an empty bridge state.
fn with_doc_globals_no_drain<T>(
    vm: &mut Vm,
    target_doc_id: Option<u32>,
    f: impl FnOnce(&mut Vm) -> EcmaResult<T>,
) -> EcmaResult<Option<T>> {
    use crate::js::dom_bridge::with_bridge;
    use crate::js::iframe_globals::{
        enter_child_frame_globals, restore_window_globals, sync_window_globals_to_child,
    };
    let Some(doc_id) = target_doc_id else {
        return f(vm).map(Some);
    };
    if with_bridge(vm, |s| s.active_doc)? == Some(doc_id) {
        return f(vm).map(Some);
    }
    let Some(frame_gen) = with_bridge(vm, |s| s.child_frames.get(&doc_id).map(|c| c.generation))?
    else {
        return Ok(None);
    };
    let (_, _, saved) = enter_child_frame_globals(vm, doc_id, frame_gen)?;
    let res = f(vm);
    sync_window_globals_to_child(vm, &saved);
    restore_window_globals(vm, saved);
    res.map(Some)
}

/// Immediately resolve a pending JS `fetch()` promise with a streaming `Response`
/// and register its [`ReadableInner`] for subsequent chunk delivery.
///
/// Returns `Ok(true)` if a matching pending `fetch()` promise was found and resolved.
pub(crate) fn begin_streaming_fetch(
    vm: &mut Vm,
    request_id: u64,
    status: u16,
    url: String,
    headers: Vec<(String, String)>,
) -> EcmaResult<bool> {
    let Some(entry) = take_pending_fetch_entry(vm, request_id) else {
        return Ok(false);
    };
    let root = ensure_streaming_map(vm)?;
    let mark = save_gc_roots(vm);
    push_gc_root(vm, entry.resolve);
    push_gc_root(vm, entry.reject);
    let res = (|| -> EcmaResult<()> {
        let _ = with_doc_globals_no_drain(vm, entry.doc_id, |vm| {
            let (resp_obj, inner, body) = make_streaming_response(status, url, headers, vm)?;
            if let Some(map) = vm.host_data_mut::<StreamingFetchMap>(root) {
                if map.active.len() >= MAX_STREAMING_FETCHES {
                    let _ = close_readable_inner(vm, &inner);
                    let _ = body.borrow_mut().finish_and_settle(vm);
                } else {
                    map.active.insert(
                        request_id,
                        StreamingFetchEntry {
                            doc_id: entry.doc_id,
                            inner,
                            body,
                        },
                    );
                }
            }
            let _ = vm.call_value(
                entry.resolve,
                JsValue::undefined(),
                &[JsValue::from_handle(resp_obj)],
            );
            Ok(())
        })?;
        Ok(())
    })();
    restore_gc_roots(vm, mark);
    res?;
    Ok(true)
}

/// Forward an inbound chunk for an active streaming `fetch()` into its `ReadableStream`.
///
/// Closes the stream when `eof` is `true`. Returns `Ok(true)` if `request_id` was active.
pub(crate) fn push_streaming_fetch_chunk(
    vm: &mut Vm,
    request_id: u64,
    bytes: Vec<u8>,
    eof: bool,
) -> EcmaResult<bool> {
    let Some(root) = get_vm_data::<StreamingFetchRoot>(vm).copied() else {
        return Ok(false);
    };
    let entry = vm.host_data_mut::<StreamingFetchMap>(root.0).and_then(|m| {
        if eof {
            m.active.remove(&request_id)
        } else {
            m.active.get(&request_id).cloned()
        }
    });
    let Some(entry) = entry else {
        return Ok(false);
    };
    let stream_used = entry.inner.try_borrow().is_ok_and(|i| i.is_used());
    let mut skip_enqueue = false;
    if let Ok(mut body) = entry.body.try_borrow_mut() {
        body.push_chunk(&bytes, stream_used);
        skip_enqueue = body.is_consumed();
    }
    with_doc_globals_no_drain(vm, entry.doc_id, |vm| {
        if !bytes.is_empty() && !skip_enqueue {
            let ta = alloc_uint8_array(vm, bytes)?;
            enqueue_into_inner(vm, &entry.inner, JsValue::from_handle(ta))?;
        }
        if eof {
            close_readable_inner(vm, &entry.inner)?;
            let mut body_borrow = entry.body.borrow_mut();
            body_borrow.finish_and_settle(vm)?;
        }
        Ok(())
    })?;
    Ok(true)
}

/// Drop any active streaming fetch entry when its stream is cancelled or torn down.
#[allow(dead_code)]
pub(crate) fn has_active_streaming_fetch(vm: &Vm, request_id: u64) -> bool {
    let Some(root) = get_vm_data::<StreamingFetchRoot>(vm) else {
        return false;
    };
    vm.host_data::<StreamingFetchMap>(root.0)
        .is_some_and(|m| m.active.contains_key(&request_id))
}

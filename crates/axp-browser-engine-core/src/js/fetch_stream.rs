//! Incremental streaming `Response.body` delivery for host-brokered `fetch()` responses.

use std::any::Any;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use super::{peek_pending_fetch_doc_id, take_pending_fetch_entry};
use crate::js::ecmar_rt::{get_vm_data, pin_internal_gc_root, set_vm_data};
use crate::js::fetch_response::{StreamingBodyState, alloc_uint8_array, make_streaming_response};
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::iframe_lifecycle::with_child_frame_globals;
use crate::js::streams::{ReadableInner, close_readable_inner, enqueue_into_inner};

const MAX_STREAMING_FETCHES: usize = 64;

struct StagedResponseInit {
    status: u16,
    url: String,
    headers: Vec<(String, String)>,
    resolve: JsValue,
    reject: JsValue,
}

struct LiveStreamState {
    inner: Rc<RefCell<ReadableInner>>,
    body: Rc<RefCell<StreamingBodyState>>,
}

struct StreamingFetchEntry {
    doc_id: Option<u32>,
    staged: Option<StagedResponseInit>,
    live: Option<LiveStreamState>,
    pending_chunks: Vec<Vec<u8>>,
    eof: bool,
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
            if let Some(staged) = &entry.staged {
                visitor(staged.resolve);
                visitor(staged.reject);
            }
            if let Some(live) = &entry.live {
                if let Ok(inner) = live.inner.try_borrow() {
                    inner.trace(visitor);
                }
                if let Ok(body) = live.body.try_borrow() {
                    body.trace(visitor);
                }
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

/// Stage response headers for a pending JS `fetch()` promise so it can be constructed and
/// resolved inside the initiating document's globals on the next frame turn.
///
/// Streaming IPC frames arrive between turns when `DomBridgeState.child_frames` is swapped out
/// and microtasks cannot safely drain. Deferring construction and resolution to
/// [`drain_streaming_fetches`] guarantees iframe fetches are never dropped and `.then()` handlers
/// always execute inside the initiating document's globals with a live DOM bridge.
///
/// Returns `Ok(true)` if a matching pending `fetch()` promise was staged for streaming.
pub(crate) fn begin_streaming_fetch(
    vm: &mut Vm,
    request_id: u64,
    status: u16,
    url: String,
    headers: Vec<(String, String)>,
) -> EcmaResult<bool> {
    if peek_pending_fetch_doc_id(vm, request_id).is_none() {
        return Ok(false);
    }
    let root = ensure_streaming_map(vm)?;
    if vm
        .host_data::<StreamingFetchMap>(root)
        .is_some_and(|map| map.active.len() >= MAX_STREAMING_FETCHES)
    {
        return Ok(false);
    }
    let Some(entry) = take_pending_fetch_entry(vm, request_id) else {
        return Ok(false);
    };
    if let Some(map) = vm.host_data_mut::<StreamingFetchMap>(root) {
        map.active.insert(
            request_id,
            StreamingFetchEntry {
                doc_id: entry.doc_id,
                staged: Some(StagedResponseInit {
                    status,
                    url,
                    headers,
                    resolve: entry.resolve,
                    reject: entry.reject,
                }),
                live: None,
                pending_chunks: Vec::new(),
                eof: false,
            },
        );
    }
    Ok(true)
}

/// Buffer an inbound chunk for an active streaming `fetch()` to flush on the next frame turn.
///
/// Marks the entry EOF when `eof` is `true`. Returns `Ok(true)` if `request_id` was active.
pub(crate) fn push_streaming_fetch_chunk(
    vm: &mut Vm,
    request_id: u64,
    bytes: Vec<u8>,
    eof: bool,
) -> EcmaResult<bool> {
    let Some(root) = get_vm_data::<StreamingFetchRoot>(vm).copied() else {
        return Ok(false);
    };
    let Some(map) = vm.host_data_mut::<StreamingFetchMap>(root.0) else {
        return Ok(false);
    };
    let Some(entry) = map.active.get_mut(&request_id) else {
        return Ok(false);
    };
    if !bytes.is_empty() {
        entry.pending_chunks.push(bytes);
    }
    if eof {
        entry.eof = true;
    }
    Ok(true)
}

struct PendingStreamWork {
    request_id: u64,
    doc_id: Option<u32>,
    staged: Option<StagedResponseInit>,
    live: Option<LiveStreamState>,
    chunks: Vec<Vec<u8>>,
    eof: bool,
}

fn flush_stream_work(vm: &mut Vm, root: Handle, work: PendingStreamWork) -> EcmaResult<()> {
    let mark = save_gc_roots(vm);
    if let Some(ref staged) = work.staged {
        push_gc_root(vm, staged.resolve);
        push_gc_root(vm, staged.reject);
    }
    let res = with_child_frame_globals(vm, work.doc_id, |vm| {
        let live = if let Some(staged) = work.staged {
            let (resp_obj, inner, body) =
                make_streaming_response(staged.status, staged.url, staged.headers, vm)?;
            let state = LiveStreamState {
                inner: Rc::clone(&inner),
                body: Rc::clone(&body),
            };
            if !work.eof
                && let Some(map) = vm.host_data_mut::<StreamingFetchMap>(root)
                && let Some(entry) = map.active.get_mut(&work.request_id)
            {
                entry.live = Some(LiveStreamState { inner, body });
            }
            let _ = vm.call_value(
                staged.resolve,
                JsValue::undefined(),
                &[JsValue::from_handle(resp_obj)],
            );
            let _ = vm.drain_microtasks();
            Some(state)
        } else {
            work.live
        };
        if let Some(live) = live {
            for bytes in work.chunks {
                let stream_used = live.inner.try_borrow().is_ok_and(|i| i.is_used());
                let mut skip_enqueue = false;
                if let Ok(mut body) = live.body.try_borrow_mut() {
                    body.push_chunk(&bytes, stream_used);
                    skip_enqueue = body.is_consumed();
                }
                if !bytes.is_empty() && !skip_enqueue {
                    let ta = alloc_uint8_array(vm, bytes)?;
                    enqueue_into_inner(vm, &live.inner, JsValue::from_handle(ta))?;
                }
            }
            if work.eof {
                close_readable_inner(vm, &live.inner)?;
                let mut body_borrow = live.body.borrow_mut();
                body_borrow.finish_and_settle(vm)?;
            }
        }
        Ok(())
    });
    restore_gc_roots(vm, mark);
    res.map(|_| ())
}

/// Resolve staged streaming `fetch()` responses and flush buffered chunks inside each
/// initiating document's globals with the live DOM bridge active.
pub(crate) fn drain_streaming_fetches(vm: &mut Vm) -> EcmaResult<usize> {
    let Some(root) = get_vm_data::<StreamingFetchRoot>(vm).copied() else {
        return Ok(0);
    };
    let pending: Vec<PendingStreamWork> = vm
        .host_data_mut::<StreamingFetchMap>(root.0)
        .map(|map| {
            let mut out = Vec::new();
            for (&request_id, entry) in &mut map.active {
                if entry.staged.is_none() && entry.pending_chunks.is_empty() && !entry.eof {
                    continue;
                }
                let live = entry.live.as_ref().map(|l| LiveStreamState {
                    inner: Rc::clone(&l.inner),
                    body: Rc::clone(&l.body),
                });
                out.push(PendingStreamWork {
                    request_id,
                    doc_id: entry.doc_id,
                    staged: entry.staged.take(),
                    live,
                    chunks: std::mem::take(&mut entry.pending_chunks),
                    eof: entry.eof,
                });
            }
            out
        })
        .unwrap_or_default();
    let count = pending.len();
    for work in pending {
        let remove = work.eof;
        let req_id = work.request_id;
        flush_stream_work(vm, root.0, work)?;
        if remove && let Some(map) = vm.host_data_mut::<StreamingFetchMap>(root.0) {
            map.active.remove(&req_id);
        }
    }
    Ok(count)
}

/// Return whether `request_id` has an active streaming `fetch()` entry.
#[allow(dead_code)]
pub(crate) fn has_active_streaming_fetch(vm: &Vm, request_id: u64) -> bool {
    let Some(root) = get_vm_data::<StreamingFetchRoot>(vm) else {
        return false;
    };
    vm.host_data::<StreamingFetchMap>(root.0)
        .is_some_and(|m| m.active.contains_key(&request_id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::{NodeKind, SlabDom, parse_html_chunked};
    use crate::js::backend::JsLimits;
    use crate::js::dom_bridge::FetchCacheMap;
    use crate::js::iframe::ChildFrameDoc;
    use crate::js::realm::FrameJsRealm;

    fn find_slot_by_id(dom: &SlabDom, id: &str) -> Option<(u32, u32)> {
        dom.slots.iter().enumerate().find_map(|(idx, slot)| {
            let s = slot.as_ref()?;
            (s.attr("id") == Some(id)).then_some((idx as u32, s.generation))
        })
    }

    fn text_of_id(dom: &SlabDom, id: &str) -> Option<String> {
        let (slot_idx, _) = find_slot_by_id(dom, id)?;
        let parent = dom.slots.get(slot_idx as usize)?.as_ref()?;
        let mut out = String::new();
        for &c in &parent.children {
            if let Some(Some(s)) = dom.slots.get(c as usize)
                && let NodeKind::Text(ref t) = s.kind
            {
                out.push_str(t);
            }
        }
        Some(out)
    }

    #[test]
    fn streaming_fetch_in_child_iframe_runs_then_handlers_in_child_globals() {
        let mut dom = parse_html_chunked(
            "<!doctype html><html><head><title>Parent</title></head><body>\
             <div id=\"marker\">parent</div>\
             <iframe id=\"child\" src=\"https://example.test/child.html\"></iframe>\
             </body></html>",
        );
        let child_dom = parse_html_chunked(
            "<!doctype html><html><head><title>Child</title></head><body>\
             <div id=\"marker\">child</div>\
             <div id=\"result\">pending</div>\
             </body></html>",
        );
        let (slot, generation) = find_slot_by_id(&dom, "child").expect("iframe slot");
        let limits = JsLimits::default();
        let cache = FetchCacheMap::default();
        let base = Some("https://example.test/");
        let mut realm = FrameJsRealm::new(1);
        realm
            .eval_script(&mut dom, "", limits, base, None, &cache)
            .expect("init parent");

        let mut child = ChildFrameDoc::about_blank(generation);
        child.url = "https://example.test/child.html".to_owned();
        child.dom = child_dom;
        let mut children = HashMap::new();
        children.insert(slot, child);
        realm.pending_child_frames = Some(children);

        let script = r#"
            window.CHILD_TAG = 'perf-dashboard';
            fetch('/api/manifest.json')
              .then(function(r) { return r.json(); })
              .then(function(d) {
                document.getElementById('result').textContent =
                  window.CHILD_TAG + ':' + document.getElementById('marker').textContent + ':' + d.name;
              });
        "#;
        let (out, err) = realm.run_child_iframe(
            &mut dom,
            slot,
            generation,
            &[script.to_owned()],
            &[],
            limits,
            base,
            None,
            &cache,
        );
        assert!(err.is_none(), "iframe script error: {err:?}");
        assert_eq!(
            out.pending_fetches.len(),
            1,
            "expected one pending fetch from iframe"
        );
        let req_id = out.pending_fetches[0].request_id;

        // Simulate host streaming headers and body arriving between turns
        // when `DomBridgeState.child_frames` is swapped out.
        {
            let vm = realm.realm.as_mut().expect("realm").vm_mut();
            let began = begin_streaming_fetch(
                vm,
                req_id,
                200,
                "https://example.test/api/manifest.json".to_owned(),
                vec![("content-type".to_owned(), "application/json".to_owned())],
            )
            .expect("begin_streaming_fetch");
            assert!(began);
            let pushed = push_streaming_fetch_chunk(vm, req_id, br#"{"name":"ok"}"#.to_vec(), true)
                .expect("push_streaming_fetch_chunk");
            assert!(pushed);
            // Must remain staged until the next turn swap.
            assert!(has_active_streaming_fetch(vm, req_id));
        }

        let (_tick, err) =
            realm.tick_frame_with_raf(&mut dom, 0, false, limits, base, None, &cache);
        assert!(err.is_none(), "unexpected tick error: {err:?}");

        let parent_marker = text_of_id(&dom, "marker");
        let child_text = realm
            .pending_child_frames
            .as_ref()
            .and_then(|cf| cf.get(&slot))
            .and_then(|c| text_of_id(&c.dom, "result"));
        assert_eq!(parent_marker.as_deref(), Some("parent"));
        assert_eq!(child_text.as_deref(), Some("perf-dashboard:child:ok"));
        let vm = realm.realm.as_ref().expect("realm").vm();
        assert!(!has_active_streaming_fetch(vm, req_id));
    }

    #[test]
    fn streaming_fetch_clone_retains_bytes_after_original_text_consumes() {
        let mut dom = parse_html_chunked(
            "<!doctype html><html><body>\
             <div id=\"text\">pending</div>\
             <div id=\"meta\">pending</div>\
             </body></html>",
        );
        let limits = JsLimits::default();
        let cache = FetchCacheMap::default();
        let base = Some("https://example.test/");
        let mut realm = FrameJsRealm::new(1);
        let script = r#"
            fetch('/echo-cookie', { credentials: 'omit' }).then(function(r) {
              var c = r.clone();
              var c2 = r.clone();
              return r.text().then(function(t) {
                var used = r.bodyUsed;
                return c.bytes().then(function(b) {
                  return c2.text().then(function(t2) {
                    document.getElementById('text').textContent = t;
                    document.getElementById('meta').textContent =
                      'used:' + used + ':bytes:' + b.length + ':c2:' + t2;
                  });
                });
              });
            });
        "#;
        let out = realm
            .eval_script(&mut dom, script, limits, base, None, &cache)
            .expect("eval_script");
        assert_eq!(out.pending_fetches.len(), 1);
        let req_id = out.pending_fetches[0].request_id;

        {
            let vm = realm.realm.as_mut().expect("realm").vm_mut();
            let began = begin_streaming_fetch(
                vm,
                req_id,
                200,
                "https://example.test/echo-cookie".to_owned(),
                vec![("content-type".to_owned(), "text/plain".to_owned())],
            )
            .expect("begin_streaming_fetch");
            assert!(began);
            let pushed = push_streaming_fetch_chunk(vm, req_id, b"ck:none".to_vec(), true)
                .expect("push_streaming_fetch_chunk");
            assert!(pushed);
        }

        let (_tick, err) =
            realm.tick_frame_with_raf(&mut dom, 0, false, limits, base, None, &cache);
        assert!(err.is_none(), "unexpected tick error: {err:?}");

        assert_eq!(text_of_id(&dom, "text").as_deref(), Some("ck:none"));
        assert_eq!(
            text_of_id(&dom, "meta").as_deref(),
            Some("used:true:bytes:7:c2:ck:none")
        );
    }
}

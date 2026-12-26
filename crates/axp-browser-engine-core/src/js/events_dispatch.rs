//! W3C 3-phase DOM event propagation (capture -> target -> bubble).

use std::borrow::Cow;

use ecmar::{EcmaResult, Handle, JsValue, Vm};

use crate::dom::{NO_NODE, NodeKind, ShadowMode};
use crate::js::dom_bridge::{get_cached_element_wrapper, with_bridge};
use crate::js::ecmar_rt::{get_prop, get_vm_data, js_bool, js_null};
use crate::js::element::{
    ElementHandle, make_element_object, read_element_handle, require_live_handle,
};
use crate::js::event_ctors::{
    EVENT_PHASE_NONE, EventPathEntry, build_dispatched_event_object, clear_event_composed_path,
    event_flags, finalize_in_place_event, has_event_state, prepare_in_place_event,
    set_event_composed_path, set_event_cursor, set_event_dispatching,
    set_event_in_passive_listener, sync_source_event,
};
use crate::js::events_plain::plain_dispatch_event;
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
use crate::js::iframe::{get_or_create_child_document, get_or_create_child_window, with_doc_dom};
use crate::js::iframe_lifecycle::{restore_window_globals, swap_window_globals};
use crate::js::iframe_nav::wrap_frame_window_proxy;

use super::events::{
    EVENT_PHASE_AT_TARGET, ListenerStore, enter_dispatch, exit_dispatch, handle_key,
    invoke_event_listener, is_callable, parse_dispatch_event_args, remove_listener_by_id,
};

const MAX_PARENT_HOPS: usize = 512;
const EVENT_PHASE_CAPTURING: u8 = 1;
const EVENT_PHASE_BUBBLING: u8 = 3;

fn collect_ancestors_root_to_parent(
    handle: ElementHandle,
    bubbles: bool,
    composed: bool,
    vm: &Vm,
) -> EcmaResult<Vec<ElementHandle>> {
    if get_vm_data::<ListenerStore>(vm)
        .is_none_or(|store| store.total_count == 0 || (!bubbles && store.capture_count == 0))
    {
        return Ok(Vec::new());
    }
    let next_parent = |parent: u32, shadow_host: Option<u32>| {
        if parent != NO_NODE {
            parent
        } else if composed {
            shadow_host.unwrap_or(NO_NODE)
        } else {
            NO_NODE
        }
    };
    with_doc_dom(vm, handle.doc_id, |state| {
        let mut ancestors = Vec::new();
        let mut cur = state
            .dom
            .get_checked(handle.slot, handle.generation)
            .map_or(NO_NODE, |node| next_parent(node.parent, node.shadow_host));
        let mut hops = 0usize;
        while cur != NO_NODE && hops < MAX_PARENT_HOPS {
            let Some(node) = state.dom.get(cur) else {
                break;
            };
            ancestors.push(ElementHandle {
                slot: node.slot_index,
                generation: node.generation,
                doc_id: handle.doc_id,
            });
            cur = next_parent(node.parent, node.shadow_host);
            hops = hops.saturating_add(1);
        }
        ancestors.reverse();
        ancestors
    })
}

enum ListenerSnapshot {
    Empty,
    One((u64, bool, bool, JsValue)),
    Many(Vec<(u64, bool, bool, JsValue)>),
}

impl ListenerSnapshot {
    fn is_empty(&self) -> bool {
        matches!(self, Self::Empty)
    }
}

fn event_on_prop(event_type: &str) -> Cow<'static, str> {
    match event_type {
        "click" => Cow::Borrowed("onclick"),
        "input" => Cow::Borrowed("oninput"),
        "change" => Cow::Borrowed("onchange"),
        "keydown" => Cow::Borrowed("onkeydown"),
        "keyup" => Cow::Borrowed("onkeyup"),
        "keypress" => Cow::Borrowed("onkeypress"),
        "mousedown" => Cow::Borrowed("onmousedown"),
        "mouseup" => Cow::Borrowed("onmouseup"),
        "mousemove" => Cow::Borrowed("onmousemove"),
        "focus" => Cow::Borrowed("onfocus"),
        "blur" => Cow::Borrowed("onblur"),
        "submit" => Cow::Borrowed("onsubmit"),
        "dblclick" => Cow::Borrowed("ondblclick"),
        "load" => Cow::Borrowed("onload"),
        "error" => Cow::Borrowed("onerror"),
        _ => Cow::Owned(format!("on{event_type}")),
    }
}

fn snapshot_listeners(
    handle: &ElementHandle,
    event_type: &str,
    capture_filter: Option<bool>,
    vm: &Vm,
) -> ListenerSnapshot {
    let Some(store) = get_vm_data::<ListenerStore>(vm) else {
        return ListenerSnapshot::Empty;
    };
    let Some(list) = store.by_handle.get(&handle_key(handle)) else {
        return ListenerSnapshot::Empty;
    };
    let mut out = ListenerSnapshot::Empty;
    for entry in list {
        if entry.event_type != event_type || capture_filter.is_some_and(|c| entry.capture != c) {
            continue;
        }
        let item = (entry.id, entry.once, entry.passive, entry.callback);
        out = match out {
            ListenerSnapshot::Empty => ListenerSnapshot::One(item),
            ListenerSnapshot::One(first) => ListenerSnapshot::Many(vec![first, item]),
            ListenerSnapshot::Many(mut vec) => {
                vec.push(item);
                ListenerSnapshot::Many(vec)
            }
        };
    }
    out
}

fn invoke_snapshot_entry(
    entry: (u64, bool, bool, JsValue),
    current_target: JsValue,
    event_obj: Handle,
    event_val: JsValue,
    vm: &mut Vm,
) -> EcmaResult<bool> {
    let (id, once, passive, callback) = entry;
    let (_, stop_immediate, _) = event_flags(vm, event_obj);
    if stop_immediate {
        return Ok(false);
    }
    if once {
        remove_listener_by_id(id, vm);
    }
    let prev_passive = if passive {
        set_event_in_passive_listener(vm, event_obj, true)
    } else {
        false
    };
    let res = invoke_event_listener(vm, callback, current_target, event_val);
    if passive {
        let _ = set_event_in_passive_listener(vm, event_obj, prev_passive);
    }
    res?;
    Ok(true)
}

fn invoke_node_listeners(
    node_handle: &ElementHandle,
    event_type: &str,
    on_prop: &str,
    phase: u8,
    capture_filter: Option<bool>,
    event_obj: Handle,
    vm: &mut Vm,
) -> EcmaResult<()> {
    let listeners = snapshot_listeners(node_handle, event_type, capture_filter, vm);
    let mut inline_handler = if capture_filter != Some(true)
        && let Some(cached) = get_cached_element_wrapper(
            vm,
            node_handle.doc_id,
            node_handle.slot,
            node_handle.generation,
        ) {
        get_prop(vm, cached, on_prop)
            .ok()
            .filter(|v| is_callable(*v))
    } else {
        None
    };
    if inline_handler.is_some()
        && matches!(event_type, "load" | "error")
        && with_doc_dom(vm, node_handle.doc_id, |state| {
            state
                .dom
                .get_checked(node_handle.slot, node_handle.generation)
                .is_some_and(|node| node.tag().is_some_and(|t| t.eq_ignore_ascii_case("iframe")))
        })
        .unwrap_or(false)
    {
        inline_handler = None;
    }
    if listeners.is_empty() && inline_handler.is_none() {
        return Ok(());
    }
    let mark = save_gc_roots(vm);
    let event_val = JsValue::from_handle(event_obj);
    push_gc_root(vm, event_val);
    match &listeners {
        ListenerSnapshot::Empty => {}
        ListenerSnapshot::One((_, _, _, cb)) => push_gc_root(vm, *cb),
        ListenerSnapshot::Many(list) => {
            for &(_, _, _, cb) in list {
                push_gc_root(vm, cb);
            }
        }
    }
    if let Some(handler) = inline_handler {
        push_gc_root(vm, handler);
    }
    let res = (|| -> EcmaResult<()> {
        let current_target = JsValue::from_handle(make_element_object(node_handle.clone(), vm)?);
        push_gc_root(vm, current_target);
        set_event_cursor(vm, event_obj, phase, current_target);
        match listeners {
            ListenerSnapshot::Empty => {}
            ListenerSnapshot::One(entry) => {
                let _ = invoke_snapshot_entry(entry, current_target, event_obj, event_val, vm)?;
            }
            ListenerSnapshot::Many(list) => {
                for entry in list {
                    if !invoke_snapshot_entry(entry, current_target, event_obj, event_val, vm)? {
                        break;
                    }
                }
            }
        }
        if let Some(handler) = inline_handler {
            let (_, stop_immediate, _) = event_flags(vm, event_obj);
            if !stop_immediate {
                let ret = vm.call_value(handler, current_target, &[event_val])?;
                if ret.as_bool() == Some(false)
                    && let Ok(pd) = get_prop(vm, event_obj, "preventDefault")
                    && is_callable(pd)
                {
                    let _ = vm.call_value(pd, event_val, &[]);
                }
            }
        }
        Ok(())
    })();
    restore_gc_roots(vm, mark);
    res
}

/// Dispatch an event on `handle` with full W3C 3-phase propagation and optional `event.key`.
///
/// Returns `Ok(true)` if any listener called `preventDefault()` on a cancelable event.
pub(crate) fn dispatch_event_with_key(
    handle: ElementHandle,
    event_type: &str,
    bubbles: bool,
    cancelable: bool,
    key: Option<&str>,
    vm: &mut Vm,
) -> EcmaResult<bool> {
    enter_dispatch(vm)?;
    let result = dispatch_three_phase(handle, event_type, bubbles, cancelable, true, key, None, vm);
    exit_dispatch(vm);
    result
}

/// Dispatch an event on `handle` with full W3C 3-phase propagation (capture -> target -> bubble).
pub(crate) fn dispatch_event_with_options(
    handle: ElementHandle,
    event_type: &str,
    bubbles: bool,
    cancelable: bool,
    vm: &mut Vm,
) -> EcmaResult<JsValue> {
    let default_prevented =
        dispatch_event_with_key(handle, event_type, bubbles, cancelable, None, vm)?;
    Ok(js_bool(!default_prevented))
}

enum RawPathNode {
    Element(ElementHandle),
    Document,
}

fn collect_composed_path_nodes(
    handle: &ElementHandle,
    composed: bool,
    vm: &Vm,
) -> EcmaResult<(Vec<(RawPathNode, usize)>, bool)> {
    with_doc_dom(vm, handle.doc_id, |state| {
        let Some(start) = state.dom.get_checked(handle.slot, handle.generation) else {
            return (Vec::new(), false);
        };
        let doc_slot = state.dom.document_slot();
        let mut chain: Vec<(RawPathNode, bool)> = Vec::new();
        let mut cur = start.slot_index;
        let mut reached_doc = false;
        let mut hops = 0usize;
        while cur != NO_NODE && hops < MAX_PARENT_HOPS {
            let Some(node) = state.dom.get(cur) else {
                break;
            };
            if node.slot_index == doc_slot || matches!(node.kind, NodeKind::Document) {
                chain.push((RawPathNode::Document, false));
                reached_doc = true;
                break;
            }
            let is_closed_root = matches!(node.kind, NodeKind::ShadowRoot(ShadowMode::Closed));
            chain.push((
                RawPathNode::Element(ElementHandle {
                    slot: node.slot_index,
                    generation: node.generation,
                    doc_id: handle.doc_id,
                }),
                is_closed_root,
            ));
            cur = if node.parent != NO_NODE {
                node.parent
            } else if composed {
                node.shadow_host.unwrap_or(NO_NODE)
            } else {
                NO_NODE
            };
            hops = hops.saturating_add(1);
        }
        chain.reverse();
        let mut closed_depth = 0usize;
        let mut out = Vec::with_capacity(chain.len());
        for (raw, is_closed_root) in chain {
            if is_closed_root {
                closed_depth = closed_depth.saturating_add(1);
            }
            out.push((raw, closed_depth));
        }
        out.reverse();
        (out, reached_doc)
    })
}

fn resolve_doc_and_window(
    vm: &mut Vm,
    doc_id: Option<u32>,
) -> EcmaResult<(Option<JsValue>, Option<JsValue>)> {
    if let Some(id) = doc_id {
        let frame_gen =
            with_bridge(vm, |s| s.child_frames.get(&id).map(|c| c.generation))?.unwrap_or(0);
        let child_doc = get_or_create_child_document(vm, id, frame_gen)?;
        let child_win = get_or_create_child_window(vm, id, frame_gen)?;
        let child_win_proxy = wrap_frame_window_proxy(vm, child_win, Some(id))?;
        Ok((Some(JsValue::from_handle(child_doc)), Some(child_win_proxy)))
    } else if let Some((p_win, p_doc, _)) = crate::js::iframe_globals::parent_window_handles(vm) {
        Ok((Some(p_doc), Some(p_win)))
    } else {
        Ok((vm.get_global("document"), vm.get_global("window")))
    }
}

fn build_composed_path(
    handle: &ElementHandle,
    composed: bool,
    vm: &mut Vm,
) -> EcmaResult<Vec<EventPathEntry>> {
    let (raw_nodes, reached_doc) = collect_composed_path_nodes(handle, composed, vm)?;
    if raw_nodes.is_empty() {
        return Ok(Vec::new());
    }
    let mark = save_gc_roots(vm);
    let result = (|| -> EcmaResult<Vec<EventPathEntry>> {
        let (doc_val, win_val) = if reached_doc {
            resolve_doc_and_window(vm, handle.doc_id)?
        } else {
            (None, None)
        };
        if let Some(d) = doc_val {
            push_gc_root(vm, d);
        }
        if let Some(w) = win_val {
            push_gc_root(vm, w);
        }
        let mut path = Vec::with_capacity(raw_nodes.len() + usize::from(win_val.is_some()));
        for (raw, closed_depth) in raw_nodes {
            let target = match raw {
                RawPathNode::Element(h) => JsValue::from_handle(make_element_object(h, vm)?),
                RawPathNode::Document => match doc_val {
                    Some(d) => d,
                    None => continue,
                },
            };
            push_gc_root(vm, target);
            path.push(EventPathEntry {
                target,
                closed_depth,
            });
        }
        if reached_doc && let Some(win) = win_val {
            path.push(EventPathEntry {
                target: win,
                closed_depth: 0,
            });
        }
        Ok(path)
    })();
    restore_gc_roots(vm, mark);
    result
}

#[allow(clippy::too_many_arguments)]
fn dispatch_three_phase(
    handle: ElementHandle,
    event_type: &str,
    bubbles: bool,
    cancelable: bool,
    composed: bool,
    key: Option<&str>,
    source_obj: Option<Handle>,
    vm: &mut Vm,
) -> EcmaResult<bool> {
    let ancestors = collect_ancestors_root_to_parent(handle.clone(), bubbles, composed, vm)?;
    let composed_path = build_composed_path(&handle, composed, vm)?;
    let target_obj = JsValue::from_handle(make_element_object(handle.clone(), vm)?);
    let (event_obj, in_place) = match source_obj.filter(|&s| has_event_state(vm, s)) {
        Some(src) => {
            prepare_in_place_event(vm, src, target_obj, cancelable);
            (src, true)
        }
        None => (
            build_dispatched_event_object(
                vm, event_type, bubbles, cancelable, key, target_obj, source_obj,
            )?,
            false,
        ),
    };
    set_event_composed_path(vm, event_obj, composed_path);

    let mark = save_gc_roots(vm);
    push_gc_root(vm, target_obj);
    push_gc_root(vm, JsValue::from_handle(event_obj));
    if let Some(src) = source_obj {
        push_gc_root(vm, JsValue::from_handle(src));
    }
    let result = (|| -> EcmaResult<bool> {
        let current_active_doc = with_bridge(vm, |s| s.active_doc)?;
        let saved = if current_active_doc == handle.doc_id {
            None
        } else if let Some(doc_id) = handle.doc_id {
            let frame_gen = with_bridge(vm, |s| s.child_frames.get(&doc_id).map(|c| c.generation))?
                .unwrap_or(0);
            let child_win = get_or_create_child_window(vm, doc_id, frame_gen)?;
            let child_doc = get_or_create_child_document(vm, doc_id, frame_gen)?;
            let child_loc = vm
                .host_data::<crate::js::iframe::ChildWindowHandle>(child_win)
                .and_then(|h| h.location)
                .map_or_else(JsValue::undefined, JsValue::from_handle);
            let child_win_proxy = wrap_frame_window_proxy(vm, child_win, Some(doc_id))?;
            Some(swap_window_globals(
                vm,
                Some(doc_id),
                child_win_proxy,
                JsValue::from_handle(child_doc),
                child_loc,
            )?)
        } else if let Some((p_win, p_doc, p_loc)) =
            crate::js::iframe_globals::parent_window_handles(vm)
        {
            Some(swap_window_globals(vm, None, p_win, p_doc, p_loc)?)
        } else {
            None
        };

        if !in_place {
            set_event_dispatching(vm, event_obj, true);
        }
        let result = run_three_phases(vm, &ancestors, &handle, event_type, bubbles, event_obj);
        if let Some(prev) = saved {
            restore_window_globals(vm, prev);
        }
        if in_place {
            finalize_in_place_event(vm, event_obj);
        } else {
            clear_event_composed_path(vm, event_obj);
            set_event_dispatching(vm, event_obj, false);
            set_event_cursor(vm, event_obj, EVENT_PHASE_NONE, js_null());
            sync_source_event(vm, source_obj, event_obj, target_obj);
        }
        result
    })();
    restore_gc_roots(vm, mark);
    result
}

fn run_three_phases(
    vm: &mut Vm,
    ancestors: &[ElementHandle],
    handle: &ElementHandle,
    event_type: &str,
    bubbles: bool,
    event_obj: Handle,
) -> EcmaResult<bool> {
    let on_prop = event_on_prop(event_type);
    for anc in ancestors {
        invoke_node_listeners(
            anc,
            event_type,
            &on_prop,
            EVENT_PHASE_CAPTURING,
            Some(true),
            event_obj,
            vm,
        )?;
        let (stopped, _, prevented) = event_flags(vm, event_obj);
        if stopped {
            return Ok(prevented);
        }
    }
    invoke_node_listeners(
        handle,
        event_type,
        &on_prop,
        EVENT_PHASE_AT_TARGET,
        None,
        event_obj,
        vm,
    )?;
    if bubbles && !event_flags(vm, event_obj).0 {
        for anc in ancestors.iter().rev() {
            invoke_node_listeners(
                anc,
                event_type,
                &on_prop,
                EVENT_PHASE_BUBBLING,
                Some(false),
                event_obj,
                vm,
            )?;
            if event_flags(vm, event_obj).0 {
                break;
            }
        }
    }
    Ok(event_flags(vm, event_obj).2)
}

/// Dispatch a bubbling, cancelable event on `handle` (used by `click()` / `submit()`).
pub(crate) fn dispatch_event_on_handle(
    handle: ElementHandle,
    event_type: &str,
    vm: &mut Vm,
) -> EcmaResult<JsValue> {
    dispatch_event_with_options(handle, event_type, true, true, vm)
}

/// Native `element.dispatchEvent(eventOrType)` implementation.
pub(crate) fn element_dispatch_event(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    if read_element_handle(vm, this).is_none() {
        return plain_dispatch_event(vm, this, args);
    }
    let handle = require_live_handle(vm, this)?;
    let (event_type, bubbles, cancelable, composed, source_obj) =
        parse_dispatch_event_args(vm, args)?;
    enter_dispatch(vm)?;
    let result = dispatch_three_phase(
        handle,
        &event_type,
        bubbles,
        cancelable,
        composed,
        None,
        source_obj,
        vm,
    );
    exit_dispatch(vm);
    Ok(js_bool(!result?))
}

#[cfg(test)]
mod tests {
    use crate::dom::{SlabDom, parse_html_chunked};
    use crate::js::backend::JsLimits;
    use crate::js::realm::FrameJsRealm;

    fn text_by_id(dom: &SlabDom, id: &str) -> String {
        let slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some(id))
            .expect("element with id");
        dom.text_content(slot.slot_index)
    }

    fn run_script(dom: &mut SlabDom, script: &str) {
        let mut realm = FrameJsRealm::new(1);
        let cache = crate::js::FetchCacheMap::default();
        realm
            .eval_script(dom, script, JsLimits::default(), None, None, &cache)
            .expect("eval script");
    }

    #[test]
    fn composed_path_exists_on_event_ctors_and_click() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="d"></div><div id="out"></div></body></html>"#,
        );
        run_script(
            &mut dom,
            r#"
            const protoOk = typeof Event.prototype.composedPath === 'function';
            const evOk = typeof new Event('x').composedPath === 'function';
            const mouseOk = typeof new MouseEvent('x').composedPath === 'function';
            const customOk = typeof new CustomEvent('x').composedPath === 'function';
            const d = document.getElementById('d');
            let clickOk = false;
            d.addEventListener('click', e => {
                clickOk = typeof e.composedPath === 'function' && e.composedPath().length === 5;
            });
            d.click();
            document.getElementById('out').textContent =
                [protoOk, evOk, mouseOk, customOk, clickOk].join(',');
        "#,
        );
        assert_eq!(text_by_id(&dom, "out"), "true,true,true,true,true");
    }

    #[test]
    fn composed_path_empty_before_and_after_dispatch() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="d"></div><div id="out"></div></body></html>"#,
        );
        run_script(
            &mut dom,
            r#"
            const d = document.getElementById('d');
            const ev = new Event('q', { bubbles: true });
            const beforeLen = ev.composedPath().length;
            let duringLen = -1;
            d.addEventListener('q', e => {
                const p1 = e.composedPath();
                const p2 = e.composedPath();
                duringLen = (p1 !== p2) ? p1.length : -2;
            });
            d.dispatchEvent(ev);
            const afterLen = ev.composedPath().length;
            document.getElementById('out').textContent = [beforeLen, duringLen, afterLen].join(',');
        "#,
        );
        assert_eq!(text_by_id(&dom, "out"), "0,5,0");
    }

    #[test]
    fn composed_path_div_and_form_proxy_match_five_node_chain() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="d"></div><form id="f"><input name="a"></form><div id="out"></div></body></html>"#,
        );
        run_script(
            &mut dom,
            r#"
            const d = document.getElementById('d');
            const f = document.getElementById('f');
            let dRes = '';
            let fRes = '';
            d.addEventListener('q', e => {
                const p = e.composedPath();
                dRes = [
                    p.length,
                    p[0] === d,
                    p[1] === document.body,
                    p[2] === document.documentElement,
                    p[3] === document,
                    p[4] === window,
                ].join(':');
            });
            f.addEventListener('q', e => {
                const p = e.composedPath();
                fRes = [
                    p.length,
                    p[0] === f,
                    p[1] === document.body,
                    p[2] === document.documentElement,
                    p[3] === document,
                    p[4] === window,
                ].join(':');
            });
            d.dispatchEvent(new Event('q', { bubbles: true }));
            f.dispatchEvent(new Event('q', { bubbles: true }));
            document.getElementById('out').textContent = dRes + '|' + fRes;
        "#,
        );
        assert_eq!(
            text_by_id(&dom, "out"),
            "5:true:true:true:true:true|5:true:true:true:true:true"
        );
    }

    #[test]
    fn composed_path_open_shadow_root_respects_composed_flag() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="host"></div><div id="out"></div></body></html>"#,
        );
        run_script(
            &mut dom,
            r#"
            const host = document.getElementById('host');
            const root = host.attachShadow({ mode: 'open' });
            const inner = document.createElement('span');
            inner.id = 'inner';
            root.appendChild(inner);

            let innerTrue = '';
            let hostTrue = '';
            let innerFalse = '';
            let hostFalseCount = 0;

            inner.addEventListener('open-true', e => {
                const p = e.composedPath();
                innerTrue = [p.length, p[0] === inner, p[1] === root, p[2] === host, p[5] === document, p[6] === window].join(':');
            });
            host.addEventListener('open-true', e => {
                const p = e.composedPath();
                hostTrue = [p.length, p[0] === inner, p[1] === root, p[2] === host, p[5] === document, p[6] === window].join(':');
            });
            inner.addEventListener('open-false', e => {
                const p = e.composedPath();
                innerFalse = [p.length, p[0] === inner, p[1] === root].join(':');
            });
            host.addEventListener('open-false', () => { hostFalseCount++; });

            inner.dispatchEvent(new Event('open-true', { bubbles: true, composed: true }));
            inner.dispatchEvent(new Event('open-false', { bubbles: true, composed: false }));
            document.getElementById('out').textContent = [innerTrue, hostTrue, innerFalse, hostFalseCount].join('|');
        "#,
        );
        assert_eq!(
            text_by_id(&dom, "out"),
            "7:true:true:true:true:true|7:true:true:true:true:true|2:true:true|0"
        );
    }

    #[test]
    fn composed_path_closed_shadow_root_hides_shadow_nodes_outside() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="host"></div><div id="out"></div></body></html>"#,
        );
        run_script(
            &mut dom,
            r#"
            const host = document.getElementById('host');
            const root = host.attachShadow({ mode: 'closed' });
            const inner = document.createElement('span');
            inner.id = 'inner';
            root.appendChild(inner);

            let innerRes = '';
            let rootRes = '';
            let hostRes = '';
            let bodyRes = '';

            inner.addEventListener('closed-ev', e => {
                const p = e.composedPath();
                innerRes = [p.length, p[0] === inner, p[1] === root, p[2] === host, p[5] === document, p[6] === window].join(':');
            });
            root.addEventListener('closed-ev', e => {
                const p = e.composedPath();
                rootRes = [p.length, p[0] === inner, p[1] === root, p[2] === host].join(':');
            });
            host.addEventListener('closed-ev', e => {
                const p = e.composedPath();
                hostRes = [p.length, p[0] === host, p[1] === document.body, p[3] === document, p[4] === window].join(':');
            });
            document.body.addEventListener('closed-ev', e => {
                const p = e.composedPath();
                bodyRes = [p.length, p[0] === host, p[1] === document.body].join(':');
            });

            inner.dispatchEvent(new Event('closed-ev', { bubbles: true, composed: true }));
            document.getElementById('out').textContent = [innerRes, rootRes, hostRes, bodyRes].join('|');
        "#,
        );
        assert_eq!(
            text_by_id(&dom, "out"),
            "7:true:true:true:true:true|7:true:true:true|5:true:true:true:true|5:true:true"
        );
    }
}

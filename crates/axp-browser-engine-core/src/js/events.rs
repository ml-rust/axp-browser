//! W3C 3-phase DOM event propagation (capture -> target -> bubble) and `contentEditable`.

use std::any::Any;
use std::collections::HashMap;

use ecmar::{EcmaResult, Handle, HeapKind, HostData, JsValue, Vm};

use crate::js::dom_bridge::{check_string_limit, with_bridge};
use crate::js::ecmar_rt::{
    arg, get_prop, get_vm_data, get_vm_data_mut, js_undef, pin_internal_gc_root, range_error,
    type_error,
};
use crate::js::element::{ElementHandle, read_element_handle, require_live_handle};
pub(crate) use crate::js::event_ctors::{document_create_event, install_event_constructors};
pub(crate) use crate::js::events_dispatch::{
    dispatch_event_on_handle, dispatch_event_with_key, dispatch_event_with_options,
    element_dispatch_event,
};
use crate::js::events_plain::{plain_add_event_listener, plain_remove_event_listener};
use crate::js::web_apis::arg_str_cow;

pub(super) const EVENT_PHASE_AT_TARGET: u8 = 2;

type HandleKey = (Option<u32>, u32, u32);

#[inline]
pub(super) fn handle_key(h: &ElementHandle) -> HandleKey {
    (h.doc_id, h.slot, h.generation)
}

/// One registered JS event listener tied to a generational DOM slot.
#[derive(Clone)]
pub(crate) struct ListenerEntry {
    pub(crate) id: u64,
    pub(crate) event_type: String,
    pub(crate) capture: bool,
    pub(crate) once: bool,
    pub(crate) callback: JsValue,
}

/// GC-traced backing table keeping registered listener callbacks alive across sweeps.
#[derive(Default)]
struct ListenerGcRoots {
    callbacks: HashMap<u64, JsValue>,
}

impl HostData for ListenerGcRoots {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for &cb in self.callbacks.values() {
            visitor(cb);
        }
    }
}

/// Event listener registry stored inside `Vm` host state.
#[derive(Default)]
pub(crate) struct ListenerStore {
    pub(crate) next_id: u64,
    pub(super) by_handle: HashMap<HandleKey, Vec<ListenerEntry>>,
    id_to_handle: HashMap<u64, HandleKey>,
    pub(super) total_count: usize,
    pub(super) capture_count: usize,
    gc_root: Option<Handle>,
}

fn ensure_listener_gc_root(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<ListenerStore>(vm).and_then(|s| s.gc_root) {
        return Ok(root);
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::new(ListenerGcRoots::default()))?;
    pin_internal_gc_root(vm, holder);
    if let Some(store) = get_vm_data_mut::<ListenerStore>(vm) {
        store.gc_root = Some(holder);
    }
    Ok(holder)
}

pub(super) fn is_callable(val: JsValue) -> bool {
    val.as_handle().is_some_and(|h| {
        matches!(
            h.kind(),
            HeapKind::Function | HeapKind::NativeFn | HeapKind::Proxy
        )
    })
}

pub(super) fn parse_listener_options(vm: &mut Vm, val: JsValue) -> (bool, bool) {
    if let Some(obj) = val.as_handle() {
        let capture = get_prop(vm, obj, "capture").is_ok_and(|v| vm.is_truthy(v));
        let once = get_prop(vm, obj, "once").is_ok_and(|v| vm.is_truthy(v));
        return (capture, once);
    }
    (vm.is_truthy(val), false)
}

pub(super) fn parse_dispatch_event_args(
    vm: &mut Vm,
    args: &[JsValue],
) -> EcmaResult<(String, bool, bool, bool, Option<Handle>)> {
    let first = arg(args, 0);
    let source_obj = first.as_handle();
    let (event_type, bubbles, cancelable, composed) = match source_obj {
        Some(obj) => {
            let type_val = get_prop(vm, obj, "type")?;
            let name = vm.format_value(type_val);
            let bubbles = get_prop(vm, obj, "bubbles").is_ok_and(|v| vm.is_truthy(v));
            let cancelable = get_prop(vm, obj, "cancelable").is_ok_and(|v| vm.is_truthy(v));
            let composed = get_prop(vm, obj, "composed").is_ok_and(|v| vm.is_truthy(v));
            (name, bubbles, cancelable, composed)
        }
        None => (vm.format_value(first), false, false, false),
    };
    Ok((event_type, bubbles, cancelable, composed, source_obj))
}

pub(super) fn enter_dispatch(vm: &mut Vm) -> EcmaResult<()> {
    let entered = with_bridge(vm, |state| {
        if state.event_dispatch_depth >= state.limits.max_event_dispatch_depth {
            return false;
        }
        state.event_dispatch_depth = state.event_dispatch_depth.saturating_add(1);
        true
    })?;
    if !entered {
        return Err(range_error("event dispatch re-entrancy depth exceeded"));
    }
    Ok(())
}

pub(super) fn exit_dispatch(vm: &mut Vm) {
    let _ = with_bridge(vm, |state| {
        state.event_dispatch_depth = state.event_dispatch_depth.saturating_sub(1);
    });
}

/// Remove every DOM event listener and GC root belonging to child iframe `doc_id`.
pub(crate) fn remove_doc_listeners(vm: &mut Vm, doc_id: u32) {
    let (removed_ids, root) = {
        let Some(store) = get_vm_data_mut::<ListenerStore>(vm) else {
            return;
        };
        let mut ids = Vec::new();
        let mut removed_capture = 0usize;
        store.by_handle.retain(|key, list| {
            if key.0 == Some(doc_id) {
                removed_capture =
                    removed_capture.saturating_add(list.iter().filter(|e| e.capture).count());
                ids.extend(list.iter().map(|e| e.id));
                false
            } else {
                true
            }
        });
        for &id in &ids {
            store.id_to_handle.remove(&id);
        }
        store.total_count = store.total_count.saturating_sub(ids.len());
        store.capture_count = store.capture_count.saturating_sub(removed_capture);
        (ids, store.gc_root)
    };
    if let Some(root) = root
        && !removed_ids.is_empty()
        && let Some(roots) = vm.host_data_mut::<ListenerGcRoots>(root)
    {
        for id in removed_ids {
            roots.callbacks.remove(&id);
        }
    }
}

/// Register a DOM event listener on a resolved `ElementHandle` (including `Document`).
pub(crate) fn add_handle_listener(
    vm: &mut Vm,
    handle: ElementHandle,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let (max_string, max_total, max_per_el) = with_bridge(vm, |state| {
        (
            state.limits.max_string_bytes,
            state.limits.max_event_listeners,
            state.limits.max_event_listeners_per_element,
        )
    })?;
    let event_type = arg_str_cow(vm, args, 0);
    check_string_limit(&event_type, max_string, "event type")?;
    let callback = arg(args, 1);
    if callback.is_nullish() {
        return Ok(js_undef());
    }
    if !is_valid_listener(callback) {
        return Err(type_error("addEventListener requires a callable listener"));
    }
    let event_type = event_type.into_owned();
    let (capture, once) = parse_listener_options(vm, arg(args, 2));
    let root = ensure_listener_gc_root(vm)?;
    let store =
        get_vm_data_mut::<ListenerStore>(vm).ok_or_else(|| type_error("listener store missing"))?;
    if store.total_count >= max_total {
        return Err(range_error("maximum total event listeners exceeded"));
    }
    let key = handle_key(&handle);
    let list = store.by_handle.entry(key).or_default();
    if list.len() >= max_per_el {
        return Err(range_error("maximum event listeners per element exceeded"));
    }
    let id = store.next_id.wrapping_add(1);
    store.next_id = id;
    list.push(ListenerEntry {
        id,
        event_type,
        capture,
        once,
        callback,
    });
    store.id_to_handle.insert(id, key);
    store.total_count = store.total_count.saturating_add(1);
    if capture {
        store.capture_count = store.capture_count.saturating_add(1);
    }
    if let Some(roots) = vm.host_data_mut::<ListenerGcRoots>(root) {
        roots.callbacks.insert(id, callback);
    }
    Ok(js_undef())
}

/// Remove a DOM event listener registered on a resolved `ElementHandle` (including `Document`).
pub(crate) fn remove_handle_listener(
    vm: &mut Vm,
    handle: ElementHandle,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let callback = arg(args, 1);
    if callback.as_handle().is_none() {
        return Ok(js_undef());
    }
    let (capture, _) = parse_listener_options(vm, arg(args, 2));
    let key = handle_key(&handle);
    let removal = {
        let event_type = arg_str_cow(vm, args, 0);
        get_vm_data::<ListenerStore>(vm).and_then(|store| {
            let list = store.by_handle.get(&key)?;
            list.iter().position(|e| {
                e.event_type == event_type.as_ref()
                    && e.capture == capture
                    && e.callback == callback
            })
        })
    };
    let Some(pos) = removal else {
        return Ok(js_undef());
    };
    let (removed_id, root) = {
        let Some(store) = get_vm_data_mut::<ListenerStore>(vm) else {
            return Ok(js_undef());
        };
        let mut removed = None;
        let mut remove_bucket = false;
        if let Some(list) = store.by_handle.get_mut(&key)
            && pos < list.len()
        {
            let entry = list.remove(pos);
            removed = Some((entry.id, entry.capture));
            remove_bucket = list.is_empty();
        }
        if remove_bucket {
            store.by_handle.remove(&key);
        }
        if let Some((id, was_capture)) = removed {
            store.id_to_handle.remove(&id);
            store.total_count = store.total_count.saturating_sub(1);
            if was_capture {
                store.capture_count = store.capture_count.saturating_sub(1);
            }
        }
        (removed.map(|(id, _)| id), store.gc_root)
    };
    if let (Some(id), Some(root)) = (removed_id, root)
        && let Some(roots) = vm.host_data_mut::<ListenerGcRoots>(root)
    {
        roots.callbacks.remove(&id);
    }
    Ok(js_undef())
}

/// Register a DOM event listener on `this` with optional boolean or `{ capture, once }`.
pub(crate) fn element_add_event_listener(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    if read_element_handle(vm, this).is_none() {
        return plain_add_event_listener(vm, this, args);
    }
    let handle = require_live_handle(vm, this)?;
    add_handle_listener(vm, handle, args)
}

/// Remove a previously registered event listener matching `(type, callback, capture)`.
pub(crate) fn element_remove_event_listener(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    if read_element_handle(vm, this).is_none() {
        return plain_remove_event_listener(vm, this, args);
    }
    let handle = require_live_handle(vm, this)?;
    remove_handle_listener(vm, handle, args)
}

pub(crate) fn is_valid_listener(v: JsValue) -> bool {
    is_callable(v) || v.as_handle().is_some_and(|h| h.kind() == HeapKind::Object)
}

pub(crate) fn invoke_event_listener(
    vm: &mut Vm,
    listener: JsValue,
    target: JsValue,
    event_val: JsValue,
) -> EcmaResult<()> {
    if is_callable(listener) {
        let _ = vm.call_value(listener, target, &[event_val])?;
    } else if let Some(h) = listener.as_handle() {
        let he = get_prop(vm, h, "handleEvent")?;
        if is_callable(he) {
            let _ = vm.call_value(he, listener, &[event_val])?;
        }
    }
    Ok(())
}

pub(crate) fn invoke_event_listener_in_doc(
    vm: &mut Vm,
    doc_id: Option<u32>,
    listener: JsValue,
    target: JsValue,
    event_val: JsValue,
) -> EcmaResult<()> {
    if is_callable(listener) {
        let _ =
            crate::js::iframe_lifecycle::call_in_doc(vm, doc_id, listener, target, &[event_val])?;
    } else if let Some(h) = listener.as_handle() {
        let he = get_prop(vm, h, "handleEvent")?;
        if is_callable(he) {
            let _ =
                crate::js::iframe_lifecycle::call_in_doc(vm, doc_id, he, listener, &[event_val])?;
        }
    }
    Ok(())
}

pub(super) fn remove_listener_by_id(id: u64, vm: &mut Vm) {
    let root = if let Some(store) = get_vm_data_mut::<ListenerStore>(vm) {
        if let Some(key) = store.id_to_handle.remove(&id) {
            let mut remove_bucket = false;
            if let Some(list) = store.by_handle.get_mut(&key)
                && let Some(pos) = list.iter().position(|e| e.id == id)
            {
                let entry = list.remove(pos);
                store.total_count = store.total_count.saturating_sub(1);
                if entry.capture {
                    store.capture_count = store.capture_count.saturating_sub(1);
                }
                remove_bucket = list.is_empty();
            }
            if remove_bucket {
                store.by_handle.remove(&key);
            }
        }
        store.gc_root
    } else {
        None
    };
    if let Some(root) = root
        && let Some(roots) = vm.host_data_mut::<ListenerGcRoots>(root)
    {
        roots.callbacks.remove(&id);
    }
}

pub(crate) use crate::js::dom_extras::{
    element_get_content_editable, element_is_content_editable, element_set_content_editable,
};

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
    fn three_phase_propagation_capture_target_bubble_order() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="outer"><div id="inner"><button id="btn">go</button></div></div><div id="log"></div></body></html>"#,
        );
        run_script(
            &mut dom,
            r#"
            const log = [];
            const outer = document.getElementById('outer');
            const inner = document.getElementById('inner');
            const btn = document.getElementById('btn');
            outer.addEventListener('ping', e => log.push('outer-cap:' + e.eventPhase), true);
            inner.addEventListener('ping', e => log.push('inner-cap:' + e.eventPhase), { capture: true });
            btn.addEventListener('ping', e => log.push('btn:' + e.eventPhase + ':' + (e.currentTarget.id === e.target.id)));
            inner.addEventListener('ping', e => log.push('inner-bub:' + e.eventPhase));
            outer.addEventListener('ping', e => log.push('outer-bub:' + e.eventPhase));
            btn.dispatchEvent({ type: 'ping', bubbles: true, cancelable: true });
            document.getElementById('log').textContent = log.join('|');
        "#,
        );
        assert_eq!(
            text_by_id(&dom, "log"),
            "outer-cap:1|inner-cap:1|btn:2:true|inner-bub:3|outer-bub:3"
        );
    }

    #[test]
    fn stop_propagation_immediate_prevent_default_and_once() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="outer"><button id="btn">go</button></div><div id="out"></div></body></html>"#,
        );
        run_script(
            &mut dom,
            r#"
            const log = [];
            const outer = document.getElementById('outer');
            const btn = document.getElementById('btn');
            outer.addEventListener('ev', () => log.push('outer'));
            btn.addEventListener('ev', e => { log.push('first'); e.stopPropagation(); e.preventDefault(); });
            btn.addEventListener('ev', () => log.push('second'));
            const r1 = btn.dispatchEvent({ type: 'ev', bubbles: true, cancelable: true });

            btn.addEventListener('imm', e => { log.push('i1'); e.stopImmediatePropagation(); });
            btn.addEventListener('imm', () => log.push('i2'));
            btn.dispatchEvent({ type: 'imm', bubbles: true, cancelable: false });

            btn.addEventListener('one', () => log.push('once'), { once: true });
            btn.dispatchEvent({ type: 'one' });
            btn.dispatchEvent({ type: 'one' });

            document.getElementById('out').textContent = String(r1) + ':' + log.join(',');
        "#,
        );
        assert_eq!(text_by_id(&dom, "out"), "false:first,second,i1,once");
    }

    #[test]
    fn content_editable_and_is_content_editable_inheritance() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="host" contenteditable="true"><span id="child"><b id="off" contenteditable="false"><i id="sub">x</i></b></span></div><div id="res"></div></body></html>"#,
        );
        run_script(
            &mut dom,
            r#"
            const host = document.getElementById('host');
            const child = document.getElementById('child');
            const off = document.getElementById('off');
            const sub = document.getElementById('sub');
            const before = [host.contentEditable, host.isContentEditable, child.contentEditable, child.isContentEditable, off.isContentEditable, sub.isContentEditable].join(',');
            child.contentEditable = 'plaintext-only';
            const after = child.contentEditable + ':' + child.isContentEditable;
            document.getElementById('res').textContent = before + '|' + after;
        "#,
        );
        assert_eq!(
            text_by_id(&dom, "res"),
            "true,true,inherit,true,false,false|plaintext-only:true"
        );
    }

    #[test]
    fn element_wrapper_identity_cache_and_expandos() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="a"><span id="child">ok</span></div><div id="res"></div></body></html>"#,
        );
        run_script(
            &mut dom,
            r#"
            const a1 = document.getElementById('a');
            const a2 = document.getElementById('a');
            const sameById = (a1 === a2);
            const sameFirstChild = (a1.firstChild === a1.childNodes[0]);
            const sameActiveBody = (document.activeElement === document.body);
            a1.__reactFiber = 42;
            const expandoSurvived = (document.getElementById('a').__reactFiber === 42);
            document.getElementById('res').textContent = [
                sameById,
                sameFirstChild,
                sameActiveBody,
                expandoSurvived,
            ].join(',');
        "#,
        );
        assert_eq!(text_by_id(&dom, "res"), "true,true,true,true");
    }

    #[test]
    fn iframe_dom_apis_operate_on_child_document() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="same" data-main="1">main</div><iframe id="f"></iframe><div id="res"></div></body></html>"#,
        );
        run_script(
            &mut dom,
            r#"
            const mainSame = document.getElementById('same');
            const cdoc = document.getElementById('f').contentDocument;
            const outer = cdoc.createElement('div');
            outer.id = 'same';
            outer.setAttribute('data-child', '1');
            const btn = cdoc.createElement('button');
            btn.id = 'btn';
            outer.appendChild(btn);
            const cv = cdoc.createElement('canvas');
            cv.setAttribute('width', '20');
            cv.setAttribute('height', '10');
            outer.appendChild(cv);
            cdoc.body.appendChild(outer);

            outer.classList.add('child-only');
            const classOk = outer.classList.contains('child-only') && !mainSame.classList.contains('child-only');

            outer.removeAttribute('data-child');
            const removeAttrOk = (outer.getAttribute('data-child') === null) && (mainSame.getAttribute('data-main') === '1');

            const sr = outer.attachShadow({ mode: 'open' });
            const shChild = cdoc.createElement('span');
            shChild.className = 'in-shadow';
            shChild.textContent = 's';
            sr.appendChild(shChild);
            const q = sr.querySelector('.in-shadow');
            const shadowOk = (q !== null) && (q === shChild);

            const evLog = [];
            outer.addEventListener('ping', e => evLog.push('cap:' + e.eventPhase), true);
            btn.addEventListener('ping', e => evLog.push('tgt:' + e.eventPhase));
            outer.addEventListener('ping', e => evLog.push('bub:' + e.eventPhase));
            btn.dispatchEvent({ type: 'ping', bubbles: true, cancelable: true });
            const eventsOk = (evLog.join('|') === 'cap:1|tgt:2|bub:3');

            const ctx2d = cv.getContext('2d');
            const canvasOk = (ctx2d !== null);

            const mo = new MutationObserver(() => {});
            mo.observe(outer, { attributes: true, childList: true });
            outer.setAttribute('data-mut', 'yes');
            const recs = mo.takeRecords();
            const observerOk = (recs.length === 1 && recs[0].attributeName === 'data-mut');

            document.getElementById('res').textContent = [
                classOk,
                removeAttrOk,
                shadowOk,
                eventsOk,
                canvasOk,
                observerOk,
            ].join(',');
        "#,
        );
        assert_eq!(text_by_id(&dom, "res"), "true,true,true,true,true,true");
    }

    #[test]
    fn document_event_listeners_and_event_prototype_preservation() {
        let mut dom = parse_html_chunked(
            r#"<html><body><button id="btn">go</button><iframe id="f"></iframe><div id="res"></div></body></html>"#,
        );
        run_script(
            &mut dom,
            r#"
            const log = [];
            const btn = document.getElementById('btn');
            const cap = e => log.push('doc-cap:' + e.eventPhase + ':' + (e instanceof KeyboardEvent));
            const bub = e => log.push('doc-bub:' + e.eventPhase + ':' + (e instanceof KeyboardEvent));
            document.addEventListener('keydown', cap, { capture: true, passive: true });
            document.addEventListener('keydown', bub);
            btn.dispatchEvent(new KeyboardEvent('keydown', { key: 'a', bubbles: true, cancelable: true }));
            document.removeEventListener('keydown', bub);
            btn.dispatchEvent(new KeyboardEvent('keydown', { key: 'b', bubbles: true, cancelable: true }));

            const cdoc = document.getElementById('f').contentDocument;
            const cbtn = cdoc.createElement('button');
            cdoc.body.appendChild(cbtn);
            const clog = [];
            const onChildMouse = e => clog.push('child:' + (e instanceof MouseEvent) + ':' + e.eventPhase);
            cdoc.addEventListener('mousedown', onChildMouse);
            cbtn.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, cancelable: true }));
            cdoc.removeEventListener('mousedown', onChildMouse);
            cbtn.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, cancelable: true }));

            document.getElementById('res').textContent = log.join('|') + '||' + clog.join('|');
        "#,
        );
        assert_eq!(
            text_by_id(&dom, "res"),
            "doc-cap:1:true|doc-bub:3:true|doc-cap:1:true||child:true:3"
        );
    }
}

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
pub(crate) use crate::js::event_ctors::document_create_event;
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
    pub(crate) passive: bool,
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

pub(crate) fn is_default_passive_event(event_type: &str) -> bool {
    matches!(
        event_type,
        "touchstart" | "touchmove" | "wheel" | "mousewheel"
    )
}

fn is_default_passive_dom_target(vm: &Vm, handle: &ElementHandle) -> bool {
    crate::js::iframe::with_doc_dom(vm, handle.doc_id, |state| {
        let doc_slot = state.dom.document_slot();
        if handle.slot == doc_slot {
            return true;
        }
        let Some(node) = state.dom.get(handle.slot) else {
            return false;
        };
        if let Some(tag) = node.tag() {
            if tag.eq_ignore_ascii_case("html") && node.parent == doc_slot {
                return true;
            }
            if tag.eq_ignore_ascii_case("body")
                && state
                    .dom
                    .get(node.parent)
                    .is_some_and(|p| p.parent == doc_slot)
            {
                return true;
            }
        }
        false
    })
    .unwrap_or(false)
}

pub(crate) fn parse_listener_options_full(vm: &mut Vm, val: JsValue) -> (bool, bool, Option<bool>) {
    if let Some(obj) = val.as_handle() {
        let capture = get_prop(vm, obj, "capture").is_ok_and(|v| vm.is_truthy(v));
        let once = get_prop(vm, obj, "once").is_ok_and(|v| vm.is_truthy(v));
        let passive = get_prop(vm, obj, "passive").ok().and_then(|v| {
            if v.is_undefined() {
                None
            } else {
                Some(vm.is_truthy(v))
            }
        });
        return (capture, once, passive);
    }
    (vm.is_truthy(val), false, None)
}

pub(super) fn parse_listener_options(vm: &mut Vm, val: JsValue) -> (bool, bool) {
    let (capture, once, _) = parse_listener_options_full(vm, val);
    (capture, once)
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
    let (capture, once, passive_opt) = parse_listener_options_full(vm, arg(args, 2));
    let passive = passive_opt.unwrap_or_else(|| {
        is_default_passive_event(&event_type) && is_default_passive_dom_target(vm, &handle)
    });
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
        passive,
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

pub(crate) fn install_event_constructors(vm: &mut Vm, window: Handle) -> EcmaResult<()> {
    crate::js::event_ctors::install_event_constructors(vm, window)?;
    let event_proto = crate::js::event_ctors::event_base_proto(vm);
    install_extra_event_ctor(vm, window, event_proto, "ErrorEvent", error_event_ctor)?;
    install_extra_event_ctor(vm, window, event_proto, "MessageEvent", message_event_ctor)?;
    Ok(())
}

fn install_extra_event_ctor(
    vm: &mut Vm,
    window: Handle,
    event_proto: Option<Handle>,
    name: &str,
    ctor_fn: fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>,
) -> EcmaResult<()> {
    let (ctor_h, proto) = vm.create_constructor(Box::new(ctor_fn))?;
    let ctor_val = JsValue::from_handle(ctor_h);
    crate::js::ecmar_rt::define_to_string_tag(vm, proto, name)?;
    let _ = crate::js::ecmar_rt::set_prop(vm, proto, "constructor", ctor_val);
    let _ = crate::js::ecmar_rt::set_prop(vm, ctor_h, "prototype", JsValue::from_handle(proto));
    if let Some(base) = event_proto
        && let Some(mut obj) = vm.heap.obj_mut(proto)
    {
        obj.set_proto(Some(base));
    }
    crate::js::ecmar_rt::set_prop(vm, window, name, ctor_val)?;
    vm.set_global(name, ctor_val);
    Ok(())
}

fn construct_extra_event(
    vm: &mut Vm,
    this: JsValue,
    ctor_name: &str,
    args: &[JsValue],
) -> EcmaResult<(Handle, Option<Handle>)> {
    let event_type = crate::js::ecmar_rt::arg_str(vm, args, 0);
    let init_handle = arg(args, 1).as_handle();
    let (bubbles, cancelable) = match init_handle {
        Some(obj) => (
            get_prop(vm, obj, "bubbles").is_ok_and(|v| vm.is_truthy(v)),
            get_prop(vm, obj, "cancelable").is_ok_and(|v| vm.is_truthy(v)),
        ),
        None => (false, false),
    };
    let proto = this
        .as_handle()
        .and_then(|h| vm.heap.obj(h))
        .and_then(|o| o.proto())
        .or_else(|| {
            vm.get_global(ctor_name)
                .and_then(|v| v.as_handle())
                .and_then(|ctor| get_prop(vm, ctor, "prototype").ok())
                .and_then(|v| v.as_handle())
        })
        .or_else(|| vm.object_proto());
    let ev = crate::js::event_ctors::build_event_object_with_proto(
        vm,
        proto,
        &event_type,
        bubbles,
        cancelable,
        None,
        crate::js::ecmar_rt::js_null(),
    )?;
    if let Some(obj) = init_handle
        && let Some(composed) = vm.heap.get_own_property(obj, "composed", &vm.shapes)
    {
        crate::js::ecmar_rt::set_prop(vm, ev, "composed", composed)?;
    }
    Ok((ev, init_handle))
}

fn error_event_ctor(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    use crate::js::ecmar_rt::{js_null, js_num, js_str, set_prop};
    let (ev, init) = construct_extra_event(vm, this, "ErrorEvent", args)?;
    let empty = js_str(vm, "")?;
    set_prop(vm, ev, "message", empty)?;
    set_prop(vm, ev, "filename", empty)?;
    set_prop(vm, ev, "lineno", js_num(0.0))?;
    set_prop(vm, ev, "colno", js_num(0.0))?;
    set_prop(vm, ev, "error", js_null())?;
    if let Some(obj) = init {
        for field in ["message", "filename", "lineno", "colno", "error"] {
            if let Some(val) = vm.heap.get_own_property(obj, field, &vm.shapes) {
                set_prop(vm, ev, field, val)?;
            }
        }
    }
    Ok(JsValue::from_handle(ev))
}

fn message_event_ctor(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    use crate::js::ecmar_rt::{alloc_array, js_null, js_str, set_prop};
    let (ev, init) = construct_extra_event(vm, this, "MessageEvent", args)?;
    let empty = js_str(vm, "")?;
    let ports = alloc_array(vm, Vec::new())?;
    set_prop(vm, ev, "data", js_null())?;
    set_prop(vm, ev, "origin", empty)?;
    set_prop(vm, ev, "lastEventId", empty)?;
    set_prop(vm, ev, "source", js_null())?;
    set_prop(vm, ev, "ports", JsValue::from_handle(ports))?;
    if let Some(obj) = init {
        for field in ["data", "origin", "lastEventId", "source", "ports"] {
            if let Some(val) = vm.heap.get_own_property(obj, field, &vm.shapes) {
                set_prop(vm, ev, field, val)?;
            }
        }
    }
    Ok(JsValue::from_handle(ev))
}

/// Implementation of `Text.prototype.splitText(offset)`.
pub(crate) fn text_split_text(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    use crate::dom::{NO_NODE, NodeKind};
    use crate::js::iframe::with_doc_dom;
    let handle = require_live_handle(vm, this)?;
    let offset = match args.first().copied() {
        Some(val) => {
            let n = vm.to_number(val);
            if !n.is_finite() || n == 0.0 {
                0usize
            } else {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                {
                    n.trunc().rem_euclid(4_294_967_296.0) as u32 as usize
                }
            }
        }
        None => 0usize,
    };
    let text = with_doc_dom(vm, handle.doc_id, |state| {
        let node = state.dom.get_checked(handle.slot, handle.generation)?;
        match &node.kind {
            NodeKind::Text(t) | NodeKind::CDataSection(t) => Some(t.clone()),
            _ => None,
        }
    })?
    .ok_or_else(|| type_error("Illegal invocation"))?;
    let units: Vec<u16> = text.encode_utf16().collect();
    if offset > units.len() {
        return Err(crate::js::ecmar_rt::throw_dom_exception(
            vm,
            "IndexSizeError",
            &format!(
                "Failed to execute 'splitText' on 'Text': The offset {offset} is larger than the node's length ({}).",
                units.len()
            ),
        ));
    }
    let head = String::from_utf16_lossy(&units[..offset]);
    let tail = String::from_utf16_lossy(&units[offset..]);
    let (new_handle, insert_info) = with_doc_dom(vm, handle.doc_id, |state| {
        if let Some(node) = state.dom.get_mut(handle.slot)
            && node.generation == handle.generation
        {
            match &mut node.kind {
                NodeKind::Text(buf) | NodeKind::CDataSection(buf) => *buf = head,
                _ => {}
            }
        }
        let new_slot = state.dom.alloc_slot(NodeKind::Text(tail), Vec::new());
        let parent = state.dom.get(handle.slot).map_or(NO_NODE, |n| n.parent);
        let insert_idx = if parent != NO_NODE {
            let pos = state
                .dom
                .get(parent)
                .and_then(|p| p.children.iter().position(|&c| c == handle.slot));
            let next_sib = pos.and_then(|i| {
                state
                    .dom
                    .get(parent)
                    .and_then(|p| p.children.get(i + 1).copied())
            });
            match next_sib {
                Some(anchor) => {
                    let _ = state.dom.insert_before(parent, new_slot, anchor);
                }
                None => state.dom.append_child(parent, new_slot),
            }
            pos.map(|i| (parent, i + 1))
        } else {
            None
        };
        state.dom_mutated = true;
        let generation = state.dom.get(new_slot).map_or(0, |n| n.generation);
        (
            ElementHandle {
                slot: new_slot,
                generation,
                doc_id: handle.doc_id,
            },
            insert_idx,
        )
    })?;
    let (parent_slot, idx_after) = match insert_info {
        Some((parent, idx)) => (parent, idx),
        None => (NO_NODE, 0),
    };
    crate::js::focus_forms::notify_ranges_split_text(
        vm,
        &crate::js::focus_forms::SplitTextInfo {
            doc_id: handle.doc_id,
            old_slot: handle.slot,
            split_offset: offset,
            new_handle: new_handle.clone(),
            parent_slot,
            idx_after,
        },
    );
    Ok(JsValue::from_handle(
        crate::js::element::make_element_object(new_handle, vm)?,
    ))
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

    #[test]
    fn error_event_and_message_event_constructors_inherit_event() {
        let mut dom = parse_html_chunked(r#"<html><body><div id="res"></div></body></html>"#);
        run_script(
            &mut dom,
            r#"
            const ee = new ErrorEvent('error', { message: 'boom', filename: 'a.js', lineno: 3, colno: 7, error: 'e1' });
            const eeDef = new ErrorEvent('error');
            const eeOk = (ee instanceof ErrorEvent) && (ee instanceof Event) &&
                ee.type === 'error' && ee.message === 'boom' && ee.filename === 'a.js' &&
                ee.lineno === 3 && ee.colno === 7 && ee.error === 'e1' &&
                eeDef.message === '' && eeDef.lineno === 0 && eeDef.colno === 0 && eeDef.error === null;

            const me = new MessageEvent('message', { data: 42, origin: 'https://example.test', lastEventId: '9' });
            const meDef = new MessageEvent('message');
            const meOk = (me instanceof MessageEvent) && (me instanceof Event) &&
                me.type === 'message' && me.data === 42 && me.origin === 'https://example.test' &&
                me.lastEventId === '9' && Array.isArray(me.ports) &&
                meDef.data === null && meDef.origin === '' && meDef.lastEventId === '' && meDef.source === null;

            document.getElementById('res').textContent = [eeOk, meOk].join('|');
        "#,
        );
        assert_eq!(text_by_id(&dom, "res"), "true|true");
    }

    #[test]
    fn init_event_custom_ui_short_circuit_while_dispatching() {
        let mut dom = parse_html_chunked(r#"<html><body><div id="res"></div></body></html>"#);
        run_script(
            &mut dom,
            r#"
            const results = [];
            const target = document.createElement('div');

            const ev = new Event('type');
            target.addEventListener('type', () => {
                ev.initEvent('type2', true, true);
                results.push(ev.type === 'type' && ev.bubbles === false && ev.cancelable === false);
            });
            results.push(target.dispatchEvent(ev) === true);
            ev.initEvent('after', true, true);
            results.push(ev.type === 'after' && ev.bubbles === true && ev.cancelable === true);

            const ce = new CustomEvent('ctype');
            target.addEventListener('ctype', () => {
                ce.initCustomEvent('ctype2', true, true, 99);
                results.push(ce.type === 'ctype' && ce.bubbles === false && ce.cancelable === false && ce.detail == null);
            });
            target.dispatchEvent(ce);
            ce.initCustomEvent('cafter', true, true, 7);
            results.push(ce.type === 'cafter' && ce.detail === 7);

            const ue = new UIEvent('utype');
            target.addEventListener('utype', () => {
                ue.initUIEvent('utype2', true, true, window, 5);
                results.push(ue.type === 'utype' && ue.bubbles === false && ue.cancelable === false && ue.view == null && (ue.detail === 0 || ue.detail == null));
            });
            target.dispatchEvent(ue);
            ue.initUIEvent('uafter', true, true, window, 3);
            results.push(ue.type === 'uafter' && ue.view === window && ue.detail === 3);

            document.getElementById('res').textContent = results.join(',');
        "#,
        );
        assert_eq!(
            text_by_id(&dom, "res"),
            "true,true,true,true,true,true,true"
        );
    }

    #[test]
    fn passive_by_default_and_explicit_options() {
        let mut dom = parse_html_chunked(
            r#"<html><body><div id="d"></div><div id="res"></div></body></html>"#,
        );
        run_script(
            &mut dom,
            r#"
            const d = document.getElementById('d');
            function check(name, tgt, opt, expectPassive) {
                let dp = null;
                const fn = e => {
                    e.preventDefault();
                    dp = e.defaultPrevented;
                    tgt.removeEventListener(name, fn);
                };
                if (opt === 'omitted') {
                    tgt.addEventListener(name, fn);
                } else {
                    tgt.addEventListener(name, fn, { passive: opt });
                }
                const ret = tgt.dispatchEvent(new Event(name, { cancelable: true }));
                return dp === !expectPassive && ret === expectPassive;
            }
            const ok = [
                check('touchstart', window, 'omitted', true),
                check('touchstart', window, undefined, true),
                check('touchstart', window, false, false),
                check('touchmove', document, 'omitted', true),
                check('wheel', document.documentElement, 'omitted', true),
                check('mousewheel', document.body, 'omitted', true),
                check('touchend', window, 'omitted', false),
                check('touchend', document.body, true, true),
                check('wheel', d, 'omitted', false),
                check('wheel', d, true, true),
                document.constructor.name === 'HTMLDocument',
                document instanceof HTMLDocument,
            ];
            document.getElementById('res').textContent = ok.join(',');
        "#,
        );
        assert_eq!(
            text_by_id(&dom, "res"),
            "true,true,true,true,true,true,true,true,true,true,true,true"
        );
    }

    #[test]
    fn split_text_range_updates_attached_and_detached() {
        let mut dom = parse_html_chunked(
            r#"<html><body><p id="p">abcdef</p><div id="res"></div></body></html>"#,
        );
        run_script(
            &mut dom,
            r#"
            const results = [];

            // Detached text node: DOM §4.10 step 9 clamps offsets on oldNode instead of moving to newNode.
            const det = document.createTextNode('Tuvwxyzab');
            const dr = document.createRange();
            dr.setStart(det, 1);
            dr.setEnd(det, 3);
            const detTail = det.splitText(1);
            results.push(det.data === 'T' && detTail.data === 'uvwxyzab');
            results.push(dr.startContainer === det && dr.startOffset === 1);
            results.push(dr.endContainer === det && dr.endOffset === 1);

            const det2 = document.createTextNode('Tuvwxyzab');
            const dr2 = document.createRange();
            dr2.setStart(det2, 1);
            dr2.setEnd(det2, 3);
            const detTail2 = det2.splitText(2);
            results.push(det2.data === 'Tu' && detTail2.data === 'vwxyzab');
            results.push(dr2.startContainer === det2 && dr2.startOffset === 1);
            results.push(dr2.endContainer === det2 && dr2.endOffset === 2);

            // Attached text node: DOM §4.10 step 7 moves endpoints > offset to newNode.
            const p = document.getElementById('p');
            const att = p.firstChild;
            const ar = document.createRange();
            ar.setStart(att, 1);
            ar.setEnd(att, 3);
            const pr = document.createRange();
            pr.setStart(p, 1);
            pr.setEnd(p, 1);
            const attTail = att.splitText(2);
            results.push(att.data === 'ab' && attTail.data === 'cdef');
            results.push(ar.startContainer === att && ar.startOffset === 1);
            results.push(ar.endContainer === attTail && ar.endOffset === 1);
            results.push(pr.startContainer === p && pr.startOffset === 2);
            results.push(pr.endContainer === p && pr.endOffset === 2);

            document.getElementById('res').textContent = results.join(',');
        "#,
        );
        assert_eq!(
            text_by_id(&dom, "res"),
            "true,true,true,true,true,true,true,true,true,true,true"
        );
    }
}

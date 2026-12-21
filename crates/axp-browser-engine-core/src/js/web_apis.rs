//! Extended Web API bridge (`querySelectorAll`, `removeAttribute`, `classList`,
//! `history`, `location`, and bounded `setTimeout`/`clearTimeout`) for `ecmar`.

use std::any::Any;
use std::collections::HashSet;

use ecmar::heap::HeapObject;
use ecmar::{EcmaError, EcmaResult, Handle, HostData, JsValue, Vm};

use crate::css::{parse_selector_list_strict, selector_list_matches};
use crate::dom::{NodeKind, NodeSlot, ShadowMode, SlabDom};
use crate::error::CoreEngineError;
use crate::js::backend::WatchdogTimer;
use crate::js::dom_bridge::{check_string_limit, dispatch_window_event_obj, with_bridge};
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, arg_bool, arg_f64, arg_str, define_method,
    define_readonly_prop, dom_exception, get_vm_data, js_bool, js_num, js_str, js_undef,
    make_dom_exception_obj, range_error, set_prop, set_vm_data, type_error,
};
use crate::js::element::{ElementHandle, make_element_object, require_live_handle};
use crate::js::fetch_api::global_fetch;
use crate::js::history::install_history_api;
use crate::js::iframe::{read_doc_id, with_doc_dom};
use crate::js::iframe_lifecycle::with_child_frame_globals;
use crate::js::location::install_location_api;
use crate::js::observer::{drain_mutation_observers, record_attribute_mutation};
use crate::js::performance::install_performance_api;
use crate::js::realtime::install_realtime_apis;
use crate::js::xhr::install_xml_http_request;

const MAX_TRAVERSAL_NODES: usize = 65_536;
const MAX_QUERY_RESULTS: usize = 4_096;
const MAX_TIMER_DELAY_MS: u64 = 3_600_000;
const TIMER_STORE_GLOBAL: &str = "__axp_timer_store";

/// One pending timer registered via `setTimeout` or `setInterval`.
#[derive(Clone)]
pub(crate) struct TimerEntry {
    pub(crate) id: u64,
    pub(crate) delay_ms: u64,
    pub(crate) interval_ms: Option<u64>,
    pub(crate) doc_id: Option<u32>,
    pub(crate) callback: JsValue,
}

/// GC-traced pending timer queue stored on a rooted global object.
#[derive(Default)]
pub(crate) struct TimerStore {
    pub(crate) entries: Vec<TimerEntry>,
}

impl HostData for TimerStore {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn trace(&self, visitor: &mut dyn FnMut(JsValue)) {
        for entry in &self.entries {
            visitor(entry.callback);
        }
    }
}

#[derive(Clone, Copy)]
struct TimerStoreRoot(Handle);

fn ensure_timer_store(vm: &mut Vm) -> EcmaResult<Handle> {
    if let Some(root) = get_vm_data::<TimerStoreRoot>(vm) {
        return Ok(root.0);
    }
    let holder = vm.heap.alloc_object(None)?;
    vm.set_host_data(holder, Box::new(TimerStore::default()))?;
    vm.set_global(TIMER_STORE_GLOBAL, JsValue::from_handle(holder));
    set_vm_data(vm, TimerStoreRoot(holder));
    Ok(holder)
}

fn timer_store_mut(vm: &mut Vm) -> EcmaResult<&mut TimerStore> {
    let root = ensure_timer_store(vm)?;
    vm.host_data_mut::<TimerStore>(root)
        .ok_or_else(|| type_error("timer store not initialized"))
}

fn is_callable(vm: &Vm, val: JsValue) -> bool {
    val.as_handle().is_some_and(|handle| {
        matches!(
            vm.heap.get(handle),
            Some(HeapObject::Function(_) | HeapObject::NativeFn(_) | HeapObject::Proxy(_))
        )
    })
}

/// Register `history`, `location`, `performance`, timer APIs, and `fetch` on globals and `window`.
pub(crate) fn install_window_web_apis(vm: &mut Vm, window_obj: Handle) -> EcmaResult<()> {
    let _ = ensure_timer_store(vm)?;
    install_history_api(vm, window_obj)?;
    install_location_api(vm, window_obj)?;
    install_performance_api(vm, window_obj)?;
    install_realtime_apis(vm, window_obj)?;
    crate::js::webtransport::install_webtransport_api(vm, window_obj)?;

    define_method(vm, window_obj, "setTimeout", Box::new(global_set_timeout))?;
    define_method(
        vm,
        window_obj,
        "clearTimeout",
        Box::new(global_clear_timeout),
    )?;
    define_method(vm, window_obj, "setInterval", Box::new(global_set_interval))?;
    define_method(
        vm,
        window_obj,
        "clearInterval",
        Box::new(global_clear_timeout),
    )?;
    define_method(vm, window_obj, "fetch", Box::new(global_fetch))?;

    vm.register_host_fn(
        "setTimeout",
        Box::new(|vm, args| global_set_timeout(vm, js_undef(), args)),
    )?;
    vm.register_host_fn(
        "clearTimeout",
        Box::new(|vm, args| global_clear_timeout(vm, js_undef(), args)),
    )?;
    vm.register_host_fn(
        "setInterval",
        Box::new(|vm, args| global_set_interval(vm, js_undef(), args)),
    )?;
    vm.register_host_fn(
        "clearInterval",
        Box::new(|vm, args| global_clear_timeout(vm, js_undef(), args)),
    )?;
    vm.register_host_fn(
        "fetch",
        Box::new(|vm, args| global_fetch(vm, js_undef(), args)),
    )?;

    install_dom_exception(vm, window_obj)?;
    install_xml_http_request(vm, window_obj)?;
    crate::js::wasm::install_wasm_api(vm, window_obj)?;
    crate::js::worker::install_worker_api(vm, window_obj)?;
    Ok(())
}

/// Fire `<body onload="...">` (if present) and dispatch `load` listeners on `window`.
pub(crate) fn dispatch_document_load_event(vm: &mut Vm) -> EcmaResult<()> {
    let onload_src = with_doc_dom(vm, None, |state| {
        find_first_matching(&state.dom, |slot| {
            slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("body"))
        })
        .and_then(|handle| state.dom.get_checked(handle.slot, handle.generation))
        .and_then(|node| node.attr("onload"))
        .map(str::to_owned)
        .filter(|src| !src.trim().is_empty())
    })?;
    if let Some(src) = onload_src {
        let _ = vm.eval_source(&src)?;
    }
    let window_val = vm.get_global("window").unwrap_or_else(JsValue::undefined);
    let event_obj = alloc_object(vm)?;
    let ev_type = js_str(vm, "load")?;
    define_readonly_prop(vm, event_obj, "type", ev_type)?;
    define_readonly_prop(vm, event_obj, "target", window_val)?;
    dispatch_window_event_obj(vm, "load", JsValue::from_handle(event_obj))
}

/// Find the first element in document order matching `predicate`.
pub(crate) fn find_first_matching(
    dom: &SlabDom,
    predicate: impl FnMut(&NodeSlot) -> bool,
) -> Option<ElementHandle> {
    find_all_matching(dom, predicate, 1).into_iter().next()
}

/// Find up to `limit` elements in document order matching `predicate`.
pub(crate) fn find_all_matching(
    dom: &SlabDom,
    mut predicate: impl FnMut(&NodeSlot) -> bool,
    limit: usize,
) -> Vec<ElementHandle> {
    let mut results = Vec::new();
    let mut stack = vec![dom.document_slot()];
    let mut visited = 0usize;
    while let Some(idx) = stack.pop() {
        if visited >= MAX_TRAVERSAL_NODES || results.len() >= limit {
            break;
        }
        let Some(slot) = dom.get(idx) else {
            continue;
        };
        visited = visited.saturating_add(1);
        if matches!(slot.kind, NodeKind::ShadowRoot(ShadowMode::Closed)) {
            continue;
        }
        if matches!(slot.kind, NodeKind::Element { .. }) && predicate(slot) {
            results.push(ElementHandle {
                slot: slot.slot_index,
                generation: slot.generation,
                doc_id: None,
            });
            if results.len() >= limit {
                break;
            }
        }
        for &child in slot.children.iter().rev() {
            stack.push(child);
        }
    }
    results
}

/// Implementation of `document.querySelectorAll(selector)`.
pub(crate) fn document_query_selector_all(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let selector = arg_str(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&selector, max_bytes, "selector")?;
    let list = parse_selector_list_strict(&selector)
        .map_err(|()| dom_exception("SyntaxError", "invalid selector"))?;
    let handles = with_doc_dom(vm, doc_id, |state| {
        find_all_matching(
            &state.dom,
            |slot| selector_list_matches(&state.dom, slot.slot_index, &list),
            MAX_QUERY_RESULTS,
        )
        .into_iter()
        .map(|mut h| {
            h.doc_id = doc_id;
            h
        })
        .collect::<Vec<_>>()
    })?;
    let mut elements = Vec::with_capacity(handles.len());
    for handle in handles {
        elements.push(JsValue::from_handle(make_element_object(handle, vm)?));
    }
    Ok(JsValue::from_handle(alloc_array(vm, elements)?))
}

/// Implementation of `el.removeAttribute(name)`.
pub(crate) fn element_remove_attribute(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let name = arg_str(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&name, max_bytes, "attribute name")?;
    let outcome = with_doc_dom(vm, handle.doc_id, |state| {
        if handle.slot == state.dom.document_slot() {
            return Err("cannot remove attribute on document node");
        }
        if let Some(node) = state.dom.get_mut(handle.slot)
            && node.generation == handle.generation
            && node.remove_attr(&name)
        {
            state.dom_mutated = true;
            return Ok(true);
        }
        Ok(false)
    })?;
    if outcome.map_err(|msg| dom_exception("HierarchyRequestError", msg))? {
        record_attribute_mutation(vm, handle, &name);
    }
    Ok(js_undef())
}

/// Getter returning an unforgeable `classList` helper backed by `this` element handle.
pub(crate) fn element_get_class_list(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let obj = alloc_object(vm)?;
    vm.set_host_data(obj, Box::new(handle))?;
    define_method(vm, obj, "add", Box::new(class_list_add))?;
    define_method(vm, obj, "remove", Box::new(class_list_remove))?;
    define_method(vm, obj, "toggle", Box::new(class_list_toggle))?;
    define_method(vm, obj, "contains", Box::new(class_list_contains))?;
    define_method(vm, obj, "entries", Box::new(class_list_entries))?;
    define_method(vm, obj, "keys", Box::new(class_list_keys))?;
    define_method(vm, obj, "values", Box::new(class_list_values))?;
    crate::js::ecmar_rt::define_symbol_iterator(vm, obj, Box::new(class_list_values))?;
    Ok(JsValue::from_handle(obj))
}

fn validate_class_token(token: &str, max_bytes: usize) -> EcmaResult<()> {
    check_string_limit(token, max_bytes, "class token")?;
    if token.is_empty() || token.chars().any(|ch| ch.is_ascii_whitespace()) {
        return Err(dom_exception(
            "SyntaxError",
            "classList token must be non-empty without whitespace",
        ));
    }
    Ok(())
}

fn read_class_tokens(node: &NodeSlot) -> Vec<String> {
    node.attr("class")
        .map(|raw| {
            raw.split_ascii_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default()
}

enum ClassListError {
    Hierarchy(&'static str),
    Range(&'static str),
}

impl From<ClassListError> for EcmaError {
    fn from(err: ClassListError) -> Self {
        match err {
            ClassListError::Hierarchy(msg) => dom_exception("HierarchyRequestError", msg),
            ClassListError::Range(msg) => range_error(msg),
        }
    }
}

fn write_class_tokens(
    node: &mut NodeSlot,
    tokens: &[String],
    max_bytes: usize,
) -> Result<(), ClassListError> {
    if tokens.is_empty() {
        let _ = node.remove_attr("class");
        return Ok(());
    }
    let joined = tokens.join(" ");
    if joined.len() > max_bytes {
        return Err(ClassListError::Range(
            "class attribute exceeded maximum length",
        ));
    }
    node.set_attr("class", joined);
    Ok(())
}

fn class_list_add(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let mut additions = Vec::with_capacity(args.len());
    let mut total_bytes = 0usize;
    for (idx, _) in args.iter().enumerate() {
        let token = arg_str(vm, args, idx);
        validate_class_token(&token, max_bytes)?;
        total_bytes = total_bytes.saturating_add(token.len()).saturating_add(1);
        if total_bytes > max_bytes {
            return Err(range_error("class attribute exceeded maximum length"));
        }
        additions.push(token);
    }
    let outcome = with_doc_dom(vm, handle.doc_id, |state| {
        if handle.slot == state.dom.document_slot() {
            return Err(ClassListError::Hierarchy(
                "cannot mutate classList on document node",
            ));
        }
        let Some(node) = state.dom.get_mut(handle.slot) else {
            return Ok(false);
        };
        if node.generation != handle.generation {
            return Ok(false);
        }
        let mut tokens = read_class_tokens(node);
        let mut changed = false;
        for token in additions {
            if !tokens.iter().any(|existing| existing == &token) {
                tokens.push(token);
                changed = true;
            }
        }
        if changed {
            write_class_tokens(node, &tokens, max_bytes)?;
            state.dom_mutated = true;
            return Ok(true);
        }
        Ok(false)
    })?;
    if outcome? {
        record_attribute_mutation(vm, handle, "class");
    }
    Ok(js_undef())
}

fn class_list_remove(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let mut removals = Vec::with_capacity(args.len());
    for (idx, _) in args.iter().enumerate() {
        let token = arg_str(vm, args, idx);
        validate_class_token(&token, max_bytes)?;
        removals.push(token);
    }
    let outcome = with_doc_dom(vm, handle.doc_id, |state| {
        if handle.slot == state.dom.document_slot() {
            return Err(ClassListError::Hierarchy(
                "cannot mutate classList on document node",
            ));
        }
        let Some(node) = state.dom.get_mut(handle.slot) else {
            return Ok(false);
        };
        if node.generation != handle.generation {
            return Ok(false);
        }
        let mut tokens = read_class_tokens(node);
        let before = tokens.len();
        tokens.retain(|existing| !removals.iter().any(|r| r == existing));
        if tokens.len() != before {
            write_class_tokens(node, &tokens, max_bytes)?;
            state.dom_mutated = true;
            return Ok(true);
        }
        Ok(false)
    })?;
    if outcome? {
        record_attribute_mutation(vm, handle, "class");
    }
    Ok(js_undef())
}

fn class_list_toggle(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let token = arg_str(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    validate_class_token(&token, max_bytes)?;
    let force = if arg(args, 1).is_undefined() {
        None
    } else {
        Some(arg_bool(vm, args, 1))
    };

    let outcome = with_doc_dom(vm, handle.doc_id, |state| {
        if handle.slot == state.dom.document_slot() {
            return Err(ClassListError::Hierarchy(
                "cannot mutate classList on document node",
            ));
        }
        let Some(node) = state.dom.get_mut(handle.slot) else {
            return Ok((false, false));
        };
        if node.generation != handle.generation {
            return Ok((false, false));
        }
        let mut tokens = read_class_tokens(node);
        let present = tokens.iter().any(|existing| existing == &token);
        let should_add = force.unwrap_or(!present);
        let mut changed = false;
        if should_add && !present {
            tokens.push(token);
            write_class_tokens(node, &tokens, max_bytes)?;
            state.dom_mutated = true;
            changed = true;
        } else if !should_add && present {
            tokens.retain(|existing| existing != &token);
            write_class_tokens(node, &tokens, max_bytes)?;
            state.dom_mutated = true;
            changed = true;
        }
        Ok((should_add, changed))
    })?;
    let (present, changed) = outcome?;
    if changed {
        record_attribute_mutation(vm, handle, "class");
    }
    Ok(js_bool(present))
}

fn class_list_contains(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let handle = require_live_handle(vm, this)?;
    let token = arg_str(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&token, max_bytes, "class token")?;
    let contains = with_doc_dom(vm, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|node| node.attr("class"))
            .is_some_and(|classes| classes.split_ascii_whitespace().any(|tok| tok == token))
    })?;
    Ok(js_bool(contains))
}

fn class_list_snapshot(vm: &Vm, this: JsValue) -> EcmaResult<Vec<String>> {
    let handle = require_live_handle(vm, this)?;
    with_doc_dom(vm, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .map(read_class_tokens)
            .unwrap_or_default()
    })
}

fn class_list_entries(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let tokens = class_list_snapshot(vm, this)?;
    crate::js::ecmar_rt::build_value_iterator(
        vm,
        tokens,
        crate::js::ecmar_rt::ValueIterKind::Entries,
    )
}

fn class_list_keys(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let tokens = class_list_snapshot(vm, this)?;
    crate::js::ecmar_rt::build_value_iterator(vm, tokens, crate::js::ecmar_rt::ValueIterKind::Keys)
}

fn class_list_values(vm: &mut Vm, this: JsValue, _args: &[JsValue]) -> EcmaResult<JsValue> {
    let tokens = class_list_snapshot(vm, this)?;
    crate::js::ecmar_rt::build_value_iterator(
        vm,
        tokens,
        crate::js::ecmar_rt::ValueIterKind::Values,
    )
}

fn schedule_timer(
    vm: &mut Vm,
    args: &[JsValue],
    repeating: bool,
    label: &'static str,
) -> EcmaResult<JsValue> {
    let callback = arg(args, 0);
    if !is_callable(vm, callback) {
        return Err(type_error(&format!("{label} requires a callable")));
    }
    let raw_delay = arg_f64(vm, args, 1).unwrap_or(0.0);
    let delay_ms = if raw_delay.is_finite() && raw_delay > 0.0 {
        (raw_delay as u64).min(MAX_TIMER_DELAY_MS)
    } else {
        0
    };
    let (id, max_timers, doc_id) = with_bridge(vm, |state| {
        let next = state.next_timer_id;
        state.next_timer_id = state.next_timer_id.saturating_add(1);
        (next, state.limits.max_timers, state.active_doc)
    })?;
    let store = timer_store_mut(vm)?;
    if store.entries.len() >= max_timers {
        return Err(range_error("maximum pending timers exceeded"));
    }
    store.entries.push(TimerEntry {
        id,
        delay_ms,
        interval_ms: repeating.then_some(delay_ms),
        doc_id,
        callback,
    });
    Ok(js_num(id as f64))
}

fn global_set_timeout(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    schedule_timer(vm, args, false, "setTimeout")
}

fn global_set_interval(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    schedule_timer(vm, args, true, "setInterval")
}

fn global_clear_timeout(vm: &mut Vm, _this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let raw_id = arg_f64(vm, args, 0).unwrap_or(f64::NAN);
    if !raw_id.is_finite() || raw_id <= 0.0 {
        return Ok(js_undef());
    }
    let target_id = raw_id as u64;
    if let Ok(store) = timer_store_mut(vm) {
        store.entries.retain(|entry| entry.id != target_id);
    }
    Ok(js_undef())
}

/// Cancel every queued timer belonging to child iframe `doc_id`.
pub(crate) fn cancel_doc_timers(vm: &mut Vm, doc_id: u32) {
    if let Some(root) = get_vm_data::<TimerStoreRoot>(vm).map(|r| r.0)
        && let Some(store) = vm.host_data_mut::<TimerStore>(root)
    {
        store.entries.retain(|e| e.doc_id != Some(doc_id));
    }
}

/// Return the number of currently queued timers (`setTimeout` / `setInterval`).
pub(crate) fn pending_timer_count(vm: &Vm) -> u32 {
    let Some(root) = get_vm_data::<TimerStoreRoot>(vm) else {
        return 0;
    };
    let Some(store) = vm.host_data::<TimerStore>(root.0) else {
        return 0;
    };
    u32::try_from(store.entries.len()).unwrap_or(u32::MAX)
}

/// Advance queued timers by `advance_ms`, firing every due timer once (and zero-delay
/// follow-ups) while re-scheduling repeating `setInterval` timers for the next tick.
pub(crate) fn drain_due_timers(
    vm: &mut Vm,
    advance_ms: u64,
    watchdog: Option<&WatchdogTimer>,
) -> Result<(), CoreEngineError> {
    let max_drains = with_bridge(vm, |state| state.limits.max_timer_drains)
        .map_err(|e| CoreEngineError::Script(e.to_string()))?;

    let mut fired_ids = HashSet::new();
    let mut ready: Vec<(u64, u64, Option<u32>, JsValue)> = Vec::new();
    if let Ok(store) = timer_store_mut(vm) {
        let old = std::mem::take(&mut store.entries);
        let mut remaining = Vec::with_capacity(old.len());
        for mut entry in old {
            if entry.delay_ms <= advance_ms {
                fired_ids.insert(entry.id);
                if let Some(interval) = entry.interval_ms {
                    remaining.push(TimerEntry {
                        id: entry.id,
                        delay_ms: interval,
                        interval_ms: Some(interval),
                        doc_id: entry.doc_id,
                        callback: entry.callback,
                    });
                }
                ready.push((entry.delay_ms, entry.id, entry.doc_id, entry.callback));
            } else {
                entry.delay_ms -= advance_ms;
                remaining.push(entry);
            }
        }
        store.entries = remaining;
    }

    ready.sort_by_key(|(delay, id, _, _)| (*delay, *id));
    let mut drains = 0usize;
    for (_, _, doc_id, callback) in ready {
        if drains >= max_drains {
            return Ok(());
        }
        if let Some(wd) = watchdog {
            wd.check()?;
        }
        drains = drains.saturating_add(1);
        let _ = with_child_frame_globals(vm, doc_id, |vm| vm.call_value(callback, js_undef(), &[]))
            .map_err(|e| CoreEngineError::Script(e.to_string()))?;
        drain_mutation_observers(vm, watchdog)?;
    }

    drain_zero_delay_timers(vm, &mut fired_ids, &mut drains, max_drains, watchdog)
}

fn drain_zero_delay_timers(
    vm: &mut Vm,
    fired_ids: &mut HashSet<u64>,
    drains: &mut usize,
    max_drains: usize,
    watchdog: Option<&WatchdogTimer>,
) -> Result<(), CoreEngineError> {
    while *drains < max_drains {
        if let Some(wd) = watchdog {
            wd.check()?;
        }
        let (doc_id, next_zero) = {
            let Ok(store) = timer_store_mut(vm) else {
                return Ok(());
            };
            let Some((idx, _)) = store
                .entries
                .iter()
                .enumerate()
                .filter(|(_, e)| e.delay_ms == 0 && !fired_ids.contains(&e.id))
                .min_by_key(|(_, e)| e.id)
            else {
                return Ok(());
            };
            let entry = store.entries.remove(idx);
            fired_ids.insert(entry.id);
            if let Some(interval) = entry.interval_ms {
                store.entries.push(TimerEntry {
                    id: entry.id,
                    delay_ms: interval,
                    interval_ms: Some(interval),
                    doc_id: entry.doc_id,
                    callback: entry.callback,
                });
            }
            (entry.doc_id, entry.callback)
        };
        *drains = drains.saturating_add(1);
        let _ =
            with_child_frame_globals(vm, doc_id, |vm| vm.call_value(next_zero, js_undef(), &[]))
                .map_err(|e| CoreEngineError::Script(e.to_string()))?;
        drain_mutation_observers(vm, watchdog)?;
    }
    Ok(())
}

/// Drain pending ready timers ordered by `(delay_ms, id)` up to `max_timer_drains`.
///
/// Repeating `setInterval` timers are re-scheduled before invoking their callback so
/// calling `clearInterval(id)` inside the callback stops subsequent fires immediately.
/// When `max_delay_ms` is `Some(cap)`, only timers with `delay_ms <= cap` are drained.
pub(crate) fn drain_timers(
    vm: &mut Vm,
    max_delay_ms: Option<u64>,
    watchdog: Option<&WatchdogTimer>,
) -> Result<(), CoreEngineError> {
    let max_drains = with_bridge(vm, |state| state.limits.max_timer_drains)
        .map_err(|e| CoreEngineError::Script(e.to_string()))?;
    for _ in 0..max_drains {
        if let Some(wd) = watchdog {
            wd.check()?;
        }
        let (doc_id, next_callback) = {
            let Ok(store) = timer_store_mut(vm) else {
                return Ok(());
            };
            let Some((best_idx, _)) = store
                .entries
                .iter()
                .enumerate()
                .filter(|(_, entry)| max_delay_ms.is_none_or(|cap| entry.delay_ms <= cap))
                .min_by_key(|(_, entry)| (entry.delay_ms, entry.id))
            else {
                return Ok(());
            };
            let entry = store.entries.remove(best_idx);
            if let Some(interval) = entry.interval_ms {
                store.entries.push(TimerEntry {
                    id: entry.id,
                    delay_ms: entry.delay_ms.saturating_add(interval),
                    interval_ms: Some(interval),
                    doc_id: entry.doc_id,
                    callback: entry.callback,
                });
            }
            (entry.doc_id, entry.callback)
        };
        let _ = with_child_frame_globals(vm, doc_id, |vm| {
            vm.call_value(next_callback, js_undef(), &[])
        })
        .map_err(|e| CoreEngineError::Script(e.to_string()))?;
        drain_mutation_observers(vm, watchdog)?;
    }
    Ok(())
}

fn install_dom_exception(vm: &mut Vm, window_obj: Handle) -> EcmaResult<()> {
    let (ctor_h, proto) = vm.create_constructor(Box::new(dom_exception_ctor))?;
    if let Some(err_proto) = vm
        .get_global("Error")
        .and_then(|v| vm.get_property(v, "prototype").ok())
        .and_then(|p| p.as_handle())
        .filter(|h| h.kind() == ecmar::HeapKind::Object)
        && let Some(ecmar::HeapObject::Object(o)) = vm.heap.get_mut(proto)
    {
        o.proto = Some(err_proto);
    }
    vm.set_host_state(crate::js::ecmar_rt::DomExceptionProto(proto));
    let ctor = JsValue::from_handle(ctor_h);
    let _ = vm.set_property(ctor, "prototype", JsValue::from_handle(proto));
    set_prop(vm, window_obj, "DOMException", ctor)?;
    vm.set_global("DOMException", ctor);
    Ok(())
}

fn dom_exception_ctor(vm: &mut Vm, this: JsValue, args: &[JsValue]) -> EcmaResult<JsValue> {
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    let message = if arg(args, 0).is_undefined() {
        String::new()
    } else {
        let s = arg_str(vm, args, 0);
        check_string_limit(&s, max_bytes, "DOMException message")?;
        s
    };
    let name = if arg(args, 1).is_undefined() {
        "Error".to_owned()
    } else {
        let s = arg_str(vm, args, 1);
        check_string_limit(&s, max_bytes, "DOMException name")?;
        s
    };
    if let Some(obj) = this
        .as_handle()
        .filter(|h| h.kind() == ecmar::HeapKind::Object)
    {
        crate::js::ecmar_rt::populate_dom_exception_obj(vm, obj, &name, &message)
    } else {
        make_dom_exception_obj(vm, &name, &message)
    }
}

//! Extended Web API bridge (`querySelectorAll`, `removeAttribute`, `classList`,
//! `history`, `location`, and bounded `setTimeout`/`clearTimeout`) for `ecmar`.

use std::any::Any;
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::css::{SelectorList, parse_selector_list_strict, selector_list_matches};
use crate::dom::{NodeKind, NodeSlot, ShadowMode, SlabDom};
use crate::error::CoreEngineError;
use crate::js::backend::WatchdogTimer;
pub(crate) use crate::js::class_list::element_get_class_list;
use crate::js::dom_bridge::{check_string_limit, dispatch_window_event_obj, with_bridge};
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, arg_f64, arg_str, define_method, define_readonly_prop,
    get_prop, get_vm_data, js_num, js_str, js_undef, make_dom_exception_obj,
    populate_dom_exception_obj, range_error, set_prop, set_vm_data, throw_dom_exception,
    type_error,
};
use crate::js::element::{ElementHandle, make_element_object, require_live_handle};
use crate::js::fetch_api::global_fetch;
use crate::js::gc_roots::{push_gc_root, restore_gc_roots, save_gc_roots};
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
const MAX_SELECTOR_CACHE_ENTRIES: usize = 256;
const TIMER_STORE_GLOBAL: &str = "__axp_timer_store";

thread_local! {
    static SELECTOR_CACHE: RefCell<HashMap<String, SelectorList>> = RefCell::new(HashMap::new());
}

pub(crate) use crate::js::dom_index::{
    DomLookupIndex, SimpleSelector, classify_simple_selector, query_list_indexed,
    simple_selector_matches, slot_to_handle,
};

/// Borrow argument `idx` directly when it is already a JS string, falling back to `arg_str`.
#[must_use]
#[inline]
pub(crate) fn arg_str_cow<'a>(vm: &'a Vm, args: &[JsValue], idx: usize) -> Cow<'a, str> {
    if let Some(s) = vm.heap.as_str(arg(args, idx)) {
        s
    } else {
        Cow::Owned(arg_str(vm, args, idx))
    }
}

/// Parse a CSS selector list strictly using a bounded thread-local cache.
pub(crate) fn parse_selector_cached(selector: &str) -> Result<SelectorList, ()> {
    if let Some(cached) = SELECTOR_CACHE.with(|cache| cache.borrow().get(selector).cloned()) {
        return Ok(cached);
    }
    let parsed = parse_selector_list_strict(selector)?;
    SELECTOR_CACHE.with(|cache| {
        let mut map = cache.borrow_mut();
        if map.len() >= MAX_SELECTOR_CACHE_ENTRIES {
            map.clear();
        }
        map.insert(selector.to_owned(), parsed.clone());
    });
    Ok(parsed)
}

/// One pending timer registered via `setTimeout` or `setInterval`.
#[derive(Clone)]
pub(crate) struct TimerEntry {
    pub(crate) id: u64,
    pub(crate) delay_ms: u64,
    pub(crate) interval_ms: Option<u64>,
    pub(crate) nesting_level: u32,
    pub(crate) doc_id: Option<u32>,
    pub(crate) callback: JsValue,
}

impl TimerEntry {
    fn rescheduled(&self, delay_ms: u64) -> Option<Self> {
        self.interval_ms.map(|interval| Self {
            id: self.id,
            delay_ms,
            interval_ms: Some(interval),
            nesting_level: self.nesting_level,
            doc_id: self.doc_id,
            callback: self.callback,
        })
    }
}

/// GC-traced pending timer queue stored on a rooted global object.
#[derive(Default)]
pub(crate) struct TimerStore {
    pub(crate) entries: Vec<TimerEntry>,
    pub(crate) sources: HashMap<u64, String>,
    pub(crate) nesting_level: u32,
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

/// Enqueue a host-scheduled timer entry into the GC-traced `TimerStore`.
pub(crate) fn push_host_timer(
    vm: &mut Vm,
    entry: TimerEntry,
    max_timers: usize,
) -> EcmaResult<bool> {
    let store = timer_store_mut(vm)?;
    if store.entries.len() >= max_timers {
        return Ok(false);
    }
    store.entries.push(entry);
    Ok(true)
}

fn is_callable(vm: &Vm, val: JsValue) -> bool {
    val.as_handle().is_some_and(|handle| {
        matches!(
            vm.heap.cell(handle),
            Some(
                ecmar::heap::CellRef::Function(_)
                    | ecmar::heap::CellRef::NativeFn(_)
                    | ecmar::heap::CellRef::Proxy(_)
            )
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

    for (name, f) in [
        (
            "setTimeout",
            global_set_timeout as fn(&mut Vm, JsValue, &[JsValue]) -> EcmaResult<JsValue>,
        ),
        ("clearTimeout", global_clear_timeout),
        ("setInterval", global_set_interval),
        ("clearInterval", global_clear_timeout),
        ("fetch", global_fetch),
    ] {
        define_method(vm, window_obj, name, Box::new(f))?;
        vm.register_host_fn(name, Box::new(move |vm, args| f(vm, js_undef(), args)))?;
    }

    install_dom_exception(vm, window_obj)?;
    install_xml_http_request(vm, window_obj)?;
    let allow_jit = with_bridge(vm, |state| state.limits.allow_jit)?;
    crate::js::wasm::install_wasm_api(vm, window_obj, allow_jit)?;
    crate::js::worker::install_worker_api(vm, window_obj)?;
    Ok(())
}

/// Return whether `dom` has a `<body>` or `<frameset>` element with a non-empty `onload` attribute.
pub(crate) fn has_body_onload_attr(dom: &SlabDom) -> bool {
    find_first_matching(dom, |slot| {
        slot.tag()
            .is_some_and(|t| t.eq_ignore_ascii_case("body") || t.eq_ignore_ascii_case("frameset"))
    })
    .and_then(|handle| dom.get_checked(handle.slot, handle.generation))
    .and_then(|node| node.attr("onload"))
    .is_some_and(|src| !src.trim().is_empty())
}

/// Fire `window.onload` or `<body onload="...">` / `<frameset onload="...">` and dispatch `load` listeners on `window`.
pub(crate) fn dispatch_document_load_event(vm: &mut Vm) -> EcmaResult<()> {
    let window_val = vm.get_global("window").unwrap_or_else(JsValue::undefined);
    let event_obj = alloc_object(vm)?;
    let ev_type = js_str(vm, "load")?;
    define_readonly_prop(vm, event_obj, "type", ev_type)?;
    define_readonly_prop(vm, event_obj, "target", window_val)?;
    let event_val = JsValue::from_handle(event_obj);

    let win_onload = window_val
        .as_handle()
        .and_then(|win_h| get_prop(vm, win_h, "onload").ok())
        .filter(|&val| is_callable(vm, val));
    if let Some(handler) = win_onload {
        let _ = vm.call_value(handler, window_val, &[event_val])?;
    } else {
        let onload_src = with_doc_dom(vm, None, |state| {
            find_first_matching(&state.dom, |slot| {
                slot.tag().is_some_and(|t| {
                    t.eq_ignore_ascii_case("body") || t.eq_ignore_ascii_case("frameset")
                })
            })
            .and_then(|handle| state.dom.get_checked(handle.slot, handle.generation))
            .and_then(|node| node.attr("onload"))
            .map(str::to_owned)
            .filter(|src| !src.trim().is_empty())
        })?;
        if let Some(src) = onload_src {
            let _ = vm.eval_source(&src)?;
        }
    }
    dispatch_window_event_obj(vm, "load", event_val)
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
    let (mut results, mut stack, mut visited) = (Vec::new(), vec![dom.document_slot()], 0usize);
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
        stack.extend(slot.children.iter().rev().copied());
    }
    results
}

/// Find the first element matching `simple` via early-exit DFS without building the index.
#[must_use]
pub(crate) fn find_first_simple(
    dom: &SlabDom,
    simple: SimpleSelector<'_>,
    doc_id: Option<u32>,
) -> Option<ElementHandle> {
    find_all_simple(dom, simple, 1, doc_id).into_iter().next()
}

/// Find up to `limit` elements matching `simple` via early-exit DFS without building the index.
#[must_use]
pub(crate) fn find_all_simple(
    dom: &SlabDom,
    simple: SimpleSelector<'_>,
    limit: usize,
    doc_id: Option<u32>,
) -> Vec<ElementHandle> {
    let mut results = find_all_matching(dom, |slot| simple_selector_matches(slot, simple), limit);
    for h in &mut results {
        h.doc_id = doc_id;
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
    let selector = arg_str_cow(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&selector, max_bytes, "selector")?;
    let handles = if let Some(simple) = classify_simple_selector(&selector) {
        with_doc_dom(vm, doc_id, |state| {
            state
                .with_dom_index_if_ready(doc_id, |dom, index| {
                    index
                        .all_simple(simple, MAX_QUERY_RESULTS)
                        .iter()
                        .filter_map(|&slot| slot_to_handle(dom, slot, doc_id))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_else(|| find_all_simple(&state.dom, simple, MAX_QUERY_RESULTS, doc_id))
        })?
    } else {
        let list = parse_selector_cached(&selector)
            .map_err(|()| throw_dom_exception(vm, "SyntaxError", "invalid selector"))?;
        with_doc_dom(vm, doc_id, |state| {
            if let Some(Some(indexed)) = state.with_dom_index_if_ready(doc_id, |dom, index| {
                query_list_indexed(dom, index, &list, None, doc_id, MAX_QUERY_RESULTS)
            }) {
                return indexed;
            }
            let mut out = find_all_matching(
                &state.dom,
                |slot| selector_list_matches(&state.dom, slot.slot_index, &list),
                MAX_QUERY_RESULTS,
            );
            out.iter_mut().for_each(|h| h.doc_id = doc_id);
            out
        })?
    };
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
    let name = arg_str_cow(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&name, max_bytes, "attribute name")?;
    let outcome = with_doc_dom(vm, handle.doc_id, |state| {
        if handle.slot == state.dom.document_slot() {
            return Err("cannot remove attribute on document node");
        }
        let has_attr = state
            .dom
            .get_checked(handle.slot, handle.generation)
            .is_some_and(|n| n.attr(&name).is_some());
        if has_attr
            && let Some(node) = state.dom.get_mut(handle.slot)
            && node.remove_attr(&name)
        {
            state.dom_mutated = true;
            return Ok(Some(name.into_owned()));
        }
        Ok(None)
    })?;
    if let Some(attr_name) =
        outcome.map_err(|msg| throw_dom_exception(vm, "HierarchyRequestError", msg))?
    {
        record_attribute_mutation(vm, handle, &attr_name);
    }
    Ok(js_undef())
}

fn schedule_timer(
    vm: &mut Vm,
    args: &[JsValue],
    repeating: bool,
    label: &'static str,
) -> EcmaResult<JsValue> {
    let raw_arg = arg(args, 0);
    let (callback, source) = if is_callable(vm, raw_arg) {
        (raw_arg, None)
    } else if vm.heap.as_str(raw_arg).is_some() {
        let code = arg_str(vm, args, 0);
        let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
        check_string_limit(&code, max_bytes, "timer source")?;
        (js_undef(), Some(code))
    } else {
        return Err(type_error(&format!(
            "{label} requires a callable or string"
        )));
    };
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
    let next_nesting = store.nesting_level.saturating_add(1);
    let delay_ms = if next_nesting > 5 && delay_ms < 4 {
        4
    } else {
        delay_ms
    };
    if let Some(code) = source {
        store.sources.insert(id, code);
    }
    store.entries.push(TimerEntry {
        id,
        delay_ms,
        interval_ms: repeating.then_some(delay_ms),
        nesting_level: next_nesting,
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
        store.sources.remove(&target_id);
    }
    Ok(js_undef())
}

/// Cancel every queued timer belonging to child iframe `doc_id`.
pub(crate) fn cancel_doc_timers(vm: &mut Vm, doc_id: u32) {
    if let Some(root) = get_vm_data::<TimerStoreRoot>(vm).map(|r| r.0)
        && let Some(store) = vm.host_data_mut::<TimerStore>(root)
    {
        let sources = &mut store.sources;
        store.entries.retain(|e| {
            let keep = e.doc_id != Some(doc_id);
            if !keep {
                sources.remove(&e.id);
            }
            keep
        });
    }
}

/// Return the number of currently queued timers (`setTimeout` / `setInterval`).
pub(crate) fn pending_timer_count(vm: &Vm) -> u32 {
    get_vm_data::<TimerStoreRoot>(vm)
        .and_then(|r| vm.host_data::<TimerStore>(r.0))
        .map_or(0, |s| u32::try_from(s.entries.len()).unwrap_or(u32::MAX))
}

/// Return milliseconds until the earliest queued timer fires, or `None` if no timers are queued.
pub(crate) fn next_timer_due_ms(vm: &Vm) -> Option<u64> {
    let root = get_vm_data::<TimerStoreRoot>(vm)?;
    vm.host_data::<TimerStore>(root.0)?
        .entries
        .iter()
        .map(|e| e.delay_ms)
        .min()
}

fn max_timer_drains(vm: &mut Vm) -> Result<usize, CoreEngineError> {
    with_bridge(vm, |s| s.limits.max_timer_drains)
        .map_err(|e| CoreEngineError::Script(e.to_string()))
}

fn check_watchdog(wd: Option<&WatchdogTimer>) -> Result<(), CoreEngineError> {
    wd.map_or(Ok(()), WatchdogTimer::check)
}

fn invoke_timer_callback(
    vm: &mut Vm,
    entry: &TimerEntry,
    watchdog: Option<&WatchdogTimer>,
) -> Result<(), CoreEngineError> {
    let mark = save_gc_roots(vm);
    push_gc_root(vm, entry.callback);
    let source = timer_store_mut(vm).ok().and_then(|s| {
        if entry.interval_ms.is_some() {
            s.sources.get(&entry.id).cloned()
        } else {
            s.sources.remove(&entry.id)
        }
    });
    let prev = timer_store_mut(vm).map_or(0, |s| {
        std::mem::replace(&mut s.nesting_level, entry.nesting_level)
    });
    let res = with_child_frame_globals(vm, entry.doc_id, |vm| {
        if let Some(ref code) = source {
            vm.eval_source(code)
        } else {
            vm.call_value(entry.callback, js_undef(), &[])
        }
    })
    .map_err(|e| CoreEngineError::Script(e.to_string()));
    if let Ok(store) = timer_store_mut(vm) {
        store.nesting_level = prev;
    }
    let call_res = res.and_then(|_| drain_mutation_observers(vm, watchdog));
    restore_gc_roots(vm, mark);
    call_res
}

/// Advance queued timers by `advance_ms`, firing every due timer once (and zero-delay
/// follow-ups) while re-scheduling repeating `setInterval` timers for the next tick.
pub(crate) fn drain_due_timers(
    vm: &mut Vm,
    advance_ms: u64,
    watchdog: Option<&WatchdogTimer>,
) -> Result<(), CoreEngineError> {
    let max_drains = max_timer_drains(vm)?;
    let mut fired_ids = HashSet::new();
    let mut ready = Vec::new();
    if let Ok(store) = timer_store_mut(vm) {
        let old = std::mem::take(&mut store.entries);
        let mut remaining = Vec::with_capacity(old.len());
        for mut entry in old {
            if entry.delay_ms <= advance_ms {
                fired_ids.insert(entry.id);
                if let Some(next) = entry.interval_ms.and_then(|iv| entry.rescheduled(iv)) {
                    remaining.push(next);
                }
                ready.push(entry);
            } else {
                entry.delay_ms -= advance_ms;
                remaining.push(entry);
            }
        }
        store.entries = remaining;
    }
    ready.sort_by_key(|e| (e.delay_ms, e.id));
    let mark = save_gc_roots(vm);
    for entry in &ready {
        push_gc_root(vm, entry.callback);
    }
    let mut drains = 0usize;
    let ready_res = (|| -> Result<(), CoreEngineError> {
        for entry in ready {
            if drains >= max_drains {
                return Ok(());
            }
            check_watchdog(watchdog)?;
            drains = drains.saturating_add(1);
            invoke_timer_callback(vm, &entry, watchdog)?;
        }
        Ok(())
    })();
    restore_gc_roots(vm, mark);
    ready_res?;
    if drains >= max_drains {
        return Ok(());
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
        check_watchdog(watchdog)?;
        let entry = {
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
            if let Some(next) = entry.interval_ms.and_then(|iv| entry.rescheduled(iv)) {
                store.entries.push(next);
            }
            entry
        };
        *drains = drains.saturating_add(1);
        invoke_timer_callback(vm, &entry, watchdog)?;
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
    let max_drains = max_timer_drains(vm)?;
    for _ in 0..max_drains {
        check_watchdog(watchdog)?;
        let entry = {
            let Ok(store) = timer_store_mut(vm) else {
                return Ok(());
            };
            let Some((best_idx, _)) = store
                .entries
                .iter()
                .enumerate()
                .filter(|(_, e)| max_delay_ms.is_none_or(|cap| e.delay_ms <= cap))
                .min_by_key(|(_, e)| (e.delay_ms, e.id))
            else {
                return Ok(());
            };
            let entry = store.entries.remove(best_idx);
            if let Some(next) = entry
                .interval_ms
                .and_then(|iv| entry.rescheduled(entry.delay_ms.saturating_add(iv)))
            {
                store.entries.push(next);
            }
            entry
        };
        invoke_timer_callback(vm, &entry, watchdog)?;
    }
    Ok(())
}

pub(crate) const DOM_EXCEPTION_CODES: &[(&str, f64)] = &[
    ("INDEX_SIZE_ERR", 1.0),
    ("DOMSTRING_SIZE_ERR", 2.0),
    ("HIERARCHY_REQUEST_ERR", 3.0),
    ("WRONG_DOCUMENT_ERR", 4.0),
    ("INVALID_CHARACTER_ERR", 5.0),
    ("NO_DATA_ALLOWED_ERR", 6.0),
    ("NO_MODIFICATION_ALLOWED_ERR", 7.0),
    ("NOT_FOUND_ERR", 8.0),
    ("NOT_SUPPORTED_ERR", 9.0),
    ("INUSE_ATTRIBUTE_ERR", 10.0),
    ("INVALID_STATE_ERR", 11.0),
    ("SYNTAX_ERR", 12.0),
    ("INVALID_MODIFICATION_ERR", 13.0),
    ("NAMESPACE_ERR", 14.0),
    ("INVALID_ACCESS_ERR", 15.0),
    ("VALIDATION_ERR", 16.0),
    ("TYPE_MISMATCH_ERR", 17.0),
    ("SECURITY_ERR", 18.0),
    ("NETWORK_ERR", 19.0),
    ("ABORT_ERR", 20.0),
    ("URL_MISMATCH_ERR", 21.0),
    ("QUOTA_EXCEEDED_ERR", 22.0),
    ("TIMEOUT_ERR", 23.0),
    ("INVALID_NODE_TYPE_ERR", 24.0),
    ("DATA_CLONE_ERR", 25.0),
];

/// Map a standard `DOMException` error name to its legacy numeric `.code`.
#[must_use]
pub(crate) fn dom_exception_code(name: &str) -> u16 {
    match name {
        "IndexSizeError" => 1,
        "HierarchyRequestError" => 3,
        "WrongDocumentError" => 4,
        "InvalidCharacterError" => 5,
        "NoModificationAllowedError" => 7,
        "NotFoundError" => 8,
        "NotSupportedError" => 9,
        "InUseAttributeError" => 10,
        "InvalidStateError" => 11,
        "SyntaxError" => 12,
        "InvalidModificationError" => 13,
        "NamespaceError" => 14,
        "InvalidAccessError" => 15,
        "TypeMismatchError" => 17,
        "SecurityError" => 18,
        "NetworkError" => 19,
        "AbortError" => 20,
        "URLMismatchError" => 21,
        "QuotaExceededError" => 22,
        "TimeoutError" => 23,
        "InvalidNodeTypeError" => 24,
        "DataCloneError" => 25,
        _ => 0,
    }
}

fn install_dom_exception(vm: &mut Vm, window_obj: Handle) -> EcmaResult<()> {
    let (ctor_h, proto) = vm.create_constructor(Box::new(dom_exception_ctor))?;
    if let Some(err_proto) = vm
        .get_global("Error")
        .and_then(|v| vm.get_property(v, "prototype").ok())
        .and_then(|p| p.as_handle())
        .filter(|h| h.kind() == ecmar::HeapKind::Object)
        && let Some(mut o) = vm.heap.obj_mut(proto)
    {
        o.set_proto(Some(err_proto));
    }
    for &(k, v) in DOM_EXCEPTION_CODES {
        define_readonly_prop(vm, ctor_h, k, js_num(v))?;
        define_readonly_prop(vm, proto, k, js_num(v))?;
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
    let read_opt = |idx: usize, fallback: &str, label: &str| -> EcmaResult<String> {
        if arg(args, idx).is_undefined() {
            return Ok(fallback.to_owned());
        }
        let s = arg_str(vm, args, idx);
        check_string_limit(&s, max_bytes, label)?;
        Ok(s)
    };
    let message = read_opt(0, "", "DOMException message")?;
    let name = read_opt(1, "Error", "DOMException name")?;
    if let Some(obj) = this
        .as_handle()
        .filter(|h| h.kind() == ecmar::HeapKind::Object)
    {
        populate_dom_exception_obj(vm, obj, &name, &message)
    } else {
        make_dom_exception_obj(vm, &name, &message)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::rc::Rc;

    use ecmar::Realm;

    use crate::dom::parse_html_chunked;
    use crate::js::backend::JsLimits;
    use crate::js::dom_bridge::{DomBridgeState, install_dom_globals};
    use crate::js::ecmar_rt::make_vm_config;

    use super::*;

    #[test]
    fn nested_zero_delay_timers_clamp_to_four_ms_after_level_five() {
        let dom = parse_html_chunked("<!doctype html><html><body></body></html>");
        let state = Rc::new(RefCell::new(DomBridgeState::new(
            dom,
            JsLimits::default(),
            Some("http://127.0.0.1:8080/".to_owned()),
            crate::js::FetchCacheMap::default(),
            HashMap::new(),
            HashMap::new(),
        )));
        let mut realm = Realm::with_config(make_vm_config(JsLimits::default(), None)).unwrap();
        let _ = install_dom_globals(realm.vm_mut(), Rc::clone(&state)).unwrap();
        realm
            .eval(
                r#"
                var count = 0;
                function tick() {
                    count++;
                    if (count < 20) {
                        setTimeout(tick, 0);
                    }
                }
                setTimeout(tick, 0);
                "#,
            )
            .unwrap();
        drain_due_timers(realm.vm_mut(), 0, None).unwrap();
        let count_val = realm.eval("count").unwrap();
        let after_zero = realm.format_value(count_val);
        assert_eq!(after_zero, "5");
        let queued = pending_timer_count(realm.vm_mut());
        assert_eq!(queued, 1);
        let root = get_vm_data::<TimerStoreRoot>(realm.vm_mut()).unwrap().0;
        let store = realm.vm_mut().host_data::<TimerStore>(root).unwrap();
        assert_eq!(store.entries[0].delay_ms, 4);
        assert_eq!(store.entries[0].nesting_level, 6);
        assert_eq!(store.nesting_level, 0);
    }
}

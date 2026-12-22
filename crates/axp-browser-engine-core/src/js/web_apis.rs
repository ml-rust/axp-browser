//! Extended Web API bridge (`querySelectorAll`, `removeAttribute`, `classList`,
//! `history`, `location`, and bounded `setTimeout`/`clearTimeout`) for `ecmar`.

use std::any::Any;
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use ecmar::heap::HeapObject;
use ecmar::{EcmaResult, Handle, HostData, JsValue, Vm};

use crate::css::{SelectorList, parse_selector_list_strict, selector_list_matches};
use crate::dom::{NodeKind, NodeSlot, ShadowMode, SlabDom};
use crate::error::CoreEngineError;
use crate::js::backend::WatchdogTimer;
pub(crate) use crate::js::class_list::element_get_class_list;
use crate::js::dom_bridge::{check_string_limit, dispatch_window_event_obj, with_bridge};
use crate::js::ecmar_rt::{
    alloc_array, alloc_object, arg, arg_f64, arg_str, define_method, define_readonly_prop,
    dom_exception, get_vm_data, js_num, js_str, js_undef, make_dom_exception_obj,
    populate_dom_exception_obj, range_error, set_prop, set_vm_data, type_error,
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

/// Fast-path representation of a single simple CSS selector (`#id`, `.class`, or `tag`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SimpleSelector<'a> {
    Id(&'a str),
    Class(&'a str),
    Tag(&'a str),
}

/// Classify `sel` as a single simple selector when it contains only ASCII identifier chars.
#[must_use]
pub(crate) fn classify_simple_selector(sel: &str) -> Option<SimpleSelector<'_>> {
    let is_ident = |s: &str, allow_underscore: bool| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || (allow_underscore && b == b'_'))
    };
    if let Some(id) = sel.strip_prefix('#') {
        return is_ident(id, true).then_some(SimpleSelector::Id(id));
    }
    if let Some(cls) = sel.strip_prefix('.') {
        return is_ident(cls, true).then_some(SimpleSelector::Class(cls));
    }
    is_ident(sel, false).then_some(SimpleSelector::Tag(sel))
}

/// Lazy `mutation_epoch`-keyed lookup index for connected element nodes in document order.
#[derive(Debug, Default)]
pub(crate) struct DomLookupIndex {
    epoch: u64,
    doc_gen: Option<u32>,
    doc_slot: u32,
    built: bool,
    last_query_epoch: u64,
    queries_on_epoch: u32,
    pub(crate) by_id: HashMap<String, Vec<u32>>,
    pub(crate) by_tag: HashMap<String, Vec<u32>>,
    pub(crate) by_class: HashMap<String, Vec<u32>>,
}

fn push_index_entry(map: &mut HashMap<String, Vec<u32>>, key: &str, idx: u32, dedup_last: bool) {
    if let Some(list) = map.get_mut(key) {
        if !dedup_last || list.last() != Some(&idx) {
            list.push(idx);
        }
    } else {
        map.insert(key.to_owned(), vec![idx]);
    }
}

impl DomLookupIndex {
    #[must_use]
    pub(crate) fn is_fresh(&self, epoch: u64, doc_gen: Option<u32>, doc_slot: u32) -> bool {
        self.built && self.epoch == epoch && self.doc_gen == doc_gen && self.doc_slot == doc_slot
    }

    pub(crate) fn prepare_query(&mut self, dom: &SlabDom, doc_gen: Option<u32>) -> bool {
        let (epoch, doc_slot) = (dom.mutation_epoch(), dom.document_slot());
        if self.is_fresh(epoch, doc_gen, doc_slot) {
            return true;
        }
        if self.last_query_epoch == epoch && self.doc_gen == doc_gen && self.doc_slot == doc_slot {
            self.queries_on_epoch = self.queries_on_epoch.saturating_add(1);
        } else {
            self.last_query_epoch = epoch;
            self.doc_gen = doc_gen;
            self.doc_slot = doc_slot;
            self.queries_on_epoch = 1;
        }
        if self.queries_on_epoch < 2 {
            return false;
        }
        self.rebuild(dom, doc_gen);
        true
    }

    fn index_element(&mut self, idx: u32, tag: &str, slot: &NodeSlot) {
        let lower: Cow<'_, str> = if tag.bytes().any(|b| b.is_ascii_uppercase()) {
            Cow::Owned(tag.to_ascii_lowercase())
        } else {
            Cow::Borrowed(tag)
        };
        push_index_entry(&mut self.by_tag, lower.as_ref(), idx, false);
        if let Some(id) = slot.attr("id") {
            push_index_entry(&mut self.by_id, id, idx, false);
        }
        if let Some(cls) = slot.attr("class") {
            for token in cls.split_ascii_whitespace() {
                push_index_entry(&mut self.by_class, token, idx, true);
            }
        }
    }

    pub(crate) fn rebuild(&mut self, dom: &SlabDom, doc_gen: Option<u32>) {
        self.epoch = dom.mutation_epoch();
        self.doc_gen = doc_gen;
        self.doc_slot = dom.document_slot();
        self.built = true;
        self.by_id.values_mut().for_each(Vec::clear);
        self.by_tag.values_mut().for_each(Vec::clear);
        self.by_class.values_mut().for_each(Vec::clear);

        let mut stack = vec![self.doc_slot];
        let mut visited = 0usize;
        while let Some(idx) = stack.pop() {
            if visited >= MAX_TRAVERSAL_NODES {
                break;
            }
            let Some(slot) = dom.get(idx) else {
                continue;
            };
            visited = visited.saturating_add(1);
            if matches!(slot.kind, NodeKind::ShadowRoot(ShadowMode::Closed)) {
                continue;
            }
            if let NodeKind::Element { tag } = &slot.kind {
                self.index_element(idx, tag, slot);
            }
            stack.extend(slot.children.iter().rev().copied());
        }
        self.by_id.retain(|_, v| !v.is_empty());
        self.by_tag.retain(|_, v| !v.is_empty());
        self.by_class.retain(|_, v| !v.is_empty());
    }

    #[must_use]
    pub(crate) fn first_simple(&self, simple: SimpleSelector<'_>) -> Option<u32> {
        self.all_simple(simple, 1).first().copied()
    }

    #[must_use]
    pub(crate) fn all_simple(&self, simple: SimpleSelector<'_>, limit: usize) -> &[u32] {
        let slice = match simple {
            SimpleSelector::Id(id) => self.by_id.get(id).map_or(&[][..], Vec::as_slice),
            SimpleSelector::Class(cls) => self.by_class.get(cls).map_or(&[][..], Vec::as_slice),
            SimpleSelector::Tag(tag) => {
                let key = if tag.bytes().any(|b| b.is_ascii_uppercase()) {
                    Cow::Owned(tag.to_ascii_lowercase())
                } else {
                    Cow::Borrowed(tag)
                };
                self.by_tag.get(key.as_ref()).map_or(&[][..], Vec::as_slice)
            }
        };
        &slice[..slice.len().min(limit)]
    }
}

/// Convert a connected slot index into an [`ElementHandle`] scoped to `doc_id`.
#[must_use]
pub(crate) fn slot_to_handle(
    dom: &SlabDom,
    slot: u32,
    doc_id: Option<u32>,
) -> Option<ElementHandle> {
    let node = dom.get(slot)?;
    Some(ElementHandle {
        slot: node.slot_index,
        generation: node.generation,
        doc_id,
    })
}

/// Match an element slot directly against a [`SimpleSelector`].
#[must_use]
#[inline]
pub(crate) fn simple_selector_matches(slot: &NodeSlot, simple: SimpleSelector<'_>) -> bool {
    match simple {
        SimpleSelector::Id(id) => slot.attr("id") == Some(id),
        SimpleSelector::Class(cls) => slot
            .attr("class")
            .is_some_and(|c| c.split_ascii_whitespace().any(|t| t == cls)),
        SimpleSelector::Tag(tag) => slot.tag().is_some_and(|t| t.eq_ignore_ascii_case(tag)),
    }
}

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
            .map_err(|()| dom_exception("SyntaxError", "invalid selector"))?;
        with_doc_dom(vm, doc_id, |state| {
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
    if let Some(attr_name) = outcome.map_err(|msg| dom_exception("HierarchyRequestError", msg))? {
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
    let next_nesting = store.nesting_level.saturating_add(1);
    let delay_ms = if next_nesting > 5 && delay_ms < 4 {
        4
    } else {
        delay_ms
    };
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
    get_vm_data::<TimerStoreRoot>(vm)
        .and_then(|r| vm.host_data::<TimerStore>(r.0))
        .map_or(0, |s| u32::try_from(s.entries.len()).unwrap_or(u32::MAX))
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
    let prev = timer_store_mut(vm).map_or(0, |s| {
        std::mem::replace(&mut s.nesting_level, entry.nesting_level)
    });
    let res = with_child_frame_globals(vm, entry.doc_id, |vm| {
        vm.call_value(entry.callback, js_undef(), &[])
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
            HashMap::new(),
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

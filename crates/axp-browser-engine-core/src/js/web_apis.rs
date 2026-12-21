//! Extended Web API bridge (`querySelectorAll`, `removeAttribute`, `classList`,
//! `history`, `location`, and bounded `setTimeout`/`clearTimeout`) for `boa_engine`.

use boa_engine::object::builtins::JsArray;
use boa_engine::object::{FunctionObjectBuilder, ObjectInitializer};
use boa_engine::property::Attribute;
use boa_engine::{
    Context, Finalize, JsArgs, JsData, JsError, JsNativeError, JsObject, JsResult, JsString,
    JsValue, NativeFunction, Source, Trace, js_string,
};
use boa_gc::GcRefCell;

use crate::css::{parse_selector_list_strict, selector_list_matches};
use crate::dom::{NodeKind, NodeSlot, ShadowMode, SlabDom};
use crate::error::CoreEngineError;
use crate::js::backend::WatchdogTimer;
use crate::js::dom_bridge::{
    check_string_limit, dispatch_window_event, make_accessor_fn, with_bridge,
};
use crate::js::element::{ElementHandle, make_element_object, require_live_handle};
use crate::js::fetch_api::global_fetch;
use crate::js::history::install_history_api;
use crate::js::iframe::{read_doc_id, with_doc_dom};
use crate::js::location::install_location_api;
use crate::js::observer::{drain_mutation_observers, record_attribute_mutation};
use crate::js::performance::install_performance_api;
use crate::js::xhr::install_xml_http_request;

const MAX_TRAVERSAL_NODES: usize = 65_536;
const MAX_QUERY_RESULTS: usize = 4_096;
const MAX_TIMER_DELAY_MS: u64 = 3_600_000;

/// One pending timer registered via `setTimeout` or `setInterval`.
#[derive(Clone, Trace, Finalize)]
pub(crate) struct TimerEntry {
    #[unsafe_ignore_trace]
    pub(crate) id: u64,
    #[unsafe_ignore_trace]
    pub(crate) delay_ms: u64,
    #[unsafe_ignore_trace]
    pub(crate) interval_ms: Option<u64>,
    pub(crate) callback: JsObject,
}

/// GC-traced pending timer queue stored inside [`Context`].
#[derive(Default, Trace, Finalize, JsData)]
pub(crate) struct TimerStore {
    pub(crate) entries: GcRefCell<Vec<TimerEntry>>,
}

/// Register `history`, `location`, `performance`, timer APIs, and `fetch` on globals and `window`.
pub(crate) fn install_window_web_apis(
    context: &mut Context,
    window_obj: &JsObject,
) -> JsResult<()> {
    context.insert_data(TimerStore::default());
    install_history_api(context, window_obj)?;
    install_location_api(context, window_obj)?;
    install_performance_api(context, window_obj)?;

    let set_timeout_fn = make_accessor_fn(context, "setTimeout", 2, global_set_timeout);
    let clear_timeout_fn = make_accessor_fn(context, "clearTimeout", 1, global_clear_timeout);
    let set_interval_fn = make_accessor_fn(context, "setInterval", 2, global_set_interval);
    let clear_interval_fn = make_accessor_fn(context, "clearInterval", 1, global_clear_timeout);
    let fetch_fn = make_accessor_fn(context, "fetch", 2, global_fetch);

    for (name, val) in [
        (js_string!("setTimeout"), JsValue::from(set_timeout_fn)),
        (js_string!("clearTimeout"), JsValue::from(clear_timeout_fn)),
        (js_string!("setInterval"), JsValue::from(set_interval_fn)),
        (
            js_string!("clearInterval"),
            JsValue::from(clear_interval_fn),
        ),
        (js_string!("fetch"), JsValue::from(fetch_fn)),
    ] {
        window_obj.set(name.clone(), val.clone(), false, context)?;
        context.register_global_property(name, val, Attribute::all())?;
    }
    install_dom_exception(context, window_obj)?;
    install_xml_http_request(context, window_obj)?;
    crate::js::wasm::install_wasm_api(context)?;
    crate::js::worker::install_worker_api(context, window_obj)?;
    Ok(())
}

/// Fire `<body onload="...">` (if present) and dispatch `load` listeners on `window`.
pub(crate) fn dispatch_document_load_event(context: &mut Context) -> JsResult<()> {
    let onload_src = with_doc_dom(context, None, |state| {
        find_first_matching(&state.dom, |slot| {
            slot.tag().is_some_and(|t| t.eq_ignore_ascii_case("body"))
        })
        .and_then(|handle| state.dom.get_checked(handle.slot, handle.generation))
        .and_then(|node| node.attr("onload"))
        .map(str::to_owned)
        .filter(|src| !src.trim().is_empty())
    })?;
    if let Some(src) = onload_src {
        let _ = context.eval(Source::from_bytes(src.as_str()))?;
    }
    let window_obj = context.global_object().get(js_string!("window"), context)?;
    let event_obj = ObjectInitializer::new(context)
        .property(
            js_string!("type"),
            js_string!("load"),
            Attribute::READONLY | Attribute::ENUMERABLE,
        )
        .property(
            js_string!("target"),
            window_obj,
            Attribute::READONLY | Attribute::ENUMERABLE,
        )
        .build()
        .into();
    dispatch_window_event(context, "load", event_obj)
}

/// Find the first element in document order matching `predicate`.
pub(crate) fn find_first_matching(
    dom: &SlabDom,
    predicate: impl Fn(&NodeSlot) -> bool,
) -> Option<ElementHandle> {
    find_all_matching(dom, predicate, 1).into_iter().next()
}

/// Find up to `limit` elements in document order matching `predicate`.
pub(crate) fn find_all_matching(
    dom: &SlabDom,
    predicate: impl Fn(&NodeSlot) -> bool,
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
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let doc_id = read_doc_id(this);
    let selector = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    check_string_limit(&selector, max_bytes, "selector")?;
    let list = parse_selector_list_strict(&selector)
        .map_err(|()| make_dom_exception_error(context, "invalid selector", "SyntaxError"))?;
    let handles = with_doc_dom(context, doc_id, |state| {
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
    let array = JsArray::new(context);
    for handle in handles {
        let obj: JsValue = make_element_object(handle, context).into();
        array.push(obj, context)?;
    }
    Ok(array.into())
}

/// Implementation of `el.removeAttribute(name)`.
pub(crate) fn element_remove_attribute(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let name = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    check_string_limit(&name, max_bytes, "attribute name")?;
    let outcome = with_doc_dom(context, handle.doc_id, |state| {
        if handle.slot == state.dom.document_slot() {
            return Err("HierarchyRequestError: cannot remove attribute on document node");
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
    if outcome.map_err(|msg| JsNativeError::error().with_message(msg))? {
        record_attribute_mutation(context, handle, &name);
    }
    Ok(JsValue::undefined())
}

/// Getter returning an unforgeable `classList` helper backed by `this` element handle.
pub(crate) fn element_get_class_list(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let obj = ObjectInitializer::with_native_data(handle, context)
        .function(
            NativeFunction::from_fn_ptr(class_list_add),
            js_string!("add"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(class_list_remove),
            js_string!("remove"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(class_list_toggle),
            js_string!("toggle"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(class_list_contains),
            js_string!("contains"),
            1,
        )
        .build();
    Ok(obj.into())
}

fn validate_class_token(token: &str, max_bytes: usize) -> JsResult<()> {
    check_string_limit(token, max_bytes, "class token")?;
    if token.is_empty() || token.chars().any(|ch| ch.is_ascii_whitespace()) {
        return Err(JsNativeError::syntax()
            .with_message("classList token must be non-empty without whitespace")
            .into());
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

impl From<ClassListError> for boa_engine::JsError {
    fn from(err: ClassListError) -> Self {
        match err {
            ClassListError::Hierarchy(msg) => JsNativeError::error().with_message(msg).into(),
            ClassListError::Range(msg) => JsNativeError::range().with_message(msg).into(),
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

fn class_list_add(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    let mut additions = Vec::with_capacity(args.len());
    let mut total_bytes = 0usize;
    for arg in args {
        let token = arg.to_string(context)?.to_std_string_escaped();
        validate_class_token(&token, max_bytes)?;
        total_bytes = total_bytes.saturating_add(token.len()).saturating_add(1);
        if total_bytes > max_bytes {
            return Err(JsNativeError::range()
                .with_message("class attribute exceeded maximum length")
                .into());
        }
        additions.push(token);
    }
    let outcome = with_doc_dom(context, handle.doc_id, |state| {
        if handle.slot == state.dom.document_slot() {
            return Err(ClassListError::Hierarchy(
                "HierarchyRequestError: cannot mutate classList on document node",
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
        record_attribute_mutation(context, handle, "class");
    }
    Ok(JsValue::undefined())
}

fn class_list_remove(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    let mut removals = Vec::with_capacity(args.len());
    for arg in args {
        let token = arg.to_string(context)?.to_std_string_escaped();
        validate_class_token(&token, max_bytes)?;
        removals.push(token);
    }
    let outcome = with_doc_dom(context, handle.doc_id, |state| {
        if handle.slot == state.dom.document_slot() {
            return Err(ClassListError::Hierarchy(
                "HierarchyRequestError: cannot mutate classList on document node",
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
        record_attribute_mutation(context, handle, "class");
    }
    Ok(JsValue::undefined())
}

fn class_list_toggle(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let token = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    validate_class_token(&token, max_bytes)?;
    let force = args
        .get(1)
        .filter(|v| !v.is_undefined())
        .map(JsValue::to_boolean);

    let outcome = with_doc_dom(context, handle.doc_id, |state| {
        if handle.slot == state.dom.document_slot() {
            return Err(ClassListError::Hierarchy(
                "HierarchyRequestError: cannot mutate classList on document node",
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
        record_attribute_mutation(context, handle, "class");
    }
    Ok(JsValue::from(present))
}

fn class_list_contains(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let handle = require_live_handle(this, context)?;
    let token = args
        .get_or_undefined(0)
        .to_string(context)?
        .to_std_string_escaped();
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    check_string_limit(&token, max_bytes, "class token")?;
    let contains = with_doc_dom(context, handle.doc_id, |state| {
        state
            .dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|node| node.attr("class"))
            .is_some_and(|classes| classes.split_ascii_whitespace().any(|tok| tok == token))
    })?;
    Ok(JsValue::from(contains))
}

fn schedule_timer(
    args: &[JsValue],
    context: &mut Context,
    repeating: bool,
    label: &'static str,
) -> JsResult<JsValue> {
    let callback = args
        .get_or_undefined(0)
        .as_object()
        .filter(|obj| obj.is_callable())
        .ok_or_else(|| JsNativeError::typ().with_message(format!("{label} requires a callable")))?;
    let raw_delay = args.get_or_undefined(1).to_number(context)?;
    let delay_ms = if raw_delay.is_finite() && raw_delay > 0.0 {
        (raw_delay as u64).min(MAX_TIMER_DELAY_MS)
    } else {
        0
    };
    let (id, max_timers) = with_bridge(context, |state| {
        let next = state.next_timer_id;
        state.next_timer_id = state.next_timer_id.saturating_add(1);
        (next, state.limits.max_timers)
    })?;
    let store = context
        .get_data::<TimerStore>()
        .ok_or_else(|| JsNativeError::error().with_message("timer store not initialized"))?;
    let mut entries = store
        .entries
        .try_borrow_mut()
        .map_err(|_| JsNativeError::error().with_message("timer store re-entrancy error"))?;
    if entries.len() >= max_timers {
        return Err(JsNativeError::range()
            .with_message("maximum pending timers exceeded")
            .into());
    }
    entries.push(TimerEntry {
        id,
        delay_ms,
        interval_ms: repeating.then_some(delay_ms),
        callback,
    });
    Ok(JsValue::from(id as f64))
}

fn global_set_timeout(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    schedule_timer(args, context, false, "setTimeout")
}

fn global_set_interval(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    schedule_timer(args, context, true, "setInterval")
}

fn global_clear_timeout(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let raw_id = args.get_or_undefined(0).to_number(context)?;
    if !raw_id.is_finite() || raw_id <= 0.0 {
        return Ok(JsValue::undefined());
    }
    let target_id = raw_id as u64;
    if let Some(store) = context.get_data::<TimerStore>() {
        let mut entries = store
            .entries
            .try_borrow_mut()
            .map_err(|_| JsNativeError::error().with_message("timer store re-entrancy error"))?;
        entries.retain(|entry| entry.id != target_id);
    }
    Ok(JsValue::undefined())
}

/// Return the number of currently queued timers (`setTimeout` / `setInterval`).
pub(crate) fn pending_timer_count(context: &Context) -> u32 {
    let Some(store) = context.get_data::<TimerStore>() else {
        return 0;
    };
    let Ok(entries) = store.entries.try_borrow() else {
        return 0;
    };
    u32::try_from(entries.len()).unwrap_or(u32::MAX)
}

/// Advance queued timers by `advance_ms`, firing every due timer once (and zero-delay
/// follow-ups) while re-scheduling repeating `setInterval` timers for the next tick.
pub(crate) fn drain_due_timers(
    context: &mut Context,
    advance_ms: u64,
    watchdog: Option<&WatchdogTimer>,
) -> Result<(), CoreEngineError> {
    let max_drains = with_bridge(context, |state| state.limits.max_timer_drains)
        .map_err(|e| CoreEngineError::Script(e.to_string()))?;

    let mut fired_ids = std::collections::HashSet::new();
    let mut ready: Vec<(u64, Option<u64>, JsObject)> = Vec::new();
    if let Some(store) = context.get_data::<TimerStore>() {
        let mut entries = store
            .entries
            .try_borrow_mut()
            .map_err(|_| CoreEngineError::Script("timer store re-entrancy error".to_owned()))?;
        let mut remaining = Vec::with_capacity(entries.len());
        for mut entry in entries.drain(..) {
            if entry.delay_ms <= advance_ms {
                fired_ids.insert(entry.id);
                if let Some(interval) = entry.interval_ms {
                    remaining.push(TimerEntry {
                        id: entry.id,
                        delay_ms: interval,
                        interval_ms: Some(interval),
                        callback: entry.callback.clone(),
                    });
                }
                ready.push((entry.delay_ms, Some(entry.id), entry.callback.clone()));
            } else {
                entry.delay_ms -= advance_ms;
                remaining.push(entry);
            }
        }
        *entries = remaining;
    }

    ready.sort_by_key(|(delay, id, _)| (*delay, id.unwrap_or(0)));
    let mut drains = 0usize;
    for (_, _, callback) in ready {
        if drains >= max_drains {
            return Ok(());
        }
        if let Some(wd) = watchdog {
            wd.check()?;
        }
        drains = drains.saturating_add(1);
        callback
            .call(&JsValue::undefined(), &[], context)
            .map_err(|e| CoreEngineError::Script(e.to_string()))?;
        drain_mutation_observers(context, watchdog)?;
    }

    // Drain any 0ms timeouts scheduled during this tick.
    while drains < max_drains {
        if let Some(wd) = watchdog {
            wd.check()?;
        }
        let next_zero = {
            let Some(store) = context.get_data::<TimerStore>() else {
                return Ok(());
            };
            let mut entries = store
                .entries
                .try_borrow_mut()
                .map_err(|_| CoreEngineError::Script("timer store re-entrancy error".to_owned()))?;
            let Some((idx, _)) = entries
                .iter()
                .enumerate()
                .filter(|(_, e)| e.delay_ms == 0 && !fired_ids.contains(&e.id))
                .min_by_key(|(_, e)| e.id)
            else {
                return Ok(());
            };
            let entry = entries.remove(idx);
            fired_ids.insert(entry.id);
            if let Some(interval) = entry.interval_ms {
                entries.push(TimerEntry {
                    id: entry.id,
                    delay_ms: interval,
                    interval_ms: Some(interval),
                    callback: entry.callback.clone(),
                });
            }
            entry.callback.clone()
        };
        drains = drains.saturating_add(1);
        next_zero
            .call(&JsValue::undefined(), &[], context)
            .map_err(|e| CoreEngineError::Script(e.to_string()))?;
        drain_mutation_observers(context, watchdog)?;
    }
    Ok(())
}

/// Drain pending ready timers ordered by `(delay_ms, id)` up to `max_timer_drains`.
///
/// Repeating `setInterval` timers are re-scheduled before invoking their callback so
/// calling `clearInterval(id)` inside the callback stops subsequent fires immediately.
/// When `max_delay_ms` is `Some(cap)`, only timers with `delay_ms <= cap` are drained.
pub(crate) fn drain_timers(
    context: &mut Context,
    max_delay_ms: Option<u64>,
    watchdog: Option<&WatchdogTimer>,
) -> Result<(), CoreEngineError> {
    let max_drains = with_bridge(context, |state| state.limits.max_timer_drains)
        .map_err(|e| CoreEngineError::Script(e.to_string()))?;
    for _ in 0..max_drains {
        if let Some(wd) = watchdog {
            wd.check()?;
        }
        let next_callback = {
            let Some(store) = context.get_data::<TimerStore>() else {
                return Ok(());
            };
            let mut entries = store
                .entries
                .try_borrow_mut()
                .map_err(|_| CoreEngineError::Script("timer store re-entrancy error".to_owned()))?;
            let Some((best_idx, _)) = entries
                .iter()
                .enumerate()
                .filter(|(_, entry)| max_delay_ms.is_none_or(|cap| entry.delay_ms <= cap))
                .min_by_key(|(_, entry)| (entry.delay_ms, entry.id))
            else {
                return Ok(());
            };
            let entry = entries.remove(best_idx);
            if let Some(interval) = entry.interval_ms {
                entries.push(TimerEntry {
                    id: entry.id,
                    delay_ms: entry.delay_ms.saturating_add(interval),
                    interval_ms: Some(interval),
                    callback: entry.callback.clone(),
                });
            }
            entry.callback.clone().clone()
        };
        next_callback
            .call(&JsValue::undefined(), &[], context)
            .map_err(|e| CoreEngineError::Script(e.to_string()))?;
        drain_mutation_observers(context, watchdog)?;
    }
    Ok(())
}

#[derive(Clone, Trace, Finalize, JsData)]
struct DomExceptionProto {
    proto: JsObject,
}

fn install_dom_exception(context: &mut Context, window_obj: &JsObject) -> JsResult<()> {
    let ctor: JsObject = FunctionObjectBuilder::new(
        context.realm(),
        NativeFunction::from_fn_ptr(dom_exception_ctor),
    )
    .name(js_string!("DOMException"))
    .length(2)
    .constructor(true)
    .build()
    .into();
    let proto = match ctor.get(js_string!("prototype"), context)?.as_object() {
        Some(existing) => existing,
        None => {
            let created = ObjectInitializer::new(context)
                .property(
                    js_string!("constructor"),
                    ctor.clone(),
                    Attribute::WRITABLE | Attribute::CONFIGURABLE,
                )
                .build();
            ctor.set(js_string!("prototype"), created.clone(), false, context)?;
            created
        }
    };
    let error_proto = context.intrinsics().constructors().error().prototype();
    proto.set_prototype(Some(error_proto));
    context.insert_data(DomExceptionProto { proto });
    window_obj.set(js_string!("DOMException"), ctor.clone(), false, context)?;
    context.register_global_property(js_string!("DOMException"), ctor, Attribute::all())?;
    Ok(())
}

fn dom_exception_ctor(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let max_bytes = with_bridge(context, |state| state.limits.max_string_bytes)?;
    let message = match args.first() {
        Some(val) if !val.is_undefined() => {
            let s = val.to_string(context)?.to_std_string_escaped();
            check_string_limit(&s, max_bytes, "DOMException message")?;
            s
        }
        _ => String::new(),
    };
    let name = match args.get(1) {
        Some(val) if !val.is_undefined() => {
            let s = val.to_string(context)?.to_std_string_escaped();
            check_string_limit(&s, max_bytes, "DOMException name")?;
            s
        }
        _ => "Error".to_owned(),
    };
    Ok(build_dom_exception_object(context, &message, &name).into())
}

fn build_dom_exception_object(context: &mut Context, message: &str, name: &str) -> JsObject {
    let attrs = Attribute::WRITABLE | Attribute::CONFIGURABLE;
    let obj = ObjectInitializer::new(context)
        .property(js_string!("message"), JsString::from(message), attrs)
        .property(js_string!("name"), JsString::from(name), attrs)
        .build();
    if let Some(proto_data) = context.get_data::<DomExceptionProto>() {
        obj.set_prototype(Some(proto_data.proto.clone()));
    }
    obj
}

/// Construct a `DOMException` JS error with the given `message` and `name`.
pub(crate) fn make_dom_exception_error(
    context: &mut Context,
    message: &str,
    name: &str,
) -> JsError {
    JsError::from_opaque(build_dom_exception_object(context, message, name).into())
}

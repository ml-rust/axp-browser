//! Event-loop ticking, selector clicking, module evaluation, and lifecycle helpers
//! for [`FrameJsRealm`].

use std::cell::RefCell;
use std::rc::Rc;

use ecmar::Vm;

use crate::css::{parse_selector_list_strict, selector_list_matches};
use crate::dom::SlabDom;
use crate::error::CoreEngineError;
use crate::js::backend::{JsLimits, JsRunOutcome, StoragePair, WatchdogTimer};
use crate::js::dom_bridge::{DomBridgeState, FetchCacheMap, dispatch_lifecycle_event, with_bridge};
use crate::js::ecmar_rt::rejected_promise_reason;
use crate::js::events::dispatch_event_with_key;
use crate::js::iframe::{dispatch_iframe_lifecycle_and_load, eval_child_script_in_context};
use crate::js::iframe_lifecycle::eval_child_module_in_context;
use crate::js::modules::evaluate_module_source_with_loader;
use crate::js::observer::drain_mutation_observers;
use crate::js::realm::FrameJsRealm;
use crate::js::runtime::drain_all_microtasks_watched;
use crate::js::stop_timer::{is_timeout_error, with_turn_stop};
use crate::js::web_apis::{
    dispatch_document_load_event, drain_due_timers, find_first_matching, next_timer_due_ms,
    pending_timer_count,
};
use crate::js::web_std::{drain_one_raf_wave, pending_raf_count};

/// Outcome of a single [`FrameJsRealm::tick_frame`] event-loop turn.
#[derive(Debug, Clone, Default)]
pub(crate) struct TickOutcome {
    pub(crate) outcome: JsRunOutcome,
    pub(crate) pending_timers: u32,
    pub(crate) pending_raf: u32,
    pub(crate) next_due_ms: Option<u64>,
}

impl FrameJsRealm {
    /// Advance due timers by `advance_ms`, fire one `requestAnimationFrame` wave with
    /// monotonic elapsed timestamp, and drain microtasks and mutation observers.
    pub(super) fn apply_pending_idb_seed(vm: &mut Vm, seeds: &[axp_browser_ipc::WireIdbDbSeed]) {
        let origin =
            with_bridge(vm, |s| s.active_document_origin()).unwrap_or_else(|_| "null".to_owned());
        crate::js::indexed_db::seed_idb_from_wire(vm, &origin, seeds);
    }

    pub(super) fn drain_realm_ipc_outputs(
        vm: &mut Vm,
    ) -> (
        Vec<axp_browser_ipc::WireIdbOp>,
        Vec<axp_browser_ipc::WireRealtimeCommand>,
    ) {
        let ops = crate::js::indexed_db::take_pending_idb_ops(vm);
        let cmds = crate::js::realtime::take_realtime_commands(vm)
            .into_iter()
            .filter_map(crate::js::realtime::realtime_command_to_wire)
            .take(axp_browser_ipc::MAX_REALTIME_COMMANDS_PER_TICK)
            .collect();
        (ops, cmds)
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn tick_frame(
        &mut self,
        dom: &mut SlabDom,
        advance_ms: u64,
        limits: JsLimits,
        base_url: Option<&str>,
        storage: Option<StoragePair<'_>>,
        fetch_cache: &FetchCacheMap,
    ) -> (TickOutcome, Option<CoreEngineError>) {
        self.tick_frame_with_raf(
            dom,
            advance_ms,
            true,
            limits,
            base_url,
            storage,
            fetch_cache,
        )
    }

    /// Advance due timers by `advance_ms`, optionally fire one `requestAnimationFrame` wave
    /// when `run_raf` is `true`, and drain microtasks and mutation observers.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn tick_frame_with_raf(
        &mut self,
        dom: &mut SlabDom,
        advance_ms: u64,
        run_raf: bool,
        limits: JsLimits,
        base_url: Option<&str>,
        mut storage: Option<StoragePair<'_>>,
        fetch_cache: &FetchCacheMap,
    ) -> (TickOutcome, Option<CoreEngineError>) {
        if self.realm.is_none() {
            return (TickOutcome::default(), None);
        }
        let watchdog = WatchdogTimer::new(limits);
        if let Err(err) = watchdog.check() {
            return (TickOutcome::default(), Some(err));
        }
        if let Err(err) = self.swap_in_turn(dom, limits, base_url, &mut storage, fetch_cache) {
            return (TickOutcome::default(), Some(err));
        }
        let (Some(shared), Some(realm)) = (self.bridge_state.as_ref(), self.realm.as_mut()) else {
            self.restore_dom_and_storage(dom, &mut storage);
            return (
                TickOutcome::default(),
                Some(CoreEngineError::Script(
                    "JS realm failed to initialize".to_owned(),
                )),
            );
        };
        let realtime_events = std::mem::take(&mut self.pending_realtime_events);
        let (turn_res, pending_timers, pending_raf, next_due_ms) =
            with_turn_stop(realm.vm_mut(), limits, |vm| {
                let res = (|| -> Result<(), CoreEngineError> {
                    if !realtime_events.is_empty() {
                        crate::js::realtime::deliver_realtime_events(vm, realtime_events)
                            .map_err(|e| CoreEngineError::Script(e.to_string()))?;
                    }
                    let _ = crate::js::fetch_api::resolve_pending_fetch_promises(vm)
                        .map_err(|e| CoreEngineError::Script(e.to_string()))?;
                    let _ = crate::js::xhr_pending::resolve_pending_xhr_requests(vm)
                        .map_err(|e| CoreEngineError::Script(e.to_string()))?;
                    let _ = crate::js::worker::resolve_pending_worker_fetches(vm)
                        .map_err(|e| CoreEngineError::Script(e.to_string()))?;
                    drain_all_microtasks_watched(shared, vm, Some(&watchdog))?;
                    let _ = with_bridge(vm, |state| {
                        state.advance_virtual_ms(advance_ms as f64);
                    });
                    drain_due_timers(vm, advance_ms, Some(&watchdog))?;
                    let _ = crate::js::fetch_api::resolve_pending_fetch_promises(vm)
                        .map_err(|e| CoreEngineError::Script(e.to_string()))?;
                    let _ = crate::js::xhr_pending::resolve_pending_xhr_requests(vm)
                        .map_err(|e| CoreEngineError::Script(e.to_string()))?;
                    let _ = crate::js::worker::resolve_pending_worker_fetches(vm)
                        .map_err(|e| CoreEngineError::Script(e.to_string()))?;
                    drain_all_microtasks_watched(shared, vm, Some(&watchdog))?;
                    drain_mutation_observers(vm, Some(&watchdog))?;
                    if run_raf {
                        let ts_ms = with_bridge(vm, |state| state.elapsed_ms()).unwrap_or(0.0);
                        drain_one_raf_wave(vm, ts_ms, Some(&watchdog))?;
                        drain_all_microtasks_watched(shared, vm, Some(&watchdog))?;
                        drain_mutation_observers(vm, Some(&watchdog))?;
                        drain_all_microtasks_watched(shared, vm, Some(&watchdog))?;
                    }
                    if let Some(reason) = vm.take_unhandled_rejections().into_iter().next() {
                        return Err(CoreEngineError::Script(format!(
                            "UnhandledPromiseRejection: {reason}"
                        )));
                    }
                    Ok(())
                })();
                (
                    res,
                    pending_timer_count(vm),
                    pending_raf_count(vm),
                    next_timer_due_ms(vm),
                )
            });
        match self.take_turn_outcome_no_canvas(dom, &mut storage, 0, false) {
            Ok(outcome) => (
                TickOutcome {
                    outcome,
                    pending_timers,
                    pending_raf,
                    next_due_ms,
                },
                turn_res.err(),
            ),
            Err(err) => (
                TickOutcome {
                    outcome: JsRunOutcome::default(),
                    pending_timers,
                    pending_raf,
                    next_due_ms,
                },
                Some(turn_res.err().unwrap_or(err)),
            ),
        }
    }

    /// Click the first element matching CSS `selector`, running inline `onclick="..."`
    /// and dispatching a bubbling, cancelable `"click"` event, then draining microtasks.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn click_selector(
        &mut self,
        dom: &mut SlabDom,
        selector: &str,
        limits: JsLimits,
        base_url: Option<&str>,
        mut storage: Option<StoragePair<'_>>,
        fetch_cache: &FetchCacheMap,
    ) -> (JsRunOutcome, bool, Option<CoreEngineError>) {
        let Ok(list) = parse_selector_list_strict(selector) else {
            return (
                JsRunOutcome::default(),
                false,
                Some(CoreEngineError::Script(format!(
                    "invalid CSS selector: `{selector}`"
                ))),
            );
        };
        let Some(handle) = find_first_matching(dom, |slot| {
            selector_list_matches(dom, slot.slot_index, &list)
        }) else {
            return (JsRunOutcome::default(), false, None);
        };
        let onclick_src = dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|node| node.attr("onclick"))
            .map(str::to_owned)
            .filter(|src| !src.trim().is_empty());
        let js_href_src = dom
            .get_checked(handle.slot, handle.generation)
            .and_then(|node| {
                let tag = node.tag()?;
                if !tag.eq_ignore_ascii_case("a") {
                    return None;
                }
                extract_javascript_href(node.attr("href")?)
            });

        if self.realm.is_none() {
            if onclick_src.is_none() && js_href_src.is_none() {
                return (JsRunOutcome::default(), true, None);
            }
            if let Err(err) = self.init_context(dom, limits, base_url, &mut storage, fetch_cache) {
                return (JsRunOutcome::default(), true, Some(err));
            }
        } else if let Err(err) = self.swap_in_turn(dom, limits, base_url, &mut storage, fetch_cache)
        {
            return (JsRunOutcome::default(), true, Some(err));
        }

        let watchdog = WatchdogTimer::new(limits);
        let (Some(shared), Some(realm)) = (self.bridge_state.as_ref(), self.realm.as_mut()) else {
            self.restore_dom_and_storage(dom, &mut storage);
            return (
                JsRunOutcome::default(),
                true,
                Some(CoreEngineError::Script(
                    "JS realm failed to initialize".to_owned(),
                )),
            );
        };
        let (prevented, error) = with_turn_stop(realm.vm_mut(), limits, |vm| {
            run_click_turn(
                handle,
                onclick_src.as_deref(),
                js_href_src.as_deref(),
                shared,
                vm,
                &watchdog,
            )
        });
        let outcome = match self.take_turn_outcome(dom, &mut storage, 0, prevented) {
            Ok(o) => o,
            Err(err) => {
                return (JsRunOutcome::default(), true, Some(error.unwrap_or(err)));
            }
        };
        (outcome, true, error)
    }

    /// Evaluate an ES module source graph using all registered `module_sources`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn eval_module_graph(
        &mut self,
        dom: &mut SlabDom,
        entry_url: &str,
        source: &str,
        limits: JsLimits,
        base_url: Option<&str>,
        mut storage: Option<StoragePair<'_>>,
        fetch_cache: &FetchCacheMap,
    ) -> (JsRunOutcome, Option<CoreEngineError>) {
        let watchdog = WatchdogTimer::new(limits);
        if let Err(err) = watchdog.check() {
            return (JsRunOutcome::default(), Some(err));
        }
        let init_res = if self.realm.is_none() {
            self.init_context(dom, limits, base_url, &mut storage, fetch_cache)
        } else {
            self.swap_in_turn(dom, limits, base_url, &mut storage, fetch_cache)
        };
        if let Err(err) = init_res {
            return (JsRunOutcome::default(), Some(err));
        }
        let (Some(shared), Some(realm), Some(loader)) = (
            self.bridge_state.as_ref(),
            self.realm.as_mut(),
            self.module_loader.as_ref(),
        ) else {
            self.restore_dom_and_storage(dom, &mut storage);
            return (
                JsRunOutcome::default(),
                Some(CoreEngineError::Script(
                    "JS realm failed to initialize".to_owned(),
                )),
            );
        };
        loader.register_sources_from_map(&self.module_sources);
        let res = with_turn_stop(realm.vm_mut(), limits, |vm| {
            evaluate_module_source_with_loader(
                source,
                Some(entry_url),
                Some(loader),
                shared,
                vm,
                Some(&watchdog),
            )
        });
        match self.take_turn_outcome(dom, &mut storage, usize::from(res.is_ok()), false) {
            Ok(outcome) => (outcome, res.err()),
            Err(err) => (JsRunOutcome::default(), Some(res.err().unwrap_or(err))),
        }
    }

    /// Dispatch `DOMContentLoaded` and `window` `load` (`<body onload>`) in this realm.
    pub(crate) fn dispatch_lifecycle(
        &mut self,
        dom: &mut SlabDom,
        limits: JsLimits,
        base_url: Option<&str>,
        mut storage: Option<StoragePair<'_>>,
        fetch_cache: &FetchCacheMap,
    ) -> (JsRunOutcome, Option<CoreEngineError>) {
        if self.realm.is_none() {
            return (JsRunOutcome::default(), None);
        }
        let watchdog = WatchdogTimer::new(limits);
        if let Err(err) = watchdog.check() {
            return (JsRunOutcome::default(), Some(err));
        }
        if let Err(err) = self.swap_in_turn(dom, limits, base_url, &mut storage, fetch_cache) {
            return (JsRunOutcome::default(), Some(err));
        }
        let (Some(shared), Some(realm)) = (self.bridge_state.as_ref(), self.realm.as_mut()) else {
            self.restore_dom_and_storage(dom, &mut storage);
            return (
                JsRunOutcome::default(),
                Some(CoreEngineError::Script(
                    "JS realm failed to initialize".to_owned(),
                )),
            );
        };
        let res = with_turn_stop(realm.vm_mut(), limits, |vm| {
            dispatch_lifecycle_event(vm, "DOMContentLoaded")
                .map_err(|e| CoreEngineError::Script(e.to_string()))?;
            drain_all_microtasks_watched(shared, vm, Some(&watchdog))?;
            dispatch_document_load_event(vm).map_err(|e| CoreEngineError::Script(e.to_string()))?;
            drain_all_microtasks_watched(shared, vm, Some(&watchdog))?;
            drain_mutation_observers(vm, Some(&watchdog))?;
            drain_all_microtasks_watched(shared, vm, Some(&watchdog))?;
            if let Some(reason) = vm.take_unhandled_rejections().into_iter().next() {
                return Err(CoreEngineError::Script(format!(
                    "UnhandledPromiseRejection: {reason}"
                )));
            }
            Ok(())
        });
        match self.take_turn_outcome(dom, &mut storage, 0, false) {
            Ok(outcome) => (outcome, res.err()),
            Err(err) => (JsRunOutcome::default(), Some(res.err().unwrap_or(err))),
        }
    }

    /// Execute a same-origin child `<iframe>`'s scripts in the parent realm,
    /// then dispatch child `DOMContentLoaded` + `load` and parent `iframe.onload`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn run_child_iframe(
        &mut self,
        dom: &mut SlabDom,
        iframe_slot: u32,
        generation: u32,
        classic_scripts: &[String],
        module_entries: &[(String, String)],
        limits: JsLimits,
        base_url: Option<&str>,
        mut storage: Option<StoragePair<'_>>,
        fetch_cache: &FetchCacheMap,
    ) -> (JsRunOutcome, Option<CoreEngineError>) {
        let watchdog = WatchdogTimer::new(limits);
        if let Err(err) = watchdog.check() {
            return (JsRunOutcome::default(), Some(err));
        }
        let init_res = if self.realm.is_none() {
            self.init_context(dom, limits, base_url, &mut storage, fetch_cache)
        } else {
            self.swap_in_turn(dom, limits, base_url, &mut storage, fetch_cache)
        };
        if let Err(err) = init_res {
            return (JsRunOutcome::default(), Some(err));
        }
        let (Some(shared), Some(realm)) = (self.bridge_state.as_ref(), self.realm.as_mut()) else {
            self.restore_dom_and_storage(dom, &mut storage);
            return (
                JsRunOutcome::default(),
                Some(CoreEngineError::Script(
                    "JS realm failed to initialize".to_owned(),
                )),
            );
        };
        let loader = self.module_loader.as_ref();
        if !module_entries.is_empty()
            && let Some(ldr) = loader
        {
            ldr.register_sources_from_map(&self.module_sources);
        }
        let mut scripts_executed = 0usize;
        let res = with_turn_stop(realm.vm_mut(), limits, |vm| {
            for src in classic_scripts {
                watchdog.check()?;
                eval_child_script_in_context(vm, iframe_slot, generation, src)
                    .map_err(|e| CoreEngineError::Script(e.to_string()))?;
                scripts_executed = scripts_executed.saturating_add(1);
                drain_all_microtasks_watched(shared, vm, Some(&watchdog))?;
            }
            for (entry_url, src) in module_entries {
                watchdog.check()?;
                eval_child_module_in_context(
                    vm,
                    iframe_slot,
                    generation,
                    entry_url,
                    src,
                    loader,
                    shared,
                    Some(&watchdog),
                )?;
                scripts_executed = scripts_executed.saturating_add(1);
                drain_all_microtasks_watched(shared, vm, Some(&watchdog))?;
            }
            watchdog.check()?;
            dispatch_iframe_lifecycle_and_load(vm, iframe_slot, generation)
                .map_err(|e| CoreEngineError::Script(e.to_string()))?;
            drain_all_microtasks_watched(shared, vm, Some(&watchdog))?;
            drain_mutation_observers(vm, Some(&watchdog))?;
            drain_all_microtasks_watched(shared, vm, Some(&watchdog))?;
            if let Some(reason) = vm.take_unhandled_rejections().into_iter().next() {
                return Err(CoreEngineError::Script(format!(
                    "UnhandledPromiseRejection: {reason}"
                )));
            }
            Ok(())
        });
        match self.take_turn_outcome(dom, &mut storage, scripts_executed, false) {
            Ok(outcome) => (outcome, res.err()),
            Err(err) => (JsRunOutcome::default(), Some(res.err().unwrap_or(err))),
        }
    }

    /// Deliver a cross-agent `MessageEvent` into `target_frame_id` inside this realm.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn deliver_remote_message(
        &mut self,
        dom: &mut SlabDom,
        target_frame_id: u64,
        source_frame_id: u64,
        source_origin: &str,
        target_origin: &str,
        payload: &crate::js::web_std::SerializedValue,
        port_ids: &[u64],
        port_peers: &[u64],
        limits: JsLimits,
        base_url: Option<&str>,
        mut storage: Option<StoragePair<'_>>,
        fetch_cache: &FetchCacheMap,
    ) -> (JsRunOutcome, Option<CoreEngineError>) {
        let watchdog = WatchdogTimer::new(limits);
        let init_res = if self.realm.is_none() {
            self.init_context(dom, limits, base_url, &mut storage, fetch_cache)
        } else {
            self.swap_in_turn(dom, limits, base_url, &mut storage, fetch_cache)
        };
        if let Err(err) = init_res {
            return (JsRunOutcome::default(), Some(err));
        }
        let (Some(shared), Some(realm)) = (self.bridge_state.as_ref(), self.realm.as_mut()) else {
            self.restore_dom_and_storage(dom, &mut storage);
            return (JsRunOutcome::default(), None);
        };
        let res = with_turn_stop(realm.vm_mut(), limits, |vm| {
            crate::js::backend::configure_realm_limits(vm, limits);
            crate::js::post_message::deliver_remote_message(
                vm,
                target_frame_id,
                source_frame_id,
                source_origin,
                target_origin,
                payload,
                port_ids,
                port_peers,
            )
            .map_err(|e| CoreEngineError::Script(e.to_string()))?;
            drain_all_microtasks_watched(shared, vm, Some(&watchdog))?;
            drain_mutation_observers(vm, Some(&watchdog))?;
            drain_all_microtasks_watched(shared, vm, Some(&watchdog))?;
            Ok(())
        });
        match self.take_turn_outcome(dom, &mut storage, 0, false) {
            Ok(outcome) => (outcome, res.err()),
            Err(err) => (JsRunOutcome::default(), Some(res.err().unwrap_or(err))),
        }
    }

    /// Deliver a cross-agent `MessagePort` message into the local port matching `port_id`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn deliver_port_message(
        &mut self,
        dom: &mut SlabDom,
        port_id: u64,
        payload: &crate::js::web_std::SerializedValue,
        transferred_port_ids: &[u64],
        transferred_port_peers: &[u64],
        limits: JsLimits,
        base_url: Option<&str>,
        mut storage: Option<StoragePair<'_>>,
        fetch_cache: &FetchCacheMap,
    ) -> (JsRunOutcome, Option<CoreEngineError>) {
        let watchdog = WatchdogTimer::new(limits);
        let init_res = if self.realm.is_none() {
            self.init_context(dom, limits, base_url, &mut storage, fetch_cache)
        } else {
            self.swap_in_turn(dom, limits, base_url, &mut storage, fetch_cache)
        };
        if let Err(err) = init_res {
            return (JsRunOutcome::default(), Some(err));
        }
        let (Some(shared), Some(realm)) = (self.bridge_state.as_ref(), self.realm.as_mut()) else {
            self.restore_dom_and_storage(dom, &mut storage);
            return (JsRunOutcome::default(), None);
        };
        let res = with_turn_stop(realm.vm_mut(), limits, |vm| {
            crate::js::backend::configure_realm_limits(vm, limits);
            crate::js::web_std::deliver_remote_port_message(
                vm,
                port_id,
                payload,
                transferred_port_ids,
                transferred_port_peers,
            )
            .map_err(|e| CoreEngineError::Script(e.to_string()))?;
            drain_all_microtasks_watched(shared, vm, Some(&watchdog))?;
            drain_mutation_observers(vm, Some(&watchdog))?;
            drain_all_microtasks_watched(shared, vm, Some(&watchdog))?;
            Ok(())
        });
        match self.take_turn_outcome(dom, &mut storage, 0, false) {
            Ok(outcome) => (outcome, res.err()),
            Err(err) => (JsRunOutcome::default(), Some(res.err().unwrap_or(err))),
        }
    }

    /// Fire the `load` event on the parent's `<iframe>` element at `(iframe_slot, generation)`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn fire_iframe_onload(
        &mut self,
        dom: &mut SlabDom,
        iframe_slot: u32,
        generation: u32,
        limits: JsLimits,
        base_url: Option<&str>,
        mut storage: Option<StoragePair<'_>>,
        fetch_cache: &FetchCacheMap,
    ) -> (JsRunOutcome, Option<CoreEngineError>) {
        let watchdog = WatchdogTimer::new(limits);
        let init_res = if self.realm.is_none() {
            self.init_context(dom, limits, base_url, &mut storage, fetch_cache)
        } else {
            self.swap_in_turn(dom, limits, base_url, &mut storage, fetch_cache)
        };
        if let Err(err) = init_res {
            return (JsRunOutcome::default(), Some(err));
        }
        let (Some(shared), Some(realm)) = (self.bridge_state.as_ref(), self.realm.as_mut()) else {
            self.restore_dom_and_storage(dom, &mut storage);
            return (JsRunOutcome::default(), None);
        };
        let res = with_turn_stop(realm.vm_mut(), limits, |vm| {
            crate::js::backend::configure_realm_limits(vm, limits);
            let doc_id = crate::js::dom_bridge::with_bridge(vm, |st| {
                st.frame_tree
                    .doc_id_for_parent_slot(None, iframe_slot)
                    .unwrap_or(iframe_slot)
            })
            .unwrap_or(iframe_slot);
            let el = crate::js::element::make_element_object(
                crate::js::element::ElementHandle {
                    slot: iframe_slot,
                    generation,
                    doc_id: None,
                },
                vm,
            )
            .map_err(|e| CoreEngineError::Script(e.to_string()))?;
            let ev = crate::js::ecmar_rt::alloc_object(vm)
                .map_err(|e| CoreEngineError::Script(e.to_string()))?;
            let ev_type = crate::js::ecmar_rt::js_str(vm, "load")
                .map_err(|e| CoreEngineError::Script(e.to_string()))?;
            let _ = crate::js::ecmar_rt::define_readonly_prop(vm, ev, "type", ev_type);
            let _ = crate::js::ecmar_rt::define_readonly_prop(
                vm,
                ev,
                "target",
                ecmar::JsValue::from_handle(el),
            );
            if let Some(store) = crate::js::iframe::child_window_store(vm)
                && let Some((g, cb)) = store
                    .onload_handlers
                    .get(&doc_id)
                    .or_else(|| store.onload_handlers.get(&iframe_slot))
                    .copied()
                && g == generation
                && crate::js::iframe_lifecycle::is_callable(cb)
                && let Err(js_err) = vm.call_value(
                    cb,
                    ecmar::JsValue::from_handle(el),
                    &[ecmar::JsValue::from_handle(ev)],
                )
            {
                let core_err = CoreEngineError::Script(js_err.to_string());
                if is_timeout_error(&core_err) {
                    return Err(core_err);
                }
            }
            if let Err(js_err) = crate::js::events::element_dispatch_event(
                vm,
                ecmar::JsValue::from_handle(el),
                &[ecmar::JsValue::from_handle(ev)],
            ) {
                let core_err = CoreEngineError::Script(js_err.to_string());
                if is_timeout_error(&core_err) {
                    return Err(core_err);
                }
            }
            drain_all_microtasks_watched(shared, vm, Some(&watchdog))?;
            drain_mutation_observers(vm, Some(&watchdog))?;
            drain_all_microtasks_watched(shared, vm, Some(&watchdog))?;
            Ok(())
        });
        match self.take_turn_outcome(dom, &mut storage, 0, false) {
            Ok(outcome) => (outcome, res.err()),
            Err(err) => (JsRunOutcome::default(), Some(res.err().unwrap_or(err))),
        }
    }
}

fn extract_javascript_href(href: &str) -> Option<String> {
    let trimmed = href.trim_start();
    if !trimmed
        .get(..11)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("javascript:"))
    {
        return None;
    }
    let raw_code = trimmed.get(11..)?;
    let decoded = if raw_code.contains('%') {
        percent_decode_utf8(raw_code)
    } else {
        raw_code.to_owned()
    };
    if decoded.trim().is_empty() {
        return None;
    }
    Some(decoded)
}

fn percent_decode_utf8(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0usize;
    while idx < bytes.len() {
        if bytes[idx] == b'%'
            && idx + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (
                (bytes[idx + 1] as char).to_digit(16),
                (bytes[idx + 2] as char).to_digit(16),
            )
        {
            out.push(((hi as u8) << 4) | (lo as u8));
            idx += 3;
            continue;
        }
        out.push(bytes[idx]);
        idx += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn record_turn_error(slot: &mut Option<CoreEngineError>, err: CoreEngineError) -> bool {
    let timed_out = is_timeout_error(&err);
    if slot.is_none() || timed_out {
        *slot = Some(err);
    }
    timed_out
}

fn run_click_turn(
    handle: crate::js::element::ElementHandle,
    onclick_src: Option<&str>,
    js_href_src: Option<&str>,
    shared: &Rc<RefCell<DomBridgeState>>,
    vm: &mut Vm,
    watchdog: &WatchdogTimer,
) -> (bool, Option<CoreEngineError>) {
    let mut error = onclick_src.and_then(|src| run_onclick_handler(src, shared, vm, watchdog));
    if error.as_ref().is_some_and(is_timeout_error) {
        return (false, error);
    }
    let prevented = match dispatch_event_with_key(handle, "click", true, true, None, vm) {
        Ok(p) => p,
        Err(err) => {
            if record_turn_error(&mut error, CoreEngineError::Script(err.to_string())) {
                return (false, error);
            }
            false
        }
    };
    if !prevented
        && let Some(href_src) = js_href_src
        && let Some(href_err) = run_onclick_handler(href_src, shared, vm, watchdog)
        && record_turn_error(&mut error, href_err)
    {
        return (prevented, error);
    }
    if let Err(err) = drain_all_microtasks_watched(shared, vm, Some(watchdog))
        && record_turn_error(&mut error, err)
    {
        return (prevented, error);
    }
    if let Err(err) = drain_mutation_observers(vm, Some(watchdog)) {
        let _ = record_turn_error(&mut error, err);
    }
    (prevented, error)
}

fn run_onclick_handler(
    src: &str,
    shared: &Rc<RefCell<DomBridgeState>>,
    vm: &mut Vm,
    watchdog: &WatchdogTimer,
) -> Option<CoreEngineError> {
    let mut error = None;
    let returned_val = match vm
        .eval_source(src)
        .map_err(|e| CoreEngineError::Script(e.to_string()))
    {
        Ok(val) => Some(val),
        Err(err) => {
            if is_timeout_error(&err) {
                return Some(err);
            }
            error = Some(err);
            None
        }
    };
    if let Err(err) = drain_all_microtasks_watched(shared, vm, Some(watchdog))
        && error.is_none()
    {
        error = Some(err);
    }
    if error.is_none()
        && let Some(val) = returned_val
        && let Some(reason) = rejected_promise_reason(vm, val)
    {
        error = Some(CoreEngineError::Script(reason));
    }
    error
}

//! Event-loop ticking, selector clicking, module evaluation, and lifecycle helpers
//! for [`FrameJsRealm`].

use std::collections::HashMap;

use boa_engine::builtins::promise::PromiseState;
use boa_engine::{JsError, Source};

use crate::css::{parse_selector_list_strict, selector_list_matches};
use crate::dom::SlabDom;
use crate::error::CoreEngineError;
use crate::js::backend::{JsFetchResponse, JsLimits, JsRunOutcome, StoragePair, WatchdogTimer};
use crate::js::dom_bridge::{FetchCacheKey, dispatch_lifecycle_event, with_bridge};
use crate::js::events::dispatch_event_with_key;
use crate::js::iframe::{dispatch_iframe_lifecycle_and_load, eval_child_script_in_context};
use crate::js::iframe_lifecycle::eval_child_module_in_context;
use crate::js::modules::evaluate_module_source_with_loader;
use crate::js::observer::drain_mutation_observers;
use crate::js::realm::FrameJsRealm;
use crate::js::runtime::drain_all_microtasks_watched;
use crate::js::web_apis::{
    dispatch_document_load_event, drain_due_timers, find_first_matching, pending_timer_count,
};
use crate::js::web_std::{drain_one_raf_wave, pending_raf_count};

/// Outcome of a single [`FrameJsRealm::tick_frame`] event-loop turn.
#[derive(Debug, Clone, Default)]
pub(crate) struct TickOutcome {
    pub(crate) outcome: JsRunOutcome,
    pub(crate) pending_timers: u32,
    pub(crate) pending_raf: u32,
}

impl FrameJsRealm {
    /// Advance due timers by `advance_ms`, fire one `requestAnimationFrame` wave with
    /// monotonic elapsed timestamp, and drain microtasks and mutation observers.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn tick_frame(
        &mut self,
        dom: &mut SlabDom,
        advance_ms: u64,
        limits: JsLimits,
        base_url: Option<&str>,
        mut storage: Option<StoragePair<'_>>,
        fetch_cache: &HashMap<FetchCacheKey, JsFetchResponse>,
    ) -> (TickOutcome, Option<CoreEngineError>) {
        if self.context.is_none() {
            return (TickOutcome::default(), None);
        }
        let watchdog = WatchdogTimer::new(limits);
        if let Err(err) = watchdog.check() {
            return (TickOutcome::default(), Some(err));
        }
        if let Err(err) = self.swap_in_turn(dom, limits, base_url, &mut storage, fetch_cache) {
            return (TickOutcome::default(), Some(err));
        }
        let (Some(shared), Some(context)) = (self.bridge_state.as_ref(), self.context.as_mut())
        else {
            self.restore_dom_and_storage(dom, &mut storage);
            return (
                TickOutcome::default(),
                Some(CoreEngineError::Script(
                    "JS realm context failed to initialize".to_owned(),
                )),
            );
        };
        let turn_res = (|| -> Result<(), CoreEngineError> {
            let _ = crate::js::fetch_api::resolve_pending_fetch_promises(context)
                .map_err(|e| CoreEngineError::Script(e.to_string()))?;
            drain_all_microtasks_watched(shared, context, Some(&watchdog))?;
            drain_due_timers(context, advance_ms, Some(&watchdog))?;
            let _ = crate::js::fetch_api::resolve_pending_fetch_promises(context)
                .map_err(|e| CoreEngineError::Script(e.to_string()))?;
            drain_all_microtasks_watched(shared, context, Some(&watchdog))?;
            drain_mutation_observers(context, Some(&watchdog))?;
            let ts_ms = with_bridge(context, |state| state.elapsed_ms()).unwrap_or(0.0);
            drain_one_raf_wave(context, ts_ms, Some(&watchdog))?;
            drain_all_microtasks_watched(shared, context, Some(&watchdog))?;
            drain_mutation_observers(context, Some(&watchdog))?;
            drain_all_microtasks_watched(shared, context, Some(&watchdog))?;
            Ok(())
        })();
        let pending_timers = pending_timer_count(context);
        let pending_raf = pending_raf_count(context);
        match self.take_turn_outcome_no_canvas(dom, &mut storage, 0, false) {
            Ok(outcome) => (
                TickOutcome {
                    outcome,
                    pending_timers,
                    pending_raf,
                },
                turn_res.err(),
            ),
            Err(err) => (
                TickOutcome {
                    outcome: JsRunOutcome::default(),
                    pending_timers,
                    pending_raf,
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
        fetch_cache: &HashMap<FetchCacheKey, JsFetchResponse>,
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

        if self.context.is_none() {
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
        let (Some(shared), Some(context)) = (self.bridge_state.as_ref(), self.context.as_mut())
        else {
            self.restore_dom_and_storage(dom, &mut storage);
            return (
                JsRunOutcome::default(),
                true,
                Some(CoreEngineError::Script(
                    "JS realm context failed to initialize".to_owned(),
                )),
            );
        };

        let mut error: Option<CoreEngineError> =
            onclick_src.and_then(|src| run_onclick_handler(&src, shared, context, &watchdog));
        let prevented = match dispatch_event_with_key(handle, "click", true, true, None, context) {
            Ok(p) => p,
            Err(err) => {
                if error.is_none() {
                    error = Some(CoreEngineError::Script(err.to_string()));
                }
                false
            }
        };
        if !prevented
            && let Some(href_src) = js_href_src
            && let Some(href_err) = run_onclick_handler(&href_src, shared, context, &watchdog)
            && error.is_none()
        {
            error = Some(href_err);
        }
        if let Err(err) = drain_all_microtasks_watched(shared, context, Some(&watchdog))
            && error.is_none()
        {
            error = Some(err);
        }
        if let Err(err) = drain_mutation_observers(context, Some(&watchdog))
            && error.is_none()
        {
            error = Some(err);
        }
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
        fetch_cache: &HashMap<FetchCacheKey, JsFetchResponse>,
    ) -> (JsRunOutcome, Option<CoreEngineError>) {
        let watchdog = WatchdogTimer::new(limits);
        if let Err(err) = watchdog.check() {
            return (JsRunOutcome::default(), Some(err));
        }
        let init_res = if self.context.is_none() {
            self.init_context(dom, limits, base_url, &mut storage, fetch_cache)
        } else {
            self.swap_in_turn(dom, limits, base_url, &mut storage, fetch_cache)
        };
        if let Err(err) = init_res {
            return (JsRunOutcome::default(), Some(err));
        }
        let (Some(shared), Some(context), Some(loader)) = (
            self.bridge_state.as_ref(),
            self.context.as_mut(),
            self.module_loader.as_ref(),
        ) else {
            self.restore_dom_and_storage(dom, &mut storage);
            return (
                JsRunOutcome::default(),
                Some(CoreEngineError::Script(
                    "JS realm context failed to initialize".to_owned(),
                )),
            );
        };
        loader.register_sources_from_map(&self.module_sources);
        let res = evaluate_module_source_with_loader(
            source,
            Some(entry_url),
            Some(loader),
            shared,
            context,
            Some(&watchdog),
        );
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
        fetch_cache: &HashMap<FetchCacheKey, JsFetchResponse>,
    ) -> (JsRunOutcome, Option<CoreEngineError>) {
        if self.context.is_none() {
            return (JsRunOutcome::default(), None);
        }
        let watchdog = WatchdogTimer::new(limits);
        if let Err(err) = watchdog.check() {
            return (JsRunOutcome::default(), Some(err));
        }
        if let Err(err) = self.swap_in_turn(dom, limits, base_url, &mut storage, fetch_cache) {
            return (JsRunOutcome::default(), Some(err));
        }
        let (Some(shared), Some(context)) = (self.bridge_state.as_ref(), self.context.as_mut())
        else {
            self.restore_dom_and_storage(dom, &mut storage);
            return (
                JsRunOutcome::default(),
                Some(CoreEngineError::Script(
                    "JS realm context failed to initialize".to_owned(),
                )),
            );
        };
        let res = (|| -> Result<(), CoreEngineError> {
            dispatch_lifecycle_event(context, "DOMContentLoaded")
                .map_err(|e| CoreEngineError::Script(e.to_string()))?;
            drain_all_microtasks_watched(shared, context, Some(&watchdog))?;
            dispatch_document_load_event(context)
                .map_err(|e| CoreEngineError::Script(e.to_string()))?;
            drain_all_microtasks_watched(shared, context, Some(&watchdog))?;
            drain_mutation_observers(context, Some(&watchdog))?;
            drain_all_microtasks_watched(shared, context, Some(&watchdog))?;
            Ok(())
        })();
        match self.take_turn_outcome(dom, &mut storage, 0, false) {
            Ok(outcome) => (outcome, res.err()),
            Err(err) => (JsRunOutcome::default(), Some(res.err().unwrap_or(err))),
        }
    }

    /// Execute a same-origin child `<iframe>`'s scripts in the parent context,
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
        fetch_cache: &HashMap<FetchCacheKey, JsFetchResponse>,
    ) -> (JsRunOutcome, Option<CoreEngineError>) {
        let watchdog = WatchdogTimer::new(limits);
        if let Err(err) = watchdog.check() {
            return (JsRunOutcome::default(), Some(err));
        }
        let init_res = if self.context.is_none() {
            self.init_context(dom, limits, base_url, &mut storage, fetch_cache)
        } else {
            self.swap_in_turn(dom, limits, base_url, &mut storage, fetch_cache)
        };
        if let Err(err) = init_res {
            return (JsRunOutcome::default(), Some(err));
        }
        let (Some(shared), Some(context)) = (self.bridge_state.as_ref(), self.context.as_mut())
        else {
            self.restore_dom_and_storage(dom, &mut storage);
            return (
                JsRunOutcome::default(),
                Some(CoreEngineError::Script(
                    "JS realm context failed to initialize".to_owned(),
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
        let res = (|| -> Result<(), CoreEngineError> {
            for src in classic_scripts {
                watchdog.check()?;
                eval_child_script_in_context(context, iframe_slot, generation, src)
                    .map_err(|e| CoreEngineError::Script(e.to_string()))?;
                scripts_executed = scripts_executed.saturating_add(1);
                drain_all_microtasks_watched(shared, context, Some(&watchdog))?;
            }
            for (entry_url, src) in module_entries {
                watchdog.check()?;
                eval_child_module_in_context(
                    context,
                    iframe_slot,
                    generation,
                    entry_url,
                    src,
                    loader,
                    shared,
                    Some(&watchdog),
                )?;
                scripts_executed = scripts_executed.saturating_add(1);
                drain_all_microtasks_watched(shared, context, Some(&watchdog))?;
            }
            watchdog.check()?;
            dispatch_iframe_lifecycle_and_load(context, iframe_slot, generation)
                .map_err(|e| CoreEngineError::Script(e.to_string()))?;
            drain_all_microtasks_watched(shared, context, Some(&watchdog))?;
            drain_mutation_observers(context, Some(&watchdog))?;
            drain_all_microtasks_watched(shared, context, Some(&watchdog))?;
            Ok(())
        })();
        match self.take_turn_outcome(dom, &mut storage, scripts_executed, false) {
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

fn run_onclick_handler(
    src: &str,
    shared: &std::rc::Rc<std::cell::RefCell<crate::js::dom_bridge::DomBridgeState>>,
    context: &mut boa_engine::Context,
    watchdog: &WatchdogTimer,
) -> Option<CoreEngineError> {
    let mut error = None;
    let returned_promise = match context
        .eval(Source::from_bytes(src))
        .map_err(|e| CoreEngineError::Script(e.to_string()))
    {
        Ok(val) => val.as_promise(),
        Err(err) => {
            error = Some(err);
            None
        }
    };
    if let Err(err) = drain_all_microtasks_watched(shared, context, Some(watchdog))
        && error.is_none()
    {
        error = Some(err);
    }
    if error.is_none()
        && let Some(promise) = returned_promise
        && let PromiseState::Rejected(reason) = promise.state()
    {
        error = Some(CoreEngineError::Script(
            JsError::from_opaque(reason).to_string(),
        ));
    }
    error
}

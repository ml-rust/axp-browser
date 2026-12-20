//! Lazy persistent JavaScript realm scoped to a single frame `document_epoch`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;

use boa_engine::{Context, Source};

use crate::dom::SlabDom;
use crate::error::CoreEngineError;
use crate::js::backend::{
    FarblingSeed, JsFetchResponse, JsLimits, JsRunOutcome, RafMode, StoragePair, WatchdogTimer,
    configure_context_limits,
};
use crate::js::dom_bridge::{
    DomBridgeState, FetchCacheKey, dispatch_lifecycle_event, install_dom_globals,
};
use crate::js::element::ElementHandle;
use crate::js::events::dispatch_event_with_key;
use crate::js::iframe::ChildFrameDoc;
use crate::js::modules::{ImportMapModuleLoader, ModuleFetchResponse};
use crate::js::observer::drain_mutation_observers;
use crate::js::runtime::{
    collect_script_items, drain_all_microtasks_watched, execute_script_items,
};
use crate::js::web_apis::{dispatch_document_load_event, drain_timers};
use crate::js::web_std::{drain_animation_frames_with_mode, snapshot_canvas_frames};

/// Lazy persistent JavaScript realm bound to a single frame `document_epoch`.
///
/// No [`boa_engine::Context`] is allocated until the first script actually runs.
/// Across turns on the same `document_epoch`, globals persist while [`SlabDom`] and
/// storage maps are swapped in for the turn and always restored before returning.
pub struct FrameJsRealm {
    document_epoch: u64,
    pub(super) context: Option<Context>,
    pub(super) bridge_state: Option<Rc<RefCell<DomBridgeState>>>,
    pub(super) module_loader: Option<Rc<ImportMapModuleLoader>>,
    pub(super) module_sources: HashMap<String, ModuleFetchResponse>,
    pub(super) pending_child_frames: Option<HashMap<u32, ChildFrameDoc>>,
    raf_mode: RafMode,
    /// Deterministic `(profile_id, eTLD+1)` noise seed ready for canvas/audio/font farbling consumers.
    farbling_seed: Option<FarblingSeed>,
}

impl fmt::Debug for FrameJsRealm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FrameJsRealm")
            .field("document_epoch", &self.document_epoch)
            .field("initialized", &self.context.is_some())
            .field("raf_mode", &self.raf_mode)
            .field("farbling_seed", &self.farbling_seed)
            .finish()
    }
}

impl FrameJsRealm {
    /// Create a new uninitialized realm for `document_epoch` with zero JS heap allocation.
    #[must_use]
    pub fn new(document_epoch: u64) -> Self {
        Self {
            document_epoch,
            context: None,
            bridge_state: None,
            module_loader: None,
            module_sources: HashMap::new(),
            pending_child_frames: None,
            raf_mode: RafMode::default(),
            farbling_seed: None,
        }
    }

    /// Replace the pre-fetched external ES module sources available to this realm.
    pub fn set_module_sources(&mut self, sources: HashMap<String, ModuleFetchResponse>) {
        self.module_sources = sources;
    }

    /// Return whether a [`boa_engine::Context`] has been allocated for this epoch.
    #[must_use]
    pub fn is_initialized(&self) -> bool {
        self.context.is_some()
    }

    /// Return the `document_epoch` currently associated with this realm.
    #[must_use]
    pub fn document_epoch(&self) -> u64 {
        self.document_epoch
    }

    /// Configure the `requestAnimationFrame` draining mode for subsequent turns.
    pub fn set_raf_mode(&mut self, mode: RafMode) {
        self.raf_mode = mode;
    }

    /// Return the active `requestAnimationFrame` draining mode.
    #[must_use]
    pub fn raf_mode(&self) -> RafMode {
        self.raf_mode
    }

    /// Attach a deterministic farbling seed for this realm.
    pub fn set_farbling_seed(&mut self, seed: FarblingSeed) {
        self.farbling_seed = Some(seed);
    }

    /// Return the configured farbling seed, if any.
    #[must_use]
    pub fn farbling_seed(&self) -> Option<FarblingSeed> {
        self.farbling_seed
    }

    /// Drop any live JS context and bridge state and bind this realm to `new_epoch`.
    pub fn reset_for_epoch(&mut self, new_epoch: u64) {
        self.context = None;
        self.bridge_state = None;
        self.module_loader = None;
        self.module_sources.clear();
        self.pending_child_frames = None;
        self.document_epoch = new_epoch;
    }

    /// Execute all inline and pre-fetched module scripts inside `dom` and keep the realm alive.
    #[allow(clippy::too_many_arguments)]
    pub fn eval_document_scripts(
        &mut self,
        dom: &mut SlabDom,
        limits: JsLimits,
        base_url: Option<&str>,
        max_timer_delay_ms: Option<u64>,
        storage: Option<StoragePair<'_>>,
        fetch_cache: &HashMap<FetchCacheKey, JsFetchResponse>,
    ) -> Result<JsRunOutcome, CoreEngineError> {
        let (outcome, err) = self.eval_document_scripts_partial(
            dom,
            limits,
            base_url,
            max_timer_delay_ms,
            storage,
            fetch_cache,
        );
        match err {
            Some(error) => Err(error),
            None => Ok(outcome),
        }
    }

    /// Execute document scripts in this persistent realm, returning partial side effects on error.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn eval_document_scripts_partial(
        &mut self,
        dom: &mut SlabDom,
        limits: JsLimits,
        base_url: Option<&str>,
        max_timer_delay_ms: Option<u64>,
        mut storage: Option<StoragePair<'_>>,
        fetch_cache: &HashMap<FetchCacheKey, JsFetchResponse>,
    ) -> (JsRunOutcome, Option<CoreEngineError>) {
        let items = collect_script_items(dom);
        if items.is_empty() {
            return (JsRunOutcome::default(), None);
        }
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

        let effective_raf_mode =
            if limits.raf_mode == RafMode::Faithful && self.raf_mode == RafMode::Efficient {
                RafMode::Faithful
            } else {
                self.raf_mode
            };
        let mut scripts_executed = 0usize;
        let turn_res = execute_script_items(
            &items,
            loader,
            base_url,
            shared,
            context,
            &watchdog,
            &mut scripts_executed,
        )
        .and_then(|()| {
            watchdog.check()?;
            dispatch_lifecycle_event(context, "DOMContentLoaded")
                .map_err(|js_err| CoreEngineError::Script(js_err.to_string()))?;
            drain_all_microtasks_watched(shared, context, Some(&watchdog))?;
            watchdog.check()?;
            dispatch_document_load_event(context)
                .map_err(|js_err| CoreEngineError::Script(js_err.to_string()))?;
            drain_queues(
                shared,
                context,
                effective_raf_mode,
                max_timer_delay_ms,
                &watchdog,
            )
        });

        match self.take_turn_outcome(dom, &mut storage, scripts_executed, false) {
            Ok(outcome) => (outcome, turn_res.err()),
            Err(err) => (JsRunOutcome::default(), Some(turn_res.err().unwrap_or(err))),
        }
    }

    /// Dispatch `<body onload="...">` (if present) and `window` `load` listeners in this realm.
    pub fn dispatch_load_event(
        &mut self,
        dom: &mut SlabDom,
        limits: JsLimits,
        base_url: Option<&str>,
        mut storage: Option<StoragePair<'_>>,
        fetch_cache: &HashMap<FetchCacheKey, JsFetchResponse>,
    ) -> Result<JsRunOutcome, CoreEngineError> {
        if self.context.is_none() {
            return Ok(JsRunOutcome::default());
        }
        let watchdog = WatchdogTimer::new(limits);
        watchdog.check()?;
        self.swap_in_turn(dom, limits, base_url, &mut storage, fetch_cache)?;

        let (Some(shared), Some(context)) = (self.bridge_state.as_ref(), self.context.as_mut())
        else {
            self.restore_dom_and_storage(dom, &mut storage);
            return Err(CoreEngineError::Script(
                "JS realm context failed to initialize".to_owned(),
            ));
        };

        let effective_raf_mode =
            if limits.raf_mode == RafMode::Faithful && self.raf_mode == RafMode::Efficient {
                RafMode::Faithful
            } else {
                self.raf_mode
            };
        let turn_res = dispatch_document_load_event(context)
            .map_err(|js_err| CoreEngineError::Script(js_err.to_string()))
            .and_then(|()| drain_queues(shared, context, effective_raf_mode, None, &watchdog));
        let outcome = self.take_turn_outcome(dom, &mut storage, 0, false)?;
        turn_res?;
        Ok(outcome)
    }

    /// Dispatch a DOM event on `(target_slot, target_gen)` inside this persistent realm.
    #[allow(clippy::too_many_arguments)]
    pub fn dispatch_dom_event(
        &mut self,
        dom: &mut SlabDom,
        target_slot: u32,
        target_gen: u32,
        event_type: &str,
        bubbles: bool,
        cancelable: bool,
        key: Option<&str>,
        limits: JsLimits,
        base_url: Option<&str>,
        mut storage: Option<StoragePair<'_>>,
        fetch_cache: &HashMap<FetchCacheKey, JsFetchResponse>,
    ) -> Result<JsRunOutcome, CoreEngineError> {
        if self.context.is_none() {
            return Ok(JsRunOutcome::default());
        }
        let watchdog = WatchdogTimer::new(limits);
        watchdog.check()?;

        self.swap_in_turn(dom, limits, base_url, &mut storage, fetch_cache)?;

        let (Some(shared), Some(context)) = (self.bridge_state.as_ref(), self.context.as_mut())
        else {
            self.restore_dom_and_storage(dom, &mut storage);
            return Err(CoreEngineError::Script(
                "JS realm context failed to initialize".to_owned(),
            ));
        };

        let handle = ElementHandle {
            slot: target_slot,
            generation: target_gen,
            doc_id: None,
        };
        let effective_raf_mode =
            if limits.raf_mode == RafMode::Faithful && self.raf_mode == RafMode::Efficient {
                RafMode::Faithful
            } else {
                self.raf_mode
            };
        let turn_res =
            dispatch_event_with_key(handle, event_type, bubbles, cancelable, key, context)
                .map_err(|js_err| CoreEngineError::Script(js_err.to_string()))
                .and_then(|prevented| {
                    drain_queues(shared, context, effective_raf_mode, None, &watchdog)?;
                    Ok(prevented)
                });

        let default_prevented = turn_res.as_ref().copied().unwrap_or(false);
        let outcome = self.take_turn_outcome(dom, &mut storage, 0, default_prevented)?;
        turn_res?;
        Ok(outcome)
    }

    /// Evaluate `script` against `dom` inside this persistent realm.
    ///
    /// Restores `dom` and `storage` to the caller on every return path, including JS
    /// exceptions and watchdog timeouts.
    pub fn eval_script(
        &mut self,
        dom: &mut SlabDom,
        script: &str,
        limits: JsLimits,
        base_url: Option<&str>,
        storage: Option<StoragePair<'_>>,
        fetch_cache: &HashMap<FetchCacheKey, JsFetchResponse>,
    ) -> Result<JsRunOutcome, CoreEngineError> {
        let (outcome, result) =
            self.eval_script_with_value(dom, script, limits, base_url, storage, fetch_cache);
        result?;
        Ok(outcome)
    }

    /// Evaluate `script` against `dom` inside this persistent realm, returning partial
    /// turn side effects alongside the stringified completion value or script error.
    pub(crate) fn eval_script_with_value(
        &mut self,
        dom: &mut SlabDom,
        script: &str,
        limits: JsLimits,
        base_url: Option<&str>,
        mut storage: Option<StoragePair<'_>>,
        fetch_cache: &HashMap<FetchCacheKey, JsFetchResponse>,
    ) -> (JsRunOutcome, Result<String, CoreEngineError>) {
        let watchdog = WatchdogTimer::new(limits);
        if let Err(err) = watchdog.check() {
            return (JsRunOutcome::default(), Err(err));
        }

        let init_res = if self.context.is_none() {
            self.init_context(dom, limits, base_url, &mut storage, fetch_cache)
        } else {
            self.swap_in_turn(dom, limits, base_url, &mut storage, fetch_cache)
        };
        if let Err(err) = init_res {
            return (JsRunOutcome::default(), Err(err));
        }

        let (Some(shared), Some(context)) = (self.bridge_state.as_ref(), self.context.as_mut())
        else {
            self.restore_dom_and_storage(dom, &mut storage);
            return (
                JsRunOutcome::default(),
                Err(CoreEngineError::Script(
                    "JS realm context failed to initialize".to_owned(),
                )),
            );
        };

        let effective_raf_mode =
            if limits.raf_mode == RafMode::Faithful && self.raf_mode == RafMode::Efficient {
                RafMode::Faithful
            } else {
                self.raf_mode
            };
        let turn_res =
            run_turn_with_watchdog(shared, context, script, effective_raf_mode, &watchdog);
        let outcome =
            match self.take_turn_outcome(dom, &mut storage, usize::from(turn_res.is_ok()), false) {
                Ok(outcome) => outcome,
                Err(err) => {
                    let final_err = match turn_res {
                        Ok(_) => err,
                        Err(turn_err) => turn_err,
                    };
                    return (JsRunOutcome::default(), Err(final_err));
                }
            };
        (outcome, turn_res)
    }

    pub(super) fn init_context(
        &mut self,
        dom: &mut SlabDom,
        limits: JsLimits,
        base_url: Option<&str>,
        storage: &mut Option<StoragePair<'_>>,
        fetch_cache: &HashMap<FetchCacheKey, JsFetchResponse>,
    ) -> Result<(), CoreEngineError> {
        let owned_dom = std::mem::take(dom);
        let (owned_local, owned_session) = take_storage_pair(storage);
        let mut bridge = DomBridgeState::new(
            owned_dom,
            limits,
            base_url.map(str::to_owned),
            fetch_cache.clone(),
            owned_local,
            owned_session,
        );
        if let Some(cf) = self.pending_child_frames.take() {
            bridge.child_frames = cf;
        }
        let shared = Rc::new(RefCell::new(bridge));
        let loader = ImportMapModuleLoader::new(base_url.map(str::to_owned));
        for (url, resp) in &self.module_sources {
            loader.register_source_with_cors(
                url.clone(),
                resp.source.clone(),
                resp.allow_origin.clone(),
            );
        }
        let loader = Rc::new(loader);
        let mut context = match Context::builder().module_loader(Rc::clone(&loader)).build() {
            Ok(ctx) => ctx,
            Err(js_err) => {
                restore_from_bridge(&shared, dom, storage);
                return Err(CoreEngineError::Script(js_err.to_string()));
            }
        };
        configure_context_limits(&mut context, limits);
        if let Err(js_err) = install_dom_globals(&mut context, Rc::clone(&shared)) {
            drop(context);
            restore_from_bridge(&shared, dom, storage);
            return Err(CoreEngineError::Script(js_err.to_string()));
        }
        self.context = Some(context);
        self.bridge_state = Some(shared);
        self.module_loader = Some(loader);
        Ok(())
    }

    pub(super) fn swap_in_turn(
        &mut self,
        dom: &mut SlabDom,
        limits: JsLimits,
        base_url: Option<&str>,
        storage: &mut Option<StoragePair<'_>>,
        fetch_cache: &HashMap<FetchCacheKey, JsFetchResponse>,
    ) -> Result<(), CoreEngineError> {
        let Some(shared) = self.bridge_state.as_ref() else {
            return Err(CoreEngineError::Script(
                "JS realm bridge state missing".to_owned(),
            ));
        };
        let mut guard = shared.try_borrow_mut().map_err(|_| {
            CoreEngineError::Script("DOM bridge remained borrowed before turn".to_owned())
        })?;
        guard.dom = std::mem::take(dom);
        guard.limits = limits;
        guard.base_url = base_url.map(str::to_owned);
        guard.fetch_cache = fetch_cache.clone();
        guard.dom_mutated = false;
        guard.console_logs.clear();
        guard.scroll_to = None;
        guard.last_url = None;
        guard.history_entries.clear();
        guard.submitted_forms.clear();
        guard.pending_fetches.clear();
        if let Some((local, session)) = storage.as_mut() {
            guard.local_storage = std::mem::take(*local);
            guard.session_storage = std::mem::take(*session);
        }
        if let Some(cf) = self.pending_child_frames.take() {
            guard.child_frames = cf;
        }
        guard.active_doc = None;
        drop(guard);

        if let Some(loader) = self.module_loader.as_ref() {
            loader.register_sources_from_map(&self.module_sources);
        }
        if let Some(context) = self.context.as_mut() {
            configure_context_limits(context, limits);
        }
        Ok(())
    }

    pub(super) fn restore_dom_and_storage(
        &self,
        dom: &mut SlabDom,
        storage: &mut Option<StoragePair<'_>>,
    ) {
        if let Some(shared) = self.bridge_state.as_ref() {
            restore_from_bridge(shared, dom, storage);
        }
    }

    pub(super) fn take_turn_outcome(
        &mut self,
        dom: &mut SlabDom,
        storage: &mut Option<StoragePair<'_>>,
        scripts_executed: usize,
        default_prevented: bool,
    ) -> Result<JsRunOutcome, CoreEngineError> {
        self.take_turn_outcome_inner(dom, storage, scripts_executed, default_prevented, true)
    }

    pub(super) fn take_turn_outcome_no_canvas(
        &mut self,
        dom: &mut SlabDom,
        storage: &mut Option<StoragePair<'_>>,
        scripts_executed: usize,
        default_prevented: bool,
    ) -> Result<JsRunOutcome, CoreEngineError> {
        self.take_turn_outcome_inner(dom, storage, scripts_executed, default_prevented, false)
    }

    fn take_turn_outcome_inner(
        &mut self,
        dom: &mut SlabDom,
        storage: &mut Option<StoragePair<'_>>,
        scripts_executed: usize,
        default_prevented: bool,
        snapshot_canvas: bool,
    ) -> Result<JsRunOutcome, CoreEngineError> {
        let canvas_frames = if snapshot_canvas {
            self.context
                .as_mut()
                .map(snapshot_canvas_frames)
                .unwrap_or_default()
        } else {
            HashMap::new()
        };
        let Some(shared) = self.bridge_state.as_ref() else {
            return Err(CoreEngineError::Script(
                "JS realm bridge state missing after turn".to_owned(),
            ));
        };
        let mut guard = shared.try_borrow_mut().map_err(|_| {
            CoreEngineError::Script("DOM bridge remained borrowed after turn".to_owned())
        })?;
        *dom = std::mem::take(&mut guard.dom);
        self.pending_child_frames = Some(std::mem::take(&mut guard.child_frames));
        guard.active_doc = None;
        if let Some((local, session)) = storage.as_mut() {
            **local = std::mem::take(&mut guard.local_storage);
            **session = std::mem::take(&mut guard.session_storage);
        }
        Ok(JsRunOutcome {
            scripts_executed,
            dom_mutated: guard.dom_mutated,
            console_logs: std::mem::take(&mut guard.console_logs),
            scroll_to: guard.scroll_to.take(),
            last_url: guard.last_url.take(),
            history_entries: std::mem::take(&mut guard.history_entries),
            submitted_forms: std::mem::take(&mut guard.submitted_forms),
            pending_fetches: std::mem::take(&mut guard.pending_fetches),
            default_prevented,
            canvas_frames,
        })
    }
}

fn take_storage_pair(
    storage: &mut Option<StoragePair<'_>>,
) -> (HashMap<String, String>, HashMap<String, String>) {
    match storage.as_mut() {
        Some((local, session)) => (std::mem::take(*local), std::mem::take(*session)),
        None => (HashMap::new(), HashMap::new()),
    }
}

fn restore_from_bridge(
    shared: &Rc<RefCell<DomBridgeState>>,
    dom: &mut SlabDom,
    storage: &mut Option<StoragePair<'_>>,
) {
    if let Ok(mut guard) = shared.try_borrow_mut() {
        *dom = std::mem::take(&mut guard.dom);
        guard.active_doc = None;
        if let Some((local, session)) = storage.as_mut() {
            **local = std::mem::take(&mut guard.local_storage);
            **session = std::mem::take(&mut guard.session_storage);
        }
    }
}

fn drain_queues(
    state: &Rc<RefCell<DomBridgeState>>,
    context: &mut Context,
    raf_mode: RafMode,
    max_timer_delay_ms: Option<u64>,
    watchdog: &WatchdogTimer,
) -> Result<(), CoreEngineError> {
    drain_all_microtasks_watched(state, context, Some(watchdog))?;
    watchdog.check()?;
    drain_mutation_observers(context, Some(watchdog))?;
    drain_all_microtasks_watched(state, context, Some(watchdog))?;
    watchdog.check()?;
    drain_animation_frames_with_mode(context, raf_mode, Some(watchdog))?;
    drain_all_microtasks_watched(state, context, Some(watchdog))?;
    watchdog.check()?;
    drain_timers(context, max_timer_delay_ms, Some(watchdog))?;
    drain_all_microtasks_watched(state, context, Some(watchdog))?;
    watchdog.check()?;
    drain_mutation_observers(context, Some(watchdog))?;
    drain_all_microtasks_watched(state, context, Some(watchdog))?;
    Ok(())
}

fn run_turn_with_watchdog(
    state: &Rc<RefCell<DomBridgeState>>,
    context: &mut Context,
    script: &str,
    raf_mode: RafMode,
    watchdog: &WatchdogTimer,
) -> Result<String, CoreEngineError> {
    watchdog.check()?;
    let value = context
        .eval(Source::from_bytes(script))
        .map_err(|e| CoreEngineError::Script(e.to_string()))?;
    let rendered = value
        .to_string(context)
        .map(|s| s.to_std_string_escaped())
        .unwrap_or_else(|_| format!("{value:?}"));
    drain_queues(state, context, raf_mode, None, watchdog)?;
    Ok(rendered)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::parse_html_chunked;

    fn text_by_id(dom: &SlabDom, id: &str) -> String {
        let slot = dom
            .iter_slots()
            .find(|s| s.attr("id") == Some(id))
            .expect("element with id");
        dom.text_content(slot.slot_index)
    }

    #[test]
    fn realm_is_lazy_until_first_script_runs() {
        let realm = FrameJsRealm::new(1);
        assert!(!realm.is_initialized());
        assert_eq!(realm.document_epoch(), 1);
        assert_eq!(realm.raf_mode(), RafMode::Efficient);
        assert_eq!(realm.farbling_seed(), None);
    }

    #[test]
    fn realm_persists_globals_within_epoch_and_drops_on_reset() {
        let mut dom = parse_html_chunked(r#"<html><body><div id="out">0</div></body></html>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = HashMap::new();

        realm
            .eval_script(
                &mut dom,
                "globalThis.counter = 1; document.getElementById('out').textContent = String(counter);",
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("turn 1");
        assert!(realm.is_initialized());
        assert_eq!(text_by_id(&dom, "out"), "1");

        realm
            .eval_script(
                &mut dom,
                "globalThis.counter += 41; document.getElementById('out').textContent = String(counter);",
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("turn 2");
        assert_eq!(text_by_id(&dom, "out"), "42");

        realm.reset_for_epoch(2);
        assert!(!realm.is_initialized());
        assert_eq!(realm.document_epoch(), 2);

        realm
            .eval_script(
                &mut dom,
                "document.getElementById('out').textContent = typeof globalThis.counter;",
                JsLimits::default(),
                Some("https://example.test/"),
                None,
                &cache,
            )
            .expect("turn 3");
        assert_eq!(text_by_id(&dom, "out"), "undefined");
    }

    #[test]
    fn realm_restores_dom_on_throw_and_watchdog_timeout() {
        let mut dom = parse_html_chunked(r#"<html><body><div id="keep">safe</div></body></html>"#);
        let mut realm = FrameJsRealm::new(1);
        let cache = HashMap::new();

        let err = realm.eval_script(
            &mut dom,
            "throw new Error('boom');",
            JsLimits::default(),
            None,
            None,
            &cache,
        );
        assert!(err.is_err());
        assert_eq!(text_by_id(&dom, "keep"), "safe");

        let timeout_limits = JsLimits {
            hard_turn_ceiling_ms: 0,
            ..JsLimits::default()
        };
        let timeout_err = realm.eval_script(
            &mut dom,
            "document.getElementById('keep').textContent = 'changed';",
            timeout_limits,
            None,
            None,
            &cache,
        );
        assert!(matches!(
            timeout_err,
            Err(CoreEngineError::Script(ref msg)) if msg == "RangeError: script watchdog timeout"
        ));
        assert_eq!(text_by_id(&dom, "keep"), "safe");
    }

    #[test]
    fn raf_mode_suspended_skips_callbacks_while_efficient_and_faithful_run() {
        let cache = HashMap::new();

        let mut dom_suspended =
            parse_html_chunked(r#"<html><body><div id="out">none</div></body></html>"#);
        let mut suspended = FrameJsRealm::new(1);
        suspended.set_raf_mode(RafMode::Suspended);
        suspended
            .eval_script(
                &mut dom_suspended,
                "requestAnimationFrame(function() { document.getElementById('out').textContent = 'ran'; });",
                JsLimits::default(),
                None,
                None,
                &cache,
            )
            .expect("suspended turn");
        assert_eq!(text_by_id(&dom_suspended, "out"), "none");

        let mut dom_efficient =
            parse_html_chunked(r#"<html><body><div id="out">0</div></body></html>"#);
        let mut efficient = FrameJsRealm::new(1);
        efficient.set_raf_mode(RafMode::Efficient);
        efficient
            .eval_script(
                &mut dom_efficient,
                "var n = 0; requestAnimationFrame(function() { n += 1; requestAnimationFrame(function() { n += 1; }); document.getElementById('out').textContent = String(n); });",
                JsLimits::default(),
                None,
                None,
                &cache,
            )
            .expect("efficient turn");
        assert_eq!(text_by_id(&dom_efficient, "out"), "1");

        let mut dom_faithful =
            parse_html_chunked(r#"<html><body><div id="out">0</div></body></html>"#);
        let mut faithful = FrameJsRealm::new(1);
        faithful.set_raf_mode(RafMode::Faithful);
        faithful
            .eval_script(
                &mut dom_faithful,
                "var n = 0; requestAnimationFrame(function() { n += 1; requestAnimationFrame(function() { n += 1; document.getElementById('out').textContent = String(n); }); });",
                JsLimits::default(),
                None,
                None,
                &cache,
            )
            .expect("faithful turn");
        assert_eq!(text_by_id(&dom_faithful, "out"), "2");
    }
}

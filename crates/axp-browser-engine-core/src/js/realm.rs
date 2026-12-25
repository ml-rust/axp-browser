//! Lazy persistent JavaScript realm scoped to a single frame `document_epoch`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;
use std::sync::Arc;

use ecmar::{Realm, Vm};

use crate::dom::SlabDom;
use crate::engine::EngineFrameTree;
use crate::error::CoreEngineError;
use crate::js::backend::{
    FarblingSeed, JsLimits, JsRunOutcome, RafMode, StoragePair, WatchdogDeadline, WatchdogTimer,
    configure_realm_limits,
};
use crate::js::dom_bridge::{
    DomBridgeState, FetchCacheMap, dispatch_lifecycle_event, install_dom_globals,
};
use crate::js::ecmar_rt::make_vm_config;
use crate::js::element::ElementHandle;
use crate::js::events::dispatch_event_with_key;
use crate::js::iframe::ChildFrameDoc;
use crate::js::modules::{ImportMap, ImportMapModuleLoader, ModuleFetchResponse, ScriptItem};
use crate::js::observer::drain_mutation_observers;
use crate::js::runtime::{
    collect_script_items, drain_all_microtasks_watched, execute_script_items,
};
use crate::js::web_apis::{dispatch_document_load_event, drain_timers, has_body_onload_attr};
use crate::js::web_std::{drain_animation_frames_with_mode, snapshot_canvas_frames};

/// Lazy persistent JavaScript realm bound to a single frame `document_epoch`.
///
/// No [`ecmar::Realm`] is allocated until the first script actually runs.
/// Across turns on the same `document_epoch`, globals persist while [`SlabDom`] and
/// storage maps are swapped in for the turn and always restored before returning.
pub struct FrameJsRealm {
    document_epoch: u64,
    pub(super) realm: Option<Realm>,
    pub(super) bridge_state: Option<Rc<RefCell<DomBridgeState>>>,
    pub(super) module_loader: Option<Rc<ImportMapModuleLoader>>,
    pub(super) module_sources: Arc<HashMap<String, ModuleFetchResponse>>,
    pub(super) import_map: Arc<ImportMap>,
    pub(super) pending_child_frames: Option<HashMap<u32, ChildFrameDoc>>,
    pub(super) pending_frame_tree: Option<EngineFrameTree>,
    raf_mode: RafMode,
    /// Deterministic `(profile_id, eTLD+1)` noise seed ready for canvas/audio/font farbling consumers.
    farbling_seed: Option<FarblingSeed>,
    /// Committed document URL at realm creation, used to enforce same-origin updates.
    origin_url: Option<String>,
    /// URL updated by same-document `history.pushState` / `replaceState` / hash changes within this epoch.
    pushed_url: Option<String>,
    /// Deferred IndexedDB seed snapshot applied before the first script runs in this epoch.
    pub(super) pending_idb_seed: Option<Vec<axp_browser_ipc::WireIdbDbSeed>>,
    /// Inbound WebSocket/realtime events queued to deliver on the next `tick_frame_with_raf`.
    pub(super) pending_realtime_events: Vec<crate::js::realtime::RealtimeEvent>,
    /// Shared deadline polled by `ecmar`'s VM watchdog callback during active turns.
    watchdog_deadline: WatchdogDeadline,
}

impl fmt::Debug for FrameJsRealm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FrameJsRealm")
            .field("document_epoch", &self.document_epoch)
            .field("initialized", &self.realm.is_some())
            .field("raf_mode", &self.raf_mode)
            .field("farbling_seed", &self.farbling_seed)
            .finish()
    }
}

#[cfg(debug_assertions)]
impl Drop for FrameJsRealm {
    fn drop(&mut self) {
        if let Some(realm) = self.realm.as_mut() {
            crate::js::iframe_leak_check::check_removed_iframe_leaks(realm);
        }
    }
}

impl FrameJsRealm {
    /// Create a new uninitialized realm for `document_epoch` with zero JS heap allocation.
    #[must_use]
    pub fn new(document_epoch: u64) -> Self {
        Self {
            document_epoch,
            realm: None,
            bridge_state: None,
            module_loader: None,
            module_sources: Arc::new(HashMap::new()),
            import_map: Arc::new(ImportMap::new()),
            pending_child_frames: None,
            pending_frame_tree: None,
            raf_mode: RafMode::default(),
            farbling_seed: None,
            origin_url: None,
            pushed_url: None,
            pending_idb_seed: None,
            pending_realtime_events: Vec::new(),
            watchdog_deadline: WatchdogDeadline::new(),
        }
    }

    /// Replace the pre-fetched external ES module sources available to this realm.
    pub fn set_module_sources(&mut self, sources: Arc<HashMap<String, ModuleFetchResponse>>) {
        self.module_sources = sources;
    }

    /// Replace the document [`ImportMap`] available to this realm's module loader.
    pub fn set_import_map(&mut self, import_map: Arc<ImportMap>) {
        self.import_map = import_map;
    }

    /// Return whether an [`ecmar::Realm`] has been allocated for this epoch.
    #[must_use]
    pub fn is_initialized(&self) -> bool {
        self.realm.is_some()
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

    /// Drop any live JS realm and bridge state and bind this realm to `new_epoch`.
    pub fn reset_for_epoch(&mut self, new_epoch: u64) {
        self.realm = None;
        self.bridge_state = None;
        self.module_loader = None;
        self.module_sources = Arc::new(HashMap::new());
        self.import_map = Arc::new(ImportMap::new());
        self.pending_child_frames = None;
        self.pending_frame_tree = None;
        self.origin_url = None;
        self.pushed_url = None;
        self.watchdog_deadline.disarm();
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
        fetch_cache: &FetchCacheMap,
    ) -> Result<JsRunOutcome, CoreEngineError> {
        let (outcome, err) = self.eval_document_scripts_partial(
            dom,
            limits,
            base_url,
            max_timer_delay_ms,
            false,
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
        skip_modules: bool,
        mut storage: Option<StoragePair<'_>>,
        fetch_cache: &FetchCacheMap,
    ) -> (JsRunOutcome, Option<CoreEngineError>) {
        let mut items = collect_script_items(dom);
        if skip_modules {
            items.retain(|item| {
                !matches!(
                    item,
                    ScriptItem::Module(_) | ScriptItem::ExternalModule { .. }
                )
            });
        }
        if items.is_empty() && !has_body_onload_attr(dom) {
            return (JsRunOutcome::default(), None);
        }
        let watchdog = WatchdogTimer::new(limits);
        if let Err(err) = watchdog.check() {
            return (JsRunOutcome::default(), Some(err));
        }
        let wd = self.watchdog_deadline.clone();
        let _wd_guard = wd.arm_guard(limits);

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

        let effective_raf_mode =
            if limits.raf_mode == RafMode::Faithful && self.raf_mode == RafMode::Efficient {
                RafMode::Faithful
            } else {
                self.raf_mode
            };
        let mut scripts_executed = 0usize;
        let vm = realm.vm_mut();
        let turn_res = execute_script_items(
            &items,
            loader,
            base_url,
            shared,
            vm,
            &watchdog,
            &mut scripts_executed,
        )
        .and_then(|()| {
            watchdog.check()?;
            dispatch_lifecycle_event(vm, "DOMContentLoaded")
                .map_err(|js_err| CoreEngineError::Script(js_err.to_string()))?;
            drain_all_microtasks_watched(shared, vm, Some(&watchdog))?;
            watchdog.check()?;
            dispatch_document_load_event(vm)
                .map_err(|js_err| CoreEngineError::Script(js_err.to_string()))?;
            drain_queues(
                shared,
                vm,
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
        fetch_cache: &FetchCacheMap,
    ) -> Result<JsRunOutcome, CoreEngineError> {
        if self.realm.is_none() {
            return Ok(JsRunOutcome::default());
        }
        let watchdog = WatchdogTimer::new(limits);
        watchdog.check()?;
        let wd = self.watchdog_deadline.clone();
        let _wd_guard = wd.arm_guard(limits);
        self.swap_in_turn(dom, limits, base_url, &mut storage, fetch_cache)?;

        let (Some(shared), Some(realm)) = (self.bridge_state.as_ref(), self.realm.as_mut()) else {
            self.restore_dom_and_storage(dom, &mut storage);
            return Err(CoreEngineError::Script(
                "JS realm failed to initialize".to_owned(),
            ));
        };

        let effective_raf_mode =
            if limits.raf_mode == RafMode::Faithful && self.raf_mode == RafMode::Efficient {
                RafMode::Faithful
            } else {
                self.raf_mode
            };
        let vm = realm.vm_mut();
        let turn_res = dispatch_document_load_event(vm)
            .map_err(|js_err| CoreEngineError::Script(js_err.to_string()))
            .and_then(|()| drain_queues(shared, vm, effective_raf_mode, None, &watchdog));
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
        fetch_cache: &FetchCacheMap,
    ) -> Result<JsRunOutcome, CoreEngineError> {
        if self.realm.is_none() {
            return Ok(JsRunOutcome::default());
        }
        let watchdog = WatchdogTimer::new(limits);
        watchdog.check()?;
        let wd = self.watchdog_deadline.clone();
        let _wd_guard = wd.arm_guard(limits);

        self.swap_in_turn(dom, limits, base_url, &mut storage, fetch_cache)?;

        let (Some(shared), Some(realm)) = (self.bridge_state.as_ref(), self.realm.as_mut()) else {
            self.restore_dom_and_storage(dom, &mut storage);
            return Err(CoreEngineError::Script(
                "JS realm failed to initialize".to_owned(),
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
        let vm = realm.vm_mut();
        let turn_res = dispatch_event_with_key(handle, event_type, bubbles, cancelable, key, vm)
            .map_err(|js_err| CoreEngineError::Script(js_err.to_string()))
            .and_then(|prevented| {
                drain_queues(shared, vm, effective_raf_mode, Some(0), &watchdog)?;
                Ok(prevented)
            });

        let default_prevented = turn_res.as_ref().copied().unwrap_or(false);
        let outcome = self.take_turn_outcome(dom, &mut storage, 0, default_prevented)?;
        turn_res?;
        Ok(outcome)
    }

    /// Evaluate `script` against `dom` inside this persistent realm.
    pub fn eval_script(
        &mut self,
        dom: &mut SlabDom,
        script: &str,
        limits: JsLimits,
        base_url: Option<&str>,
        storage: Option<StoragePair<'_>>,
        fetch_cache: &FetchCacheMap,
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
        storage: Option<StoragePair<'_>>,
        fetch_cache: &FetchCacheMap,
    ) -> (JsRunOutcome, Result<String, CoreEngineError>) {
        self.eval_script_with_value_opts(dom, script, limits, base_url, storage, fetch_cache, true)
    }

    /// Evaluate `script` against `dom`, optionally skipping timer/rAF draining (for external `<script>`).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn eval_script_with_value_opts(
        &mut self,
        dom: &mut SlabDom,
        script: &str,
        limits: JsLimits,
        base_url: Option<&str>,
        storage: Option<StoragePair<'_>>,
        fetch_cache: &FetchCacheMap,
        drain_timers_and_raf: bool,
    ) -> (JsRunOutcome, Result<String, CoreEngineError>) {
        self.eval_script_with_value_opts_and_current(
            dom,
            script,
            limits,
            base_url,
            storage,
            fetch_cache,
            drain_timers_and_raf,
            None,
        )
    }

    /// Evaluate `script` against `dom` with `document.currentScript` bound to `current_script`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn eval_script_with_value_opts_and_current(
        &mut self,
        dom: &mut SlabDom,
        script: &str,
        limits: JsLimits,
        base_url: Option<&str>,
        mut storage: Option<StoragePair<'_>>,
        fetch_cache: &FetchCacheMap,
        drain_timers_and_raf: bool,
        current_script: Option<(u32, u32)>,
    ) -> (JsRunOutcome, Result<String, CoreEngineError>) {
        let watchdog = WatchdogTimer::new(limits);
        if let Err(err) = watchdog.check() {
            return (JsRunOutcome::default(), Err(err));
        }
        let wd = self.watchdog_deadline.clone();
        let _wd_guard = wd.arm_guard(limits);

        let init_res = if self.realm.is_none() {
            self.init_context(dom, limits, base_url, &mut storage, fetch_cache)
        } else {
            self.swap_in_turn(dom, limits, base_url, &mut storage, fetch_cache)
        };
        if let Err(err) = init_res {
            return (JsRunOutcome::default(), Err(err));
        }

        let (Some(shared), Some(realm)) = (self.bridge_state.as_ref(), self.realm.as_mut()) else {
            self.restore_dom_and_storage(dom, &mut storage);
            return (
                JsRunOutcome::default(),
                Err(CoreEngineError::Script(
                    "JS realm failed to initialize".to_owned(),
                )),
            );
        };

        let effective_raf_mode =
            if limits.raf_mode == RafMode::Faithful && self.raf_mode == RafMode::Efficient {
                RafMode::Faithful
            } else {
                self.raf_mode
            };
        let prev_script = shared.try_borrow_mut().ok().and_then(|mut guard| {
            let prev = guard.current_script;
            guard.current_script =
                current_script.map(|(slot, generation)| (None, slot, generation));
            prev
        });
        let turn_res = if drain_timers_and_raf {
            run_turn_with_watchdog(
                shared,
                realm.vm_mut(),
                script,
                effective_raf_mode,
                &watchdog,
            )
        } else {
            run_turn_no_timers(shared, realm.vm_mut(), script, &watchdog)
        };
        if let Ok(mut guard) = shared.try_borrow_mut() {
            guard.current_script = prev_script;
        }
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
        fetch_cache: &FetchCacheMap,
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
        if let Some(ft) = self.pending_frame_tree.take() {
            bridge.frame_tree = ft;
        }
        let shared = Rc::new(RefCell::new(bridge));
        let loader = ImportMapModuleLoader::new(base_url.map(str::to_owned));
        if !self.import_map.is_empty() {
            loader.merge_import_map(&self.import_map);
        }
        for (url, resp) in self.module_sources.iter() {
            loader.register_source_with_cors(
                url.clone(),
                resp.source.clone(),
                resp.allow_origin.clone(),
            );
        }
        let loader = Rc::new(loader);
        let mut realm = match Realm::with_config(make_vm_config(limits, None)) {
            Ok(r) => r,
            Err(js_err) => {
                restore_from_bridge(&shared, dom, storage);
                return Err(CoreEngineError::Script(js_err.to_string()));
            }
        };
        let wd = self.watchdog_deadline.clone();
        realm.set_watchdog(Some(Box::new(move || wd.is_expired())));
        if !limits.allow_jit {
            realm.set_jit_enabled(false);
        }
        realm.set_module_loader(Some(Box::new((*loader).clone())));
        configure_realm_limits(realm.vm_mut(), limits);
        if let Err(js_err) = install_dom_globals(realm.vm_mut(), Rc::clone(&shared)) {
            drop(realm);
            restore_from_bridge(&shared, dom, storage);
            return Err(CoreEngineError::Script(js_err.to_string()));
        }
        let _ = crate::js::remote_window::sync_root_window_frame_bindings(realm.vm_mut());
        self.origin_url = base_url.map(str::to_owned);
        self.realm = Some(realm);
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
        fetch_cache: &FetchCacheMap,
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
        guard.base_url = self
            .pushed_url
            .clone()
            .or_else(|| base_url.map(str::to_owned));
        guard.fetch_cache = fetch_cache.clone();
        guard.dom_mutated = false;
        guard.console_logs.clear();
        guard.scroll_to = None;
        guard.last_url = None;
        guard.history_entries.clear();
        guard.submitted_forms.clear();
        guard.pending_fetches.clear();
        if let Some((local, session)) = storage.as_mut() {
            let (l, s) = (std::mem::take(*local), std::mem::take(*session));
            guard.sync_top_storage_in(l, s);
        }
        if let Some(cf) = self.pending_child_frames.take() {
            guard.child_frames = cf;
        }
        if let Some(ft) = self.pending_frame_tree.take() {
            guard.frame_tree = ft;
        }
        guard.active_doc = None;
        drop(guard);

        if let Some(loader) = self.module_loader.as_ref() {
            loader.register_sources_from_map(&self.module_sources);
            if !self.import_map.is_empty() {
                loader.merge_import_map(&self.import_map);
            }
        }
        if let Some(realm) = self.realm.as_mut() {
            configure_realm_limits(realm.vm_mut(), limits);
            let _ = crate::js::remote_window::sync_root_window_frame_bindings(realm.vm_mut());
            if let Some(seeds) = self.pending_idb_seed.take() {
                Self::apply_pending_idb_seed(realm.vm_mut(), &seeds);
            }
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
            self.realm
                .as_mut()
                .map(|r| snapshot_canvas_frames(r.vm_mut()))
                .unwrap_or_default()
        } else {
            HashMap::new()
        };
        let dialogs = self
            .realm
            .as_mut()
            .map(|r| crate::js::focus_forms::drain_vm_dialogs(r.vm_mut()))
            .unwrap_or_default();
        let (idb_ops, realtime_commands) = self
            .realm
            .as_mut()
            .map(|r| Self::drain_realm_ipc_outputs(r.vm_mut()))
            .unwrap_or_default();
        let pending_navigation = self
            .realm
            .as_mut()
            .and_then(|r| crate::js::location::take_pending_navigation(r.vm_mut()));
        let (pending_navigation_url, pending_navigation_replace) = match pending_navigation {
            Some((url, replace)) => (Some(url), replace),
            None => (None, false),
        };
        let missing_module_urls = self
            .module_loader
            .as_ref()
            .map(|loader| loader.take_missing_module_urls())
            .unwrap_or_default();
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
        self.pending_frame_tree = Some(std::mem::take(&mut guard.frame_tree));
        guard.active_doc = None;
        if let Some((local, session)) = storage.as_mut() {
            let (l, s) = guard.sync_top_storage_out();
            **local = l;
            **session = s;
        }
        let last_url = guard.last_url.take().filter(|url| {
            self.origin_url
                .as_deref()
                .is_none_or(|orig| crate::js::location::is_same_origin_document_url(orig, url))
        });
        if let Some(ref url) = last_url {
            self.pushed_url = Some(url.clone());
        }
        Ok(JsRunOutcome {
            scripts_executed,
            dom_mutated: guard.dom_mutated,
            console_logs: std::mem::take(&mut guard.console_logs),
            scroll_to: guard.scroll_to.take(),
            last_url,
            pending_navigation_url,
            pending_navigation_replace,
            history_entries: std::mem::take(&mut guard.history_entries),
            submitted_forms: std::mem::take(&mut guard.submitted_forms),
            pending_fetches: std::mem::take(&mut guard.pending_fetches),
            settled_fetch_ids: std::mem::take(&mut guard.settled_fetch_ids),
            cancelled_fetch_ids: std::mem::take(&mut guard.cancelled_fetch_ids),
            cookie_writes: std::mem::take(&mut guard.pending_cookie_writes),
            outbound_agent_messages: std::mem::take(&mut guard.outbound_agent_messages),
            removed_frame_ids: std::mem::take(&mut guard.removed_frame_ids),
            written_script_slots: std::mem::take(&mut guard.written_script_slots),
            missing_module_urls,
            default_prevented,
            canvas_frames,
            dialogs,
            idb_ops,
            realtime_commands,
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
            let (l, s) = guard.sync_top_storage_out();
            **local = l;
            **session = s;
        }
    }
}

fn drain_queues(
    state: &Rc<RefCell<DomBridgeState>>,
    vm: &mut Vm,
    raf_mode: RafMode,
    max_timer_delay_ms: Option<u64>,
    watchdog: &WatchdogTimer,
) -> Result<(), CoreEngineError> {
    drain_all_microtasks_watched(state, vm, Some(watchdog))?;
    watchdog.check()?;
    drain_mutation_observers(vm, Some(watchdog))?;
    drain_all_microtasks_watched(state, vm, Some(watchdog))?;
    watchdog.check()?;
    drain_animation_frames_with_mode(vm, raf_mode, Some(watchdog))?;
    drain_all_microtasks_watched(state, vm, Some(watchdog))?;
    watchdog.check()?;
    drain_timers(vm, max_timer_delay_ms, Some(watchdog))?;
    drain_all_microtasks_watched(state, vm, Some(watchdog))?;
    watchdog.check()?;
    drain_mutation_observers(vm, Some(watchdog))?;
    drain_all_microtasks_watched(state, vm, Some(watchdog))?;
    Ok(())
}

fn run_turn_with_watchdog(
    state: &Rc<RefCell<DomBridgeState>>,
    vm: &mut Vm,
    script: &str,
    raf_mode: RafMode,
    watchdog: &WatchdogTimer,
) -> Result<String, CoreEngineError> {
    watchdog.check()?;
    let value = vm
        .eval_source(script.strip_prefix('\u{FEFF}').unwrap_or(script))
        .map_err(|e| CoreEngineError::Script(e.to_string()))?;
    let rendered = vm.format_value(value);
    drain_queues(state, vm, raf_mode, None, watchdog)?;
    Ok(rendered)
}

fn run_turn_no_timers(
    state: &Rc<RefCell<DomBridgeState>>,
    vm: &mut Vm,
    script: &str,
    watchdog: &WatchdogTimer,
) -> Result<String, CoreEngineError> {
    watchdog.check()?;
    let value = vm
        .eval_source(script.strip_prefix('\u{FEFF}').unwrap_or(script))
        .map_err(|e| CoreEngineError::Script(e.to_string()))?;
    let rendered = vm.format_value(value);
    drain_all_microtasks_watched(state, vm, Some(watchdog))?;
    watchdog.check()?;
    drain_mutation_observers(vm, Some(watchdog))?;
    drain_all_microtasks_watched(state, vm, Some(watchdog))?;
    Ok(rendered)
}

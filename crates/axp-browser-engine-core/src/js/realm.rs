//! Lazy persistent JavaScript realm scoped to a single frame `document_epoch`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;
use std::sync::Arc;

use ecmar::Realm;

use super::realm_turn::{drain_queues, run_turn_no_timers, run_turn_with_watchdog};
use crate::dom::SlabDom;
use crate::engine::EngineFrameTree;
use crate::error::CoreEngineError;
use crate::js::backend::{
    FarblingSeed, JsLimits, JsRunOutcome, RafMode, StoragePair, WatchdogDeadline, WatchdogTimer,
};
use crate::js::dom_bridge::{DomBridgeState, FetchCacheMap, dispatch_lifecycle_event};
use crate::js::element::ElementHandle;
use crate::js::events::dispatch_event_with_key;
use crate::js::iframe::ChildFrameDoc;
use crate::js::modules::{ImportMap, ImportMapModuleLoader, ModuleFetchResponse, ScriptItem};
use crate::js::runtime::{
    collect_script_items, drain_all_microtasks_watched, execute_script_items,
};
use crate::js::web_apis::{dispatch_document_load_event, has_body_onload_attr};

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
    pub(super) origin_url: Option<String>,
    /// URL updated by same-document `history.pushState` / `replaceState` / hash changes within this epoch.
    pub(super) pushed_url: Option<String>,
    /// Deferred IndexedDB seed snapshot applied before the first script runs in this epoch.
    pub(super) pending_idb_seed: Option<Vec<axp_browser_ipc::WireIdbDbSeed>>,
    /// Inbound WebSocket/realtime events queued to deliver on the next `tick_frame_with_raf`.
    pub(super) pending_realtime_events: Vec<crate::js::realtime::RealtimeEvent>,
    /// Shared deadline polled by `ecmar`'s VM watchdog callback during active turns.
    pub(super) watchdog_deadline: WatchdogDeadline,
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
}

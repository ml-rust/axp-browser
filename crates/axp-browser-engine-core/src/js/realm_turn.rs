//! Turn lifecycle helpers (context initialization, swap-in/out, queue draining) for [`FrameJsRealm`].

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use ecmar::{Realm, Vm};

use crate::dom::SlabDom;
use crate::error::CoreEngineError;
use crate::js::backend::{
    JsLimits, JsRunOutcome, RafMode, StoragePair, WatchdogTimer, configure_realm_limits,
};
use crate::js::dom_bridge::{DomBridgeState, FetchCacheMap, install_dom_globals};
use crate::js::ecmar_rt::make_vm_config;
use crate::js::modules::ImportMapModuleLoader;
use crate::js::observer::drain_mutation_observers;
use crate::js::runtime::drain_all_microtasks_watched;
use crate::js::web_apis::drain_timers;
use crate::js::web_std::{drain_animation_frames_with_mode, snapshot_canvas_frames};

use super::realm::FrameJsRealm;

impl FrameJsRealm {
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
        loader.set_async_mode(true);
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
        let mut realm = match Realm::with_config(make_vm_config(limits)) {
            Ok(r) => r,
            Err(js_err) => {
                restore_from_bridge(&shared, dom, storage);
                return Err(CoreEngineError::Script(js_err.to_string()));
            }
        };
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
        guard.console_errors.clear();
        guard.unhandled_rejections.clear();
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
            console_errors: std::mem::take(&mut guard.console_errors),
            unhandled_rejections: std::mem::take(&mut guard.unhandled_rejections),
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

pub(super) fn drain_queues(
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

impl FrameJsRealm {
    /// Complete a previously pending async module load in `ecmar` and explicitly drain microtasks.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn finish_module_load(
        &mut self,
        dom: &mut SlabDom,
        resolved_url: &str,
        result: Result<std::sync::Arc<str>, String>,
        allow_origin: Option<String>,
        limits: JsLimits,
        base_url: Option<&str>,
        mut storage: Option<StoragePair<'_>>,
        fetch_cache: &FetchCacheMap,
    ) -> (JsRunOutcome, Option<CoreEngineError>) {
        let Some(loader) = self.module_loader.as_ref().cloned() else {
            return (JsRunOutcome::default(), None);
        };
        let matching = loader.take_matching_pending_requests(resolved_url);
        if matching.is_empty() {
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
            return (JsRunOutcome::default(), None);
        };
        let effective_result = match result {
            Ok(ref source)
                if !crate::js::modules::same_origin_or_cors(
                    base_url.or(self.origin_url.as_deref()),
                    resolved_url,
                    allow_origin.as_deref(),
                ) =>
            {
                Err(format!("CORS policy blocked module load: `{resolved_url}`"))
            }
            Ok(source) => {
                loader.register_source_with_cors(
                    resolved_url.to_owned(),
                    std::sync::Arc::clone(&source),
                    allow_origin,
                );
                Ok(source.as_ref().to_owned())
            }
            Err(err) => Err(err),
        };
        let res = crate::js::stop_timer::with_turn_stop(realm.vm_mut(), limits, |vm| {
            let mut first_err: Option<CoreEngineError> = None;
            for (full_key, import_type) in matching {
                let ecma_res = effective_result
                    .clone()
                    .map_err(ecmar::EcmaError::TypeError);
                if let Err(err) = vm.finish_module_load(&full_key, import_type.as_deref(), ecma_res)
                    && first_err.is_none()
                {
                    first_err = Some(CoreEngineError::Script(err.to_string()));
                }
                if let Err(err) = drain_all_microtasks_watched(shared, vm, Some(&watchdog))
                    && first_err.is_none()
                {
                    first_err = Some(err);
                }
                if let Err(err) = drain_mutation_observers(vm, Some(&watchdog))
                    && first_err.is_none()
                {
                    first_err = Some(err);
                }
                if let Err(err) = drain_all_microtasks_watched(shared, vm, Some(&watchdog))
                    && first_err.is_none()
                {
                    first_err = Some(err);
                }
            }
            match first_err {
                Some(err) => Err(err),
                None => Ok(()),
            }
        });
        match self.take_turn_outcome(dom, &mut storage, 0, false) {
            Ok(outcome) => (outcome, res.err()),
            Err(err) => (JsRunOutcome::default(), Some(res.err().unwrap_or(err))),
        }
    }
}

pub(super) fn run_turn_with_watchdog(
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

pub(super) fn run_turn_no_timers(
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

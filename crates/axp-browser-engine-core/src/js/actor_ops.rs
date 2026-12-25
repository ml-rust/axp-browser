//! Dispatch helpers for [`super::actor`] worker thread commands.

use std::collections::HashMap;
use std::sync::Arc;

use crate::error::CoreEngineError;
use crate::js::backend::{FarblingSeed, JsLimits, JsRunOutcome, RafMode};
use crate::js::dom_bridge::FetchCacheMap;
use crate::js::modules::{ImportMap, ModuleFetchResponse};
use crate::js::realm::FrameJsRealm;

use super::actor::{
    JsRealmActor, RealmCommand, TurnReply, TurnState, WorkerMessage, empty_turn_state,
};

pub(super) fn run_guarded_turn(
    realm: &mut FrameJsRealm,
    epoch: u64,
    state: TurnState,
    f: impl FnOnce(
        &mut FrameJsRealm,
        &mut TurnState,
    ) -> (JsRunOutcome, Option<String>, Option<CoreEngineError>),
) -> TurnReply {
    let mut state_slot = Some(state);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if let Some(state) = state_slot.as_mut() {
            realm.pending_child_frames = Some(std::mem::take(&mut state.child_frames));
            realm.pending_frame_tree = Some(std::mem::take(&mut state.frame_tree));
            let res = f(realm, state);
            if let Some(cf) = realm.pending_child_frames.take() {
                state.child_frames = cf;
            }
            if let Some(ft) = realm.pending_frame_tree.take() {
                state.frame_tree = ft;
            }
            res
        } else {
            (JsRunOutcome::default(), None, None)
        }
    }));
    let (panicked, (outcome, eval_value, error)) = match result {
        Ok(triple) => (false, triple),
        Err(payload) => {
            let msg = panic_payload_message(payload);
            (
                true,
                (
                    JsRunOutcome::default(),
                    None,
                    Some(CoreEngineError::Script(format!(
                        "JS realm actor panicked: {msg}"
                    ))),
                ),
            )
        }
    };
    if panicked {
        *realm = FrameJsRealm::new(epoch);
    }
    TurnReply {
        state: state_slot.unwrap_or_else(empty_turn_state),
        outcome,
        eval_value,
        pending_timers: 0,
        pending_raf: 0,
        next_due_ms: None,
        clicked: false,
        error,
    }
}

pub(super) fn apply_turn_config(
    realm: &mut FrameJsRealm,
    raf_mode: RafMode,
    module_sources: Arc<HashMap<String, ModuleFetchResponse>>,
    farbling_seed: Option<FarblingSeed>,
) {
    realm.set_raf_mode(raf_mode);
    if !module_sources.is_empty() {
        realm.set_module_sources(module_sources);
    }
    if let Some(seed) = farbling_seed {
        realm.set_farbling_seed(seed);
    }
}

#[allow(clippy::too_many_arguments)]
fn run_eval_document_scripts(
    realm: &mut FrameJsRealm,
    epoch: u64,
    state: TurnState,
    limits: JsLimits,
    base_url: Option<String>,
    max_timer_delay_ms: Option<u64>,
    skip_modules: bool,
    fetch_cache: Arc<FetchCacheMap>,
    module_sources: Arc<HashMap<String, ModuleFetchResponse>>,
    raf_mode: RafMode,
    farbling_seed: Option<FarblingSeed>,
) -> TurnReply {
    run_guarded_turn(realm, epoch, state, |realm, state| {
        apply_turn_config(realm, raf_mode, module_sources, farbling_seed);
        let (outcome, err) = realm.eval_document_scripts_partial(
            &mut state.dom,
            limits,
            base_url.as_deref(),
            max_timer_delay_ms,
            skip_modules,
            Some((&mut state.local_storage, &mut state.session_storage)),
            &fetch_cache,
        );
        (outcome, None, err)
    })
}

#[allow(clippy::too_many_arguments)]
fn run_eval_script(
    realm: &mut FrameJsRealm,
    epoch: u64,
    state: TurnState,
    script: String,
    limits: JsLimits,
    base_url: Option<String>,
    fetch_cache: Arc<FetchCacheMap>,
    module_sources: Arc<HashMap<String, ModuleFetchResponse>>,
    import_map: Arc<ImportMap>,
    raf_mode: RafMode,
    farbling_seed: Option<FarblingSeed>,
    drain_timers: bool,
    current_script: Option<(u32, u32)>,
) -> TurnReply {
    run_guarded_turn(realm, epoch, state, |realm, state| {
        apply_turn_config(realm, raf_mode, module_sources, farbling_seed);
        if !import_map.is_empty() {
            realm.set_import_map(import_map);
        }
        let (outcome, result) = realm.eval_script_with_value_opts_and_current(
            &mut state.dom,
            &script,
            limits,
            base_url.as_deref(),
            Some((&mut state.local_storage, &mut state.session_storage)),
            &fetch_cache,
            drain_timers,
            current_script,
        );
        match result {
            Ok(value) => (outcome, Some(value), None),
            Err(err) => (outcome, None, Some(err)),
        }
    })
}

#[allow(clippy::too_many_arguments)]
fn run_dispatch_dom_event(
    realm: &mut FrameJsRealm,
    epoch: u64,
    state: TurnState,
    target_slot: u32,
    target_gen: u32,
    event_type: String,
    bubbles: bool,
    cancelable: bool,
    key: Option<String>,
    limits: JsLimits,
    base_url: Option<String>,
    fetch_cache: Arc<FetchCacheMap>,
    raf_mode: RafMode,
    farbling_seed: Option<FarblingSeed>,
) -> TurnReply {
    run_guarded_turn(realm, epoch, state, |realm, state| {
        apply_turn_config(realm, raf_mode, Arc::new(HashMap::new()), farbling_seed);
        match realm.dispatch_dom_event(
            &mut state.dom,
            target_slot,
            target_gen,
            &event_type,
            bubbles,
            cancelable,
            key.as_deref(),
            limits,
            base_url.as_deref(),
            Some((&mut state.local_storage, &mut state.session_storage)),
            &fetch_cache,
        ) {
            Ok(outcome) => (outcome, None, None),
            Err(err) => (JsRunOutcome::default(), None, Some(err)),
        }
    })
}

fn run_reset_epoch(realm: &mut FrameJsRealm, epoch: &mut u64, new_epoch: u64) -> TurnReply {
    *epoch = new_epoch;
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if let Some(r) = realm.realm.as_mut() {
            super::web_modern::clear_geolocation_watches(r.vm_mut());
        }
        realm.reset_for_epoch(new_epoch);
    }));
    if res.is_err() {
        *realm = FrameJsRealm::new(new_epoch);
    }
    TurnReply {
        state: empty_turn_state(),
        outcome: JsRunOutcome::default(),
        eval_value: None,
        pending_timers: 0,
        pending_raf: 0,
        next_due_ms: None,
        clicked: false,
        error: None,
    }
}

pub(super) fn execute_command_on_realm(
    realm: &mut FrameJsRealm,
    epoch: &mut u64,
    cmd: RealmCommand,
) -> TurnReply {
    match cmd {
        RealmCommand::EvalDocumentScripts {
            state,
            limits,
            base_url,
            max_timer_delay_ms,
            skip_modules,
            fetch_cache,
            module_sources,
            raf_mode,
            farbling_seed,
        } => run_eval_document_scripts(
            realm,
            *epoch,
            state,
            limits,
            base_url,
            max_timer_delay_ms,
            skip_modules,
            fetch_cache,
            module_sources,
            raf_mode,
            farbling_seed,
        ),
        RealmCommand::EvalScript {
            state,
            script,
            limits,
            base_url,
            fetch_cache,
            module_sources,
            import_map,
            raf_mode,
            farbling_seed,
            drain_timers,
            current_script,
        } => run_eval_script(
            realm,
            *epoch,
            state,
            script,
            limits,
            base_url,
            fetch_cache,
            module_sources,
            import_map,
            raf_mode,
            farbling_seed,
            drain_timers,
            current_script,
        ),
        RealmCommand::DispatchDomEvent {
            state,
            target_slot,
            target_gen,
            event_type,
            bubbles,
            cancelable,
            key,
            limits,
            base_url,
            fetch_cache,
            raf_mode,
            farbling_seed,
        } => run_dispatch_dom_event(
            realm,
            *epoch,
            state,
            target_slot,
            target_gen,
            event_type,
            bubbles,
            cancelable,
            key,
            limits,
            base_url,
            fetch_cache,
            raf_mode,
            farbling_seed,
        ),
        other => execute_bench_command(realm, epoch, other),
    }
}

fn execute_bench_command(
    realm: &mut FrameJsRealm,
    epoch: &mut u64,
    cmd: RealmCommand,
) -> TurnReply {
    match cmd {
        RealmCommand::FinishModuleLoad {
            state, resolved_url, result, allow_origin, limits, base_url,
            fetch_cache, module_sources, raf_mode, farbling_seed,
        } => run_guarded_turn(realm, *epoch, state, |r, s| {
            apply_turn_config(r, raf_mode, module_sources, farbling_seed);
            let st = Some((&mut s.local_storage, &mut s.session_storage));
            let (out, err) = r.finish_module_load(
                &mut s.dom, &resolved_url, result, allow_origin,
                limits, base_url.as_deref(), st, &fetch_cache,
            );
            (out, None, err)
        }),
        RealmCommand::EvalModuleGraph {
            state,
            entry_url,
            source,
            limits,
            base_url,
            fetch_cache,
            module_sources,
            import_map,
            raf_mode,
            farbling_seed,
        } => run_guarded_turn(realm, *epoch, state, |r, s| {
            apply_turn_config(r, raf_mode, module_sources, farbling_seed);
            if !import_map.is_empty() {
                r.set_import_map(import_map);
            }
            let st = Some((&mut s.local_storage, &mut s.session_storage));
            let (out, err) = r.eval_module_graph(
                &mut s.dom,
                &entry_url,
                &source,
                limits,
                base_url.as_deref(),
                st,
                &fetch_cache,
            );
            (out, None, err)
        }),
        RealmCommand::DispatchLifecycle {
            state,
            limits,
            base_url,
            fetch_cache,
            module_sources,
            raf_mode,
            farbling_seed,
        } => run_guarded_turn(realm, *epoch, state, |r, s| {
            apply_turn_config(r, raf_mode, module_sources, farbling_seed);
            let st = Some((&mut s.local_storage, &mut s.session_storage));
            let (out, err) =
                r.dispatch_lifecycle(&mut s.dom, limits, base_url.as_deref(), st, &fetch_cache);
            (out, None, err)
        }),
        RealmCommand::RunChildIframe {
            state,
            iframe_slot,
            generation,
            classic_scripts,
            module_entries,
            limits,
            base_url,
            fetch_cache,
            module_sources,
            import_map,
            raf_mode,
            farbling_seed,
        } => run_guarded_turn(realm, *epoch, state, |r, s| {
            apply_turn_config(r, raf_mode, module_sources, farbling_seed);
            if !import_map.is_empty() {
                r.set_import_map(import_map);
            }
            let st = Some((&mut s.local_storage, &mut s.session_storage));
            let (out, err) = r.run_child_iframe(
                &mut s.dom,
                iframe_slot,
                generation,
                &classic_scripts,
                &module_entries,
                limits,
                base_url.as_deref(),
                st,
                &fetch_cache,
            );
            (out, None, err)
        }),
        other => execute_messaging_command(realm, epoch, other),
    }
}

fn execute_messaging_command(
    realm: &mut FrameJsRealm,
    epoch: &mut u64,
    cmd: RealmCommand,
) -> TurnReply {
    match cmd {
        RealmCommand::DeliverRemoteMessage {
            state,
            target_frame_id,
            source_frame_id,
            source_origin,
            target_origin,
            payload,
            port_ids,
            port_peers,
            limits,
            base_url,
            fetch_cache,
            module_sources,
            raf_mode,
            farbling_seed,
        } => run_guarded_turn(realm, *epoch, state, |r, s| {
            apply_turn_config(r, raf_mode, module_sources, farbling_seed);
            let st = Some((&mut s.local_storage, &mut s.session_storage));
            let (out, err) = r.deliver_remote_message(
                &mut s.dom,
                target_frame_id,
                source_frame_id,
                &source_origin,
                &target_origin,
                &payload,
                &port_ids,
                &port_peers,
                limits,
                base_url.as_deref(),
                st,
                &fetch_cache,
            );
            (out, None, err)
        }),
        RealmCommand::DeliverPortMessage {
            state,
            port_id,
            payload,
            transferred_port_ids,
            transferred_port_peers,
            limits,
            base_url,
            fetch_cache,
            module_sources,
            raf_mode,
            farbling_seed,
        } => run_guarded_turn(realm, *epoch, state, |r, s| {
            apply_turn_config(r, raf_mode, module_sources, farbling_seed);
            let st = Some((&mut s.local_storage, &mut s.session_storage));
            let (out, err) = r.deliver_port_message(
                &mut s.dom,
                port_id,
                &payload,
                &transferred_port_ids,
                &transferred_port_peers,
                limits,
                base_url.as_deref(),
                st,
                &fetch_cache,
            );
            (out, None, err)
        }),
        RealmCommand::FireIframeOnload {
            state,
            iframe_slot,
            generation,
            limits,
            base_url,
            fetch_cache,
            module_sources,
            raf_mode,
            farbling_seed,
        } => run_guarded_turn(realm, *epoch, state, |r, s| {
            apply_turn_config(r, raf_mode, module_sources, farbling_seed);
            let st = Some((&mut s.local_storage, &mut s.session_storage));
            let (out, err) = r.fire_iframe_onload(
                &mut s.dom,
                iframe_slot,
                generation,
                limits,
                base_url.as_deref(),
                st,
                &fetch_cache,
            );
            (out, None, err)
        }),
        other => execute_tick_or_click_command(realm, epoch, other),
    }
}

fn execute_tick_or_click_command(
    realm: &mut FrameJsRealm,
    epoch: &mut u64,
    cmd: RealmCommand,
) -> TurnReply {
    match cmd {
        RealmCommand::TickFrame {
            state,
            advance_ms,
            run_raf,
            limits,
            base_url,
            fetch_cache,
            module_sources,
            raf_mode,
            farbling_seed,
        } => {
            let (mut timers, mut raf, mut next_due_ms) = (0u32, 0u32, None);
            let mut reply = run_guarded_turn(realm, *epoch, state, |r, s| {
                apply_turn_config(r, raf_mode, module_sources, farbling_seed);
                let st = Some((&mut s.local_storage, &mut s.session_storage));
                let (tick, err) = r.tick_frame_with_raf(
                    &mut s.dom,
                    advance_ms,
                    run_raf,
                    limits,
                    base_url.as_deref(),
                    st,
                    &fetch_cache,
                );
                timers = tick.pending_timers;
                raf = tick.pending_raf;
                next_due_ms = tick.next_due_ms;
                (tick.outcome, None, err)
            });
            reply.pending_timers = timers;
            reply.pending_raf = raf;
            reply.next_due_ms = next_due_ms;
            reply
        }
        RealmCommand::ClickSelector {
            state,
            selector,
            limits,
            base_url,
            fetch_cache,
            module_sources,
            raf_mode,
            farbling_seed,
        } => {
            let mut clicked = false;
            let mut reply = run_guarded_turn(realm, *epoch, state, |r, s| {
                apply_turn_config(r, raf_mode, module_sources, farbling_seed);
                let st = Some((&mut s.local_storage, &mut s.session_storage));
                let (out, did_click, err) = r.click_selector(
                    &mut s.dom,
                    &selector,
                    limits,
                    base_url.as_deref(),
                    st,
                    &fetch_cache,
                );
                clicked = did_click;
                (out, None, err)
            });
            reply.clicked = clicked;
            reply
        }
        RealmCommand::ResolveGeolocation { request_id, result } => {
            run_resolve_geolocation(realm, *epoch, request_id, result)
        }
        RealmCommand::ResetEpoch { new_epoch } => run_reset_epoch(realm, epoch, new_epoch),
        other => execute_control_command(realm, epoch, other),
    }
}

fn execute_control_command(
    realm: &mut FrameJsRealm,
    _epoch: &mut u64,
    cmd: RealmCommand,
) -> TurnReply {
    match cmd {
        RealmCommand::RecordUserActivation { now_ms } => {
            if let Some(r) = realm.realm.as_mut()
                && let Some(ap) = crate::js::ecmar_rt::get_vm_data_mut::<
                    crate::js::autoplay::AutoplayState,
                >(r.vm_mut())
            {
                ap.record_user_activation(now_ms);
            }
        }
        RealmCommand::SetAutoplayOverride { origin, decision } => {
            if let Some(r) = realm.realm.as_mut()
                && let Some(ap) = crate::js::ecmar_rt::get_vm_data_mut::<
                    crate::js::autoplay::AutoplayState,
                >(r.vm_mut())
            {
                ap.site_overrides.insert(origin, decision);
            }
        }
        RealmCommand::SetIdbSeed { seeds } => {
            realm.pending_idb_seed = Some(seeds);
        }
        RealmCommand::QueueRealtimeEvents { events } => {
            for ev in events {
                realm
                    .pending_realtime_events
                    .push(crate::js::realtime::wire_to_realtime_event(ev));
            }
        }
        RealmCommand::BeginStreamingFetch {
            request_id,
            status,
            url,
            headers,
        } => {
            if let Some(r) = realm.realm.as_mut() {
                let _ = crate::js::fetch_api::stream::begin_streaming_fetch(
                    r.vm_mut(),
                    request_id,
                    status,
                    url,
                    headers,
                );
            }
        }
        RealmCommand::PushStreamingFetchChunk {
            request_id,
            bytes,
            eof,
        } => {
            if let Some(r) = realm.realm.as_mut() {
                let _ = crate::js::fetch_api::stream::push_streaming_fetch_chunk(
                    r.vm_mut(),
                    request_id,
                    bytes,
                    eof,
                );
            }
        }
        _ => {}
    }
    TurnReply {
        state: empty_turn_state(),
        outcome: JsRunOutcome::default(),
        eval_value: None,
        pending_timers: 0,
        pending_raf: 0,
        next_due_ms: None,
        clicked: false,
        error: None,
    }
}

fn run_resolve_geolocation(
    realm: &mut FrameJsRealm,
    epoch: u64,
    request_id: u64,
    result: axp_browser_ipc::WireGeolocationResult,
) -> TurnReply {
    run_guarded_turn(realm, epoch, empty_turn_state(), |realm, _state| {
        if let Some(r) = realm.realm.as_mut() {
            super::web_modern::resolve_geo_response(r.vm_mut(), request_id, &result);
        }
        (JsRunOutcome::default(), None, None)
    })
}

pub(super) fn panic_payload_message(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic".to_owned()
    }
}

pub(super) fn run_actor_loop(initial_epoch: u64, rx: std::sync::mpsc::Receiver<WorkerMessage>) {
    let mut epoch = initial_epoch;
    let mut realm = FrameJsRealm::new(epoch);
    while let Ok(msg) = rx.recv() {
        let reply = execute_command_on_realm(&mut realm, &mut epoch, msg.cmd);
        let _ = msg.reply.send(reply);
    }
}

impl JsRealmActor {
    /// Deliver a cross-agent `MessageEvent` into `target_frame_id` inside this realm.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn deliver_remote_message(
        &mut self,
        state: TurnState,
        target_frame_id: u64,
        source_frame_id: u64,
        source_origin: String,
        target_origin: String,
        payload: crate::js::web_std::SerializedValue,
        port_ids: Vec<u64>,
        port_peers: Vec<u64>,
        limits: JsLimits,
        base_url: Option<String>,
        fetch_cache: Arc<FetchCacheMap>,
        module_sources: Arc<HashMap<String, ModuleFetchResponse>>,
        raf_mode: RafMode,
        farbling_seed: Option<FarblingSeed>,
    ) -> (TurnState, JsRunOutcome, Option<CoreEngineError>) {
        let reply = self.send_or_run(RealmCommand::DeliverRemoteMessage {
            state,
            target_frame_id,
            source_frame_id,
            source_origin,
            target_origin,
            payload,
            port_ids,
            port_peers,
            limits,
            base_url,
            fetch_cache,
            module_sources,
            raf_mode,
            farbling_seed,
        });
        (reply.state, reply.outcome, reply.error)
    }

    /// Deliver a cross-agent `MessagePort` message into the local port matching `port_id`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn deliver_port_message(
        &mut self,
        state: TurnState,
        port_id: u64,
        payload: crate::js::web_std::SerializedValue,
        transferred_port_ids: Vec<u64>,
        transferred_port_peers: Vec<u64>,
        limits: JsLimits,
        base_url: Option<String>,
        fetch_cache: Arc<FetchCacheMap>,
        module_sources: Arc<HashMap<String, ModuleFetchResponse>>,
        raf_mode: RafMode,
        farbling_seed: Option<FarblingSeed>,
    ) -> (TurnState, JsRunOutcome, Option<CoreEngineError>) {
        let reply = self.send_or_run(RealmCommand::DeliverPortMessage {
            state,
            port_id,
            payload,
            transferred_port_ids,
            transferred_port_peers,
            limits,
            base_url,
            fetch_cache,
            module_sources,
            raf_mode,
            farbling_seed,
        });
        (reply.state, reply.outcome, reply.error)
    }

    /// Fire the `load` event on the parent's `<iframe>` element at `(iframe_slot, generation)`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn fire_iframe_onload(
        &mut self,
        state: TurnState,
        iframe_slot: u32,
        generation: u32,
        limits: JsLimits,
        base_url: Option<String>,
        fetch_cache: Arc<FetchCacheMap>,
        module_sources: Arc<HashMap<String, ModuleFetchResponse>>,
        raf_mode: RafMode,
        farbling_seed: Option<FarblingSeed>,
    ) -> (TurnState, JsRunOutcome, Option<CoreEngineError>) {
        let reply = self.send_or_run(RealmCommand::FireIframeOnload {
            state,
            iframe_slot,
            generation,
            limits,
            base_url,
            fetch_cache,
            module_sources,
            raf_mode,
            farbling_seed,
        });
        (reply.state, reply.outcome, reply.error)
    }
}

//! Dedicated persistent JS worker thread (`JsRealmActor`) keeping `ecmar::Realm` hot.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};

static NEXT_ACTOR_ID: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static LOCAL_REALMS: RefCell<HashMap<u64, FrameJsRealm>> = RefCell::new(HashMap::new());
}

use super::actor_ops::{execute_command_on_realm, run_actor_loop};
use crate::dom::SlabDom;
use crate::engine::EngineFrameTree;
use crate::error::CoreEngineError;
use crate::js::backend::{FarblingSeed, JsLimits, JsRunOutcome, RafMode};
use crate::js::dom_bridge::FetchCacheMap;
use crate::js::iframe::ChildFrameDoc;
use crate::js::modules::{ImportMap, ModuleFetchResponse};
use crate::js::realm::FrameJsRealm;
use crate::js::realm_ops::TickOutcome;

/// DOM and storage state moved into and always returned from each JS actor turn.
#[derive(Debug)]
pub(crate) struct TurnState {
    pub(crate) dom: SlabDom,
    pub(crate) local_storage: HashMap<String, String>,
    pub(crate) session_storage: HashMap<String, String>,
    pub(crate) child_frames: HashMap<u32, ChildFrameDoc>,
    pub(crate) frame_tree: EngineFrameTree,
}

pub(super) struct TurnReply {
    pub(super) state: TurnState,
    pub(super) outcome: JsRunOutcome,
    pub(super) eval_value: Option<String>,
    pub(super) pending_timers: u32,
    pub(super) pending_raf: u32,
    pub(super) next_due_ms: Option<u64>,
    pub(super) clicked: bool,
    pub(super) error: Option<CoreEngineError>,
}

pub(super) enum RealmCommand {
    EvalDocumentScripts {
        state: TurnState,
        limits: JsLimits,
        base_url: Option<String>,
        max_timer_delay_ms: Option<u64>,
        skip_modules: bool,
        fetch_cache: Arc<FetchCacheMap>,
        module_sources: Arc<HashMap<String, ModuleFetchResponse>>,
        raf_mode: RafMode,
        farbling_seed: Option<FarblingSeed>,
    },
    EvalScript {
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
    },
    EvalModuleGraph {
        state: TurnState,
        entry_url: String,
        source: String,
        limits: JsLimits,
        base_url: Option<String>,
        fetch_cache: Arc<FetchCacheMap>,
        module_sources: Arc<HashMap<String, ModuleFetchResponse>>,
        import_map: Arc<ImportMap>,
        raf_mode: RafMode,
        farbling_seed: Option<FarblingSeed>,
    },
    DispatchLifecycle {
        state: TurnState,
        limits: JsLimits,
        base_url: Option<String>,
        fetch_cache: Arc<FetchCacheMap>,
        module_sources: Arc<HashMap<String, ModuleFetchResponse>>,
        raf_mode: RafMode,
        farbling_seed: Option<FarblingSeed>,
    },
    RunChildIframe {
        state: TurnState,
        iframe_slot: u32,
        generation: u32,
        classic_scripts: Vec<String>,
        module_entries: Vec<(String, String)>,
        limits: JsLimits,
        base_url: Option<String>,
        fetch_cache: Arc<FetchCacheMap>,
        module_sources: Arc<HashMap<String, ModuleFetchResponse>>,
        import_map: Arc<ImportMap>,
        raf_mode: RafMode,
        farbling_seed: Option<FarblingSeed>,
    },
    DeliverRemoteMessage {
        state: TurnState,
        target_frame_id: u64,
        source_frame_id: u64,
        source_origin: String,
        target_origin: String,
        payload: crate::js::web_std::SerializedValue,
        port_ids: Vec<u64>,
        limits: JsLimits,
        base_url: Option<String>,
        fetch_cache: Arc<FetchCacheMap>,
        module_sources: Arc<HashMap<String, ModuleFetchResponse>>,
        raf_mode: RafMode,
        farbling_seed: Option<FarblingSeed>,
    },
    FireIframeOnload {
        state: TurnState,
        iframe_slot: u32,
        generation: u32,
        limits: JsLimits,
        base_url: Option<String>,
        fetch_cache: Arc<FetchCacheMap>,
        module_sources: Arc<HashMap<String, ModuleFetchResponse>>,
        raf_mode: RafMode,
        farbling_seed: Option<FarblingSeed>,
    },
    TickFrame {
        state: TurnState,
        advance_ms: u64,
        run_raf: bool,
        limits: JsLimits,
        base_url: Option<String>,
        fetch_cache: Arc<FetchCacheMap>,
        module_sources: Arc<HashMap<String, ModuleFetchResponse>>,
        raf_mode: RafMode,
        farbling_seed: Option<FarblingSeed>,
    },
    ClickSelector {
        state: TurnState,
        selector: String,
        limits: JsLimits,
        base_url: Option<String>,
        fetch_cache: Arc<FetchCacheMap>,
        module_sources: Arc<HashMap<String, ModuleFetchResponse>>,
        raf_mode: RafMode,
        farbling_seed: Option<FarblingSeed>,
    },
    DispatchDomEvent {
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
    },
    RecordUserActivation {
        now_ms: u64,
    },
    SetAutoplayOverride {
        origin: String,
        decision: axp_browser_proto::PermissionDecision,
    },
    ResolveGeolocation {
        request_id: u64,
        result: axp_browser_ipc::WireGeolocationResult,
    },
    ResetEpoch {
        new_epoch: u64,
    },
}

pub(super) struct WorkerMessage {
    pub(super) cmd: RealmCommand,
    pub(super) reply: mpsc::SyncSender<TurnReply>,
}

impl RealmCommand {
    fn into_state(self) -> Option<TurnState> {
        match self {
            Self::EvalDocumentScripts { state, .. }
            | Self::EvalScript { state, .. }
            | Self::EvalModuleGraph { state, .. }
            | Self::DispatchLifecycle { state, .. }
            | Self::RunChildIframe { state, .. }
            | Self::DeliverRemoteMessage { state, .. }
            | Self::FireIframeOnload { state, .. }
            | Self::TickFrame { state, .. }
            | Self::ClickSelector { state, .. }
            | Self::DispatchDomEvent { state, .. } => Some(state),
            Self::RecordUserActivation { .. }
            | Self::SetAutoplayOverride { .. }
            | Self::ResolveGeolocation { .. }
            | Self::ResetEpoch { .. } => None,
        }
    }
}

pub(super) fn empty_turn_state() -> TurnState {
    TurnState {
        dom: SlabDom::new(),
        local_storage: HashMap::new(),
        session_storage: HashMap::new(),
        child_frames: HashMap::new(),
        frame_tree: EngineFrameTree::default(),
    }
}

/// Strictly `Send` handle to a lazily spawned per-frame JS worker thread.
///
/// Falls back to a persistent thread-local realm when OS thread spawning fails
/// (for example inside a seccomp-bpf sandboxed renderer child returning `EPERM`).
pub(crate) struct JsRealmActor {
    actor_id: u64,
    epoch: u64,
    use_thread_local: bool,
    tx: Option<mpsc::SyncSender<WorkerMessage>>,
    thread: Option<JoinHandle<()>>,
}

impl fmt::Debug for JsRealmActor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JsRealmActor")
            .field("actor_id", &self.actor_id)
            .field("epoch", &self.epoch)
            .field("use_thread_local", &self.use_thread_local)
            .field("alive", &self.tx.is_some())
            .finish()
    }
}

impl Drop for JsRealmActor {
    fn drop(&mut self) {
        if self.use_thread_local {
            let actor_id = self.actor_id;
            LOCAL_REALMS.with(|realms| {
                if let Ok(mut map) = realms.try_borrow_mut() {
                    map.remove(&actor_id);
                }
            });
            return;
        }
        self.tx.take();
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl JsRealmActor {
    /// Create a lazy actor handle bound to `document_epoch` without spawning a thread yet.
    pub(crate) fn new(document_epoch: u64) -> Self {
        Self {
            actor_id: NEXT_ACTOR_ID.fetch_add(1, Ordering::Relaxed),
            epoch: document_epoch,
            use_thread_local: false,
            tx: None,
            thread: None,
        }
    }

    fn reset_worker(&mut self) {
        self.tx.take();
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }

    fn ensure_spawned(&mut self) -> Option<&mpsc::SyncSender<WorkerMessage>> {
        if self.use_thread_local {
            return None;
        }
        if self.tx.is_none() {
            let (tx, rx) = mpsc::sync_channel::<WorkerMessage>(1);
            let epoch = self.epoch;
            match thread::Builder::new()
                .name(format!("axp-js-realm-{epoch}"))
                .spawn(move || run_actor_loop(epoch, rx))
            {
                Ok(handle) => {
                    self.tx = Some(tx);
                    self.thread = Some(handle);
                }
                Err(_) => {
                    self.use_thread_local = true;
                    return None;
                }
            }
        }
        self.tx.as_ref()
    }

    fn execute_local(&mut self, cmd: RealmCommand) -> TurnReply {
        let actor_id = self.actor_id;
        let mut epoch = self.epoch;
        let reply = LOCAL_REALMS.with(|realms| {
            let Ok(mut map) = realms.try_borrow_mut() else {
                let recovered = cmd.into_state().unwrap_or_else(empty_turn_state);
                return TurnReply {
                    state: recovered,
                    outcome: JsRunOutcome::default(),
                    eval_value: None,
                    pending_timers: 0,
                    pending_raf: 0,
                    next_due_ms: None,
                    clicked: false,
                    error: Some(CoreEngineError::Script(
                        "thread-local JS realm already borrowed".to_owned(),
                    )),
                };
            };
            let realm = map
                .entry(actor_id)
                .or_insert_with(|| FrameJsRealm::new(epoch));
            execute_command_on_realm(realm, &mut epoch, cmd)
        });
        self.epoch = epoch;
        reply
    }

    fn send_or_run(&mut self, cmd: RealmCommand) -> TurnReply {
        if self.ensure_spawned().is_none() {
            return self.execute_local(cmd);
        }
        let Some(tx) = self.tx.as_ref() else {
            return self.execute_local(cmd);
        };
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        let msg = WorkerMessage {
            cmd,
            reply: reply_tx,
        };
        if let Err(mpsc::SendError(msg)) = tx.send(msg) {
            let recovered = msg.cmd.into_state().unwrap_or_else(empty_turn_state);
            self.reset_worker();
            return TurnReply {
                state: recovered,
                outcome: JsRunOutcome::default(),
                eval_value: None,
                pending_timers: 0,
                pending_raf: 0,
                next_due_ms: None,
                clicked: false,
                error: Some(CoreEngineError::Script(
                    "JS realm actor thread stopped unexpectedly".to_owned(),
                )),
            };
        }
        match reply_rx.recv() {
            Ok(reply) => reply,
            Err(_) => {
                self.reset_worker();
                TurnReply {
                    state: empty_turn_state(),
                    outcome: JsRunOutcome::default(),
                    eval_value: None,
                    pending_timers: 0,
                    pending_raf: 0,
                    next_due_ms: None,
                    clicked: false,
                    error: Some(CoreEngineError::Script(
                        "JS realm actor disconnected before replying".to_owned(),
                    )),
                }
            }
        }
    }

    /// Execute document scripts inside the persistent realm, preserving partial side effects on error.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn eval_document_scripts(
        &mut self,
        state: TurnState,
        limits: JsLimits,
        base_url: Option<String>,
        max_timer_delay_ms: Option<u64>,
        skip_modules: bool,
        fetch_cache: Arc<FetchCacheMap>,
        module_sources: Arc<HashMap<String, ModuleFetchResponse>>,
        raf_mode: RafMode,
        farbling_seed: Option<FarblingSeed>,
    ) -> (TurnState, JsRunOutcome, Option<CoreEngineError>) {
        let reply = self.send_or_run(RealmCommand::EvalDocumentScripts {
            state,
            limits,
            base_url,
            max_timer_delay_ms,
            skip_modules,
            fetch_cache,
            module_sources,
            raf_mode,
            farbling_seed,
        });
        (reply.state, reply.outcome, reply.error)
    }

    /// Evaluate an ad-hoc script inside the persistent realm and always return `TurnState`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn eval_script(
        &mut self,
        state: TurnState,
        script: String,
        limits: JsLimits,
        base_url: Option<String>,
        fetch_cache: Arc<FetchCacheMap>,
        module_sources: Arc<HashMap<String, ModuleFetchResponse>>,
        import_map: Arc<ImportMap>,
        raf_mode: RafMode,
        farbling_seed: Option<FarblingSeed>,
    ) -> (TurnState, Result<JsRunOutcome, CoreEngineError>) {
        let reply = self.send_or_run(RealmCommand::EvalScript {
            state,
            script,
            limits,
            base_url,
            fetch_cache,
            module_sources,
            import_map,
            raf_mode,
            farbling_seed,
            drain_timers: false,
        });
        let result = match reply.error {
            Some(err) => Err(err),
            None => Ok(reply.outcome),
        };
        (reply.state, result)
    }

    /// Evaluate a REPL expression inside the persistent realm, preserving partial side effects.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn eval_script_with_value(
        &mut self,
        state: TurnState,
        script: String,
        limits: JsLimits,
        base_url: Option<String>,
        fetch_cache: Arc<FetchCacheMap>,
        module_sources: Arc<HashMap<String, ModuleFetchResponse>>,
        import_map: Arc<ImportMap>,
        raf_mode: RafMode,
        farbling_seed: Option<FarblingSeed>,
    ) -> (TurnState, JsRunOutcome, Result<String, CoreEngineError>) {
        let reply = self.send_or_run(RealmCommand::EvalScript {
            state,
            script,
            limits,
            base_url,
            fetch_cache,
            module_sources,
            import_map,
            raf_mode,
            farbling_seed,
            drain_timers: true,
        });
        let result = match reply.error {
            Some(err) => Err(err),
            None => Ok(reply.eval_value.unwrap_or_else(|| "undefined".to_owned())),
        };
        (reply.state, reply.outcome, result)
    }

    /// Dispatch a DOM event inside the persistent realm and always return `TurnState`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn dispatch_dom_event(
        &mut self,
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
    ) -> (TurnState, Result<JsRunOutcome, CoreEngineError>) {
        if !self.use_thread_local && self.tx.is_none() {
            return (state, Ok(JsRunOutcome::default()));
        }
        let reply = self.send_or_run(RealmCommand::DispatchDomEvent {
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
        });
        let result = match reply.error {
            Some(err) => Err(err),
            None => Ok(reply.outcome),
        };
        (reply.state, result)
    }

    /// Evaluate an ES module source graph using pre-fetched `module_sources`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn eval_module_graph(
        &mut self,
        state: TurnState,
        entry_url: String,
        source: String,
        limits: JsLimits,
        base_url: Option<String>,
        fetch_cache: Arc<FetchCacheMap>,
        module_sources: Arc<HashMap<String, ModuleFetchResponse>>,
        import_map: Arc<ImportMap>,
        raf_mode: RafMode,
        farbling_seed: Option<FarblingSeed>,
    ) -> (TurnState, JsRunOutcome, Option<CoreEngineError>) {
        let reply = self.send_or_run(RealmCommand::EvalModuleGraph {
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
        });
        (reply.state, reply.outcome, reply.error)
    }

    /// Dispatch `DOMContentLoaded` and `window` `load` (`<body onload>`) inside the persistent realm.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn dispatch_lifecycle(
        &mut self,
        state: TurnState,
        limits: JsLimits,
        base_url: Option<String>,
        fetch_cache: Arc<FetchCacheMap>,
        module_sources: Arc<HashMap<String, ModuleFetchResponse>>,
        raf_mode: RafMode,
        farbling_seed: Option<FarblingSeed>,
    ) -> (TurnState, JsRunOutcome, Option<CoreEngineError>) {
        let reply = self.send_or_run(RealmCommand::DispatchLifecycle {
            state,
            limits,
            base_url,
            fetch_cache,
            module_sources,
            raf_mode,
            farbling_seed,
        });
        (reply.state, reply.outcome, reply.error)
    }

    /// Execute a same-origin child `<iframe>`'s scripts inside the parent realm
    /// and dispatch child `DOMContentLoaded` + `load` and parent `iframe.onload`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn run_child_iframe(
        &mut self,
        state: TurnState,
        iframe_slot: u32,
        generation: u32,
        classic_scripts: Vec<String>,
        module_entries: Vec<(String, String)>,
        limits: JsLimits,
        base_url: Option<String>,
        fetch_cache: Arc<FetchCacheMap>,
        module_sources: Arc<HashMap<String, ModuleFetchResponse>>,
        import_map: Arc<ImportMap>,
        raf_mode: RafMode,
        farbling_seed: Option<FarblingSeed>,
    ) -> (TurnState, JsRunOutcome, Option<CoreEngineError>) {
        let reply = self.send_or_run(RealmCommand::RunChildIframe {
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
        });
        (reply.state, reply.outcome, reply.error)
    }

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

    /// Advance due timers by `advance_ms` and optionally fire one `requestAnimationFrame` wave.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn tick_frame(
        &mut self,
        state: TurnState,
        advance_ms: u64,
        run_raf: bool,
        limits: JsLimits,
        base_url: Option<String>,
        fetch_cache: Arc<FetchCacheMap>,
        module_sources: Arc<HashMap<String, ModuleFetchResponse>>,
        raf_mode: RafMode,
        farbling_seed: Option<FarblingSeed>,
    ) -> (TurnState, TickOutcome, Option<CoreEngineError>) {
        let reply = self.send_or_run(RealmCommand::TickFrame {
            state,
            advance_ms,
            run_raf,
            limits,
            base_url,
            fetch_cache,
            module_sources,
            raf_mode,
            farbling_seed,
        });
        (
            reply.state,
            TickOutcome {
                outcome: reply.outcome,
                pending_timers: reply.pending_timers,
                pending_raf: reply.pending_raf,
                next_due_ms: reply.next_due_ms,
            },
            reply.error,
        )
    }

    /// Click the first element matching CSS `selector`, running inline `onclick` and `"click"` event.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn click_selector(
        &mut self,
        state: TurnState,
        selector: String,
        limits: JsLimits,
        base_url: Option<String>,
        fetch_cache: Arc<FetchCacheMap>,
        module_sources: Arc<HashMap<String, ModuleFetchResponse>>,
        raf_mode: RafMode,
        farbling_seed: Option<FarblingSeed>,
    ) -> (TurnState, JsRunOutcome, bool, Option<CoreEngineError>) {
        let reply = self.send_or_run(RealmCommand::ClickSelector {
            state,
            selector,
            limits,
            base_url,
            fetch_cache,
            module_sources,
            raf_mode,
            farbling_seed,
        });
        (reply.state, reply.outcome, reply.clicked, reply.error)
    }

    /// Record a transient user activation timestamp in the realm's autoplay state.
    pub(crate) fn record_user_activation(&mut self, now_ms: u64) {
        if !self.use_thread_local && self.tx.is_none() {
            return;
        }
        let _ = self.send_or_run(RealmCommand::RecordUserActivation { now_ms });
    }

    /// Set or replace the autoplay permission override for `origin` in the realm.
    pub(crate) fn set_autoplay_override(
        &mut self,
        origin: String,
        decision: axp_browser_proto::PermissionDecision,
    ) {
        if !self.use_thread_local && self.tx.is_none() {
            return;
        }
        let _ = self.send_or_run(RealmCommand::SetAutoplayOverride { origin, decision });
    }

    /// Resolve a pending geolocation callback in the realm with a host IPC result.
    pub(crate) fn resolve_geolocation(
        &mut self,
        request_id: u64,
        result: axp_browser_ipc::WireGeolocationResult,
    ) {
        if !self.use_thread_local && self.tx.is_none() {
            return;
        }
        let _ = self.send_or_run(RealmCommand::ResolveGeolocation { request_id, result });
    }

    /// Reset the realm context for `new_epoch`, clearing all globals and listeners.
    pub(crate) fn reset_epoch(&mut self, new_epoch: u64) {
        self.epoch = new_epoch;
        if self.use_thread_local {
            let actor_id = self.actor_id;
            LOCAL_REALMS.with(|realms| {
                if let Ok(mut map) = realms.try_borrow_mut() {
                    map.insert(actor_id, FrameJsRealm::new(new_epoch));
                }
            });
            return;
        }
        if let Some(tx) = self.tx.as_ref() {
            let (reply_tx, reply_rx) = mpsc::sync_channel(1);
            if tx
                .send(WorkerMessage {
                    cmd: RealmCommand::ResetEpoch { new_epoch },
                    reply: reply_tx,
                })
                .is_ok()
            {
                let _ = reply_rx.recv();
            }
        }
    }
}

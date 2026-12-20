//! Dedicated persistent JS worker thread (`JsRealmActor`) keeping `boa_engine::Context` hot.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};

static NEXT_ACTOR_ID: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static LOCAL_REALMS: RefCell<HashMap<u64, FrameJsRealm>> = RefCell::new(HashMap::new());
}

use crate::dom::SlabDom;
use crate::error::CoreEngineError;
use crate::js::backend::{FarblingSeed, JsFetchResponse, JsLimits, JsRunOutcome, RafMode};
use crate::js::dom_bridge::FetchCacheKey;
use crate::js::modules::ModuleFetchResponse;
use crate::js::realm::FrameJsRealm;

/// DOM and storage state moved into and always returned from each JS actor turn.
#[derive(Debug)]
pub(crate) struct TurnState {
    pub(crate) dom: SlabDom,
    pub(crate) local_storage: HashMap<String, String>,
    pub(crate) session_storage: HashMap<String, String>,
}

struct TurnReply {
    state: TurnState,
    outcome: JsRunOutcome,
    eval_value: Option<String>,
    error: Option<CoreEngineError>,
}

enum RealmCommand {
    EvalDocumentScripts {
        state: TurnState,
        limits: JsLimits,
        base_url: Option<String>,
        max_timer_delay_ms: Option<u64>,
        fetch_cache: HashMap<FetchCacheKey, JsFetchResponse>,
        module_sources: HashMap<String, ModuleFetchResponse>,
        raf_mode: RafMode,
        farbling_seed: Option<FarblingSeed>,
    },
    EvalScript {
        state: TurnState,
        script: String,
        limits: JsLimits,
        base_url: Option<String>,
        fetch_cache: HashMap<FetchCacheKey, JsFetchResponse>,
        module_sources: HashMap<String, ModuleFetchResponse>,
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
        fetch_cache: HashMap<FetchCacheKey, JsFetchResponse>,
        raf_mode: RafMode,
        farbling_seed: Option<FarblingSeed>,
    },
    ResetEpoch {
        new_epoch: u64,
    },
}

struct WorkerMessage {
    cmd: RealmCommand,
    reply: mpsc::SyncSender<TurnReply>,
}

impl RealmCommand {
    fn into_state(self) -> Option<TurnState> {
        match self {
            Self::EvalDocumentScripts { state, .. }
            | Self::EvalScript { state, .. }
            | Self::DispatchDomEvent { state, .. } => Some(state),
            Self::ResetEpoch { .. } => None,
        }
    }
}

fn empty_turn_state() -> TurnState {
    TurnState {
        dom: SlabDom::new(),
        local_storage: HashMap::new(),
        session_storage: HashMap::new(),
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
        fetch_cache: HashMap<FetchCacheKey, JsFetchResponse>,
        module_sources: HashMap<String, ModuleFetchResponse>,
        raf_mode: RafMode,
        farbling_seed: Option<FarblingSeed>,
    ) -> (TurnState, JsRunOutcome, Option<CoreEngineError>) {
        let reply = self.send_or_run(RealmCommand::EvalDocumentScripts {
            state,
            limits,
            base_url,
            max_timer_delay_ms,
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
        fetch_cache: HashMap<FetchCacheKey, JsFetchResponse>,
        module_sources: HashMap<String, ModuleFetchResponse>,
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
            raf_mode,
            farbling_seed,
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
        fetch_cache: HashMap<FetchCacheKey, JsFetchResponse>,
        module_sources: HashMap<String, ModuleFetchResponse>,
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
            raf_mode,
            farbling_seed,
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
        fetch_cache: HashMap<FetchCacheKey, JsFetchResponse>,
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

fn panic_payload_message(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic".to_owned()
    }
}

fn run_guarded_turn(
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
            f(realm, state)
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
        error,
    }
}

fn apply_turn_config(
    realm: &mut FrameJsRealm,
    raf_mode: RafMode,
    module_sources: HashMap<String, ModuleFetchResponse>,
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
    fetch_cache: HashMap<FetchCacheKey, JsFetchResponse>,
    module_sources: HashMap<String, ModuleFetchResponse>,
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
    fetch_cache: HashMap<FetchCacheKey, JsFetchResponse>,
    module_sources: HashMap<String, ModuleFetchResponse>,
    raf_mode: RafMode,
    farbling_seed: Option<FarblingSeed>,
) -> TurnReply {
    run_guarded_turn(realm, epoch, state, |realm, state| {
        apply_turn_config(realm, raf_mode, module_sources, farbling_seed);
        let (outcome, result) = realm.eval_script_with_value(
            &mut state.dom,
            &script,
            limits,
            base_url.as_deref(),
            Some((&mut state.local_storage, &mut state.session_storage)),
            &fetch_cache,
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
    fetch_cache: HashMap<FetchCacheKey, JsFetchResponse>,
    raf_mode: RafMode,
    farbling_seed: Option<FarblingSeed>,
) -> TurnReply {
    run_guarded_turn(realm, epoch, state, |realm, state| {
        apply_turn_config(realm, raf_mode, HashMap::new(), farbling_seed);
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
        realm.reset_for_epoch(new_epoch);
    }));
    if res.is_err() {
        *realm = FrameJsRealm::new(new_epoch);
    }
    TurnReply {
        state: empty_turn_state(),
        outcome: JsRunOutcome::default(),
        eval_value: None,
        error: None,
    }
}

fn execute_command_on_realm(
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
            raf_mode,
            farbling_seed,
        } => run_eval_script(
            realm,
            *epoch,
            state,
            script,
            limits,
            base_url,
            fetch_cache,
            module_sources,
            raf_mode,
            farbling_seed,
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
        RealmCommand::ResetEpoch { new_epoch } => run_reset_epoch(realm, epoch, new_epoch),
    }
}

fn run_actor_loop(initial_epoch: u64, rx: mpsc::Receiver<WorkerMessage>) {
    let mut epoch = initial_epoch;
    let mut realm = FrameJsRealm::new(epoch);
    while let Ok(msg) = rx.recv() {
        let reply = execute_command_on_realm(&mut realm, &mut epoch, msg.cmd);
        let _ = msg.reply.send(reply);
    }
}

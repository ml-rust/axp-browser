//! Event-driven Manifest V3 background service worker runtime backed by `boa_engine`.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use axp_browser_proto::{ExtensionId, ext_capability_name};
use boa_engine::context::ContextBuilder;
use boa_engine::job::{GenericJob, Job, JobExecutor, PromiseJob};
use boa_engine::object::FunctionObjectBuilder;
use boa_engine::{
    Context, Finalize, JsData, JsNativeError, JsObject, JsResult, JsValue, NativeFunction, Source,
    Trace,
};
use serde_json::Value;

use crate::broker::MAX_EXT_STORAGE_BYTES;
use crate::error::ExtError;
use crate::mv3::DnrRule;
use crate::sw_apis::{SwBridgeData, install_extension_apis};

/// Execution, recursion, and storage quotas enforced on an MV3 background service worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServiceWorkerLimits {
    /// Maximum loop iterations per evaluation or message dispatch.
    pub max_loop_iterations: u64,
    /// Maximum JS call recursion depth.
    pub max_recursion_depth: usize,
    /// Maximum VM value stack size.
    pub max_stack_size: usize,
    /// Maximum `chrome.runtime.onMessage` listeners registered.
    pub max_listeners: usize,
    /// Maximum cumulative `storage.local` calls allowed per worker lifetime.
    pub max_storage_ops: usize,
    /// Maximum microtask job drains after each turn.
    pub max_microtasks: usize,
}

impl Default for ServiceWorkerLimits {
    fn default() -> Self {
        Self {
            max_loop_iterations: 50_000,
            max_recursion_depth: 64,
            max_stack_size: 4_096,
            max_listeners: 32,
            max_storage_ops: 128,
            max_microtasks: 256,
        }
    }
}

pub(crate) struct SwBridgeState {
    pub(crate) extension_id: ExtensionId,
    pub(crate) granted_capabilities: HashSet<String>,
    pub(crate) storage: BTreeMap<String, String>,
    pub(crate) storage_used_bytes: usize,
    pub(crate) dnr_rules: Vec<DnrRule>,
    pub(crate) dnr_dirty: bool,
    pub(crate) message_listeners: Vec<JsObject>,
    pub(crate) active_tabs: Vec<Value>,
    pub(crate) outbound_tab_messages: Vec<(u64, Value)>,
    pub(crate) limits: ServiceWorkerLimits,
    pub(crate) storage_ops: usize,
}

impl SwBridgeState {
    pub(crate) fn check_capability(&self, action: &str) -> Result<(), ExtError> {
        let full = ext_capability_name(&self.extension_id, action)?;
        if !self.granted_capabilities.contains(&full) {
            return Err(ExtError::CapabilityDenied(full));
        }
        Ok(())
    }

    pub(crate) fn bump_storage_op(&mut self) -> Result<(), ExtError> {
        if self.storage_ops >= self.limits.max_storage_ops {
            return Err(ExtError::JsRuntime(format!(
                "service worker storage operation quota exceeded ({})",
                self.limits.max_storage_ops
            )));
        }
        self.storage_ops = self.storage_ops.saturating_add(1);
        Ok(())
    }

    pub(crate) fn write_storage(&mut self, key: String, value: String) -> Result<(), ExtError> {
        let previous_bytes = self
            .storage
            .get(&key)
            .map_or(0, |existing| key.len().saturating_add(existing.len()));
        let incoming_bytes = key.len().saturating_add(value.len());
        let next_total = self
            .storage_used_bytes
            .saturating_sub(previous_bytes)
            .saturating_add(incoming_bytes);
        if next_total > MAX_EXT_STORAGE_BYTES {
            return Err(ExtError::StorageQuotaExceeded(format!(
                "extension `{}` requires {next_total} bytes (max {MAX_EXT_STORAGE_BYTES})",
                self.extension_id
            )));
        }
        self.storage.insert(key, value);
        self.storage_used_bytes = next_total;
        Ok(())
    }

    pub(crate) fn remove_storage(&mut self, key: &str) {
        if let Some(removed) = self.storage.remove(key) {
            let entry_bytes = key.len().saturating_add(removed.len());
            self.storage_used_bytes = self.storage_used_bytes.saturating_sub(entry_bytes);
        }
    }

    pub(crate) fn clear_storage(&mut self) {
        self.storage.clear();
        self.storage_used_bytes = 0;
    }
}

const SW_ACTOR_REPLY_TIMEOUT: Duration = Duration::from_secs(5);

struct BoundedJobExecutor {
    max_jobs: usize,
    promise_jobs: RefCell<VecDeque<PromiseJob>>,
    generic_jobs: RefCell<VecDeque<GenericJob>>,
}

impl BoundedJobExecutor {
    fn new(max_jobs: usize) -> Self {
        Self {
            max_jobs,
            promise_jobs: RefCell::new(VecDeque::new()),
            generic_jobs: RefCell::new(VecDeque::new()),
        }
    }

    fn clear(&self) {
        self.promise_jobs.borrow_mut().clear();
        self.generic_jobs.borrow_mut().clear();
    }

    fn pop_next(&self) -> Option<Job> {
        if let Some(p) = self.promise_jobs.borrow_mut().pop_front() {
            return Some(Job::PromiseJob(p));
        }
        self.generic_jobs
            .borrow_mut()
            .pop_front()
            .map(Job::GenericJob)
    }
}

impl JobExecutor for BoundedJobExecutor {
    fn enqueue_job(self: Rc<Self>, job: Job, _context: &mut Context) {
        match job {
            Job::PromiseJob(p) => self.promise_jobs.borrow_mut().push_back(p),
            Job::GenericJob(g) => self.generic_jobs.borrow_mut().push_back(g),
            _ => {}
        }
    }

    fn run_jobs(self: Rc<Self>, context: &mut Context) -> JsResult<()> {
        let mut executed = 0usize;
        while let Some(job) = self.pop_next() {
            if executed >= self.max_jobs {
                self.clear();
                return Err(JsNativeError::range()
                    .with_message(format!(
                        "service worker microtask limit exceeded ({})",
                        self.max_jobs
                    ))
                    .into());
            }
            executed = executed.saturating_add(1);
            let res = match job {
                Job::PromiseJob(p) => p.call(context),
                Job::GenericJob(g) => g.call(context),
                _ => Ok(JsValue::undefined()),
            };
            if let Err(err) = res {
                self.clear();
                return Err(err);
            }
        }
        context.clear_kept_objects();
        Ok(())
    }
}

/// Event-driven MV3 background service worker runtime isolated inside its own `boa_engine::Context`.
pub struct Mv3ServiceWorker {
    context: Context,
    state: Rc<RefCell<SwBridgeState>>,
}

impl Mv3ServiceWorker {
    /// Construct a new service worker runtime for `extension_id`.
    pub fn new(
        extension_id: ExtensionId,
        granted_capabilities: HashSet<String>,
        initial_dnr_rules: Vec<DnrRule>,
        limits: ServiceWorkerLimits,
    ) -> Result<Self, ExtError> {
        let executor = Rc::new(BoundedJobExecutor::new(limits.max_microtasks));
        let mut context = ContextBuilder::new()
            .job_executor(executor)
            .build()
            .map_err(|err| ExtError::JsRuntime(err.to_string()))?;
        context
            .runtime_limits_mut()
            .set_loop_iteration_limit(limits.max_loop_iterations);
        context
            .runtime_limits_mut()
            .set_recursion_limit(limits.max_recursion_depth);
        context
            .runtime_limits_mut()
            .set_stack_size_limit(limits.max_stack_size);

        let state = Rc::new(RefCell::new(SwBridgeState {
            extension_id,
            granted_capabilities,
            storage: BTreeMap::new(),
            storage_used_bytes: 0,
            dnr_rules: initial_dnr_rules,
            dnr_dirty: false,
            message_listeners: Vec::new(),
            active_tabs: Vec::new(),
            outbound_tab_messages: Vec::new(),
            limits,
            storage_ops: 0,
        }));
        install_extension_apis(&mut context, Rc::clone(&state))
            .map_err(|err| ExtError::JsRuntime(err.to_string()))?;

        Ok(Self { context, state })
    }

    /// Evaluate the service worker script source and drain bounded microtasks.
    pub fn evaluate(&mut self, script: &str) -> Result<(), ExtError> {
        self.context
            .eval(Source::from_bytes(script.as_bytes()))
            .map_err(|err| ExtError::JsRuntime(err.to_string()))?;
        self.drain_jobs()
    }

    /// Dispatch a message to registered `chrome.runtime.onMessage` listeners.
    ///
    /// Returns the first reply passed to `sendResponse(payload)` or returned directly
    /// from a listener.
    pub fn dispatch_message(
        &mut self,
        message: Value,
        sender: Value,
    ) -> Result<Option<Value>, ExtError> {
        let reply = dispatch_message_to_listeners(&mut self.context, message, sender)
            .map_err(|err| ExtError::JsRuntime(err.to_string()))?;
        self.drain_jobs()?;
        Ok(reply)
    }

    /// Replace the active tab metadata snapshot visible to `chrome.tabs.query`.
    pub fn set_tabs(&mut self, tabs: Vec<Value>) {
        self.state.borrow_mut().active_tabs = tabs;
    }

    /// Replace the service worker's `storage.local` contents from broker storage.
    pub fn sync_storage_from_broker(&mut self, entries: BTreeMap<String, String>) {
        let used_bytes = entries.iter().fold(0usize, |acc, (k, v)| {
            acc.saturating_add(k.len()).saturating_add(v.len())
        });
        let mut state = self.state.borrow_mut();
        state.storage = entries;
        state.storage_used_bytes = used_bytes;
    }

    /// Clone the current `storage.local` contents for broker synchronization.
    #[must_use]
    pub fn storage_snapshot(&self) -> BTreeMap<String, String> {
        self.state.borrow().storage.clone()
    }

    /// Drain queued `(tab_id, message)` payloads emitted via `chrome.tabs.sendMessage`.
    pub fn take_outbound_tab_messages(&mut self) -> Vec<(u64, Value)> {
        std::mem::take(&mut self.state.borrow_mut().outbound_tab_messages)
    }

    /// Return the updated DNR ruleset if `updateDynamicRules` modified it since the last call.
    pub fn take_dnr_update(&mut self) -> Option<Vec<DnrRule>> {
        let mut state = self.state.borrow_mut();
        if !state.dnr_dirty {
            return None;
        }
        state.dnr_dirty = false;
        Some(state.dnr_rules.clone())
    }

    /// Return the current dynamic DNR rules held by the service worker.
    #[must_use]
    pub fn dnr_rules(&self) -> Vec<DnrRule> {
        self.state.borrow().dnr_rules.clone()
    }

    fn drain_jobs(&mut self) -> Result<(), ExtError> {
        self.context
            .run_jobs()
            .map_err(|err| ExtError::JsRuntime(err.to_string()))
    }
}

#[derive(Clone, Trace, Finalize, JsData)]
struct ReplySlotData {
    #[unsafe_ignore_trace]
    slot: Rc<RefCell<Option<Value>>>,
}

fn send_response_callback(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let first = args.first().cloned().unwrap_or_else(JsValue::undefined);
    let json = first.to_json(context)?;
    if let Some(data) = context.get_data::<ReplySlotData>() {
        let mut guard = data.slot.borrow_mut();
        if guard.is_none() {
            *guard = Some(json.unwrap_or(Value::Null));
        }
    }
    Ok(JsValue::undefined())
}

pub(crate) fn dispatch_message_to_listeners(
    context: &mut Context,
    message: Value,
    sender: Value,
) -> JsResult<Option<Value>> {
    let listeners = {
        let Some(data) = context.get_data::<SwBridgeData>() else {
            return Err(JsNativeError::error()
                .with_message("service worker bridge unavailable")
                .into());
        };
        let state = data.inner.borrow();
        state.message_listeners.clone()
    };
    if listeners.is_empty() {
        return Ok(None);
    }

    let msg_js = JsValue::from_json(&message, context)?;
    let sender_js = JsValue::from_json(&sender, context)?;
    let captured_reply: Rc<RefCell<Option<Value>>> = Rc::new(RefCell::new(None));
    let prev_reply = context.insert_data(ReplySlotData {
        slot: Rc::clone(&captured_reply),
    });

    let loop_res = (|| -> JsResult<()> {
        for listener in listeners {
            let send_response = FunctionObjectBuilder::new(
                context.realm(),
                NativeFunction::from_fn_ptr(send_response_callback),
            )
            .length(1)
            .build();

            let ret = listener.call(
                &JsValue::undefined(),
                &[msg_js.clone(), sender_js.clone(), send_response.into()],
                context,
            )?;
            if captured_reply.borrow().is_none() && !ret.is_undefined() && !ret.is_boolean() {
                let json = ret.to_json(context)?;
                if let Some(val) = json {
                    *captured_reply.borrow_mut() = Some(val);
                }
            }
            if captured_reply.borrow().is_some() {
                break;
            }
        }
        Ok(())
    })();

    match prev_reply {
        Some(prev) => {
            context.insert_data(*prev);
        }
        None => {
            let _ = context.remove_data::<ReplySlotData>();
        }
    }
    loop_res?;

    let out = captured_reply.borrow().clone();
    Ok(out)
}

type SwSnapshot = (BTreeMap<String, String>, Option<Vec<DnrRule>>);

enum SwActorCmd {
    SyncStorage(BTreeMap<String, String>),
    DispatchMessage {
        message: Value,
        sender: Value,
        reply: mpsc::SyncSender<Result<Option<Value>, ExtError>>,
    },
    Snapshot {
        reply: mpsc::SyncSender<SwSnapshot>,
    },
    TakeOutboundTabMessages {
        reply: mpsc::SyncSender<Vec<(u64, Value)>>,
    },
}

/// `Send` handle running a persistent [`Mv3ServiceWorker`] on a dedicated thread.
///
/// Shuts down cleanly when dropped.
pub(crate) struct ServiceWorkerActor {
    tx: mpsc::Sender<SwActorCmd>,
    join: Option<thread::JoinHandle<()>>,
}

impl ServiceWorkerActor {
    pub(crate) fn spawn(
        extension_id: ExtensionId,
        granted_capabilities: HashSet<String>,
        initial_dnr_rules: Vec<DnrRule>,
        limits: ServiceWorkerLimits,
        script: String,
    ) -> Result<Self, ExtError> {
        let (tx, rx) = mpsc::channel::<SwActorCmd>();
        let (init_tx, init_rx) = mpsc::sync_channel::<Result<(), ExtError>>(1);
        let thread_name = format!("axp-ext-sw-{}", extension_id.as_str());
        let join = thread::Builder::new()
            .name(thread_name)
            .spawn(move || {
                let mut worker = match Mv3ServiceWorker::new(
                    extension_id,
                    granted_capabilities,
                    initial_dnr_rules,
                    limits,
                ) {
                    Ok(w) => w,
                    Err(err) => {
                        let _ = init_tx.send(Err(err));
                        return;
                    }
                };
                if let Err(err) = worker.evaluate(&script) {
                    let _ = init_tx.send(Err(err));
                    return;
                }
                let _ = init_tx.send(Ok(()));
                while let Ok(cmd) = rx.recv() {
                    match cmd {
                        SwActorCmd::SyncStorage(entries) => {
                            worker.sync_storage_from_broker(entries);
                        }
                        SwActorCmd::DispatchMessage {
                            message,
                            sender,
                            reply,
                        } => {
                            let _ = reply.send(worker.dispatch_message(message, sender));
                        }
                        SwActorCmd::Snapshot { reply } => {
                            let _ =
                                reply.send((worker.storage_snapshot(), worker.take_dnr_update()));
                        }
                        SwActorCmd::TakeOutboundTabMessages { reply } => {
                            let _ = reply.send(worker.take_outbound_tab_messages());
                        }
                    }
                }
            })
            .map_err(|err| ExtError::JsRuntime(format!("spawn service worker thread: {err}")))?;

        match init_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                tx,
                join: Some(join),
            }),
            Ok(Err(err)) => {
                drop(tx);
                let _ = join.join();
                Err(err)
            }
            Err(_) => {
                drop(tx);
                let _ = join.join();
                Err(ExtError::JsRuntime(
                    "service worker thread terminated during init".to_owned(),
                ))
            }
        }
    }

    pub(crate) fn sync_storage(&self, entries: BTreeMap<String, String>) {
        let _ = self.tx.send(SwActorCmd::SyncStorage(entries));
    }

    pub(crate) fn dispatch_message(
        &self,
        message: Value,
        sender: Value,
    ) -> Result<Option<Value>, ExtError> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.tx
            .send(SwActorCmd::DispatchMessage {
                message,
                sender,
                reply: reply_tx,
            })
            .map_err(|_| ExtError::JsRuntime("service worker thread stopped".to_owned()))?;
        reply_rx
            .recv_timeout(SW_ACTOR_REPLY_TIMEOUT)
            .map_err(|err| match err {
                mpsc::RecvTimeoutError::Timeout => {
                    ExtError::JsRuntime("service worker dispatch timed out".to_owned())
                }
                mpsc::RecvTimeoutError::Disconnected => {
                    ExtError::JsRuntime("service worker thread dropped reply".to_owned())
                }
            })?
    }

    pub(crate) fn snapshot(&self) -> Result<SwSnapshot, ExtError> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.tx
            .send(SwActorCmd::Snapshot { reply: reply_tx })
            .map_err(|_| ExtError::JsRuntime("service worker thread stopped".to_owned()))?;
        reply_rx
            .recv_timeout(SW_ACTOR_REPLY_TIMEOUT)
            .map_err(|err| match err {
                mpsc::RecvTimeoutError::Timeout => {
                    ExtError::JsRuntime("service worker snapshot timed out".to_owned())
                }
                mpsc::RecvTimeoutError::Disconnected => {
                    ExtError::JsRuntime("service worker thread dropped snapshot".to_owned())
                }
            })
    }

    pub(crate) fn take_outbound_tab_messages(&self) -> Vec<(u64, Value)> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        if self
            .tx
            .send(SwActorCmd::TakeOutboundTabMessages { reply: reply_tx })
            .is_err()
        {
            return Vec::new();
        }
        reply_rx.recv().unwrap_or_default()
    }
}

impl Drop for ServiceWorkerActor {
    fn drop(&mut self) {
        let (dummy_tx, _) = mpsc::channel();
        let old_tx = std::mem::replace(&mut self.tx, dummy_tx);
        drop(old_tx);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

//! Event-driven Manifest V3 background service worker runtime backed by `ecmar`.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::rc::Rc;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use axp_browser_proto::{ExtensionId, ext_capability_name};
use ecmar::{EcmaError, EcmaResult, Handle, JsValue, Realm, Vm, VmConfig};
use serde_json::Value;

use crate::broker::MAX_EXT_STORAGE_BYTES;
use crate::error::ExtError;
use crate::mv3::DnrRule;
use crate::sw_apis::{install_extension_apis, js_to_json, json_to_js};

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
    pub(crate) message_listeners: Vec<JsValue>,
    pub(crate) active_tabs: Vec<Value>,
    pub(crate) outbound_tab_messages: Vec<(u64, Value)>,
    pub(crate) limits: ServiceWorkerLimits,
    pub(crate) storage_ops: usize,
    pub(crate) object_proto: Option<Handle>,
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
const HEAP_BYTES_PER_STACK_SLOT: usize = 1024;

/// Event-driven MV3 background service worker runtime isolated inside its own `ecmar::Realm`.
pub struct Mv3ServiceWorker {
    realm: Realm,
    state: Rc<RefCell<SwBridgeState>>,
    limits: ServiceWorkerLimits,
}

impl Mv3ServiceWorker {
    /// Construct a new service worker runtime for `extension_id`.
    pub fn new(
        extension_id: ExtensionId,
        granted_capabilities: HashSet<String>,
        initial_dnr_rules: Vec<DnrRule>,
        limits: ServiceWorkerLimits,
    ) -> Result<Self, ExtError> {
        let config = VmConfig {
            max_heap_bytes: limits
                .max_stack_size
                .saturating_mul(HEAP_BYTES_PER_STACK_SLOT),
            fuel: limits.max_loop_iterations,
            max_call_depth: limits.max_recursion_depth,
            ..VmConfig::default()
        };
        let mut realm =
            Realm::with_config(config).map_err(|err| ExtError::JsRuntime(err.to_string()))?;
        let object_proto = realm
            .eval("Object.prototype")
            .ok()
            .and_then(JsValue::as_handle);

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
            object_proto,
        }));
        install_extension_apis(&mut realm, Rc::clone(&state))
            .map_err(|err| ExtError::JsRuntime(err.to_string()))?;

        Ok(Self {
            realm,
            state,
            limits,
        })
    }

    /// Evaluate the service worker script source and drain bounded microtasks.
    pub fn evaluate(&mut self, script: &str) -> Result<(), ExtError> {
        self.realm.set_fuel(self.limits.max_loop_iterations);
        self.realm
            .eval(script)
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
        self.realm.set_fuel(self.limits.max_loop_iterations);
        let reply =
            dispatch_message_to_listeners(self.realm.vm_mut(), &self.state, message, sender)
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
        self.realm
            .drain_microtasks()
            .map_err(|err| ExtError::JsRuntime(err.to_string()))
    }
}

pub(crate) fn dispatch_message_to_listeners(
    vm: &mut Vm,
    state: &Rc<RefCell<SwBridgeState>>,
    message: Value,
    sender: Value,
) -> EcmaResult<Option<Value>> {
    let (listeners, object_proto) = {
        let guard = state.borrow();
        (guard.message_listeners.clone(), guard.object_proto)
    };
    if listeners.is_empty() {
        return Ok(None);
    }

    let msg_js = json_to_js(vm, &message, object_proto)?;
    let sender_js = json_to_js(vm, &sender, object_proto)?;
    let captured_reply: Rc<RefCell<Option<Value>>> = Rc::new(RefCell::new(None));

    for listener in listeners {
        let reply_slot = Rc::clone(&captured_reply);
        let send_response = vm.alloc_host_method(Box::new(move |inner_vm, _this, args| {
            let first = args.first().copied().unwrap_or_else(JsValue::undefined);
            let json = js_to_json(inner_vm, first).map_err(EcmaError::TypeError)?;
            let mut guard = reply_slot.borrow_mut();
            if guard.is_none() {
                *guard = Some(json.unwrap_or(Value::Null));
            }
            Ok(JsValue::undefined())
        }))?;

        let ret = vm.call_value(
            listener,
            JsValue::undefined(),
            &[msg_js, sender_js, send_response],
        )?;
        if captured_reply.borrow().is_none()
            && !ret.is_undefined()
            && ret.as_bool().is_none()
            && let Some(val) = js_to_json(vm, ret).map_err(EcmaError::TypeError)?
        {
            *captured_reply.borrow_mut() = Some(val);
        }
        if captured_reply.borrow().is_some() {
            break;
        }
    }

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

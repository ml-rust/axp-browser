//! Shared state and `OpaqueRef` hex helpers for the AXP browser host server.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{SystemTime, UNIX_EPOCH};

use axp_browser_net::{TransferBroker, TransferLimits};
use axp_browser_proto::{OPAQUE_REF_BYTES, OpaqueRef, OpaqueRefPayload, SessionKey};
use axp_core::HostStateStore;
use tokio::sync::Mutex;
use zeroize::Zeroize;

use crate::activation::UserActivationState;
use crate::adapter::EngineAdapter;
use crate::control::ControlArbiter;
use crate::error::HostError;
use crate::receipts::ReceiptLedger;

const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";
const SURFACE_TOKEN_BYTES: usize = 32;

/// Mutable server-side record for a single open browser tab.
#[derive(Debug, Clone)]
pub struct TabRecord {
    /// Host-assigned tab identifier.
    pub tab_id: u64,
    /// Root frame identifier reported by the engine adapter.
    pub root_frame_id: u64,
    /// Active origin identifier for the root frame.
    pub origin_id: u64,
    /// Active document epoch for the root frame.
    pub document_epoch: u64,
    /// Current committed URL string.
    pub url: String,
    /// Last observed or mutated renderer sequence counter.
    pub mutation_seq: u64,
    /// Last observed projection patch cursor.
    pub cursor: u64,
    /// Monotonic viewport geometry revision for capture barriers.
    pub viewport_rev: u64,
    /// Per-tab human/agent control arbiter.
    pub arbiter: ControlArbiter,
    /// Ephemeral CSPRNG token bound to the currently attached visual surface, if any.
    pub surface_token: Option<String>,
}

/// Lock-friendly read-only snapshot of a tab exported to `BrowserStateProvider`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabSnapshot {
    /// Host-assigned tab identifier.
    pub tab_id: u64,
    /// Root frame identifier.
    pub root_frame_id: u64,
    /// Active origin identifier.
    pub origin_id: u64,
    /// Active document epoch.
    pub document_epoch: u64,
    /// Current committed URL string.
    pub url: String,
    /// Last known mutation sequence.
    pub mutation_seq: u64,
    /// Last known projection patch cursor.
    pub cursor: u64,
    /// Active control generation.
    pub control_generation: u64,
    /// Last published state revision for this tab.
    pub revision: u64,
}

impl TabSnapshot {
    fn from_record(record: &TabRecord, revision: u64) -> Self {
        Self {
            tab_id: record.tab_id,
            root_frame_id: record.root_frame_id,
            origin_id: record.origin_id,
            document_epoch: record.document_epoch,
            url: record.url.clone(),
            mutation_seq: record.mutation_seq,
            cursor: record.cursor,
            control_generation: record.arbiter.control_generation(),
            revision,
        }
    }
}

/// Shared state owned by the in-process `browser.*` AXP provider and state provider.
pub struct BrowserServerState<A: EngineAdapter + 'static> {
    adapter: Arc<A>,
    receipts: Arc<ReceiptLedger>,
    transfer_broker: Mutex<TransferBroker>,
    upload_root: PathBuf,
    activation: StdMutex<UserActivationState>,
    session_key: SessionKey,
    session_id: u64,
    tabs: Mutex<HashMap<u64, TabRecord>>,
    snapshots: StdMutex<HashMap<u64, TabSnapshot>>,
    next_tab_id: AtomicU64,
    rev: AtomicU64,
    state_store: StdMutex<Option<HostStateStore>>,
}

impl<A: EngineAdapter + 'static> BrowserServerState<A> {
    /// Create server state backed by `adapter` with a freshly generated CSPRNG `SessionKey`
    /// and an in-memory `redb` receipt ledger.
    ///
    /// Uses fixed `session_id = 1` (single-session host scope) until per-AXP-session key
    /// isolation lands.
    pub fn new(adapter: Arc<A>) -> Result<Self, HostError> {
        let receipts = Arc::new(ReceiptLedger::in_memory()?);
        Self::with_receipt_ledger(adapter, receipts)
    }

    /// Create server state backed by `adapter` and a caller-supplied durable [`ReceiptLedger`].
    pub fn with_receipt_ledger(
        adapter: Arc<A>,
        receipts: Arc<ReceiptLedger>,
    ) -> Result<Self, HostError> {
        let mut key_bytes = [0u8; 32];
        if let Err(err) = getrandom::fill(&mut key_bytes) {
            key_bytes.zeroize();
            return Err(HostError::Entropy(err.to_string()));
        }
        let session_key = SessionKey::from_bytes(key_bytes);
        key_bytes.zeroize();
        let transfer_dir = default_transfer_root()?;
        let upload_root = transfer_dir.join("uploads");
        create_dir_0700(&upload_root)?;
        let transfer_broker = TransferBroker::new(transfer_dir, TransferLimits::default())
            .map_err(|err| HostError::Storage(err.to_string()))?;
        Ok(Self {
            adapter,
            receipts,
            transfer_broker: Mutex::new(transfer_broker),
            upload_root,
            activation: StdMutex::new(UserActivationState::new()),
            session_key,
            session_id: 1,
            tabs: Mutex::new(HashMap::new()),
            snapshots: StdMutex::new(HashMap::new()),
            next_tab_id: AtomicU64::new(1),
            rev: AtomicU64::new(1),
            state_store: StdMutex::new(None),
        })
    }

    /// Borrow the durable action receipt ledger.
    #[must_use]
    pub fn receipts(&self) -> &ReceiptLedger {
        &self.receipts
    }

    /// Override the host-allowlisted upload root directory (created with mode `0o700` on Unix).
    pub fn with_upload_root(mut self, upload_root: PathBuf) -> Result<Self, HostError> {
        create_dir_0700(&upload_root)?;
        self.upload_root = upload_root;
        Ok(self)
    }

    /// Return the host-allowlisted upload root directory for `browser.transfer` `check_upload`.
    #[must_use]
    pub fn upload_root(&self) -> &Path {
        &self.upload_root
    }

    /// Borrow the async-guarded [`TransferBroker`] for `browser.transfer`.
    #[must_use]
    pub fn transfer_broker(&self) -> &Mutex<TransferBroker> {
        &self.transfer_broker
    }

    /// Borrow the host-owned [`UserActivationState`] table.
    #[must_use]
    pub fn activation(&self) -> &StdMutex<UserActivationState> {
        &self.activation
    }

    /// Attach a [`HostStateStore`] so tab updates emit `state.subscribe` notifications.
    pub fn set_state_store(&self, store: HostStateStore) {
        if let Ok(mut guard) = self.state_store.lock() {
            *guard = Some(store);
        }
    }

    /// Return a reference to the backing `EngineAdapter`.
    #[must_use]
    pub fn adapter(&self) -> &A {
        &self.adapter
    }

    /// Return the server session identifier sealed into `OpaqueRef` handles.
    #[must_use]
    pub const fn session_id(&self) -> u64 {
        self.session_id
    }

    /// Borrow the ephemeral per-server HMAC signing key.
    #[must_use]
    pub const fn session_key(&self) -> &SessionKey {
        &self.session_key
    }

    /// Allocate the next unique tab identifier.
    #[must_use]
    pub fn alloc_tab_id(&self) -> u64 {
        self.next_tab_id.fetch_add(1, Ordering::Relaxed)
    }

    /// Allocate the next monotonic state revision number.
    #[must_use]
    pub fn next_rev(&self) -> u64 {
        self.rev.fetch_add(1, Ordering::Relaxed)
    }

    /// Seal a node identity into a lowercase hex-encoded `OpaqueRef` string.
    pub fn seal_ref(
        &self,
        tab_id: u64,
        frame_id: u64,
        origin_id: u64,
        document_epoch: u64,
        slot_index: u32,
        slot_generation: u32,
    ) -> Result<String, HostError> {
        let payload = OpaqueRefPayload {
            session_id: self.session_id,
            tab_id,
            frame_id,
            origin_id,
            document_epoch,
            slot_index,
            slot_generation,
        };
        let sealed = OpaqueRef::seal(payload, &self.session_key)
            .map_err(|err| HostError::Protocol(err.to_string()))?;
        Ok(encode_hex(sealed.as_bytes()))
    }

    /// Insert or update a tab record and emit `summary` and `rev` notifications.
    pub async fn upsert_tab(&self, record: TabRecord) {
        let tab_id = record.tab_id;
        let revision = self.next_rev();
        let snapshot = TabSnapshot::from_record(&record, revision);
        {
            let mut tabs = self.tabs.lock().await;
            tabs.insert(tab_id, record);
        }
        if let Ok(mut snaps) = self.snapshots.lock() {
            snaps.insert(tab_id, snapshot);
        }
        self.notify_tab_changed(tab_id, revision);
    }

    /// Mutate an existing tab record under the tab lock, refresh its snapshot, and emit events.
    pub async fn mutate_tab<F, R>(&self, tab_id: u64, f: F) -> Result<R, HostError>
    where
        F: FnOnce(&mut TabRecord) -> R,
    {
        let revision = self.next_rev();
        let (result, snapshot) = {
            let mut tabs = self.tabs.lock().await;
            let tab = tabs.get_mut(&tab_id).ok_or(HostError::UnknownTab(tab_id))?;
            let result = f(tab);
            let snapshot = TabSnapshot::from_record(tab, revision);
            (result, snapshot)
        };
        if let Ok(mut snaps) = self.snapshots.lock() {
            snaps.insert(tab_id, snapshot);
        }
        self.notify_tab_changed(tab_id, revision);
        Ok(result)
    }

    /// Return a cloned `TabRecord` for `tab_id`.
    pub async fn get_tab(&self, tab_id: u64) -> Result<TabRecord, HostError> {
        self.tabs
            .lock()
            .await
            .get(&tab_id)
            .cloned()
            .ok_or(HostError::UnknownTab(tab_id))
    }

    /// Update the watermark fields (`mutation_seq`, `cursor`) of an existing tab.
    pub async fn update_tab_watermark(
        &self,
        tab_id: u64,
        document_epoch: u64,
        mutation_seq: u64,
        cursor: Option<u64>,
    ) {
        let revision = self.next_rev();
        let snapshot = {
            let mut tabs = self.tabs.lock().await;
            let Some(tab) = tabs.get_mut(&tab_id) else {
                return;
            };
            tab.document_epoch = document_epoch;
            tab.mutation_seq = tab.mutation_seq.max(mutation_seq);
            if let Some(new_cursor) = cursor {
                tab.cursor = new_cursor;
            }
            TabSnapshot::from_record(tab, revision)
        };
        if let Ok(mut snaps) = self.snapshots.lock() {
            snaps.insert(tab_id, snapshot);
        }
        self.notify_tab_changed(tab_id, revision);
    }

    /// Remove a tab record and emit removal events on the attached `HostStateStore`.
    pub async fn remove_tab(&self, tab_id: u64) -> bool {
        let removed_root_frame = self
            .tabs
            .lock()
            .await
            .remove(&tab_id)
            .map(|tab| tab.root_frame_id);
        if let Ok(mut snaps) = self.snapshots.lock() {
            snaps.remove(&tab_id);
        }
        if let Some(root_frame_id) = removed_root_frame {
            if let Ok(mut activation) = self.activation.lock() {
                activation.remove_frame(root_frame_id);
            }
            let revision = self.next_rev();
            if let Some(store) = self.clone_state_store() {
                store.notify_removed(format!("browser://tabs/{tab_id}/summary"), revision);
                store.notify_removed(format!("browser://tabs/{tab_id}/rev"), revision);
            }
            true
        } else {
            false
        }
    }

    /// Return a sorted list of snapshots for all currently open tabs.
    #[must_use]
    pub fn list_snapshots(&self) -> Vec<TabSnapshot> {
        let Ok(snaps) = self.snapshots.lock() else {
            return Vec::new();
        };
        let mut items: Vec<TabSnapshot> = snaps.values().cloned().collect();
        items.sort_by_key(|snap| snap.tab_id);
        items
    }

    /// Return a snapshot for a single tab, if present.
    #[must_use]
    pub fn get_snapshot(&self, tab_id: u64) -> Option<TabSnapshot> {
        self.snapshots.lock().ok()?.get(&tab_id).cloned()
    }

    fn clone_state_store(&self) -> Option<HostStateStore> {
        self.state_store.lock().ok()?.clone()
    }

    fn notify_tab_changed(&self, tab_id: u64, revision: u64) {
        if let Some(store) = self.clone_state_store() {
            store.notify_changed(
                format!("browser://tabs/{tab_id}/summary"),
                "application/json",
                revision,
            );
            store.notify_changed(
                format!("browser://tabs/{tab_id}/rev"),
                "application/json",
                revision,
            );
        }
    }
}

/// Mint a fresh 32-byte CSPRNG visual surface token encoded as lowercase hex.
pub fn mint_surface_token() -> Result<String, HostError> {
    let mut raw = [0u8; SURFACE_TOKEN_BYTES];
    if let Err(err) = getrandom::fill(&mut raw) {
        raw.zeroize();
        return Err(HostError::Entropy(err.to_string()));
    }
    let hex = encode_hex(&raw);
    raw.zeroize();
    Ok(hex)
}

fn create_dir_0700(path: &Path) -> Result<(), HostError> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder
        .create(path)
        .map_err(|err| HostError::Storage(err.to_string()))
}

fn default_transfer_root() -> Result<PathBuf, HostError> {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |dur| dur.as_nanos());
    let path = std::env::temp_dir().join(format!(
        "axp-browser-transfers-{}-{nonce}",
        std::process::id()
    ));
    create_dir_0700(&path)?;
    Ok(path)
}

/// Encode raw bytes as a lowercase hexadecimal string.
#[must_use]
pub fn encode_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(char::from(HEX_DIGITS[usize::from(byte >> 4)]));
        out.push(char::from(HEX_DIGITS[usize::from(byte & 0x0f)]));
    }
    out
}

/// Decode a 128-character hexadecimal string into an unverified [`OpaqueRef`].
pub fn decode_hex_opaque_ref(hex: &str) -> Result<OpaqueRef, HostError> {
    let expected_len = OPAQUE_REF_BYTES * 2;
    let bytes = hex.as_bytes();
    if bytes.len() != expected_len {
        return Err(HostError::InvalidParams(format!(
            "opaque_ref must be {expected_len} hex characters, got {}",
            bytes.len()
        )));
    }
    let mut decoded = [0u8; OPAQUE_REF_BYTES];
    for (idx, chunk) in bytes.as_chunks::<2>().0.iter().enumerate() {
        let hi = decode_nibble(chunk[0])?;
        let lo = decode_nibble(chunk[1])?;
        decoded[idx] = (hi << 4) | lo;
    }
    OpaqueRef::from_slice(&decoded).map_err(|err| HostError::Protocol(err.to_string()))
}

fn decode_nibble(byte: u8) -> Result<u8, HostError> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err(HostError::InvalidParams(
            "opaque_ref contains non-hex character".to_owned(),
        )),
    }
}

//! Extension lifecycle broker managing Wasm modules, MV3 DNR filters,
//! capability grants, and quota-bounded `storage.local` namespaces.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use axp_browser_net::{FilterDecision, FilterEngine, FilterRequest};
use axp_browser_proto::{ExtensionId, ExtensionKind, ShieldMode, ext_capability_name};
use serde_json::Value;

use crate::ExtError;
use crate::loader::{LoadedExtension, load_unpacked_extension};
use crate::mv3::{DnrRule, Mv3Manifest, compile_dnr_rules, parse_mv3_manifest};
use crate::sw_runtime::{ServiceWorkerActor, ServiceWorkerLimits};
use crate::wasm_runtime::{CompiledWasmModule, WasmExtensionRuntime, WasmLimits};

/// Maximum cumulative bytes stored per extension in `storage.local` (5 MiB).
pub const MAX_EXT_STORAGE_BYTES: usize = 5 * 1024 * 1024;

#[derive(Default)]
struct ExtensionStorage {
    entries: BTreeMap<String, String>,
    used_bytes: usize,
}

pub(crate) struct InstalledExtension {
    pub(crate) kind: ExtensionKind,
    pub(crate) granted_capabilities: HashSet<String>,
    pub(crate) wasm_module: Option<CompiledWasmModule>,
    pub(crate) mv3_manifest: Option<Mv3Manifest>,
    pub(crate) dnr_filter: Option<FilterEngine>,
    pub(crate) service_worker: Option<ServiceWorkerActor>,
    storage: ExtensionStorage,
}

/// Host-side broker owning installed extensions, network filter compilation,
/// capability checks, and sandboxed WebAssembly execution.
pub struct ExtensionBroker {
    pub(crate) runtime: Option<WasmExtensionRuntime>,
    pub(crate) extensions: BTreeMap<ExtensionId, InstalledExtension>,
}

impl ExtensionBroker {
    /// Create a new [`ExtensionBroker`] with a lazily initialized Wasmtime runtime.
    pub fn new() -> Result<Self, ExtError> {
        Ok(Self {
            runtime: None,
            extensions: BTreeMap::new(),
        })
    }

    fn ensure_wasm_runtime(&mut self) -> Result<&WasmExtensionRuntime, ExtError> {
        if self.runtime.is_none() {
            self.runtime = Some(WasmExtensionRuntime::new()?);
        }
        self.runtime
            .as_ref()
            .ok_or_else(|| ExtError::NotFound("wasm runtime".to_owned()))
    }

    /// Compile and install a WebAssembly extension with the given granted capability actions.
    pub fn install_wasm(
        &mut self,
        id: ExtensionId,
        wasm_bytes: &[u8],
        granted_actions: &[&str],
    ) -> Result<(), ExtError> {
        if self.extensions.contains_key(&id) {
            return Err(ExtError::AlreadyInstalled(id.as_str().to_owned()));
        }
        let module = self.ensure_wasm_runtime()?.compile_module(wasm_bytes)?;
        let granted_capabilities = build_capability_set(&id, granted_actions)?;
        self.extensions.insert(
            id,
            InstalledExtension {
                kind: ExtensionKind::WasmComponent,
                granted_capabilities,
                wasm_module: Some(module),
                mv3_manifest: None,
                dnr_filter: None,
                service_worker: None,
                storage: ExtensionStorage::default(),
            },
        );
        Ok(())
    }

    /// Parse, validate, compile, and install a Manifest V3 package with DNR rules.
    pub fn install_mv3(
        &mut self,
        id: ExtensionId,
        manifest_json: &str,
        dnr_rules: &[DnrRule],
        granted_actions: &[&str],
    ) -> Result<(), ExtError> {
        if self.extensions.contains_key(&id) {
            return Err(ExtError::AlreadyInstalled(id.as_str().to_owned()));
        }
        let manifest = parse_mv3_manifest(manifest_json)?;
        let filter = compile_dnr_rules(dnr_rules)?;
        let granted_capabilities = build_capability_set(&id, granted_actions)?;
        self.extensions.insert(
            id,
            InstalledExtension {
                kind: ExtensionKind::Mv3Package,
                granted_capabilities,
                wasm_module: None,
                mv3_manifest: Some(manifest),
                dnr_filter: Some(filter),
                service_worker: None,
                storage: ExtensionStorage::default(),
            },
        );
        Ok(())
    }

    /// Safely load and install an unpacked MV3 extension directory, initializing its
    /// background service worker when `background.service_worker` is declared.
    pub fn install_unpacked_mv3(
        &mut self,
        id: ExtensionId,
        dir: &Path,
        granted_actions: &[&str],
        limits: ServiceWorkerLimits,
    ) -> Result<LoadedExtension, ExtError> {
        if self.extensions.contains_key(&id) {
            return Err(ExtError::AlreadyInstalled(id.as_str().to_owned()));
        }
        let loaded = load_unpacked_extension(dir)?;
        let filter = compile_dnr_rules(&loaded.dnr_rules)?;
        let granted_capabilities = build_capability_set(&id, granted_actions)?;
        let service_worker = match loaded.background_js.as_deref() {
            Some(sw_js) => Some(ServiceWorkerActor::spawn(
                id.clone(),
                granted_capabilities.clone(),
                loaded.dnr_rules.clone(),
                limits,
                sw_js.to_owned(),
            )?),
            None => None,
        };
        let mut ext = InstalledExtension {
            kind: ExtensionKind::Mv3Package,
            granted_capabilities,
            wasm_module: None,
            mv3_manifest: Some(loaded.manifest.clone()),
            dnr_filter: Some(filter),
            service_worker,
            storage: ExtensionStorage::default(),
        };
        sync_worker_into_broker(&mut ext)?;
        self.extensions.insert(id, ext);
        Ok(loaded)
    }

    /// Dispatch a runtime message to `id`'s MV3 background service worker and sync
    /// storage and dynamic DNR rule updates back into the broker.
    pub fn dispatch_extension_message(
        &mut self,
        id: &ExtensionId,
        message: Value,
        sender: Value,
    ) -> Result<Option<Value>, ExtError> {
        let ext = self
            .extensions
            .get_mut(id)
            .ok_or_else(|| ExtError::NotFound(format!("extension `{id}`")))?;
        let Some(worker) = ext.service_worker.as_mut() else {
            return Err(ExtError::NotFound(format!(
                "service worker for extension `{id}`"
            )));
        };
        worker.sync_storage(ext.storage.entries.clone());
        let reply = worker.dispatch_message(message, sender)?;
        sync_worker_into_broker(ext)?;
        Ok(reply)
    }

    /// Drain outbound `(tab_id, message)` payloads queued by `id`'s service worker.
    pub fn take_extension_tab_messages(
        &mut self,
        id: &ExtensionId,
    ) -> Result<Vec<(u64, Value)>, ExtError> {
        let ext = self
            .extensions
            .get_mut(id)
            .ok_or_else(|| ExtError::NotFound(format!("extension `{id}`")))?;
        Ok(ext
            .service_worker
            .as_ref()
            .map(ServiceWorkerActor::take_outbound_tab_messages)
            .unwrap_or_default())
    }

    /// Uninstall an extension and drop its compiled artifacts, rules, and storage.
    pub fn uninstall(&mut self, id: &ExtensionId) -> Result<ExtensionKind, ExtError> {
        self.extensions
            .remove(id)
            .map(|ext| ext.kind)
            .ok_or_else(|| ExtError::NotFound(format!("extension `{id}`")))
    }

    /// Return the installed [`ExtensionKind`] for `id`, if present.
    #[must_use]
    pub fn extension_kind(&self, id: &ExtensionId) -> Option<ExtensionKind> {
        self.extensions.get(id).map(|ext| ext.kind)
    }

    /// Return the parsed [`Mv3Manifest`] for `id`, if installed as an MV3 extension.
    #[must_use]
    pub fn mv3_manifest(&self, id: &ExtensionId) -> Option<&Mv3Manifest> {
        self.extensions
            .get(id)
            .and_then(|ext| ext.mv3_manifest.as_ref())
    }

    /// Execute a typed `(i32) -> i32` export on an installed WebAssembly extension.
    pub fn execute_wasm_i32(
        &self,
        id: &ExtensionId,
        export_name: &str,
        arg: i32,
        limits: &WasmLimits,
    ) -> Result<i32, ExtError> {
        let ext = self
            .extensions
            .get(id)
            .ok_or_else(|| ExtError::NotFound(format!("extension `{id}`")))?;
        let module = ext
            .wasm_module
            .as_ref()
            .ok_or_else(|| ExtError::NotFound(format!("wasm module for extension `{id}`")))?;
        let runtime = self
            .runtime
            .as_ref()
            .ok_or_else(|| ExtError::NotFound(format!("wasm runtime for extension `{id}`")))?;
        runtime.execute_i32_export(module, export_name, arg, limits)
    }

    /// Check that `id` is installed and holds the capability `ext.<id>.<action>`.
    pub fn check_capability(&self, id: &ExtensionId, action: &str) -> Result<String, ExtError> {
        let full_name = ext_capability_name(id, action)?;
        let ext = self
            .extensions
            .get(id)
            .ok_or_else(|| ExtError::NotFound(format!("extension `{id}`")))?;
        if !ext.granted_capabilities.contains(&full_name) {
            return Err(ExtError::CapabilityDenied(full_name));
        }
        Ok(full_name)
    }

    /// Write a key-value pair into `id`'s `storage.local`, enforcing [`MAX_EXT_STORAGE_BYTES`].
    pub fn write_storage(
        &mut self,
        id: &ExtensionId,
        key: String,
        value: String,
    ) -> Result<(), ExtError> {
        let ext = self
            .extensions
            .get_mut(id)
            .ok_or_else(|| ExtError::NotFound(format!("extension `{id}`")))?;
        let previous_bytes = ext
            .storage
            .entries
            .get(&key)
            .map_or(0, |existing| key.len().saturating_add(existing.len()));
        let incoming_bytes = key.len().saturating_add(value.len());
        let next_total = ext
            .storage
            .used_bytes
            .saturating_sub(previous_bytes)
            .saturating_add(incoming_bytes);
        if next_total > MAX_EXT_STORAGE_BYTES {
            return Err(ExtError::StorageQuotaExceeded(format!(
                "extension `{id}` requires {next_total} bytes (max {MAX_EXT_STORAGE_BYTES})"
            )));
        }
        ext.storage.entries.insert(key, value);
        ext.storage.used_bytes = next_total;
        Ok(())
    }

    /// Read a key from `id`'s isolated `storage.local` namespace.
    pub fn read_storage(&self, id: &ExtensionId, key: &str) -> Result<Option<&str>, ExtError> {
        let ext = self
            .extensions
            .get(id)
            .ok_or_else(|| ExtError::NotFound(format!("extension `{id}`")))?;
        Ok(ext.storage.entries.get(key).map(String::as_str))
    }

    /// Remove a key from `id`'s isolated `storage.local` namespace, returning its prior value.
    pub fn remove_storage(
        &mut self,
        id: &ExtensionId,
        key: &str,
    ) -> Result<Option<String>, ExtError> {
        let ext = self
            .extensions
            .get_mut(id)
            .ok_or_else(|| ExtError::NotFound(format!("extension `{id}`")))?;
        let removed = ext.storage.entries.remove(key);
        if let Some(ref value) = removed {
            let entry_bytes = key.len().saturating_add(value.len());
            ext.storage.used_bytes = ext.storage.used_bytes.saturating_sub(entry_bytes);
        }
        Ok(removed)
    }

    /// Evaluate `req` against all installed MV3 `declarativeNetRequest` filter engines.
    #[must_use]
    pub fn check_network_request(
        &self,
        req: &FilterRequest<'_>,
        shield_mode: ShieldMode,
    ) -> FilterDecision {
        for ext in self.extensions.values() {
            if let Some(filter) = &ext.dnr_filter {
                let decision = filter.check(req, shield_mode);
                if matches!(decision, FilterDecision::Block { .. }) {
                    return decision;
                }
            }
        }
        FilterDecision::Allow
    }
}

fn sync_worker_into_broker(ext: &mut InstalledExtension) -> Result<(), ExtError> {
    let Some(worker) = ext.service_worker.as_ref() else {
        return Ok(());
    };
    let (snapshot, updated_rules) = worker.snapshot()?;
    let used_bytes = snapshot.iter().fold(0usize, |acc, (k, v)| {
        acc.saturating_add(k.len()).saturating_add(v.len())
    });
    ext.storage.entries = snapshot;
    ext.storage.used_bytes = used_bytes;
    if let Some(rules) = updated_rules {
        ext.dnr_filter = Some(compile_dnr_rules(&rules)?);
    }
    Ok(())
}

fn build_capability_set(
    id: &ExtensionId,
    granted_actions: &[&str],
) -> Result<HashSet<String>, ExtError> {
    let mut set = HashSet::with_capacity(granted_actions.len());
    for action in granted_actions {
        set.insert(ext_capability_name(id, action)?);
    }
    Ok(set)
}

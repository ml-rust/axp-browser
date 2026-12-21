//! Host command handling, content-script matching, and event dispatch for
//! installed extensions.

use axp_browser_proto::{ExtensionId, ExtensionKind};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::bridge::{ExtHostCommand, ExtHostEvent};
use crate::broker::ExtensionBroker;
use crate::error::ExtError;
use crate::mv3::{DnrRule, compile_dnr_rules, matches_url_pattern};
use crate::wasm_runtime::WasmLimits;

/// Action emitted by [`ExtensionBroker::dispatch_content_scripts`] for a tab navigation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContentScriptAction {
    /// Inject raw CSS text or a packaged stylesheet entry into the matched tab.
    InjectCss {
        /// Stylesheet content or asset path.
        css: String,
    },
    /// Dispatch a content-script hook to a sandboxed WebAssembly export.
    DispatchWasmHook {
        /// Target Wasm export function name.
        export_name: String,
        /// Structured JSON payload describing the navigation and script entry.
        payload_json: String,
    },
    /// Deliver a typed host event notification to the extension.
    NotifyEvent {
        /// Event payload to deliver.
        event: ExtHostEvent,
    },
}

/// Public snapshot describing an installed extension inside [`ExtensionBroker`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtensionSummary {
    /// Unique extension identifier.
    pub id: ExtensionId,
    /// Runtime kind (`WasmComponent` or `Mv3Package`).
    pub kind: ExtensionKind,
    /// Sorted list of fully qualified granted capabilities (`ext.<id>.<action>`).
    pub granted_capabilities: Vec<String>,
    /// Whether a compiled WebAssembly module is loaded for this extension.
    pub has_wasm_module: bool,
    /// Whether a Manifest V3 descriptor is loaded for this extension.
    pub has_mv3_manifest: bool,
    /// Whether a compiled `declarativeNetRequest` filter engine is loaded.
    pub has_dnr_filter: bool,
}

impl ExtensionBroker {
    /// Execute a capability-gated [`ExtHostCommand`] issued by extension `id`.
    pub fn handle_command(
        &mut self,
        id: &ExtensionId,
        cmd: ExtHostCommand,
    ) -> Result<Value, ExtError> {
        match cmd {
            ExtHostCommand::QueryActiveTab => {
                self.check_capability(id, "tabs.read")?;
                Ok(json!({ "status": "ok" }))
            }
            ExtHostCommand::ReadStorage { key } => {
                self.check_capability(id, "storage.read")?;
                let value = self.read_storage(id, &key)?.map(str::to_owned);
                Ok(json!({ "key": key, "value": value }))
            }
            ExtHostCommand::WriteStorage { key, value } => {
                self.check_capability(id, "storage.write")?;
                self.write_storage(id, key.clone(), value)?;
                Ok(json!({ "key": key, "written": true }))
            }
            ExtHostCommand::RemoveStorage { key } => {
                self.check_capability(id, "storage.write")?;
                let removed = self.remove_storage(id, &key)?.is_some();
                Ok(json!({ "key": key, "removed": removed }))
            }
            ExtHostCommand::InjectCss { tab_id, css } => {
                self.check_capability(id, "scripting.css")?;
                Ok(json!({ "tab_id": tab_id, "bytes": css.len(), "queued": true }))
            }
            ExtHostCommand::RegisterDnrRules {
                ruleset_id,
                rules_json,
            } => {
                self.check_capability(id, "rules.reload")?;
                let rules: Vec<DnrRule> = serde_json::from_str(&rules_json)
                    .map_err(|err| ExtError::InvalidRule(err.to_string()))?;
                let rule_count = rules.len();
                let filter = compile_dnr_rules(&rules)?;
                let ext = self
                    .extensions
                    .get_mut(id)
                    .ok_or_else(|| ExtError::NotFound(format!("extension `{id}`")))?;
                ext.dnr_filter = Some(filter);
                Ok(json!({ "ruleset_id": ruleset_id, "rule_count": rule_count }))
            }
            ExtHostCommand::EmitCapabilityResult {
                capability,
                payload,
            } => {
                self.check_granted_full_capability(id, &capability)?;
                Ok(json!({ "capability": capability, "payload": payload }))
            }
        }
    }

    /// Match all installed MV3 content scripts against `url` and return queued actions.
    #[must_use]
    pub fn dispatch_content_scripts(
        &self,
        tab_id: u64,
        url: &str,
    ) -> Vec<(ExtensionId, Vec<ContentScriptAction>)> {
        let mut dispatched = Vec::new();
        for (id, ext) in &self.extensions {
            let Some(manifest) = &ext.mv3_manifest else {
                continue;
            };
            let mut actions = Vec::new();
            for script in &manifest.content_scripts {
                if !script
                    .matches
                    .iter()
                    .any(|pattern| matches_url_pattern(pattern, url))
                {
                    continue;
                }
                for css in &script.css {
                    actions.push(ContentScriptAction::InjectCss { css: css.clone() });
                }
                for js in &script.js {
                    let payload_json = json!({
                        "tab_id": tab_id,
                        "url": url,
                        "script": js,
                        "run_at": script.run_at,
                    })
                    .to_string();
                    actions.push(ContentScriptAction::DispatchWasmHook {
                        export_name: "on_content_script".to_owned(),
                        payload_json,
                    });
                }
            }
            if !actions.is_empty() {
                actions.push(ContentScriptAction::NotifyEvent {
                    event: ExtHostEvent::TabNavigated {
                        tab_id,
                        url: url.to_owned(),
                    },
                });
                dispatched.push((id.clone(), actions));
            }
        }
        dispatched
    }

    /// Invoke matching Wasm event handler exports across installed Wasm extensions
    /// under `limits` (fuel, epoch interruption, and `StoreLimits`).
    #[must_use]
    pub fn dispatch_event(
        &self,
        event: &ExtHostEvent,
        limits: &WasmLimits,
    ) -> Vec<(ExtensionId, Result<i32, ExtError>)> {
        let (export_name, event_code) = event_export_spec(event);
        let mut results = Vec::new();
        let Some(runtime) = self.runtime.as_ref() else {
            return results;
        };
        for (id, ext) in &self.extensions {
            let Some(module) = &ext.wasm_module else {
                continue;
            };
            let outcome = runtime.execute_event_export(module, export_name, event_code, limits);
            results.push((id.clone(), outcome));
        }
        results
    }

    /// Return a deterministic summary list of all installed extensions.
    #[must_use]
    pub fn list_extensions(&self) -> Vec<ExtensionSummary> {
        self.extensions
            .iter()
            .map(|(id, ext)| {
                let mut granted_capabilities: Vec<String> =
                    ext.granted_capabilities.iter().cloned().collect();
                granted_capabilities.sort();
                ExtensionSummary {
                    id: id.clone(),
                    kind: ext.kind,
                    granted_capabilities,
                    has_wasm_module: ext.wasm_module.is_some(),
                    has_mv3_manifest: ext.mv3_manifest.is_some(),
                    has_dnr_filter: ext.dnr_filter.is_some(),
                }
            })
            .collect()
    }

    fn check_granted_full_capability(
        &self,
        id: &ExtensionId,
        capability: &str,
    ) -> Result<(), ExtError> {
        let ext = self
            .extensions
            .get(id)
            .ok_or_else(|| ExtError::NotFound(format!("extension `{id}`")))?;
        if !ext.granted_capabilities.contains(capability) {
            return Err(ExtError::CapabilityDenied(capability.to_owned()));
        }
        Ok(())
    }
}

fn event_export_spec(event: &ExtHostEvent) -> (&'static str, i32) {
    match event {
        ExtHostEvent::TabNavigated { .. } => ("on_tab_navigated", 1),
        ExtHostEvent::StorageChanged { .. } => ("on_storage_changed", 2),
        ExtHostEvent::CapabilityInvoked { .. } => ("on_capability_invoked", 3),
        ExtHostEvent::ExtensionUnloaded { .. } => ("on_extension_unloaded", 4),
    }
}

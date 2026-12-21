//! MV3 extension registry and opt-in AI CLI bridge helpers.

#[cfg(feature = "ext")]
use std::fs;
#[cfg(feature = "ext")]
use std::path::{Path, PathBuf};
#[cfg(feature = "ai")]
use std::sync::Arc;

#[cfg(feature = "ai")]
use axp_browser_ai::{
    AiProviderConfig, AiRouter, HttpAiProvider, UntrustedDocument, cancel_pair, cross_tab_qa,
    frame_untrusted_content, summarize_page,
};
#[cfg(feature = "ext")]
use axp_browser_ext::{
    ContentScriptAction, DnrRule, ExtensionBroker, compile_dnr_rules, parse_mv3_manifest,
};
#[cfg(feature = "ext")]
use axp_browser_net::{FilterDecision, FilterRequest, FilterResourceType};
#[cfg(feature = "ai")]
use axp_browser_proto::{AiMode, AiProviderKind};
#[cfg(feature = "ext")]
use axp_browser_proto::{ExtensionId, ShieldMode};
use serde::{Deserialize, Serialize};
#[cfg(feature = "ext")]
use url::Url;

#[cfg(feature = "ext")]
use super::fs_util::{ensure_private_dir, path_exists_no_symlink, write_private_file};
use crate::error::HostError;

#[cfg(feature = "ext")]
const EXT_REGISTRY_FILE: &str = "registry.json";
#[cfg(feature = "ai")]
const DEFAULT_FRAME_TASK: &str = "Analyze the untrusted web content below.";

/// Public summary of an installed MV3 extension stored in the local registry.
#[cfg(feature = "ext")]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtCliSummary {
    /// Normalized extension identifier.
    pub id: String,
    /// Human-readable manifest name.
    pub name: String,
    /// Extension version string.
    pub version: String,
    /// Extension package kind (`"mv3"`).
    pub kind: String,
    /// Number of compiled `declarativeNetRequest` rules.
    pub dnr_rule_count: usize,
    /// Number of declared content script entries.
    pub content_script_count: usize,
    /// Requested permissions declared in the manifest.
    pub permissions: Vec<String>,
}

/// Matched MV3 content script assets returned by [`ext_check_url`].
#[cfg(feature = "ext")]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtMatchedScript {
    /// Extension identifier owning the matched script.
    pub extension_id: String,
    /// Stylesheet entries queued for injection.
    pub css_entries: Vec<String>,
    /// JavaScript hook identifiers queued for dispatch.
    pub js_hooks: Vec<String>,
}

/// Evaluation result of checking a URL against installed MV3 extensions.
#[cfg(feature = "ext")]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtUrlCheckReport {
    /// Evaluated URL string.
    pub url: String,
    /// Resulting DNR filter decision (`"allow"` or `"block"`).
    pub decision: String,
    /// Rule identifier or pattern that blocked the URL, if blocked.
    pub blocked_by_rule: Option<String>,
    /// Content scripts whose match patterns matched `url`.
    pub matched_content_scripts: Vec<ExtMatchedScript>,
}

/// Opt-in posture and supported modes for the browser AI subsystem.
#[cfg(feature = "ai")]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiStatusReport {
    /// Default active mode (`"disabled"`).
    pub default_mode: String,
    /// Whether explicit user opt-in is required before inference runs.
    pub opt_in_required: bool,
    /// Supported execution modes.
    pub supported_modes: Vec<String>,
    /// Supported browser-native AI capabilities.
    pub supported_capabilities: Vec<String>,
}

#[cfg(feature = "ext")]
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PersistedExtRegistry {
    extensions: Vec<PersistedMv3Extension>,
}

#[cfg(feature = "ext")]
#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedMv3Extension {
    id: String,
    name: String,
    version: String,
    manifest_json: String,
    #[serde(default)]
    dnr_rules: Vec<DnrRule>,
}

/// Validate and install an MV3 extension manifest and optional DNR rules into the host registry.
#[cfg(feature = "ext")]
pub fn ext_install_mv3(
    data_dir: &Path,
    manifest_path: &Path,
    dnr_rules_path: Option<&Path>,
) -> Result<ExtCliSummary, HostError> {
    let manifest_json = fs::read_to_string(manifest_path).map_err(|err| {
        HostError::Storage(format!(
            "failed to read manifest `{}`: {err}",
            manifest_path.display()
        ))
    })?;
    let manifest = parse_mv3_manifest(&manifest_json)
        .map_err(|err| HostError::InvalidParams(err.to_string()))?;

    let dnr_rules: Vec<DnrRule> = match dnr_rules_path {
        Some(path) => {
            let raw = fs::read_to_string(path).map_err(|err| {
                HostError::Storage(format!(
                    "failed to read DNR rules `{}`: {err}",
                    path.display()
                ))
            })?;
            serde_json::from_str(&raw)
                .map_err(|err| HostError::InvalidParams(format!("invalid DNR rules JSON: {err}")))?
        }
        None => Vec::new(),
    };
    let _compiled =
        compile_dnr_rules(&dnr_rules).map_err(|err| HostError::InvalidParams(err.to_string()))?;

    let ext_id = derive_extension_id(&manifest.name)?;
    let mut broker = ExtensionBroker::new().map_err(|err| HostError::Server(err.to_string()))?;
    broker
        .install_mv3(ext_id.clone(), &manifest_json, &dnr_rules, &[])
        .map_err(|err| HostError::InvalidParams(err.to_string()))?;

    let summary = ExtCliSummary {
        id: ext_id.as_str().to_owned(),
        name: manifest.name,
        version: manifest.version,
        kind: "mv3".to_owned(),
        dnr_rule_count: dnr_rules.len(),
        content_script_count: manifest.content_scripts.len(),
        permissions: manifest.permissions,
    };

    let mut registry = load_ext_registry(data_dir)?;
    let record = PersistedMv3Extension {
        id: summary.id.clone(),
        name: summary.name.clone(),
        version: summary.version.clone(),
        manifest_json,
        dnr_rules,
    };
    if let Some(slot) = registry
        .extensions
        .iter_mut()
        .find(|item| item.id == record.id)
    {
        *slot = record;
    } else {
        registry.extensions.push(record);
    }
    registry.extensions.sort_by(|a, b| a.id.cmp(&b.id));
    save_ext_registry(data_dir, &registry)?;

    Ok(summary)
}

/// List all MV3 extensions currently persisted under `<data_dir>/extensions/registry.json`.
#[cfg(feature = "ext")]
pub fn ext_list(data_dir: &Path) -> Result<Vec<ExtCliSummary>, HostError> {
    let registry = load_ext_registry(data_dir)?;
    let mut out = Vec::with_capacity(registry.extensions.len());
    for entry in registry.extensions {
        let manifest = parse_mv3_manifest(&entry.manifest_json)
            .map_err(|err| HostError::Storage(format!("corrupt manifest `{}`: {err}", entry.id)))?;
        out.push(ExtCliSummary {
            id: entry.id,
            name: manifest.name,
            version: manifest.version,
            kind: "mv3".to_owned(),
            dnr_rule_count: entry.dnr_rules.len(),
            content_script_count: manifest.content_scripts.len(),
            permissions: manifest.permissions,
        });
    }
    Ok(out)
}

/// Remove an extension by identifier from `<data_dir>/extensions/registry.json`.
///
/// Returns `Ok(true)` if an entry was removed or `Ok(false)` if no matching entry existed.
#[cfg(feature = "ext")]
pub fn ext_uninstall(data_dir: &Path, id: &str) -> Result<bool, HostError> {
    let mut registry = load_ext_registry(data_dir)?;
    let before = registry.extensions.len();
    registry.extensions.retain(|entry| entry.id != id);
    if registry.extensions.len() == before {
        return Ok(false);
    }
    save_ext_registry(data_dir, &registry)?;
    Ok(true)
}

/// Load installed extensions into an [`ExtensionBroker`] and evaluate DNR rules and content scripts for `url`.
#[cfg(feature = "ext")]
pub fn ext_check_url(data_dir: &Path, url: &str) -> Result<ExtUrlCheckReport, HostError> {
    let parsed_url =
        Url::parse(url).map_err(|err| HostError::InvalidParams(format!("invalid URL: {err}")))?;
    let registry = load_ext_registry(data_dir)?;
    let mut broker = ExtensionBroker::new().map_err(|err| HostError::Server(err.to_string()))?;

    for entry in &registry.extensions {
        let ext_id = ExtensionId::new(&entry.id)
            .map_err(|err| HostError::Storage(format!("invalid stored extension id: {err}")))?;
        broker
            .install_mv3(ext_id, &entry.manifest_json, &entry.dnr_rules, &[])
            .map_err(|err| HostError::Storage(err.to_string()))?;
    }

    let request = FilterRequest {
        url: &parsed_url,
        top_site: parsed_url.host_str(),
        initiator_origin: None,
        resource_type: FilterResourceType::Document,
        is_third_party: false,
    };
    let (decision, blocked_by_rule) =
        match broker.check_network_request(&request, ShieldMode::Standard) {
            FilterDecision::Allow => ("allow".to_owned(), None),
            FilterDecision::Block { rule } => ("block".to_owned(), Some(rule)),
        };

    let matched_content_scripts = broker
        .dispatch_content_scripts(0, url)
        .into_iter()
        .map(|(ext_id, actions)| {
            let mut css_entries = Vec::new();
            let mut js_hooks = Vec::new();
            for action in actions {
                match action {
                    ContentScriptAction::InjectCss { css } => css_entries.push(css),
                    ContentScriptAction::DispatchWasmHook { payload_json, .. } => {
                        js_hooks.push(payload_json);
                    }
                    ContentScriptAction::NotifyEvent { .. } => {}
                }
            }
            ExtMatchedScript {
                extension_id: ext_id.as_str().to_owned(),
                css_entries,
                js_hooks,
            }
        })
        .collect();

    Ok(ExtUrlCheckReport {
        url: url.to_owned(),
        decision,
        blocked_by_rule,
        matched_content_scripts,
    })
}

/// Return the default opt-in posture and supported modes for AI features.
#[cfg(feature = "ai")]
#[must_use]
pub fn ai_status() -> AiStatusReport {
    let default_mode = match AiMode::default() {
        AiMode::Disabled => "disabled",
        AiMode::Local => "local",
        AiMode::Byok => "byok",
        AiMode::Hybrid => "hybrid",
    };
    AiStatusReport {
        default_mode: default_mode.to_owned(),
        opt_in_required: true,
        supported_modes: vec![
            "disabled".to_owned(),
            "local".to_owned(),
            "byok".to_owned(),
            "hybrid".to_owned(),
        ],
        supported_capabilities: vec![
            "summarize".to_owned(),
            "cross_tab_qa".to_owned(),
            "semantic_history_search".to_owned(),
            "table_to_csv".to_owned(),
        ],
    }
}

/// Frame untrusted web page text inside a randomized prompt-injection isolation boundary.
#[cfg(feature = "ai")]
#[must_use]
pub fn ai_frame_content(origin: &str, title: &str, text: &str) -> String {
    let docs = [UntrustedDocument {
        origin,
        title,
        text,
    }];
    match frame_untrusted_content(DEFAULT_FRAME_TASK, &docs) {
        Ok(framed) => format!("{}\n\n{}", framed.system_instruction, framed.user_content),
        Err(err) => format!("failed to frame untrusted content: {err}"),
    }
}

/// Explicit opt-in configuration for live `axp-browser ai` completion requests.
#[cfg(feature = "ai")]
#[derive(Clone, PartialEq, Eq)]
pub struct AiLiveRequest {
    /// Selected provider family (disabled unless explicitly provided).
    pub provider: AiProviderKind,
    /// Provider HTTP base URL (for example `http://127.0.0.1:11434`).
    pub endpoint_url: String,
    /// Model identifier sent to the provider.
    pub model: String,
    /// Optional API key (sourced from environment rather than CLI arguments).
    pub api_key: Option<String>,
    /// Maximum output tokens to request.
    pub max_tokens: u32,
}

#[cfg(feature = "ai")]
impl std::fmt::Debug for AiLiveRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let redacted = self.api_key.as_ref().map(|_| "[REDACTED]");
        f.debug_struct("AiLiveRequest")
            .field("provider", &self.provider)
            .field("endpoint_url", &self.endpoint_url)
            .field("model", &self.model)
            .field("api_key", &redacted)
            .field("max_tokens", &self.max_tokens)
            .finish()
    }
}

/// Structured output returned by [`ai_summarize`] and [`ai_ask`].
#[cfg(feature = "ai")]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiCompletionReport {
    /// Provider kind that executed the request.
    pub provider: AiProviderKind,
    /// Model identifier reported by the provider.
    pub model: String,
    /// Generated assistant response text.
    pub text: String,
}

#[cfg(feature = "ai")]
fn build_opt_in_router(req: &AiLiveRequest) -> Result<AiRouter, HostError> {
    if req.endpoint_url.trim().is_empty() {
        return Err(HostError::InvalidParams(
            "AI endpoint URL must not be empty; AI is disabled by default".to_owned(),
        ));
    }
    if req.model.trim().is_empty() {
        return Err(HostError::InvalidParams(
            "AI model must not be empty; AI is disabled by default".to_owned(),
        ));
    }
    let mut cfg = AiProviderConfig::new(req.provider, req.endpoint_url.trim(), req.model.trim())
        .with_max_tokens(req.max_tokens);
    if let Some(key) = req.api_key.as_deref()
        && !key.is_empty()
    {
        cfg = cfg.with_api_key(key);
    }
    let provider =
        HttpAiProvider::new(cfg).map_err(|err| HostError::InvalidParams(err.to_string()))?;
    let arc: Arc<dyn axp_browser_ai::AiProvider> = Arc::new(provider);
    if req.provider.is_local() {
        Ok(AiRouter::new(AiMode::Local, Some(arc), None))
    } else {
        Ok(AiRouter::new(AiMode::Byok, None, Some(arc)))
    }
}

/// Summarize untrusted page text through `axp-browser-ai`'s [`AiRouter`].
///
/// Requires explicit provider, endpoint, and model opt-in.
#[cfg(feature = "ai")]
pub async fn ai_summarize(
    req: &AiLiveRequest,
    origin: &str,
    title: &str,
    text: &str,
) -> Result<AiCompletionReport, HostError> {
    let router = build_opt_in_router(req)?;
    let doc = UntrustedDocument {
        origin,
        title,
        text,
    };
    let (_handle, mut cancel) = cancel_pair();
    let resp = summarize_page(&router, doc, req.max_tokens, &mut cancel)
        .await
        .map_err(|err| HostError::Server(format!("AI summarize failed: {err}")))?;
    Ok(AiCompletionReport {
        provider: resp.provider,
        model: resp.model,
        text: resp.text,
    })
}

/// Answer a question over untrusted page text through `axp-browser-ai`'s [`AiRouter`].
///
/// Requires explicit provider, endpoint, and model opt-in.
#[cfg(feature = "ai")]
pub async fn ai_ask(
    req: &AiLiveRequest,
    question: &str,
    origin: &str,
    title: &str,
    text: &str,
) -> Result<AiCompletionReport, HostError> {
    let router = build_opt_in_router(req)?;
    let docs = [UntrustedDocument {
        origin,
        title,
        text,
    }];
    let (_handle, mut cancel) = cancel_pair();
    let resp = cross_tab_qa(&router, question, &docs, req.max_tokens, &mut cancel)
        .await
        .map_err(|err| HostError::Server(format!("AI ask failed: {err}")))?;
    Ok(AiCompletionReport {
        provider: resp.provider,
        model: resp.model,
        text: resp.text,
    })
}

#[cfg(feature = "ext")]
fn ext_registry_path(data_dir: &Path) -> PathBuf {
    data_dir.join("extensions").join(EXT_REGISTRY_FILE)
}

#[cfg(feature = "ext")]
fn load_ext_registry(data_dir: &Path) -> Result<PersistedExtRegistry, HostError> {
    let path = ext_registry_path(data_dir);
    if !path_exists_no_symlink(&path)? {
        return Ok(PersistedExtRegistry::default());
    }
    let raw = fs::read_to_string(&path)
        .map_err(|err| HostError::Storage(format!("failed to read extension registry: {err}")))?;
    serde_json::from_str(&raw)
        .map_err(|err| HostError::Storage(format!("invalid extension registry JSON: {err}")))
}

#[cfg(feature = "ext")]
fn save_ext_registry(data_dir: &Path, registry: &PersistedExtRegistry) -> Result<(), HostError> {
    let path = ext_registry_path(data_dir);
    if let Some(parent) = path.parent() {
        ensure_private_dir(parent)?;
    }
    let encoded = serde_json::to_vec_pretty(registry).map_err(|err| {
        HostError::Storage(format!("failed to serialize extension registry: {err}"))
    })?;
    write_private_file(&path, &encoded)
}

#[cfg(feature = "ext")]
fn derive_extension_id(name: &str) -> Result<ExtensionId, HostError> {
    let mut normalized = String::new();
    let mut last_dash = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            normalized.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !normalized.is_empty() && !last_dash {
            normalized.push('-');
            last_dash = true;
        }
    }
    while normalized.ends_with('-') {
        normalized.pop();
    }
    if normalized.is_empty() {
        normalized.push_str("ext");
    }
    normalized.truncate(64);
    while normalized.ends_with('-') {
        normalized.pop();
    }
    ExtensionId::new(&normalized).map_err(|err| HostError::InvalidParams(err.to_string()))
}

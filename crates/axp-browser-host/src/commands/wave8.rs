//! Authoritative Wave 8 commands backed by real host subsystems:
//! [`crate::geolocation::PermissionPromptCoordinator`], `axp_browser_sync::SyncEngine`,
//! `axp_browser_ai::AiRouter`, [`crate::crash_store::CrashStore`], and
//! [`crate::receipts::ReceiptLedger`].

use std::time::{SystemTime, UNIX_EPOCH};

use axp_browser_proto::{ActionReceipt, CrashKind, CrashReport};
use axp_browser_store::StoredSetting;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::commands::envelope::{ActorContext, BrowserCommandService, ExecOptions};
use crate::commands::idempotency::CommandIdempotencyStore;
use crate::error::HostError;
use crate::geolocation::PendingPermissionSummary;

/// Canonical state URI exposing live permission prompt queue and resolution counts.
pub(crate) const PROMPTS_URI: &str = "state://browser/prompts";
/// Canonical state URI exposing live sync engine status.
pub(crate) const SYNC_URI: &str = "state://browser/sync";
/// Canonical state URI exposing live AI settings and approval queue.
pub(crate) const AI_URI: &str = "state://browser/ai";
/// Canonical state URI exposing live crash store and action receipt recovery status.
pub(crate) const RECOVERY_URI: &str = "state://browser/recovery";

#[cfg(feature = "ai")]
const DEFAULT_AI_MAX_TOKENS: u32 = 256;
const AI_APPROVAL_QUEUE_KEY: &str = "ai.approval_queue";

/// Resolution action applied to an in-flight human-plane permission prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptResolution {
    /// Approve and persist `Allow` in the site permission broker.
    Allow,
    /// Approve once without persisting a broker entry.
    AllowOnce,
    /// Deny and persist `Deny` in the site permission broker.
    Deny,
    /// Dismiss the pending prompt with `Deny` without persisting.
    Dismiss,
}

/// Outcome returned by [`BrowserCommandService::respond_permission_prompt`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptResponseResult {
    /// Identifier of the targeted permission prompt.
    pub request_id: String,
    /// Resolution action applied.
    pub action: PromptResolution,
    /// Whether an active pending prompt matched `request_id`.
    pub resolved: bool,
    /// Whether a decision was persisted to the site permission broker.
    pub persisted: bool,
    /// Authoritative host state revision after the command.
    pub revision: u64,
    /// Whether this result is a non-mutating `dry_run` preview.
    pub dry_run: bool,
}

/// Status snapshot of the host's encrypted CRDT sync engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncStatusSummary {
    /// Whether the `sync` Cargo feature is compiled into this host.
    pub feature_enabled: bool,
    /// Whether a [`axp_browser_sync::SyncEngine`] instance is currently attached.
    pub configured: bool,
    /// Active sync mode label (`"enabled"`, `"disabled"`, or `"unconfigured"`).
    pub mode: String,
    /// Bound profile identifier, when configured.
    pub profile_id: Option<String>,
    /// Bound device identifier, when configured.
    pub device_id: Option<String>,
    /// Highest local segment sequence emitted by this device.
    pub local_seq: u64,
    /// Sorted filenames of persisted encrypted `.seg` files on disk for this profile.
    pub persisted_segments: Vec<String>,
    /// SHA-256 manifest digest (`sha256:<64-lowercase-hex>`) over sorted persisted segments.
    pub manifest_sha256: Option<String>,
    /// Highest `OrSet` tag counter emitted by this device.
    pub tag_counter: u64,
    /// Number of distinct remote devices tracked in pulled cursors.
    pub tracked_devices: usize,
}

/// Outcome returned by [`BrowserCommandService::sync_push`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncPushResult {
    /// Sequence number of the pushed encrypted segment (`0` on `dry_run`).
    pub segment_seq: u64,
    /// Profile identifier owning the pushed segment.
    pub profile_id: String,
    /// Device identifier that emitted the segment.
    pub device_id: String,
    /// Authoritative host state revision after the command.
    pub revision: u64,
    /// Whether this result is a non-mutating `dry_run` preview.
    pub dry_run: bool,
}

/// Outcome returned by [`BrowserCommandService::sync_pull`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncPullResult {
    /// Number of remote segments decrypted and merged (`0` on `dry_run`).
    pub merged_segments: usize,
    /// Highest local segment sequence after the pull.
    pub local_seq: u64,
    /// Authoritative host state revision after the command.
    pub revision: u64,
    /// Whether this result is a non-mutating `dry_run` preview.
    pub dry_run: bool,
}

/// Status snapshot of the host's policy-enforcing AI router.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiStatusSummary {
    /// Whether the `ai` Cargo feature is compiled into this host.
    pub feature_enabled: bool,
    /// Active AI mode label (`"disabled"`, `"local"`, `"byok"`, `"hybrid"`, or `"unavailable"`).
    pub mode: String,
    /// Whether AI requests are enabled by policy.
    pub enabled: bool,
}

/// Outcome returned by [`BrowserCommandService::ai_summarize_text`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiSummaryResult {
    /// Model identifier reported by the backing AI provider.
    pub model: String,
    /// Summary text produced by the backing AI provider.
    pub summary: String,
}

/// Snapshot of durable action receipts inspected from [`crate::receipts::ReceiptLedger`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceiptsInspection {
    /// All durable action receipts sorted newest-first.
    pub receipts: Vec<ActionReceipt>,
    /// Total number of durable receipts returned.
    pub total_count: usize,
    /// Number of receipts currently retained in the bounded hot cache.
    pub hot_cache_len: usize,
    /// Highest evicted sequence watermark persisted in the ledger.
    pub evicted_watermark: u64,
}

/// Outcome returned by [`BrowserCommandService::clear_crashes`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClearCrashesResult {
    /// Number of crash reports removed (`0` on `dry_run`).
    pub cleared_count: usize,
    /// Authoritative host state revision after the command.
    pub revision: u64,
    /// Whether this result is a non-mutating `dry_run` preview.
    pub dry_run: bool,
}

fn unix_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

#[cfg(feature = "ai")]
const fn ai_mode_label(mode: axp_browser_proto::AiMode) -> &'static str {
    match mode {
        axp_browser_proto::AiMode::Disabled => "disabled",
        axp_browser_proto::AiMode::Local => "local",
        axp_browser_proto::AiMode::Byok => "byok",
        axp_browser_proto::AiMode::Hybrid => "hybrid",
    }
}

impl<A: EngineAdapter + 'static> BrowserCommandService<'_, A> {
    /// List metadata for all in-flight human-plane permission prompts.
    pub fn list_permission_prompts(&self) -> Result<Vec<PendingPermissionSummary>, HostError> {
        self.state.permission_prompts().list_pending()
    }

    /// Enqueue a pending permission prompt without granting any permission.
    pub fn queue_permission_prompt(
        &self,
        request_id: Option<&str>,
        tab_id: u64,
        profile_id: Option<&str>,
        origin: &str,
        kind: axp_browser_proto::PermissionKind,
        opts: &ExecOptions,
    ) -> Result<PendingPermissionSummary, HostError> {
        self.check_expected_revision(opts)?;
        let profile = self.resolve_profile(profile_id)?;
        let summary = self.state.permission_prompts().enqueue_prompt(
            request_id,
            crate::geolocation::PermissionRequestParams {
                tab_id,
                profile_id: profile,
                top_site: origin.to_owned(),
                origin: origin.to_owned(),
                kind,
                is_agent_controlled: false,
            },
        )?;
        let rev = self.state.next_rev();
        self.state.notify_state_changed(PROMPTS_URI, rev);
        Ok(summary)
    }

    /// Resolve or dismiss an in-flight human-plane permission prompt.
    ///
    /// Non-human actors (including [`ActorContext::Agent`]) cannot approve prompts
    /// with [`PromptResolution::Allow`] or [`PromptResolution::AllowOnce`].
    pub fn respond_permission_prompt(
        &self,
        actor: &ActorContext,
        request_id: &str,
        action: PromptResolution,
        opts: &ExecOptions,
    ) -> Result<PromptResponseResult, HostError> {
        if request_id.trim().is_empty() {
            return Err(HostError::InvalidParams(
                "permission prompt `request_id` must not be empty".to_owned(),
            ));
        }
        let is_allow = matches!(
            action,
            PromptResolution::Allow | PromptResolution::AllowOnce
        );
        if is_allow && !matches!(actor, ActorContext::Human) {
            return Err(HostError::Unauthorized(
                "only a human actor may approve permission prompts".to_owned(),
            ));
        }
        self.check_expected_revision(opts)?;
        let digest = format!("prompts:{action:?}:{request_id}");
        if let Some(replayed) = self.lookup_idempotency::<PromptResponseResult>(opts, &digest)? {
            return Ok(replayed);
        }
        let persist = matches!(action, PromptResolution::Allow | PromptResolution::Deny);
        if opts.dry_run {
            let exists = self
                .state
                .permission_prompts()
                .list_pending()?
                .iter()
                .any(|item| item.request_id == request_id);
            return Ok(PromptResponseResult {
                request_id: request_id.to_owned(),
                action,
                resolved: exists,
                persisted: false,
                revision: self.state.revision(),
                dry_run: true,
            });
        }
        let resolved = if persist {
            let broker = self.state.permissions_mutex().lock().map_err(|_| {
                HostError::Server("site permission broker lock poisoned".to_owned())
            })?;
            self.state
                .permission_prompts()
                .respond(request_id, is_allow, true, &broker)?
        } else {
            self.state
                .permission_prompts()
                .respond_once(request_id, is_allow)?
        };
        let revision = if resolved {
            self.state.domain_revs.record_prompt_resolved();
            let rev = self.state.next_rev();
            self.state.notify_state_changed(PROMPTS_URI, rev);
            rev
        } else {
            self.state.revision()
        };
        let result = PromptResponseResult {
            request_id: request_id.to_owned(),
            action,
            resolved,
            persisted: resolved && persist,
            revision,
            dry_run: false,
        };
        self.record_idempotency(opts, digest, &result)?;
        Ok(result)
    }

    /// Return live status for the host's [`axp_browser_sync::SyncEngine`].
    pub fn sync_status(&self) -> Result<SyncStatusSummary, HostError> {
        let inactive = |feature_enabled: bool, mode: &str| SyncStatusSummary {
            feature_enabled,
            configured: false,
            mode: mode.to_owned(),
            profile_id: None,
            device_id: None,
            local_seq: 0,
            persisted_segments: Vec::new(),
            manifest_sha256: None,
            tag_counter: 0,
            tracked_devices: 0,
        };
        #[cfg(feature = "sync")]
        {
            let guard = self
                .state
                .subsystems()
                .sync()
                .lock()
                .map_err(|_| HostError::Server("sync lock poisoned".to_owned()))?;
            let Some(engine) = guard.as_ref() else {
                return Ok(inactive(true, "unconfigured"));
            };
            let cp = engine.checkpoint();
            let mode = match engine.mode() {
                axp_browser_sync::SyncMode::Disabled => "disabled",
                axp_browser_sync::SyncMode::Enabled => "enabled",
            };
            let backend = engine.backend();
            let profile = engine.profile_id();
            let persisted_segments = backend
                .list_persisted_segments(profile)
                .map_err(|err| HostError::Server(err.to_string()))?;
            let manifest_sha256 = backend
                .manifest_sha256(profile)
                .map_err(|err| HostError::Server(err.to_string()))?;
            Ok(SyncStatusSummary {
                feature_enabled: true,
                configured: true,
                mode: mode.to_owned(),
                profile_id: Some(profile.to_owned()),
                device_id: Some(engine.device_id().to_owned()),
                local_seq: cp.local_seq,
                persisted_segments,
                manifest_sha256,
                tag_counter: cp.tag_counter,
                tracked_devices: cp.pulled_by_device.len(),
            })
        }
        #[cfg(not(feature = "sync"))]
        {
            Ok(inactive(false, "feature_disabled"))
        }
    }

    /// Encrypt and push a delta segment using the live [`axp_browser_sync::SyncEngine`].
    pub fn sync_push(
        &self,
        _actor: &ActorContext,
        opts: &ExecOptions,
    ) -> Result<SyncPushResult, HostError> {
        self.check_expected_revision(opts)?;
        let digest = "sync:push".to_owned();
        if let Some(replayed) = self.lookup_idempotency::<SyncPushResult>(opts, &digest)? {
            return Ok(replayed);
        }
        #[cfg(feature = "sync")]
        {
            let mut guard = self
                .state
                .subsystems()
                .sync()
                .lock()
                .map_err(|_| HostError::Server("sync lock poisoned".to_owned()))?;
            let engine = guard.as_mut().ok_or_else(|| HostError::ControlDisabled {
                control: "browser.sync".to_owned(),
                reason: "sync engine is not configured".to_owned(),
            })?;
            if opts.dry_run {
                return Ok(SyncPushResult {
                    segment_seq: 0,
                    profile_id: engine.profile_id().to_owned(),
                    device_id: engine.device_id().to_owned(),
                    revision: self.state.revision(),
                    dry_run: true,
                });
            }
            let segment = engine
                .push_delta(unix_now_ms())
                .map_err(|err| HostError::Server(err.to_string()))?;
            let rev = self.state.next_rev();
            let result = SyncPushResult {
                segment_seq: segment.segment_seq,
                profile_id: segment.profile_id,
                device_id: segment.device_id,
                revision: rev,
                dry_run: false,
            };
            drop(guard);
            self.state.notify_state_changed(SYNC_URI, rev);
            self.record_idempotency(opts, digest, &result)?;
            Ok(result)
        }
        #[cfg(not(feature = "sync"))]
        {
            Err(HostError::ControlDisabled {
                control: "browser.sync".to_owned(),
                reason: "sync feature is disabled at build time".to_owned(),
            })
        }
    }

    /// Pull and merge unseen encrypted segments using the live [`axp_browser_sync::SyncEngine`].
    pub fn sync_pull(
        &self,
        _actor: &ActorContext,
        opts: &ExecOptions,
    ) -> Result<SyncPullResult, HostError> {
        self.check_expected_revision(opts)?;
        let digest = "sync:pull".to_owned();
        if let Some(replayed) = self.lookup_idempotency::<SyncPullResult>(opts, &digest)? {
            return Ok(replayed);
        }
        #[cfg(feature = "sync")]
        {
            let mut guard = self
                .state
                .subsystems()
                .sync()
                .lock()
                .map_err(|_| HostError::Server("sync lock poisoned".to_owned()))?;
            let engine = guard.as_mut().ok_or_else(|| HostError::ControlDisabled {
                control: "browser.sync".to_owned(),
                reason: "sync engine is not configured".to_owned(),
            })?;
            if opts.dry_run {
                return Ok(SyncPullResult {
                    merged_segments: 0,
                    local_seq: engine.checkpoint().local_seq,
                    revision: self.state.revision(),
                    dry_run: true,
                });
            }
            let merged_segments = engine
                .pull_and_merge(unix_now_ms())
                .map_err(|err| HostError::Server(err.to_string()))?;
            let local_seq = engine.checkpoint().local_seq;
            drop(guard);
            let rev = self.state.next_rev();
            let result = SyncPullResult {
                merged_segments,
                local_seq,
                revision: rev,
                dry_run: false,
            };
            self.state.notify_state_changed(SYNC_URI, rev);
            self.record_idempotency(opts, digest, &result)?;
            Ok(result)
        }
        #[cfg(not(feature = "sync"))]
        {
            Err(HostError::ControlDisabled {
                control: "browser.sync".to_owned(),
                reason: "sync feature is disabled at build time".to_owned(),
            })
        }
    }

    /// Return policy status for the host's [`axp_browser_ai::AiRouter`].
    pub fn ai_status(&self) -> Result<AiStatusSummary, HostError> {
        #[cfg(feature = "ai")]
        {
            let guard = self
                .state
                .subsystems()
                .ai_router()
                .lock()
                .map_err(|_| HostError::Server("ai_router lock poisoned".to_owned()))?;
            let mode = guard.mode();
            Ok(AiStatusSummary {
                feature_enabled: true,
                mode: ai_mode_label(mode).to_owned(),
                enabled: mode != axp_browser_proto::AiMode::Disabled,
            })
        }
        #[cfg(not(feature = "ai"))]
        {
            Ok(AiStatusSummary {
                feature_enabled: false,
                mode: "feature_disabled".to_owned(),
                enabled: false,
            })
        }
    }

    /// Summarize untrusted text through the host's live [`axp_browser_ai::AiRouter`].
    ///
    /// Fails closed with the underlying [`axp_browser_ai::AiError`] when AI is disabled
    /// or no matching provider is configured.
    pub async fn ai_summarize_text(
        &self,
        text: &str,
        origin: &str,
        title: &str,
        max_tokens: Option<u32>,
    ) -> Result<AiSummaryResult, HostError> {
        if text.trim().is_empty() {
            return Err(HostError::InvalidParams(
                "AI summarize `text` must not be empty".to_owned(),
            ));
        }
        #[cfg(feature = "ai")]
        {
            let router = {
                let guard = self
                    .state
                    .subsystems()
                    .ai_router()
                    .lock()
                    .map_err(|_| HostError::Server("ai_router lock poisoned".to_owned()))?;
                guard.clone()
            };
            let (_handle, mut cancel) = axp_browser_ai::cancel_pair();
            let doc = axp_browser_ai::UntrustedDocument {
                origin,
                title,
                text,
            };
            let resp = axp_browser_ai::summarize_page(
                &router,
                doc,
                max_tokens.unwrap_or(DEFAULT_AI_MAX_TOKENS),
                &mut cancel,
            )
            .await
            .map_err(|err| match err {
                axp_browser_ai::AiError::Disabled => HostError::ControlDisabled {
                    control: "browser.ai".to_owned(),
                    reason: err.to_string(),
                },
                axp_browser_ai::AiError::InvalidInput(reason) => HostError::InvalidParams(reason),
                other => HostError::Server(other.to_string()),
            })?;
            Ok(AiSummaryResult {
                model: resp.model,
                summary: resp.text,
            })
        }
        #[cfg(not(feature = "ai"))]
        {
            let _ = (origin, title, max_tokens);
            Err(HostError::ControlDisabled {
                control: "browser.ai".to_owned(),
                reason: "ai feature is disabled at build time".to_owned(),
            })
        }
    }

    fn load_ai_approval_queue(&self) -> Result<Vec<Value>, HostError> {
        let Some(setting) = self
            .state
            .persistent_store()
            .store()
            .get_setting(AI_APPROVAL_QUEUE_KEY)
            .map_err(|err| HostError::Storage(err.to_string()))?
        else {
            return Ok(Vec::new());
        };
        match setting.value {
            Value::Array(items) => Ok(items),
            _ => Err(HostError::Storage(
                "ai.approval_queue setting is not a JSON array".to_owned(),
            )),
        }
    }

    fn save_ai_approval_queue(&self, queue: &[Value]) -> Result<(), HostError> {
        let setting = StoredSetting {
            key: AI_APPROVAL_QUEUE_KEY.to_owned(),
            value: Value::Array(queue.to_vec()),
            category: "ai".to_owned(),
            updated_at_millis: self.state.persistent_store().now_millis(),
        };
        self.state
            .persistent_store()
            .store()
            .set_setting(&setting)
            .map_err(|err| HostError::Storage(err.to_string()))
    }

    /// Stage a new pending AI approval entry in `ai.approval_queue`.
    pub fn ai_stage_approval(
        &self,
        summary: &str,
        requested_action: Option<&str>,
        _actor: &ActorContext,
        opts: &ExecOptions,
    ) -> Result<Value, HostError> {
        if summary.trim().is_empty() {
            return Err(HostError::InvalidParams(
                "AI approval `summary` must not be empty".to_owned(),
            ));
        }
        self.check_expected_revision(opts)?;
        let digest = CommandIdempotencyStore::canonical_request_digest(
            "ai.stage_approval",
            &json!({ "summary": summary, "requested_action": requested_action }),
        );
        if let Some(replayed) = self.lookup_idempotency::<Value>(opts, &digest)? {
            return Ok(replayed);
        }
        let mut queue = self.load_ai_approval_queue()?;
        let next_num = queue
            .iter()
            .filter_map(|e| {
                e.get("approval_id")
                    .and_then(Value::as_str)
                    .and_then(|s| s.strip_prefix("apr_"))
                    .and_then(|n| n.parse::<u64>().ok())
            })
            .max()
            .unwrap_or(0)
            + 1;
        let approval_id = format!("apr_{next_num}");
        let entry = json!({
            "approval_id": approval_id,
            "summary": summary,
            "requested_action": requested_action,
            "status": "pending",
            "created_at_millis": self.state.persistent_store().now_millis(),
        });
        if opts.dry_run {
            return Ok(entry);
        }
        queue.push(entry.clone());
        self.save_ai_approval_queue(&queue)?;
        let rev = self.state.next_rev();
        self.state.persistent_store().bump_revision();
        self.state.notify_state_changed(AI_URI, rev);
        self.record_idempotency(opts, digest, &entry)?;
        Ok(entry)
    }

    /// Approve or reject a pending AI approval entry, rejecting unknown or already-resolved IDs.
    pub fn ai_respond_approval(
        &self,
        approval_id: &str,
        approve: bool,
        _actor: &ActorContext,
        opts: &ExecOptions,
    ) -> Result<Value, HostError> {
        if approval_id.trim().is_empty() {
            return Err(HostError::InvalidParams(
                "AI `approval_id` must not be empty".to_owned(),
            ));
        }
        self.check_expected_revision(opts)?;
        let digest = CommandIdempotencyStore::canonical_request_digest(
            "ai.respond_approval",
            &json!({ "approval_id": approval_id, "approve": approve }),
        );
        if let Some(replayed) = self.lookup_idempotency::<Value>(opts, &digest)? {
            return Ok(replayed);
        }
        let mut queue = self.load_ai_approval_queue()?;
        let Some(entry) = queue
            .iter_mut()
            .find(|e| e.get("approval_id").and_then(Value::as_str) == Some(approval_id))
        else {
            return Err(HostError::InvalidParams(format!(
                "AI approval `{approval_id}` not found"
            )));
        };
        let current_status = entry
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        if current_status != "pending" {
            return Err(HostError::InvalidParams(format!(
                "AI approval `{approval_id}` is already `{current_status}` and cannot be reused"
            )));
        }
        let new_status = if approve { "approved" } else { "rejected" };
        if let Some(obj) = entry.as_object_mut() {
            obj.insert("status".to_owned(), json!(new_status));
            obj.insert(
                "resolved_at_millis".to_owned(),
                json!(self.state.persistent_store().now_millis()),
            );
        }
        let updated = entry.clone();
        if opts.dry_run {
            return Ok(updated);
        }
        self.save_ai_approval_queue(&queue)?;
        let rev = self.state.next_rev();
        self.state.persistent_store().bump_revision();
        self.state.notify_state_changed(AI_URI, rev);
        self.record_idempotency(opts, digest, &updated)?;
        Ok(updated)
    }

    /// Clear all staged entries from `ai.approval_queue`.
    pub fn ai_clear_approvals(
        &self,
        _actor: &ActorContext,
        opts: &ExecOptions,
    ) -> Result<Value, HostError> {
        self.check_expected_revision(opts)?;
        let existing = self.load_ai_approval_queue()?;
        if opts.dry_run {
            return Ok(json!({ "cleared_count": existing.len(), "dry_run": true }));
        }
        self.save_ai_approval_queue(&[])?;
        let rev = self.state.next_rev();
        self.state.persistent_store().bump_revision();
        self.state.notify_state_changed(AI_URI, rev);
        Ok(json!({ "cleared_count": existing.len(), "revision": rev, "dry_run": false }))
    }

    /// Persist a structured crash report into [`crate::crash_store::CrashStore`].
    pub fn record_crash(
        &self,
        report_id: Option<&str>,
        kind: CrashKind,
        message: &str,
        url: Option<&str>,
        opts: &ExecOptions,
    ) -> Result<CrashReport, HostError> {
        self.check_expected_revision(opts)?;
        if message.trim().is_empty() {
            return Err(HostError::InvalidParams(
                "crash report `message` must not be empty".to_owned(),
            ));
        }
        let now_ms = unix_now_ms();
        let report = CrashReport {
            report_id: report_id
                .map(str::to_owned)
                .unwrap_or_else(|| format!("crash-{now_ms}")),
            timestamp_ms: now_ms,
            kind,
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
            message: message.to_owned(),
            renderer_slot: None,
            sanitized_url: url.map(str::to_owned),
        };
        if opts.dry_run {
            return Ok(report);
        }
        self.state.crash_store().write(&report)?;
        let rev = self.state.next_rev();
        self.state.notify_state_changed(RECOVERY_URI, rev);
        Ok(report)
    }

    /// List persisted crash reports from [`crate::crash_store::CrashStore`].
    pub fn list_crashes(&self) -> Result<Vec<CrashReport>, HostError> {
        self.state.crash_store().list()
    }

    /// Inspect persisted durable action receipts from [`crate::receipts::ReceiptLedger`].
    pub fn inspect_receipts(&self) -> Result<ReceiptsInspection, HostError> {
        let ledger = self.state.receipts();
        let receipts = ledger.list_all()?;
        Ok(ReceiptsInspection {
            total_count: receipts.len(),
            hot_cache_len: ledger.hot_cache_len(),
            evicted_watermark: ledger.evicted_watermark(),
            receipts,
        })
    }

    /// Remove all persisted crash reports from [`crate::crash_store::CrashStore`].
    pub fn clear_crashes(
        &self,
        _actor: &ActorContext,
        opts: &ExecOptions,
    ) -> Result<ClearCrashesResult, HostError> {
        self.check_expected_revision(opts)?;
        let digest = "recovery:clear_crashes".to_owned();
        if let Some(replayed) = self.lookup_idempotency::<ClearCrashesResult>(opts, &digest)? {
            return Ok(replayed);
        }
        if opts.dry_run {
            return Ok(ClearCrashesResult {
                cleared_count: 0,
                revision: self.state.revision(),
                dry_run: true,
            });
        }
        let existing = self.state.crash_store().list()?;
        self.state.crash_store().clear()?;
        let rev = self.state.next_rev();
        self.state.notify_state_changed(RECOVERY_URI, rev);
        let result = ClearCrashesResult {
            cleared_count: existing.len(),
            revision: rev,
            dry_run: false,
        };
        self.record_idempotency(opts, digest, &result)?;
        Ok(result)
    }
}

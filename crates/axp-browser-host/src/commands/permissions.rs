//! Authoritative human-plane site permission commands backed by [`crate::permissions::SitePermissionBroker`].

use axp_browser_proto::{PermissionDecision, PermissionKind};
use serde::{Deserialize, Serialize};

use crate::adapter::EngineAdapter;
use crate::commands::envelope::{ActorContext, BrowserCommandService, ExecOptions};
use crate::error::HostError;

/// Typed summary of a single persisted site permission record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionSummary {
    /// Origin string owning the permission entry.
    pub origin: String,
    /// Stable lowercase permission identifier (for example `"camera"` or `"notifications"`).
    pub permission: String,
    /// Stable lowercase decision label (`"allow"`, `"deny"`, or `"prompt"`).
    pub decision: String,
}

impl<A: EngineAdapter + 'static> BrowserCommandService<'_, A> {
    /// List all persisted site permissions for the default profile.
    #[must_use]
    pub fn list_permissions(&self) -> Vec<PermissionSummary> {
        let profile_id = self.state.default_profile_id();
        let Ok(broker) = self.state.permissions_mutex().lock() else {
            return Vec::new();
        };
        let Ok(records) = broker.list_profile(profile_id) else {
            return Vec::new();
        };
        let mut out: Vec<PermissionSummary> = records
            .into_iter()
            .map(|entry| PermissionSummary {
                origin: entry.origin,
                permission: entry.kind.as_str().to_owned(),
                decision: decision_to_str(entry.decision).to_owned(),
            })
            .collect();
        out.sort_by(|a, b| {
            a.origin
                .cmp(&b.origin)
                .then_with(|| a.permission.cmp(&b.permission))
        });
        out
    }

    /// Return the persisted decision for `(origin, kind)` in the default profile.
    pub fn get_permission(&self, origin: &str, kind: &str) -> Result<PermissionSummary, HostError> {
        let normalized_origin = validate_origin(origin)?;
        let parsed_kind = parse_permission_kind(kind)?;
        let profile_id = self.state.default_profile_id();
        let broker = self
            .state
            .permissions_mutex()
            .lock()
            .map_err(|_| HostError::Server("permissions mutex poisoned".to_owned()))?;
        let decision = broker.get(
            profile_id,
            normalized_origin,
            normalized_origin,
            parsed_kind,
        )?;
        Ok(PermissionSummary {
            origin: normalized_origin.to_owned(),
            permission: parsed_kind.as_str().to_owned(),
            decision: decision_to_str(decision).to_owned(),
        })
    }

    /// Set a site permission decision for `(origin, kind)`.
    ///
    /// Enforces `human_only` authority for grants: non-human actors (including
    /// [`ActorContext::Agent`]) cannot self-approve [`PermissionDecision::Allow`],
    /// though revoking or denying remains permitted.
    pub fn set_permission(
        &self,
        actor: &ActorContext,
        origin: &str,
        kind: &str,
        decision: &str,
        opts: &ExecOptions,
    ) -> Result<PermissionSummary, HostError> {
        self.check_expected_revision(opts)?;
        let normalized_origin = validate_origin(origin)?;
        let parsed_kind = parse_permission_kind(kind)?;
        let parsed_decision = parse_permission_decision(decision)?;
        if parsed_decision == PermissionDecision::Allow && !matches!(actor, ActorContext::Human) {
            return Err(HostError::Unauthorized(
                "only a human actor may grant site permissions".to_owned(),
            ));
        }

        let summary = PermissionSummary {
            origin: normalized_origin.to_owned(),
            permission: parsed_kind.as_str().to_owned(),
            decision: decision_to_str(parsed_decision).to_owned(),
        };
        if opts.dry_run {
            return Ok(summary);
        }

        let profile_id = self.state.default_profile_id();
        {
            let broker = self
                .state
                .permissions_mutex()
                .lock()
                .map_err(|_| HostError::Server("permissions mutex poisoned".to_owned()))?;
            broker.set(
                profile_id,
                normalized_origin,
                normalized_origin,
                parsed_kind,
                parsed_decision,
            )?;
        }
        let rev = self.state.next_rev();
        self.state
            .notify_state_changed("state://browser/permissions", rev);
        Ok(summary)
    }

    /// Remove any persisted site permission decision for `(origin, kind)`.
    pub fn revoke_permission(
        &self,
        _actor: &ActorContext,
        origin: &str,
        kind: &str,
        opts: &ExecOptions,
    ) -> Result<(), HostError> {
        self.check_expected_revision(opts)?;
        let normalized_origin = validate_origin(origin)?;
        let parsed_kind = parse_permission_kind(kind)?;
        if opts.dry_run {
            return Ok(());
        }

        let profile_id = self.state.default_profile_id();
        {
            let broker = self
                .state
                .permissions_mutex()
                .lock()
                .map_err(|_| HostError::Server("permissions mutex poisoned".to_owned()))?;
            let _removed = broker.remove(
                profile_id,
                normalized_origin,
                normalized_origin,
                parsed_kind,
            )?;
        }
        let rev = self.state.next_rev();
        self.state
            .notify_state_changed("state://browser/permissions", rev);
        Ok(())
    }
}

fn validate_origin(origin: &str) -> Result<&str, HostError> {
    let trimmed = origin.trim();
    if trimmed.is_empty() {
        return Err(HostError::InvalidParams(
            "permission origin must be non-empty".to_owned(),
        ));
    }
    let parsed = url::Url::parse(trimmed)
        .map_err(|err| HostError::InvalidParams(format!("invalid permission origin: {err}")))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host().is_none() {
        return Err(HostError::InvalidParams(format!(
            "permission origin must be an http/https origin, got `{trimmed}`"
        )));
    }
    Ok(trimmed)
}

fn parse_permission_kind(value: &str) -> Result<PermissionKind, HostError> {
    match value {
        "camera" => Ok(PermissionKind::Camera),
        "microphone" => Ok(PermissionKind::Microphone),
        "notifications" => Ok(PermissionKind::Notifications),
        "javascript" => Ok(PermissionKind::JavaScript),
        "clipboard_read" => Ok(PermissionKind::ClipboardRead),
        "clipboard_write" => Ok(PermissionKind::ClipboardWrite),
        "geolocation" => Ok(PermissionKind::Geolocation),
        "autoplay" => Ok(PermissionKind::Autoplay),
        "webauthn" => Ok(PermissionKind::WebAuthn),
        "local_network" => Ok(PermissionKind::LocalNetwork),
        other => Err(HostError::InvalidParams(format!(
            "unknown permission kind: `{other}`"
        ))),
    }
}

fn parse_permission_decision(value: &str) -> Result<PermissionDecision, HostError> {
    match value {
        "allow" => Ok(PermissionDecision::Allow),
        "deny" => Ok(PermissionDecision::Deny),
        "prompt" => Ok(PermissionDecision::Prompt),
        other => Err(HostError::InvalidParams(format!(
            "invalid permission decision `{other}`; expected allow, deny, or prompt"
        ))),
    }
}

const fn decision_to_str(decision: PermissionDecision) -> &'static str {
    match decision {
        PermissionDecision::Allow => "allow",
        PermissionDecision::Deny => "deny",
        PermissionDecision::Prompt => "prompt",
    }
}

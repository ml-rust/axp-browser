//! Authoritative privacy, cookie-metadata, credential-vault, and lifecycle commands.

use std::collections::BTreeSet;

use axp_browser_net::{SameSite, strip_tracking_params};
use axp_browser_proto::ShieldMode;
use axp_browser_sandbox::sandbox_enforcement_tier;
use serde::{Deserialize, Serialize};
use serde_json::json;
use url::Url;

use crate::adapter::EngineAdapter;
use crate::commands::advanced::presentation_mode_label;
use crate::commands::envelope::{ActorContext, BrowserCommandService, ExecOptions};
use crate::commands::idempotency::CommandIdempotencyStore;
use crate::error::HostError;
use crate::profile_registry::validate_profile_id_or_ephemeral;

pub(crate) const COOKIES_URI: &str = "state://browser/cookies";
pub(crate) const CREDENTIALS_URI: &str = "state://browser/credentials";
const HISTORY_URI: &str = "state://browser/history";
const SESSION_URI: &str = "state://browser/session";

/// Redacted cookie metadata record (never contains raw cookie values).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CookieMetadata {
    /// Partition origin owning the cookie.
    pub origin: String,
    /// Cookie `Domain` attribute, if explicitly set.
    pub domain: Option<String>,
    /// Cookie name.
    pub name: String,
    /// Cookie `Path` attribute.
    pub path: String,
    /// Whether the `Secure` attribute is set.
    pub secure: bool,
    /// Whether the `HttpOnly` attribute is set.
    pub http_only: bool,
    /// `SameSite` policy label (`"strict"`, `"lax"`, or `"none"`).
    pub same_site: String,
}

/// Outcome returned by [`BrowserCommandService::delete_cookies`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteCookiesResult {
    /// Origin targeted by deletion.
    pub origin: String,
    /// Number of cookies removed (`0` on `dry_run`).
    pub removed: usize,
    /// Authoritative host state revision after the command.
    pub revision: u64,
    /// Whether this result is a non-mutating `dry_run` preview.
    pub dry_run: bool,
}

/// Outcome returned by [`BrowserCommandService::clear_browsing_data`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClearBrowsingDataResult {
    /// Number of cookies removed across cleared origins.
    pub cookies_removed: usize,
    /// Whether browsing history was cleared.
    pub history_cleared: bool,
    /// Authoritative host state revision after the command.
    pub revision: u64,
    /// Whether this result is a non-mutating `dry_run` preview.
    pub dry_run: bool,
}

/// Outcome returned by [`BrowserCommandService::strip_tracking_url`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StripTrackingUrlResult {
    /// Original URL supplied by the caller.
    pub original_url: String,
    /// Sanitized URL with tracking query parameters removed.
    pub stripped_url: String,
    /// Number of tracking query parameters removed.
    pub removed_count: usize,
}

/// Non-secret metadata for a credential stored in [`crate::CredentialVault`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialAccountMeta {
    /// Vault entry identifier.
    pub id: String,
    /// Bound origin string.
    pub origin: String,
    /// Owning profile identifier.
    pub profile_id: String,
}

/// Outcome returned by [`BrowserCommandService::delete_credential`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteCredentialResult {
    /// Vault entry identifier.
    pub id: String,
    /// Bound origin string.
    pub origin: String,
    /// Whether the entry existed and was deleted (`false` on `dry_run`).
    pub deleted: bool,
    /// Authoritative host state revision after the command.
    pub revision: u64,
    /// Whether this result is a non-mutating `dry_run` preview.
    pub dry_run: bool,
}

/// Live host lifecycle, version, and process metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LifecycleSummary {
    /// Crate/host version string from `CARGO_PKG_VERSION`.
    pub version: String,
    /// Operating system process ID of the host binary.
    pub pid: u32,
    /// Active presentation mode label.
    pub presentation_mode: String,
    /// Whether a sandbox report is present and not degraded.
    pub sandbox_enforced: bool,
    /// Granted sandbox enforcement tier label, if available.
    pub sandbox_granted_tier: Option<String>,
    /// Number of currently open live tabs.
    pub live_tab_count: usize,
    /// Number of currently open windows.
    pub live_window_count: usize,
    /// Current authoritative host state revision.
    pub revision: u64,
}

fn same_site_label(policy: SameSite) -> &'static str {
    match policy {
        SameSite::Strict => "strict",
        SameSite::Lax => "lax",
        SameSite::None => "none",
    }
}

fn normalize_http_origin(raw: &str) -> Result<String, HostError> {
    let parsed = Url::parse(raw)
        .map_err(|err| HostError::InvalidParams(format!("invalid url `{raw}`: {err}")))?;
    let scheme = parsed.scheme();
    if scheme != "http" && scheme != "https" {
        return Err(HostError::InvalidParams(format!(
            "unsupported url scheme `{scheme}`; expected http or https"
        )));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| HostError::InvalidParams("url must include a host".to_owned()))?;
    Ok(match parsed.port() {
        Some(port) => format!("{scheme}://{host}:{port}"),
        None => format!("{scheme}://{host}"),
    })
}

impl<'a, A: EngineAdapter + 'static> BrowserCommandService<'a, A> {
    pub(super) fn resolve_profile(&self, profile_id: Option<&str>) -> Result<String, HostError> {
        let profile = profile_id
            .unwrap_or_else(|| self.state.default_profile_id())
            .to_owned();
        validate_profile_id_or_ephemeral(&profile)?;
        Ok(profile)
    }

    fn collect_target_origins(&self, origin: Option<&str>) -> Result<Vec<String>, HostError> {
        if let Some(raw) = origin {
            return Ok(vec![normalize_http_origin(raw)?]);
        }
        let mut origins = BTreeSet::new();
        for snap in self.state.list_snapshots() {
            if let Ok(norm) = normalize_http_origin(&snap.url) {
                origins.insert(norm);
            }
        }
        Ok(origins.into_iter().collect())
    }

    /// List redacted cookie metadata from the real [`axp_browser_net::CookieJar`].
    ///
    /// Never exposes raw cookie values.
    pub fn list_cookies_metadata(
        &self,
        profile_id: Option<&str>,
        origin: Option<&str>,
    ) -> Result<Vec<CookieMetadata>, HostError> {
        let profile = self.resolve_profile(profile_id)?;
        let origins = self.collect_target_origins(origin)?;
        let jar_arc = self.state.cookie_jar_for_profile(&profile)?;
        let jar = jar_arc
            .lock()
            .map_err(|_| HostError::Server("cookie jar lock poisoned".to_owned()))?;
        let mut out = Vec::new();
        for orig in origins {
            for cookie in jar.cookies_for(&profile, &orig, &orig) {
                out.push(CookieMetadata {
                    origin: orig.clone(),
                    domain: cookie.domain.clone(),
                    name: cookie.name.clone(),
                    path: cookie.path.clone(),
                    secure: cookie.secure,
                    http_only: cookie.http_only,
                    same_site: same_site_label(cookie.same_site).to_owned(),
                });
            }
        }
        Ok(out)
    }

    /// Remove one named cookie or all cookies for `origin` from the real `CookieJar`.
    pub fn delete_cookies(
        &self,
        _actor: &ActorContext,
        profile_id: Option<&str>,
        origin: &str,
        name: Option<&str>,
        opts: &ExecOptions,
    ) -> Result<DeleteCookiesResult, HostError> {
        self.check_expected_revision(opts)?;
        let profile = self.resolve_profile(profile_id)?;
        let norm_origin = normalize_http_origin(origin)?;
        let digest = CommandIdempotencyStore::canonical_request_digest(
            "privacy.delete_cookies",
            &json!({ "profile_id": profile, "origin": norm_origin, "name": name }),
        );
        if let Some(replayed) = self.lookup_idempotency::<DeleteCookiesResult>(opts, &digest)? {
            return Ok(replayed);
        }
        if opts.dry_run {
            return Ok(DeleteCookiesResult {
                origin: norm_origin,
                removed: 0,
                revision: self.state.revision(),
                dry_run: true,
            });
        }
        let jar_arc = self.state.cookie_jar_for_profile(&profile)?;
        let mut jar = jar_arc
            .lock()
            .map_err(|_| HostError::Server("cookie jar lock poisoned".to_owned()))?;
        let removed = match name {
            Some(cookie_name) => {
                usize::from(jar.remove_cookie(&profile, &norm_origin, &norm_origin, cookie_name))
            }
            None => jar
                .clear_origin(&profile, &norm_origin)
                .map_err(|err| HostError::Server(err.to_string()))?,
        };
        drop(jar);
        let revision = if removed > 0 {
            let rev = self.state.next_rev();
            self.state.notify_state_changed(COOKIES_URI, rev);
            rev
        } else {
            self.state.revision()
        };
        let outcome = DeleteCookiesResult {
            origin: norm_origin,
            removed,
            revision,
            dry_run: false,
        };
        self.record_idempotency(opts, digest, &outcome)?;
        Ok(outcome)
    }

    /// Clear cookies for target origin(s) and optionally clear persisted browsing history.
    pub fn clear_browsing_data(
        &self,
        _actor: &ActorContext,
        profile_id: Option<&str>,
        origin: Option<&str>,
        clear_cookies: bool,
        clear_history: bool,
        opts: &ExecOptions,
    ) -> Result<ClearBrowsingDataResult, HostError> {
        self.check_expected_revision(opts)?;
        let profile = self.resolve_profile(profile_id)?;
        let origins = if clear_cookies {
            self.collect_target_origins(origin)?
        } else {
            Vec::new()
        };
        let digest = CommandIdempotencyStore::canonical_request_digest(
            "privacy.clear_browsing_data",
            &json!({
                "profile_id": profile,
                "origins": origins,
                "clear_cookies": clear_cookies,
                "clear_history": clear_history,
            }),
        );
        if let Some(replayed) = self.lookup_idempotency::<ClearBrowsingDataResult>(opts, &digest)? {
            return Ok(replayed);
        }
        if opts.dry_run {
            return Ok(ClearBrowsingDataResult {
                cookies_removed: 0,
                history_cleared: false,
                revision: self.state.revision(),
                dry_run: true,
            });
        }
        let mut cookies_removed = 0usize;
        if clear_cookies && !origins.is_empty() {
            let jar_arc = self.state.cookie_jar_for_profile(&profile)?;
            let mut jar = jar_arc
                .lock()
                .map_err(|_| HostError::Server("cookie jar lock poisoned".to_owned()))?;
            for orig in &origins {
                cookies_removed = cookies_removed.saturating_add(
                    jar.clear_origin(&profile, orig)
                        .map_err(|err| HostError::Server(err.to_string()))?,
                );
            }
        }
        if clear_history {
            let daily = self.state.persistent_store();
            daily
                .store()
                .clear_history()
                .map_err(|err| HostError::Storage(err.to_string()))?;
            daily.bump_revision();
        }
        let revision = if cookies_removed > 0 || clear_history {
            let rev = self.state.next_rev();
            if cookies_removed > 0 {
                self.state.notify_state_changed(COOKIES_URI, rev);
            }
            if clear_history {
                self.state.notify_state_changed(HISTORY_URI, rev);
            }
            rev
        } else {
            self.state.revision()
        };
        let outcome = ClearBrowsingDataResult {
            cookies_removed,
            history_cleared: clear_history,
            revision,
            dry_run: false,
        };
        self.record_idempotency(opts, digest, &outcome)?;
        Ok(outcome)
    }

    /// Strip tracking query parameters from `raw_url` using `axp_browser_net::strip_tracking_params`.
    pub fn strip_tracking_url(
        &self,
        raw_url: &str,
        top_site: Option<&str>,
        strict: bool,
    ) -> Result<StripTrackingUrlResult, HostError> {
        let mut parsed = Url::parse(raw_url)
            .map_err(|err| HostError::InvalidParams(format!("invalid url `{raw_url}`: {err}")))?;
        let mode = if strict {
            ShieldMode::Strict
        } else {
            ShieldMode::Standard
        };
        let removed_count = strip_tracking_params(&mut parsed, top_site, mode);
        Ok(StripTrackingUrlResult {
            original_url: raw_url.to_owned(),
            stripped_url: parsed.to_string(),
            removed_count,
        })
    }

    /// List non-secret credential metadata across origins without decrypting passwords.
    pub fn list_credentials(
        &self,
        profile_id: Option<&str>,
    ) -> Result<Vec<CredentialAccountMeta>, HostError> {
        let vault = self
            .state
            .subsystems()
            .vault()?
            .ok_or_else(|| HostError::Unauthorized("credential vault is locked".to_owned()))?;
        let rows = vault.list_all_entry_meta(profile_id)?;
        Ok(rows
            .into_iter()
            .map(|(profile_id, origin, id)| CredentialAccountMeta {
                id,
                origin,
                profile_id,
            })
            .collect())
    }

    /// List credential metadata from [`crate::CredentialVault`] without decrypting secrets.
    pub fn list_credential_accounts(
        &self,
        profile_id: Option<&str>,
        origin: &str,
    ) -> Result<Vec<CredentialAccountMeta>, HostError> {
        let profile = self.resolve_profile(profile_id)?;
        let norm_origin = normalize_http_origin(origin)?;
        let vault = self
            .state
            .subsystems()
            .vault()?
            .ok_or_else(|| HostError::Unauthorized("credential vault is locked".to_owned()))?;
        let ids = vault.list_entry_ids(&profile, &norm_origin)?;
        Ok(ids
            .into_iter()
            .map(|id| CredentialAccountMeta {
                id,
                origin: norm_origin.clone(),
                profile_id: profile.clone(),
            })
            .collect())
    }

    /// Encrypt and save a credential into the real [`crate::CredentialVault`].
    #[allow(clippy::too_many_arguments)]
    pub fn save_credential(
        &self,
        _actor: &ActorContext,
        profile_id: Option<&str>,
        origin: &str,
        entry_id: &str,
        username: &str,
        password: &str,
        opts: &ExecOptions,
    ) -> Result<CredentialAccountMeta, HostError> {
        self.check_expected_revision(opts)?;
        let profile = self.resolve_profile(profile_id)?;
        let norm_origin = normalize_http_origin(origin)?;
        if entry_id.trim().is_empty() {
            return Err(HostError::InvalidParams(
                "credential entry id must not be empty".to_owned(),
            ));
        }
        let digest = CommandIdempotencyStore::canonical_request_digest(
            "credentials.save",
            &json!({
                "profile_id": profile,
                "origin": norm_origin,
                "id": entry_id,
                "username": username,
                "password": password,
            }),
        );
        if let Some(replayed) = self.lookup_idempotency::<CredentialAccountMeta>(opts, &digest)? {
            return Ok(replayed);
        }
        let meta = CredentialAccountMeta {
            id: entry_id.to_owned(),
            origin: norm_origin.clone(),
            profile_id: profile.clone(),
        };
        if opts.dry_run {
            return Ok(meta);
        }
        let vault = self
            .state
            .subsystems()
            .vault()?
            .ok_or_else(|| HostError::Unauthorized("credential vault is locked".to_owned()))?;
        vault.put(&profile, &norm_origin, entry_id, username, password)?;
        let rev = self.state.next_rev();
        self.state.notify_state_changed(CREDENTIALS_URI, rev);
        self.state.notify_state_changed(SESSION_URI, rev);
        self.record_idempotency(opts, digest, &meta)?;
        Ok(meta)
    }

    /// Delete a credential entry from the real [`crate::CredentialVault`].
    pub fn delete_credential(
        &self,
        _actor: &ActorContext,
        profile_id: Option<&str>,
        origin: &str,
        entry_id: &str,
        opts: &ExecOptions,
    ) -> Result<DeleteCredentialResult, HostError> {
        self.check_expected_revision(opts)?;
        let profile = self.resolve_profile(profile_id)?;
        let norm_origin = normalize_http_origin(origin)?;
        let digest = CommandIdempotencyStore::canonical_request_digest(
            "credentials.delete",
            &json!({ "profile_id": profile, "origin": norm_origin, "id": entry_id }),
        );
        if let Some(replayed) = self.lookup_idempotency::<DeleteCredentialResult>(opts, &digest)? {
            return Ok(replayed);
        }
        if opts.dry_run {
            return Ok(DeleteCredentialResult {
                id: entry_id.to_owned(),
                origin: norm_origin,
                deleted: false,
                revision: self.state.revision(),
                dry_run: true,
            });
        }
        let vault = self
            .state
            .subsystems()
            .vault()?
            .ok_or_else(|| HostError::Unauthorized("credential vault is locked".to_owned()))?;
        let deleted = vault.delete(&profile, &norm_origin, entry_id)?;
        let revision = if deleted {
            let rev = self.state.next_rev();
            self.state.notify_state_changed(CREDENTIALS_URI, rev);
            self.state.notify_state_changed(SESSION_URI, rev);
            rev
        } else {
            self.state.revision()
        };
        let outcome = DeleteCredentialResult {
            id: entry_id.to_owned(),
            origin: norm_origin,
            deleted,
            revision,
            dry_run: false,
        };
        self.record_idempotency(opts, digest, &outcome)?;
        Ok(outcome)
    }

    /// Reject raw credential export unconditionally (human-only boundary).
    pub fn reject_export_raw_credentials(&self) -> Result<(), HostError> {
        Err(HostError::Unauthorized(
            "raw credential export is human_only and denied for agents".to_owned(),
        ))
    }

    /// Inspect live host version, OS process id, sandbox status, and tab/window counts.
    pub fn inspect_lifecycle(&self) -> Result<LifecycleSummary, HostError> {
        let live_tab_count = self.state.list_snapshots().len();
        let live_window_count = self
            .state
            .windows_mutex()
            .lock()
            .map_err(|_| HostError::Server("windows mutex poisoned".to_owned()))?
            .len();
        let (sandbox_enforced, sandbox_granted_tier) = self
            .state
            .sandbox_report()
            .map(|report| {
                let (tier, _by) = sandbox_enforcement_tier(report);
                (!report.degraded, Some(tier.to_owned()))
            })
            .unwrap_or((false, None));
        Ok(LifecycleSummary {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            pid: std::process::id(),
            presentation_mode: presentation_mode_label(self.state.presentation_mode()).to_owned(),
            sandbox_enforced,
            sandbox_granted_tier,
            live_tab_count,
            live_window_count,
            revision: self.state.revision(),
        })
    }
}

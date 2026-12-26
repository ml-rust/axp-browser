//! Authoritative tab lifecycle commands (`create_tab`, `close_tab`, `activate_tab`, `list_tabs`).

use std::sync::{Arc, Mutex as StdMutex};

use axp_browser_proto::{DiscardBlockers, EngineBackendKind, TabLifecycleState};
use serde_json::json;

use crate::adapter::EngineAdapter;
use crate::commands::envelope::{
    ActorContext, BrowserCommandService, CloseTabResult, ExecOptions, TabCommandResult,
};
use crate::commands::idempotency::CommandIdempotencyStore;
use crate::control::{ControlArbiter, TabInFlightTracker};
use crate::error::HostError;
use crate::profile_registry::validate_profile_id_or_ephemeral;
use crate::server::state::TabRecord;

/// Extended details returned alongside [`TabCommandResult`] for AXP provider responses.
#[derive(Debug, Clone)]
pub(crate) struct CreateTabOutcome {
    pub(crate) command: TabCommandResult,
    pub(crate) origin_id: u64,
    pub(crate) control_generation: u64,
    pub(crate) process_slot: u64,
    pub(crate) backend: EngineBackendKind,
}

pub(crate) fn validate_navigation_url_scheme(
    url_str: &str,
    display_url: &str,
) -> Result<(), HostError> {
    let parsed = url::Url::parse(url_str).map_err(|err| {
        HostError::InvalidParams(format!("invalid navigation URL `{display_url}`: {err}"))
    })?;
    let is_data_html = parsed.scheme() == "data"
        && url_str
            .get(..15)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:text/html,"));
    if !matches!(parsed.scheme(), "http" | "https" | "about" | "browsr") && !is_data_html {
        return Err(HostError::InvalidParams(format!(
            "unsupported navigation scheme `{}`; expected http, https, about, browsr, or data:text/html,",
            parsed.scheme()
        )));
    }
    Ok(())
}

impl<'a, A: EngineAdapter + 'static> BrowserCommandService<'a, A> {
    /// Create and open a new tab in `window_id` for `actor`.
    pub async fn create_tab(
        &self,
        actor: &ActorContext,
        window_id: u64,
        profile_id: Option<&str>,
        url: &str,
        opts: &ExecOptions,
    ) -> Result<TabCommandResult, HostError> {
        let outcome = self
            .create_tab_detailed(actor, window_id, profile_id, url, opts, None)
            .await?;
        Ok(outcome.command)
    }

    pub(crate) async fn create_tab_detailed(
        &self,
        actor: &ActorContext,
        window_id: u64,
        profile_id: Option<&str>,
        url: &str,
        opts: &ExecOptions,
        capability_check: Option<&str>,
    ) -> Result<CreateTabOutcome, HostError> {
        self.check_expected_revision(opts)?;
        validate_navigation_url_scheme(url, url)?;
        let plan = self
            .state
            .subsystems()
            .prepare_navigation(url, profile_id)?;
        validate_navigation_url_scheme(&plan.sanitized_url, url)?;
        validate_profile_id_or_ephemeral(&plan.target_profile_id)?;
        if let (ActorContext::Agent { session_id }, Some(cap)) = (actor, capability_check) {
            self.state.subsystems().check_agent_capability(
                *session_id,
                &plan.target_profile_id,
                cap,
            )?;
        }
        if matches!(actor, ActorContext::Agent { .. })
            && let Some(active_id) = self.state.active_tab_id(window_id)
            && let Ok(active_tab) = self.state.get_tab(active_id).await
        {
            self.check_actor_control(actor, &active_tab)?;
        }

        let digest = CommandIdempotencyStore::canonical_request_digest(
            "tabs.create",
            &json!({
                "window_id": window_id,
                "profile_id": plan.target_profile_id,
                "url": plan.sanitized_url,
            }),
        );
        if let Some(replayed) = self.lookup_idempotency::<TabCommandResult>(opts, &digest)? {
            return Ok(CreateTabOutcome {
                command: replayed,
                origin_id: 0,
                control_generation: 0,
                process_slot: 0,
                backend: plan.backend,
            });
        }

        if opts.dry_run {
            let preview = TabCommandResult {
                tab_id: 0,
                window_id,
                profile_id: plan.target_profile_id,
                frame_id: 0,
                document_epoch: 0,
                url: plan.sanitized_url,
                active: false,
                revision: self.state.revision(),
                dry_run: true,
            };
            return Ok(CreateTabOutcome {
                command: preview,
                origin_id: 0,
                control_generation: 0,
                process_slot: 0,
                backend: plan.backend,
            });
        }

        let mut outcome = self
            .open_and_commit_tab(
                window_id,
                &plan.target_profile_id,
                &plan.sanitized_url,
                plan.backend,
            )
            .await?;
        if let Some(redirected) =
            Box::pin(self.drain_load_script_navigations(actor, outcome.command.tab_id)).await
        {
            outcome.command.frame_id = redirected.frame_id;
            outcome.command.document_epoch = redirected.document_epoch;
            outcome.command.url = redirected.url;
        }
        self.record_idempotency(opts, digest, &outcome.command)?;
        Ok(outcome)
    }

    async fn open_and_commit_tab(
        &self,
        window_id: u64,
        target_profile: &str,
        sanitized_url: &str,
        backend: EngineBackendKind,
    ) -> Result<CreateTabOutcome, HostError> {
        self.state.subsystems().record_navigation(backend)?;
        let tab_id = self.state.alloc_tab_id();
        let nav = self
            .state
            .adapter()
            .open_url_in_profile(tab_id, target_profile, sanitized_url)
            .await?;
        if nav.tab_id != tab_id {
            let _ = self.state.adapter().close(tab_id).await;
            return Err(HostError::Protocol(format!(
                "renderer returned mismatched tab_id {} for requested tab_id {tab_id}",
                nav.tab_id
            )));
        }
        let swap = match self.state.bind_tab_site_isolation(
            nav.tab_id,
            target_profile,
            nav.frame_id,
            nav.origin_id,
            nav.document_epoch,
            &nav.url,
        ) {
            Ok(swap) => swap,
            Err(err) => {
                let _ = self.state.adapter().close(tab_id).await;
                return Err(err);
            }
        };

        let arbiter = ControlArbiter::default();
        let control_generation = arbiter.control_generation();
        let record = TabRecord {
            tab_id: nav.tab_id,
            window_id,
            profile_id: target_profile.to_owned(),
            root_frame_id: nav.frame_id,
            origin_id: nav.origin_id,
            document_epoch: nav.document_epoch,
            url: nav.url.clone(),
            mutation_seq: 1,
            cursor: 0,
            viewport_rev: 0,
            arbiter,
            in_flight: Arc::new(StdMutex::new(TabInFlightTracker::new())),
            surface_token: None,
            lifecycle_state: TabLifecycleState::Active,
            discard_blockers: DiscardBlockers::empty(),
            pinned: false,
            muted: false,
        };
        self.state.upsert_tab(record).await;
        if let Ok(mut history) = self.state.tab_history.lock() {
            history.init_tab(nav.tab_id, nav.url.clone());
        }
        let revision = self.state.set_active_tab_for_window(window_id, nav.tab_id);
        self.state
            .refresh_devtools_snapshot(nav.tab_id, nav.frame_id)
            .await;
        let result = TabCommandResult {
            tab_id: nav.tab_id,
            window_id,
            profile_id: target_profile.to_owned(),
            frame_id: nav.frame_id,
            document_epoch: nav.document_epoch,
            url: nav.url,
            active: true,
            revision,
            dry_run: false,
        };
        Ok(CreateTabOutcome {
            command: result,
            origin_id: nav.origin_id,
            control_generation,
            process_slot: swap.active_slot.as_u64(),
            backend,
        })
    }

    /// Close an open tab and select the next active tab in its window, if any.
    pub async fn close_tab(
        &self,
        actor: &ActorContext,
        tab_id: u64,
        opts: &ExecOptions,
    ) -> Result<CloseTabResult, HostError> {
        self.check_expected_revision(opts)?;
        let digest = CommandIdempotencyStore::canonical_request_digest(
            "tabs.close",
            &json!({ "tab_id": tab_id }),
        );
        if let Some(replayed) = self.lookup_idempotency::<CloseTabResult>(opts, &digest)? {
            return Ok(replayed);
        }
        let tab = self.state.get_tab(tab_id).await?;
        self.check_actor_control(actor, &tab)?;
        if opts.dry_run {
            return Ok(CloseTabResult {
                tab_id,
                closed: false,
                next_active_tab_id: None,
                revision: self.state.revision(),
                dry_run: true,
            });
        }
        if let Err(err) = self.state.adapter().close(tab_id).await {
            if matches!(err, HostError::TransportClosed) {
                self.state.remove_tab(tab_id).await;
            }
            return Err(err);
        }
        self.state.remove_tab(tab_id).await;
        let next_active_tab_id = self.state.active_tab_id(tab.window_id);
        let result = CloseTabResult {
            tab_id,
            closed: true,
            next_active_tab_id,
            revision: self.state.revision(),
            dry_run: false,
        };
        self.record_idempotency(opts, digest, &result)?;
        Ok(result)
    }

    /// Mark `tab_id` as the active tab for `window_id`.
    pub async fn activate_tab(
        &self,
        actor: &ActorContext,
        window_id: u64,
        tab_id: u64,
        opts: &ExecOptions,
    ) -> Result<TabCommandResult, HostError> {
        self.check_expected_revision(opts)?;
        let digest = CommandIdempotencyStore::canonical_request_digest(
            "tabs.activate",
            &json!({ "window_id": window_id, "tab_id": tab_id }),
        );
        if let Some(replayed) = self.lookup_idempotency::<TabCommandResult>(opts, &digest)? {
            return Ok(replayed);
        }
        let tab = self.state.get_tab(tab_id).await?;
        if tab.window_id != window_id {
            return Err(HostError::InvalidParams(format!(
                "tab {tab_id} belongs to window {}, not window {window_id}",
                tab.window_id
            )));
        }
        self.check_actor_control(actor, &tab)?;
        if opts.dry_run {
            return Ok(TabCommandResult {
                tab_id,
                window_id,
                profile_id: tab.profile_id,
                frame_id: tab.root_frame_id,
                document_epoch: tab.document_epoch,
                url: tab.url,
                active: true,
                revision: self.state.revision(),
                dry_run: true,
            });
        }
        if let Ok(mut history) = self.state.tab_history.lock() {
            history.set_active_tab(tab_id);
        }
        let revision = self.state.set_active_tab_for_window(window_id, tab_id);
        let result = TabCommandResult {
            tab_id,
            window_id,
            profile_id: tab.profile_id,
            frame_id: tab.root_frame_id,
            document_epoch: tab.document_epoch,
            url: tab.url,
            active: true,
            revision,
            dry_run: false,
        };
        self.record_idempotency(opts, digest, &result)?;
        Ok(result)
    }

    /// List open tabs, optionally filtered by `profile_id`.
    #[must_use]
    pub async fn list_tabs(&self, profile_id: Option<&str>) -> Vec<TabCommandResult> {
        let revision = self.state.revision();
        let active_map = self
            .state
            .active_tab_by_window
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default();
        let mut items: Vec<TabCommandResult> = self
            .state
            .tabs
            .lock()
            .await
            .values()
            .filter(|tab| profile_id.is_none_or(|p| tab.profile_id == p))
            .map(|tab| TabCommandResult {
                tab_id: tab.tab_id,
                window_id: tab.window_id,
                profile_id: tab.profile_id.clone(),
                frame_id: tab.root_frame_id,
                document_epoch: tab.document_epoch,
                url: tab.url.clone(),
                active: active_map.get(&tab.window_id).copied() == Some(tab.tab_id),
                revision,
                dry_run: false,
            })
            .collect();
        items.sort_by_key(|item| item.tab_id);
        items
    }
}

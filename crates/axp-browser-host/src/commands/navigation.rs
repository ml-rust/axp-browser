//! Authoritative navigation commands (`navigate`, `go_back`, `go_forward`, `reload`).

use serde_json::json;

use crate::adapter::EngineAdapter;
use crate::commands::envelope::{
    ActorContext, BrowserCommandService, ExecOptions, NavCommandResult,
};
use crate::commands::idempotency::CommandIdempotencyStore;
use crate::commands::tabs::validate_navigation_url_scheme;
use crate::error::HostError;
use crate::server::provider::observe_cache::invalidate_tab_cache;
use crate::server::state::TabRecord;
use crate::server::tab_history::HistoryState;

pub(crate) enum NavKind<'u> {
    Push(&'u str),
    Replace(&'u str),
    Back,
    Forward,
    Reload,
}

enum ResolvedTarget {
    Push(String),
    Replace(String),
    Step(usize, String),
    Reload(String),
}

/// Extended details returned alongside [`NavCommandResult`] for AXP provider responses.
#[derive(Debug, Clone)]
pub(crate) struct NavDetailedOutcome {
    pub(crate) command: NavCommandResult,
    pub(crate) origin_id: u64,
    pub(crate) profile_id: String,
    pub(crate) previous_url: String,
    pub(crate) viewport_rev: u64,
    pub(crate) history: HistoryState,
}

impl<'a, A: EngineAdapter + 'static> BrowserCommandService<'a, A> {
    /// Navigate `tab_id` to `url` and push a new session history entry.
    pub async fn navigate(
        &self,
        actor: &ActorContext,
        tab_id: u64,
        url: &str,
        opts: &ExecOptions,
    ) -> Result<NavCommandResult, HostError> {
        let out = self
            .execute_navigation(actor, tab_id, NavKind::Push(url), opts)
            .await?;
        Ok(out.command)
    }

    /// Navigate `tab_id` to `url` and replace the current session history entry (`location.replace`).
    pub async fn navigate_replace(
        &self,
        actor: &ActorContext,
        tab_id: u64,
        url: &str,
        opts: &ExecOptions,
    ) -> Result<NavCommandResult, HostError> {
        let out = self
            .execute_navigation(actor, tab_id, NavKind::Replace(url), opts)
            .await?;
        Ok(out.command)
    }

    /// Step `tab_id` backward in its session history.
    pub async fn go_back(
        &self,
        actor: &ActorContext,
        tab_id: u64,
        opts: &ExecOptions,
    ) -> Result<NavCommandResult, HostError> {
        let out = self
            .execute_navigation(actor, tab_id, NavKind::Back, opts)
            .await?;
        Ok(out.command)
    }

    /// Step `tab_id` forward in its session history.
    pub async fn go_forward(
        &self,
        actor: &ActorContext,
        tab_id: u64,
        opts: &ExecOptions,
    ) -> Result<NavCommandResult, HostError> {
        let out = self
            .execute_navigation(actor, tab_id, NavKind::Forward, opts)
            .await?;
        Ok(out.command)
    }

    /// Reload the active document of `tab_id`.
    pub async fn reload(
        &self,
        actor: &ActorContext,
        tab_id: u64,
        opts: &ExecOptions,
    ) -> Result<NavCommandResult, HostError> {
        let out = self
            .execute_navigation(actor, tab_id, NavKind::Reload, opts)
            .await?;
        Ok(out.command)
    }

    pub(crate) async fn execute_navigation(
        &self,
        actor: &ActorContext,
        tab_id: u64,
        kind: NavKind<'_>,
        opts: &ExecOptions,
    ) -> Result<NavDetailedOutcome, HostError> {
        self.check_expected_revision(opts)?;
        let tab = self.state.get_tab(tab_id).await?;
        self.check_actor_control(actor, &tab)?;
        let resolved = self.resolve_nav_target(&tab, &kind)?;
        let target_url = match &resolved {
            ResolvedTarget::Push(url)
            | ResolvedTarget::Replace(url)
            | ResolvedTarget::Step(_, url)
            | ResolvedTarget::Reload(url) => url.as_str(),
        };
        let command_name = match kind {
            NavKind::Push(_) => "nav.navigate",
            NavKind::Replace(_) => "nav.replace",
            NavKind::Back => "nav.back",
            NavKind::Forward => "nav.forward",
            NavKind::Reload => "nav.reload",
        };
        let digest = CommandIdempotencyStore::canonical_request_digest(
            command_name,
            &json!({ "tab_id": tab_id, "url": target_url }),
        );
        if let Some(replayed) = self.lookup_idempotency::<NavCommandResult>(opts, &digest)? {
            return Ok(self.non_mutating_nav_outcome(tab, replayed));
        }
        if opts.dry_run {
            let history = self.history_state(tab_id);
            let command = NavCommandResult {
                tab_id,
                frame_id: tab.root_frame_id,
                document_epoch: tab.document_epoch,
                url: target_url.to_owned(),
                can_go_back: history.can_go_back,
                can_go_forward: history.can_go_forward,
                revision: self.state.revision(),
                dry_run: true,
            };
            return Ok(NavDetailedOutcome {
                command,
                origin_id: tab.origin_id,
                profile_id: tab.profile_id,
                previous_url: tab.url,
                viewport_rev: tab.viewport_rev,
                history,
            });
        }

        self.commit_navigation(tab, &resolved, opts, digest).await
    }

    async fn commit_navigation(
        &self,
        tab: TabRecord,
        resolved: &ResolvedTarget,
        opts: &ExecOptions,
        digest: String,
    ) -> Result<NavDetailedOutcome, HostError> {
        let tab_id = tab.tab_id;
        let target_url = match resolved {
            ResolvedTarget::Push(url)
            | ResolvedTarget::Replace(url)
            | ResolvedTarget::Step(_, url)
            | ResolvedTarget::Reload(url) => url.as_str(),
        };
        let nav = self
            .state
            .adapter()
            .navigate_in_profile(tab_id, tab.root_frame_id, &tab.profile_id, target_url)
            .await?;
        self.state.bind_tab_site_isolation(
            tab_id,
            &tab.profile_id,
            nav.frame_id,
            nav.origin_id,
            nav.document_epoch,
            &nav.url,
        )?;
        invalidate_tab_cache(self.state, tab_id);
        let history = self.commit_history(tab_id, resolved, &nav.url);
        let viewport_rev = self
            .state
            .update_tab_navigation(
                tab_id,
                nav.frame_id,
                nav.origin_id,
                nav.document_epoch,
                &nav.url,
            )
            .await;
        self.state
            .refresh_devtools_snapshot(tab_id, nav.frame_id)
            .await;
        self.record_history_visit(&nav.url, None);
        let result = NavCommandResult {
            tab_id,
            frame_id: nav.frame_id,
            document_epoch: nav.document_epoch,
            url: nav.url,
            can_go_back: history.can_go_back,
            can_go_forward: history.can_go_forward,
            revision: self.state.revision(),
            dry_run: false,
        };
        self.record_idempotency(opts, digest, &result)?;
        Ok(NavDetailedOutcome {
            command: result,
            origin_id: nav.origin_id,
            profile_id: tab.profile_id,
            previous_url: tab.url,
            viewport_rev,
            history,
        })
    }

    fn history_state(&self, tab_id: u64) -> HistoryState {
        self.state
            .tab_history
            .lock()
            .ok()
            .map(|h| h.state(tab_id))
            .unwrap_or_default()
    }

    fn non_mutating_nav_outcome(
        &self,
        tab: TabRecord,
        command: NavCommandResult,
    ) -> NavDetailedOutcome {
        let history = self.history_state(tab.tab_id);
        NavDetailedOutcome {
            command,
            origin_id: tab.origin_id,
            profile_id: tab.profile_id,
            previous_url: tab.url,
            viewport_rev: tab.viewport_rev,
            history,
        }
    }

    fn prepare_url(&self, tab: &TabRecord, url: &str) -> Result<String, HostError> {
        validate_navigation_url_scheme(url, url)?;
        let plan = self
            .state
            .subsystems()
            .prepare_navigation(url, Some(&tab.profile_id))?;
        validate_navigation_url_scheme(&plan.sanitized_url, url)?;
        Ok(plan.sanitized_url)
    }

    fn resolve_nav_target(
        &self,
        tab: &TabRecord,
        kind: &NavKind<'_>,
    ) -> Result<ResolvedTarget, HostError> {
        match kind {
            NavKind::Push(url) => Ok(ResolvedTarget::Push(self.prepare_url(tab, url)?)),
            NavKind::Replace(url) => Ok(ResolvedTarget::Replace(self.prepare_url(tab, url)?)),
            NavKind::Back => {
                let entry = self
                    .state
                    .tab_history
                    .lock()
                    .ok()
                    .and_then(|h| h.peek_back(tab.tab_id));
                let Some((idx, url)) = entry else {
                    return Err(HostError::ControlDisabled {
                        control: "nav.back".to_owned(),
                        reason: format!("no back history entry for tab {}", tab.tab_id),
                    });
                };
                Ok(ResolvedTarget::Step(idx, self.prepare_url(tab, &url)?))
            }
            NavKind::Forward => {
                let entry = self
                    .state
                    .tab_history
                    .lock()
                    .ok()
                    .and_then(|h| h.peek_forward(tab.tab_id));
                let Some((idx, url)) = entry else {
                    return Err(HostError::ControlDisabled {
                        control: "nav.forward".to_owned(),
                        reason: format!("no forward history entry for tab {}", tab.tab_id),
                    });
                };
                Ok(ResolvedTarget::Step(idx, self.prepare_url(tab, &url)?))
            }
            NavKind::Reload => {
                let url = self
                    .state
                    .tab_history
                    .lock()
                    .ok()
                    .and_then(|h| h.current(tab.tab_id))
                    .unwrap_or_else(|| tab.url.clone());
                Ok(ResolvedTarget::Reload(self.prepare_url(tab, &url)?))
            }
        }
    }

    fn commit_history(
        &self,
        tab_id: u64,
        target: &ResolvedTarget,
        final_url: &str,
    ) -> HistoryState {
        let Ok(mut history) = self.state.tab_history.lock() else {
            return HistoryState::default();
        };
        match target {
            ResolvedTarget::Push(_) => history.push(tab_id, final_url.to_owned()),
            ResolvedTarget::Replace(_) => history.replace_current(tab_id, final_url.to_owned()),
            ResolvedTarget::Step(idx, _) => history.commit_index(tab_id, *idx),
            ResolvedTarget::Reload(_) => history.state(tab_id),
        }
    }
}

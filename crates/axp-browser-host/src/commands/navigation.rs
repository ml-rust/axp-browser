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

/// Maximum consecutive script-initiated redirects allowed per tab without user input.
pub const MAX_SCRIPT_REDIRECTS: usize = 20;

/// Outcome returned by [`BrowserCommandService::tick_tab_turn`].
#[derive(Debug, Clone)]
pub struct TabTickOutcome {
    /// Timers still pending in the tab after this turn.
    pub pending_timers: u32,
    /// `requestAnimationFrame` callbacks still pending after this turn.
    pub pending_raf: u32,
    /// Renderer DOM/layout mutation sequence after this turn.
    pub mutation_seq: u64,
    /// Milliseconds until the next due timer (`Some(0)` if animation frames are queued, `None` when idle).
    pub next_due_ms: Option<u64>,
    /// Committed navigation result if this turn triggered a script redirect.
    pub navigated: Option<NavCommandResult>,
    /// `true` when the tab still has due/pending timers, animation frames, or just navigated.
    pub has_pending_work: bool,
}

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
    /// Navigate `tab_id` while allowing cancellation ONLY during the network fetch.
    ///
    /// Once the fetched document is handed to the renderer IPC, both the renderer commit
    /// and host state update run to completion together. Returns `Ok(None)` if cancelled
    /// before IPC submission.
    pub async fn navigate_cancellable(
        &self,
        actor: &ActorContext,
        tab_id: u64,
        url: &str,
        replace: bool,
        opts: &ExecOptions,
        cancel: tokio::sync::watch::Receiver<bool>,
    ) -> Result<Option<NavCommandResult>, HostError> {
        let kind = if replace {
            NavKind::Replace(url)
        } else {
            NavKind::Push(url)
        };
        self.execute_navigation_cancellable(actor, tab_id, kind, opts, cancel)
            .await
    }

    /// Execute a history navigation (`Back`, `Forward`, `Reload`) while allowing cancellation
    /// ONLY during the network fetch.
    pub async fn history_navigate_cancellable(
        &self,
        actor: &ActorContext,
        tab_id: u64,
        kind: crate::live_loop::HistoryNavKind,
        opts: &ExecOptions,
        cancel: tokio::sync::watch::Receiver<bool>,
    ) -> Result<Option<NavCommandResult>, HostError> {
        let nav_kind = match kind {
            crate::live_loop::HistoryNavKind::Back => NavKind::Back,
            crate::live_loop::HistoryNavKind::Forward => NavKind::Forward,
            crate::live_loop::HistoryNavKind::Reload => NavKind::Reload,
        };
        self.execute_navigation_cancellable(actor, tab_id, nav_kind, opts, cancel)
            .await
    }

    /// Script-initiated navigation that checks `(expected_frame_id, expected_epoch)` before
    /// fetching and allows cancellation ONLY during the network fetch.
    #[allow(clippy::too_many_arguments)]
    pub async fn navigate_script_if_current_cancellable(
        &self,
        actor: &ActorContext,
        tab_id: u64,
        expected_frame_id: u64,
        expected_epoch: u64,
        url: &str,
        replace: bool,
        cancel: tokio::sync::watch::Receiver<bool>,
    ) -> Result<Option<NavCommandResult>, HostError> {
        let tab = self.state.get_tab(tab_id).await?;
        if tab.root_frame_id != expected_frame_id || tab.document_epoch != expected_epoch {
            return Ok(None);
        }
        self.navigate_cancellable(actor, tab_id, url, replace, &ExecOptions::default(), cancel)
            .await
    }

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

    /// Advance `tab_id`'s event loop by `advance_ms`, drain subresources, and follow any
    /// script-initiated navigation within [`MAX_SCRIPT_REDIRECTS`].
    pub async fn tick_tab_turn(
        &self,
        actor: &ActorContext,
        tab_id: u64,
        advance_ms: u64,
    ) -> Result<TabTickOutcome, HostError> {
        let tab = self.state.get_tab(tab_id).await?;
        let tick = self
            .state
            .adapter()
            .tick_frame(tab.root_frame_id, advance_ms, true)
            .await?;
        let mut pending_nav = tick.navigate_url.map(|u| (u, tick.navigate_replace));
        if pending_nav.is_none()
            && !tick.pending_subresources.is_empty()
            && let Ok((_, sub_nav)) = self
                .state
                .adapter()
                .drain_frame_subresources(tab.root_frame_id, tick.pending_subresources)
                .await
        {
            pending_nav = sub_nav;
        }
        let navigated = if let Some((url, replace)) = pending_nav {
            let allowed =
                self.state.tab_history.lock().ok().is_some_and(|mut h| {
                    h.try_consume_script_redirect(tab_id, MAX_SCRIPT_REDIRECTS)
                });
            if allowed {
                let kind = if replace {
                    NavKind::Replace(&url)
                } else {
                    NavKind::Push(&url)
                };
                match self
                    .execute_navigation_once(actor, tab_id, kind, &ExecOptions::default())
                    .await
                {
                    Ok(out) => {
                        let chained = self.drain_load_script_navigations(actor, tab_id).await;
                        Some(chained.unwrap_or(out.command))
                    }
                    Err(_) => None,
                }
            } else {
                None
            }
        } else {
            None
        };
        let has_pending_work =
            tick.pending_timers > 0 || tick.pending_raf > 0 || navigated.is_some();
        Ok(TabTickOutcome {
            pending_timers: tick.pending_timers,
            pending_raf: tick.pending_raf,
            mutation_seq: tick.mutation_seq,
            next_due_ms: tick.next_due_ms,
            navigated,
            has_pending_work,
        })
    }

    /// Return the live-tab scheduler wakeup handle notified on tab lifecycle/navigation/input events.
    pub(crate) fn live_wake_handle(&self) -> Option<std::sync::Arc<tokio::sync::Notify>> {
        self.state.tab_history.lock().ok().map(|h| h.live_wake())
    }

    /// Immediately follow any script-initiated navigation queued during initial page load,
    /// capped at [`MAX_SCRIPT_REDIRECTS`] per tab.
    pub(crate) async fn drain_load_script_navigations(
        &self,
        actor: &ActorContext,
        tab_id: u64,
    ) -> Option<NavCommandResult> {
        let mut last_nav = None;
        loop {
            let Ok(tab) = self.state.get_tab(tab_id).await else {
                break;
            };
            let Ok(tick) = self
                .state
                .adapter()
                .tick_frame(tab.root_frame_id, 0, false)
                .await
            else {
                break;
            };
            let mut pending_nav = tick.navigate_url.map(|u| (u, tick.navigate_replace));
            if pending_nav.is_none()
                && !tick.pending_subresources.is_empty()
                && let Ok((_, sub_nav)) = self
                    .state
                    .adapter()
                    .drain_frame_subresources(tab.root_frame_id, tick.pending_subresources)
                    .await
            {
                pending_nav = sub_nav;
            }
            let Some((url, replace)) = pending_nav else {
                break;
            };
            let allowed =
                self.state.tab_history.lock().ok().is_some_and(|mut h| {
                    h.try_consume_script_redirect(tab_id, MAX_SCRIPT_REDIRECTS)
                });
            if !allowed {
                break;
            }
            let kind = if replace {
                NavKind::Replace(&url)
            } else {
                NavKind::Push(&url)
            };
            match self
                .execute_navigation_once(actor, tab_id, kind, &ExecOptions::default())
                .await
            {
                Ok(out) => last_nav = Some(out.command),
                Err(_) => break,
            }
        }
        last_nav
    }

    pub(crate) async fn execute_navigation(
        &self,
        actor: &ActorContext,
        tab_id: u64,
        kind: NavKind<'_>,
        opts: &ExecOptions,
    ) -> Result<NavDetailedOutcome, HostError> {
        let mut out = self
            .execute_navigation_once(actor, tab_id, kind, opts)
            .await?;
        if !out.command.dry_run
            && let Some(redirected) =
                Box::pin(self.drain_load_script_navigations(actor, tab_id)).await
        {
            out.command = redirected;
            out.history = self.history_state(tab_id);
        }
        Ok(out)
    }

    async fn execute_navigation_once(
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

    async fn execute_navigation_cancellable(
        &self,
        actor: &ActorContext,
        tab_id: u64,
        kind: NavKind<'_>,
        opts: &ExecOptions,
        cancel: tokio::sync::watch::Receiver<bool>,
    ) -> Result<Option<NavCommandResult>, HostError> {
        if *cancel.borrow() {
            return Ok(None);
        }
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
            return Ok(Some(replayed));
        }
        let Some(nav) = self
            .state
            .adapter()
            .navigate_cancellable_in_profile(
                tab_id,
                tab.root_frame_id,
                &tab.profile_id,
                target_url,
                cancel,
            )
            .await?
        else {
            return Ok(None);
        };
        // Renderer already received the new page: complete host commit uncancellably.
        let out = self
            .finalize_committed_navigation(tab, &resolved, opts, digest, nav)
            .await?;
        let mut command = out.command;
        if let Some(redirected) = Box::pin(self.drain_load_script_navigations(actor, tab_id)).await
        {
            command = redirected;
        }
        Ok(Some(command))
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
        self.finalize_committed_navigation(tab, resolved, opts, digest, nav)
            .await
    }

    async fn finalize_committed_navigation(
        &self,
        tab: TabRecord,
        resolved: &ResolvedTarget,
        opts: &ExecOptions,
        digest: String,
        nav: crate::adapter::NavigatedState,
    ) -> Result<NavDetailedOutcome, HostError> {
        let tab_id = tab.tab_id;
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

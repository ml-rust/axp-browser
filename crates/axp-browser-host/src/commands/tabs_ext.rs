//! Extended authoritative tab commands (`duplicate_tab`, `reopen_closed_tab`,
//! `set_tab_pinned`, `set_tab_muted`).

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::adapter::EngineAdapter;
use crate::commands::envelope::{
    ActorContext, BrowserCommandService, ExecOptions, TabCommandResult,
};
use crate::commands::idempotency::CommandIdempotencyStore;
use crate::commands::windows::DEFAULT_WINDOW_ID;
use crate::error::HostError;

/// Maximum number of recently closed tabs retained in the reopen ring.
pub const MAX_CLOSED_TABS: usize = 64;

/// Snapshot of a recently closed tab eligible for [`BrowserCommandService::reopen_closed_tab`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClosedTabEntry {
    /// Window identifier that owned the tab when closed.
    pub window_id: u64,
    /// Profile identifier owning the closed tab.
    pub profile_id: String,
    /// Last committed URL before closing.
    pub url: String,
    /// Whether the tab was pinned when closed.
    pub pinned: bool,
    /// Whether the tab was muted when closed.
    pub muted: bool,
    /// Wall-clock close timestamp in Unix milliseconds.
    pub closed_at_millis: u64,
}

/// Authoritative outcome returned by `set_tab_pinned` and `set_tab_muted`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabFlagResult {
    /// Target tab identifier.
    pub tab_id: u64,
    /// Current pinned state.
    pub pinned: bool,
    /// Current muted state.
    pub muted: bool,
    /// Authoritative host state revision after the command (or current on `dry_run`).
    pub revision: u64,
    /// Whether this result is a non-mutating `dry_run` preview.
    pub dry_run: bool,
}

impl<'a, A: EngineAdapter + 'static> BrowserCommandService<'a, A> {
    /// Duplicate an existing live tab by opening a real new engine context with its URL,
    /// window, and profile.
    pub async fn duplicate_tab(
        &self,
        actor: &ActorContext,
        tab_id: u64,
        opts: &ExecOptions,
    ) -> Result<TabCommandResult, HostError> {
        self.check_expected_revision(opts)?;
        let tab = self.state.get_tab(tab_id).await?;
        self.create_tab(actor, tab.window_id, Some(&tab.profile_id), &tab.url, opts)
            .await
    }

    /// Pop the most recently closed tab and reopen it as a real new engine context.
    pub async fn reopen_closed_tab(
        &self,
        actor: &ActorContext,
        opts: &ExecOptions,
    ) -> Result<TabCommandResult, HostError> {
        self.check_expected_revision(opts)?;
        if opts.dry_run {
            let entry = self
                .state
                .closed_tabs_mutex()
                .lock()
                .map_err(|_| HostError::Server("closed_tabs mutex poisoned".to_owned()))?
                .back()
                .cloned()
                .ok_or_else(|| HostError::InvalidParams("no closed tab to reopen".to_owned()))?;
            let window_id = self.resolve_reopen_window_id(entry.window_id);
            return Ok(TabCommandResult {
                tab_id: 0,
                window_id,
                profile_id: entry.profile_id,
                frame_id: 0,
                document_epoch: 0,
                url: entry.url,
                active: true,
                revision: self.state.revision(),
                dry_run: true,
            });
        }
        let digest =
            CommandIdempotencyStore::canonical_request_digest("tabs.reopen_closed", &json!({}));
        if let Some(replayed) = self.lookup_idempotency::<TabCommandResult>(opts, &digest)? {
            return Ok(replayed);
        }
        let entry = self
            .state
            .closed_tabs_mutex()
            .lock()
            .map_err(|_| HostError::Server("closed_tabs mutex poisoned".to_owned()))?
            .pop_back()
            .ok_or_else(|| HostError::InvalidParams("no closed tab to reopen".to_owned()))?;
        let window_id = self.resolve_reopen_window_id(entry.window_id);
        let create_result = self
            .create_tab(
                actor,
                window_id,
                Some(&entry.profile_id),
                &entry.url,
                &ExecOptions::default(),
            )
            .await;
        let result = match create_result {
            Ok(created) => created,
            Err(err) => {
                if let Ok(mut closed) = self.state.closed_tabs_mutex().lock() {
                    closed.push_back(entry);
                }
                return Err(err);
            }
        };
        if entry.pinned || entry.muted {
            let pinned = entry.pinned;
            let muted = entry.muted;
            self.state
                .mutate_tab(result.tab_id, |tab| {
                    tab.pinned = pinned;
                    tab.muted = muted;
                })
                .await?;
        }
        self.record_idempotency(opts, digest, &result)?;
        Ok(result)
    }

    /// Set the pinned state of a live tab, bumping revision and notifying SSE subscribers.
    pub async fn set_tab_pinned(
        &self,
        actor: &ActorContext,
        tab_id: u64,
        pinned: bool,
        opts: &ExecOptions,
    ) -> Result<TabFlagResult, HostError> {
        self.set_tab_flag(actor, tab_id, Some(pinned), None, opts)
            .await
    }

    /// Set the muted state of a live tab, bumping revision and notifying SSE subscribers.
    pub async fn set_tab_muted(
        &self,
        actor: &ActorContext,
        tab_id: u64,
        muted: bool,
        opts: &ExecOptions,
    ) -> Result<TabFlagResult, HostError> {
        self.set_tab_flag(actor, tab_id, None, Some(muted), opts)
            .await
    }

    async fn set_tab_flag(
        &self,
        actor: &ActorContext,
        tab_id: u64,
        pinned_opt: Option<bool>,
        muted_opt: Option<bool>,
        opts: &ExecOptions,
    ) -> Result<TabFlagResult, HostError> {
        self.check_expected_revision(opts)?;
        let tab = self.state.get_tab(tab_id).await?;
        self.check_actor_control(actor, &tab)?;
        let cmd_name = if pinned_opt.is_some() {
            "tabs.set_pinned"
        } else {
            "tabs.set_muted"
        };
        let digest = CommandIdempotencyStore::canonical_request_digest(
            cmd_name,
            &json!({ "tab_id": tab_id, "pinned": pinned_opt, "muted": muted_opt }),
        );
        if let Some(replayed) = self.lookup_idempotency::<TabFlagResult>(opts, &digest)? {
            return Ok(replayed);
        }
        let next_pinned = pinned_opt.unwrap_or(tab.pinned);
        let next_muted = muted_opt.unwrap_or(tab.muted);
        if opts.dry_run {
            return Ok(TabFlagResult {
                tab_id,
                pinned: next_pinned,
                muted: next_muted,
                revision: self.state.revision(),
                dry_run: true,
            });
        }
        self.state
            .mutate_tab(tab_id, |t| {
                t.pinned = next_pinned;
                t.muted = next_muted;
            })
            .await?;
        let result = TabFlagResult {
            tab_id,
            pinned: next_pinned,
            muted: next_muted,
            revision: self.state.revision(),
            dry_run: false,
        };
        self.record_idempotency(opts, digest, &result)?;
        Ok(result)
    }

    fn resolve_reopen_window_id(&self, original: u64) -> u64 {
        let Ok(windows) = self.state.windows_mutex().lock() else {
            return DEFAULT_WINDOW_ID;
        };
        if windows.contains_key(&original) {
            original
        } else {
            windows.keys().min().copied().unwrap_or(DEFAULT_WINDOW_ID)
        }
    }
}

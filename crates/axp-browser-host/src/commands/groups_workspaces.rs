//! Authoritative `BrowserStore`-backed tab-group and workspace commands
//! validated against live tabs and windows.

use std::collections::BTreeSet;

use axp_browser_store::{StoredTabGroup, StoredWorkspace};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::adapter::EngineAdapter;
use crate::commands::envelope::{ActorContext, BrowserCommandService, ExecOptions};
use crate::commands::idempotency::CommandIdempotencyStore;
use crate::error::HostError;

pub(crate) const TAB_GROUPS_URI: &str = "state://browser/tab_groups";
pub(crate) const WORKSPACES_URI: &str = "state://browser/workspaces";

/// Parameters for updating an existing tab group.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UpdateTabGroupParams {
    /// Target tab group identifier.
    pub id: String,
    /// Optional replacement display title.
    pub title: Option<String>,
    /// Optional replacement color label or hex value.
    pub color: Option<String>,
    /// Optional replacement collapsed state.
    pub collapsed: Option<bool>,
    /// Optional replacement member tab identifiers (validated against live tabs).
    pub tab_ids: Option<Vec<u64>>,
    /// Optional replacement saved flag.
    pub saved: Option<bool>,
    /// Optional window identifier to validate existence against live windows.
    pub window_id: Option<u64>,
}

/// Authoritative outcome returned by [`BrowserCommandService::delete_tab_group`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteTabGroupResult {
    /// Target tab group identifier.
    pub id: String,
    /// Whether the tab group existed and was removed (`false` on `dry_run`).
    pub removed: bool,
    /// Authoritative host state revision after the command (or current on `dry_run`).
    pub revision: u64,
    /// Whether this result is a non-mutating `dry_run` preview.
    pub dry_run: bool,
}

/// Authoritative outcome returned by [`BrowserCommandService::delete_workspace`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteWorkspaceResult {
    /// Target workspace identifier.
    pub id: String,
    /// Whether the workspace existed and was removed (`false` on `dry_run`).
    pub removed: bool,
    /// Authoritative host state revision after the command (or current on `dry_run`).
    pub revision: u64,
    /// Whether this result is a non-mutating `dry_run` preview.
    pub dry_run: bool,
}

impl<'a, A: EngineAdapter + 'static> BrowserCommandService<'a, A> {
    fn validate_window_exists(&self, window_id: Option<u64>) -> Result<(), HostError> {
        let Some(wid) = window_id else {
            return Ok(());
        };
        let exists = self
            .state
            .windows_mutex()
            .lock()
            .map_err(|_| HostError::Server("windows mutex poisoned".to_owned()))?
            .contains_key(&wid);
        if !exists {
            return Err(HostError::InvalidParams(format!(
                "unknown window id: {wid}"
            )));
        }
        Ok(())
    }

    async fn validate_live_tabs(&self, tab_ids: &[u64]) -> Result<Vec<u64>, HostError> {
        let tabs = self.state.tabs.lock().await;
        let mut seen = BTreeSet::new();
        let mut deduped = Vec::with_capacity(tab_ids.len());
        for &tab_id in tab_ids {
            if !tabs.contains_key(&tab_id) {
                return Err(HostError::UnknownTab(tab_id));
            }
            if seen.insert(tab_id) {
                deduped.push(tab_id);
            }
        }
        Ok(deduped)
    }

    /// List all persisted tab groups ordered by `(order, id)`.
    pub fn list_tab_groups(&self) -> Result<Vec<StoredTabGroup>, HostError> {
        self.state
            .persistent_store()
            .store()
            .list_tab_groups()
            .map_err(|err| HostError::Storage(err.to_string()))
    }

    /// Validate live tab/window membership and persist a new tab group.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_tab_group(
        &self,
        _actor: &ActorContext,
        title: &str,
        color: Option<&str>,
        tab_ids: &[u64],
        window_id: Option<u64>,
        collapsed: bool,
        saved: bool,
        opts: &ExecOptions,
    ) -> Result<StoredTabGroup, HostError> {
        self.check_expected_revision(opts)?;
        let trimmed_title = title.trim();
        if trimmed_title.is_empty() {
            return Err(HostError::InvalidParams(
                "tab group title must not be empty".to_owned(),
            ));
        }
        self.validate_window_exists(window_id)?;
        let valid_tab_ids = self.validate_live_tabs(tab_ids).await?;
        let resolved_color = color
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .unwrap_or("blue")
            .to_owned();
        let digest = CommandIdempotencyStore::canonical_request_digest(
            "tab_groups.create",
            &json!({
                "title": trimmed_title,
                "color": resolved_color,
                "tab_ids": valid_tab_ids,
                "window_id": window_id,
                "collapsed": collapsed,
                "saved": saved,
            }),
        );
        if let Some(replayed) = self.lookup_idempotency::<StoredTabGroup>(opts, &digest)? {
            return Ok(replayed);
        }
        let daily = self.state.persistent_store();
        if opts.dry_run {
            return Ok(StoredTabGroup {
                id: "dry-run".to_owned(),
                title: trimmed_title.to_owned(),
                color: resolved_color,
                collapsed,
                tab_ids: valid_tab_ids,
                order: 0,
                saved,
            });
        }
        let order = daily
            .store()
            .list_tab_groups()
            .map_or(0, |groups| u32::try_from(groups.len()).unwrap_or(u32::MAX));
        let group = StoredTabGroup {
            id: daily.next_id("tg"),
            title: trimmed_title.to_owned(),
            color: resolved_color,
            collapsed,
            tab_ids: valid_tab_ids,
            order,
            saved,
        };
        daily
            .store()
            .save_tab_group(&group)
            .map_err(|err| HostError::Storage(err.to_string()))?;
        daily.bump_revision();
        let rev = self.state.next_rev();
        self.state.notify_state_changed(TAB_GROUPS_URI, rev);
        self.record_idempotency(opts, digest, &group)?;
        Ok(group)
    }

    /// Update an existing tab group after validating any new `tab_ids` or `window_id`.
    pub async fn update_tab_group(
        &self,
        _actor: &ActorContext,
        params: UpdateTabGroupParams,
        opts: &ExecOptions,
    ) -> Result<StoredTabGroup, HostError> {
        self.check_expected_revision(opts)?;
        self.validate_window_exists(params.window_id)?;
        let validated_tabs = match &params.tab_ids {
            Some(ids) => Some(self.validate_live_tabs(ids).await?),
            None => None,
        };
        let digest = CommandIdempotencyStore::canonical_request_digest(
            "tab_groups.update",
            &json!({
                "id": params.id,
                "title": params.title,
                "color": params.color,
                "collapsed": params.collapsed,
                "tab_ids": validated_tabs,
                "saved": params.saved,
                "window_id": params.window_id,
            }),
        );
        if let Some(replayed) = self.lookup_idempotency::<StoredTabGroup>(opts, &digest)? {
            return Ok(replayed);
        }
        let daily = self.state.persistent_store();
        let mut group = daily
            .store()
            .get_tab_group(&params.id)
            .map_err(|err| HostError::Storage(err.to_string()))?
            .ok_or_else(|| {
                HostError::InvalidParams(format!("unknown tab group id: {}", params.id))
            })?;
        if let Some(title) = params.title {
            let trimmed = title.trim();
            if trimmed.is_empty() {
                return Err(HostError::InvalidParams(
                    "tab group title must not be empty".to_owned(),
                ));
            }
            group.title = trimmed.to_owned();
        }
        if let Some(color) = params.color {
            let trimmed = color.trim();
            if !trimmed.is_empty() {
                group.color = trimmed.to_owned();
            }
        }
        if let Some(collapsed) = params.collapsed {
            group.collapsed = collapsed;
        }
        if let Some(saved) = params.saved {
            group.saved = saved;
        }
        if let Some(tab_ids) = validated_tabs {
            group.tab_ids = tab_ids;
        }
        if opts.dry_run {
            return Ok(group);
        }
        daily
            .store()
            .save_tab_group(&group)
            .map_err(|err| HostError::Storage(err.to_string()))?;
        daily.bump_revision();
        let rev = self.state.next_rev();
        self.state.notify_state_changed(TAB_GROUPS_URI, rev);
        self.record_idempotency(opts, digest, &group)?;
        Ok(group)
    }

    /// Delete a persisted tab group by `id`.
    pub fn delete_tab_group(
        &self,
        _actor: &ActorContext,
        id: &str,
        opts: &ExecOptions,
    ) -> Result<DeleteTabGroupResult, HostError> {
        self.check_expected_revision(opts)?;
        let digest = CommandIdempotencyStore::canonical_request_digest(
            "tab_groups.delete",
            &json!({ "id": id }),
        );
        if let Some(replayed) = self.lookup_idempotency::<DeleteTabGroupResult>(opts, &digest)? {
            return Ok(replayed);
        }
        if opts.dry_run {
            return Ok(DeleteTabGroupResult {
                id: id.to_owned(),
                removed: false,
                revision: self.state.revision(),
                dry_run: true,
            });
        }
        let daily = self.state.persistent_store();
        let removed = daily
            .store()
            .remove_tab_group(id)
            .map_err(|err| HostError::Storage(err.to_string()))?
            .is_some();
        let revision = if removed {
            daily.bump_revision();
            let rev = self.state.next_rev();
            self.state.notify_state_changed(TAB_GROUPS_URI, rev);
            rev
        } else {
            self.state.revision()
        };
        let outcome = DeleteTabGroupResult {
            id: id.to_owned(),
            removed,
            revision,
            dry_run: false,
        };
        self.record_idempotency(opts, digest, &outcome)?;
        Ok(outcome)
    }

    /// List all persisted workspaces ordered by `id`.
    pub fn list_workspaces(&self) -> Result<Vec<StoredWorkspace>, HostError> {
        self.state
            .persistent_store()
            .store()
            .list_workspaces()
            .map_err(|err| HostError::Storage(err.to_string()))
    }

    /// Validate live tab membership and persist a new workspace.
    pub async fn create_workspace(
        &self,
        _actor: &ActorContext,
        name: &str,
        tab_ids: &[u64],
        group_ids: &[String],
        saved: bool,
        opts: &ExecOptions,
    ) -> Result<StoredWorkspace, HostError> {
        self.check_expected_revision(opts)?;
        let trimmed_name = name.trim();
        if trimmed_name.is_empty() {
            return Err(HostError::InvalidParams(
                "workspace name must not be empty".to_owned(),
            ));
        }
        let valid_tab_ids = self.validate_live_tabs(tab_ids).await?;
        let digest = CommandIdempotencyStore::canonical_request_digest(
            "workspaces.create",
            &json!({
                "name": trimmed_name,
                "tab_ids": valid_tab_ids,
                "group_ids": group_ids,
                "saved": saved,
            }),
        );
        if let Some(replayed) = self.lookup_idempotency::<StoredWorkspace>(opts, &digest)? {
            return Ok(replayed);
        }
        let daily = self.state.persistent_store();
        if opts.dry_run {
            return Ok(StoredWorkspace {
                id: "dry-run".to_owned(),
                name: trimmed_name.to_owned(),
                active: false,
                tab_ids: valid_tab_ids,
                group_ids: group_ids.to_vec(),
                saved,
                updated_at_millis: daily.now_millis(),
            });
        }
        let workspace = StoredWorkspace {
            id: daily.next_id("ws"),
            name: trimmed_name.to_owned(),
            active: false,
            tab_ids: valid_tab_ids,
            group_ids: group_ids.to_vec(),
            saved,
            updated_at_millis: daily.now_millis(),
        };
        daily
            .store()
            .save_workspace(&workspace)
            .map_err(|err| HostError::Storage(err.to_string()))?;
        daily.bump_revision();
        let rev = self.state.next_rev();
        self.state.notify_state_changed(WORKSPACES_URI, rev);
        self.record_idempotency(opts, digest, &workspace)?;
        Ok(workspace)
    }

    /// Mark an existing workspace as the sole active workspace.
    pub fn switch_workspace(
        &self,
        _actor: &ActorContext,
        id: &str,
        opts: &ExecOptions,
    ) -> Result<StoredWorkspace, HostError> {
        self.check_expected_revision(opts)?;
        let digest = CommandIdempotencyStore::canonical_request_digest(
            "workspaces.switch",
            &json!({ "id": id }),
        );
        if let Some(replayed) = self.lookup_idempotency::<StoredWorkspace>(opts, &digest)? {
            return Ok(replayed);
        }
        let daily = self.state.persistent_store();
        if opts.dry_run {
            let existing = daily
                .store()
                .get_workspace(id)
                .map_err(|err| HostError::Storage(err.to_string()))?
                .ok_or_else(|| HostError::InvalidParams(format!("unknown workspace id: {id}")))?;
            return Ok(existing);
        }
        let workspace = daily
            .store()
            .set_active_workspace(id)
            .map_err(|err| HostError::Storage(err.to_string()))?
            .ok_or_else(|| HostError::InvalidParams(format!("unknown workspace id: {id}")))?;
        daily.bump_revision();
        let rev = self.state.next_rev();
        self.state.notify_state_changed(WORKSPACES_URI, rev);
        self.record_idempotency(opts, digest, &workspace)?;
        Ok(workspace)
    }

    /// Delete a persisted workspace by `id`.
    pub fn delete_workspace(
        &self,
        _actor: &ActorContext,
        id: &str,
        opts: &ExecOptions,
    ) -> Result<DeleteWorkspaceResult, HostError> {
        self.check_expected_revision(opts)?;
        let digest = CommandIdempotencyStore::canonical_request_digest(
            "workspaces.delete",
            &json!({ "id": id }),
        );
        if let Some(replayed) = self.lookup_idempotency::<DeleteWorkspaceResult>(opts, &digest)? {
            return Ok(replayed);
        }
        if opts.dry_run {
            return Ok(DeleteWorkspaceResult {
                id: id.to_owned(),
                removed: false,
                revision: self.state.revision(),
                dry_run: true,
            });
        }
        let daily = self.state.persistent_store();
        let removed = daily
            .store()
            .remove_workspace(id)
            .map_err(|err| HostError::Storage(err.to_string()))?
            .is_some();
        let revision = if removed {
            daily.bump_revision();
            let rev = self.state.next_rev();
            self.state.notify_state_changed(WORKSPACES_URI, rev);
            rev
        } else {
            self.state.revision()
        };
        let outcome = DeleteWorkspaceResult {
            id: id.to_owned(),
            removed,
            revision,
            dry_run: false,
        };
        self.record_idempotency(opts, digest, &outcome)?;
        Ok(outcome)
    }
}

//! Handlers for `browser.tab_groups.*` Wave 1 daily-driver capabilities.

use axp_browser_proto::{
    BROWSER_TAB_GROUPS_ADD_TAB, BROWSER_TAB_GROUPS_CLOSE, BROWSER_TAB_GROUPS_COLLAPSE,
    BROWSER_TAB_GROUPS_CREATE, BROWSER_TAB_GROUPS_EXPAND, BROWSER_TAB_GROUPS_MOVE,
    BROWSER_TAB_GROUPS_REMOVE_TAB, BROWSER_TAB_GROUPS_RENAME, BROWSER_TAB_GROUPS_RESTORE,
    BROWSER_TAB_GROUPS_SAVE, BROWSER_TAB_GROUPS_SET_COLOR, BROWSER_TAB_GROUPS_UNGROUP,
};
use axp_browser_store::{StoreError, StoredTabGroup};
use axp_core::{Error as AxpError, InProcessOutput};
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::handlers::check_cap;
use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::schemas::{
    invalid_params, optional_str, optional_u32, require_str, require_u64,
};
use crate::server::state::BrowserServerState;

fn map_store_err(err: StoreError) -> AxpError {
    AxpError::ExecutionFailed {
        reason: err.to_string(),
    }
}

fn load_group<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    id: &str,
) -> Result<StoredTabGroup, AxpError> {
    state
        .daily_store()
        .store()
        .get_tab_group(id)
        .map_err(map_store_err)?
        .ok_or_else(|| invalid_params(format!("unknown tab group id `{id}`")))
}

fn parse_tab_ids(params: &Value) -> Result<Vec<u64>, AxpError> {
    let Some(val) = params.get("tab_ids") else {
        return Ok(Vec::new());
    };
    serde_json::from_value(val.clone())
        .map_err(|err| invalid_params(format!("invalid `tab_ids`: {err}")))
}

/// Create a new tab group.
pub(crate) async fn handle_tab_groups_create<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_TAB_GROUPS_CREATE)?;
    let title = require_str(params, "title")?;
    let color = optional_str(params, "color")?.unwrap_or("grey");
    let tab_ids = parse_tab_ids(params)?;
    let order = optional_u32(params, "order")?.unwrap_or(0);
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let group = StoredTabGroup {
        id: daily.next_id("tg"),
        title: title.to_owned(),
        color: color.to_owned(),
        collapsed: false,
        tab_ids,
        order,
        saved: false,
    };
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true, "revision": daily.revision(), "group": group,
        }));
    }
    daily
        .store()
        .save_tab_group(&group)
        .map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "group": group }))
}

/// Rename an existing tab group.
pub(crate) async fn handle_tab_groups_rename<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_TAB_GROUPS_RENAME)?;
    let id = require_str(params, "id")?;
    let title = require_str(params, "title")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut group = load_group(state, id)?;
    group.title = title.to_owned();
    save_or_preview_group(state, &group, dry_run)
}

/// Set the color of an existing tab group.
pub(crate) async fn handle_tab_groups_set_color<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_TAB_GROUPS_SET_COLOR,
    )?;
    let id = require_str(params, "id")?;
    let color = require_str(params, "color")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut group = load_group(state, id)?;
    group.color = color.to_owned();
    save_or_preview_group(state, &group, dry_run)
}

/// Collapse a tab group.
pub(crate) async fn handle_tab_groups_collapse<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_TAB_GROUPS_COLLAPSE,
    )?;
    let id = require_str(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut group = load_group(state, id)?;
    group.collapsed = true;
    save_or_preview_group(state, &group, dry_run)
}

/// Expand a collapsed tab group.
pub(crate) async fn handle_tab_groups_expand<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_TAB_GROUPS_EXPAND)?;
    let id = require_str(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut group = load_group(state, id)?;
    group.collapsed = false;
    save_or_preview_group(state, &group, dry_run)
}

/// Add a tab to a tab group.
pub(crate) async fn handle_tab_groups_add_tab<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_TAB_GROUPS_ADD_TAB,
    )?;
    let id = require_str(params, "id")?;
    let tab_id = require_u64(params, "tab_id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut group = load_group(state, id)?;
    if !group.tab_ids.contains(&tab_id) {
        group.tab_ids.push(tab_id);
    }
    save_or_preview_group(state, &group, dry_run)
}

/// Remove a tab from a tab group.
pub(crate) async fn handle_tab_groups_remove_tab<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_TAB_GROUPS_REMOVE_TAB,
    )?;
    let id = require_str(params, "id")?;
    let tab_id = require_u64(params, "tab_id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut group = load_group(state, id)?;
    group.tab_ids.retain(|t| *t != tab_id);
    save_or_preview_group(state, &group, dry_run)
}

/// Ungroup a tab group, removing the group record while returning its tab IDs.
pub(crate) async fn handle_tab_groups_ungroup<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_TAB_GROUPS_UNGROUP,
    )?;
    let id = require_str(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    remove_or_preview_group(state, id, dry_run)
}

/// Move a tab group to a new display order.
pub(crate) async fn handle_tab_groups_move<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_TAB_GROUPS_MOVE)?;
    let id = require_str(params, "id")?;
    let order = optional_u32(params, "order")?
        .ok_or_else(|| invalid_params("missing required field `order`"))?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut group = load_group(state, id)?;
    group.order = order;
    save_or_preview_group(state, &group, dry_run)
}

/// Mark a tab group as saved for later restore.
pub(crate) async fn handle_tab_groups_save<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_TAB_GROUPS_SAVE)?;
    let id = require_str(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut group = load_group(state, id)?;
    group.saved = true;
    save_or_preview_group(state, &group, dry_run)
}

/// Restore a saved tab group (uncollapsing it).
pub(crate) async fn handle_tab_groups_restore<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_TAB_GROUPS_RESTORE,
    )?;
    let id = require_str(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut group = load_group(state, id)?;
    group.collapsed = false;
    group.saved = true;
    save_or_preview_group(state, &group, dry_run)
}

/// Close and remove a tab group by `id`.
pub(crate) async fn handle_tab_groups_close<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_TAB_GROUPS_CLOSE)?;
    let id = require_str(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    remove_or_preview_group(state, id, dry_run)
}

fn save_or_preview_group<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    group: &StoredTabGroup,
    dry_run: bool,
) -> Result<InProcessOutput, AxpError> {
    let daily = state.daily_store();
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true, "revision": daily.revision(), "group": group,
        }));
    }
    daily.store().save_tab_group(group).map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "group": group }))
}

fn remove_or_preview_group<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    id: &str,
    dry_run: bool,
) -> Result<InProcessOutput, AxpError> {
    let existing = load_group(state, id)?;
    let daily = state.daily_store();
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true, "revision": daily.revision(), "removed": existing,
        }));
    }
    let removed = daily.store().remove_tab_group(id).map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "removed": removed }))
}

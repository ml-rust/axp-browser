//! Layout, split-view, merge, and recovery handlers for `browser.windows.*`.

use axp_browser_proto::{
    BROWSER_WINDOWS_ALWAYS_ON_TOP_TOGGLE, BROWSER_WINDOWS_EXIT_FULLSCREEN,
    BROWSER_WINDOWS_EXIT_POINTER_LOCK, BROWSER_WINDOWS_MERGE_WINDOWS,
    BROWSER_WINDOWS_RESTORE_CLOSED, BROWSER_WINDOWS_SPLIT_VIEW, BROWSER_WINDOWS_SPLIT_VIEW_CLOSE,
    BROWSER_WINDOWS_SPLIT_VIEW_RESIZE, BROWSER_WINDOWS_SPLIT_VIEW_SWAP, BROWSER_WINDOWS_TILE,
};
use axp_core::{Error as AxpError, InProcessOutput};
use serde_json::{Value, json};

use super::downloads::map_store_err;
use super::windows::get_window_or_err;
use crate::adapter::EngineAdapter;
use crate::server::provider::handlers::check_cap;
use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::schemas::{invalid_params, optional_str, require_str};
use crate::server::state::BrowserServerState;

fn parse_u64_list(params: &Value, key: &str) -> Result<Vec<u64>, AxpError> {
    match params.get(key) {
        None => Ok(Vec::new()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|v| {
                v.as_u64()
                    .ok_or_else(|| invalid_params(format!("`{key}` entries must be integers")))
            })
            .collect(),
        Some(_) => Err(invalid_params(format!(
            "`{key}` must be an array of integers"
        ))),
    }
}

fn parse_string_list(params: &Value, key: &str) -> Result<Vec<String>, AxpError> {
    match params.get(key) {
        None => Ok(Vec::new()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| invalid_params(format!("`{key}` entries must be strings")))
            })
            .collect(),
        Some(_) => Err(invalid_params(format!(
            "`{key}` must be an array of strings"
        ))),
    }
}

/// Open two tabs in a split view within a window.
pub(crate) async fn handle_split_view<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_WINDOWS_SPLIT_VIEW,
    )?;
    let id = require_str(params, "id")?;
    let tab_ids = parse_u64_list(params, "tab_ids")?;
    if tab_ids.len() != 2 {
        return Err(invalid_params("`tab_ids` must contain exactly 2 tab ids"));
    }
    let ratio = params
        .get("ratio_pct")
        .and_then(Value::as_u64)
        .unwrap_or(50)
        .min(100) as u8;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let mut window = get_window_or_err(state, id)?;
    window.split_tab_ids = tab_ids;
    window.split_ratio_pct = Some(ratio);
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "window": window,
        }));
    }
    daily.store().put_window(&window).map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "window": window }))
}

/// Tile a browser window using the requested layout descriptor.
pub(crate) async fn handle_tile<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_WINDOWS_TILE)?;
    let id = require_str(params, "id")?;
    let layout = optional_str(params, "layout")?.unwrap_or("grid");
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let mut window = get_window_or_err(state, id)?;
    window.tile_layout = Some(layout.to_owned());
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "window": window,
        }));
    }
    daily.store().put_window(&window).map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "window": window }))
}

/// Restore the most recently closed browser window.
pub(crate) async fn handle_restore_closed<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_WINDOWS_RESTORE_CLOSED,
    )?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    if dry_run {
        let latest = daily
            .store()
            .list_closed_windows()
            .map_err(map_store_err)?
            .into_iter()
            .next();
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "window": latest,
        }));
    }
    let restored = daily
        .store()
        .take_latest_closed_window()
        .map_err(map_store_err)?
        .ok_or_else(|| invalid_params("no closed window available to restore"))?;
    daily.store().put_window(&restored).map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "window": restored }))
}

/// Resize the split-view divider percentage on a window.
pub(crate) async fn handle_split_view_resize<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_WINDOWS_SPLIT_VIEW_RESIZE,
    )?;
    let id = require_str(params, "id")?;
    let ratio = params
        .get("ratio_pct")
        .and_then(Value::as_u64)
        .ok_or_else(|| invalid_params("missing required integer `ratio_pct`"))?
        .min(100) as u8;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let mut window = get_window_or_err(state, id)?;
    window.split_ratio_pct = Some(ratio);
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "window": window,
        }));
    }
    daily.store().put_window(&window).map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "window": window }))
}

/// Swap the two panes in an active split view.
pub(crate) async fn handle_split_view_swap<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_WINDOWS_SPLIT_VIEW_SWAP,
    )?;
    let id = require_str(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let mut window = get_window_or_err(state, id)?;
    if window.split_tab_ids.len() == 2 {
        window.split_tab_ids.swap(0, 1);
    }
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "window": window,
        }));
    }
    daily.store().put_window(&window).map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "window": window }))
}

/// Close an active split view on a window.
pub(crate) async fn handle_split_view_close<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_WINDOWS_SPLIT_VIEW_CLOSE,
    )?;
    let id = require_str(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let mut window = get_window_or_err(state, id)?;
    window.split_tab_ids.clear();
    window.split_ratio_pct = None;
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "window": window,
        }));
    }
    daily.store().put_window(&window).map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "window": window }))
}

/// Merge tabs from `source_ids` into `target_id` and close the source windows.
pub(crate) async fn handle_merge_windows<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_WINDOWS_MERGE_WINDOWS,
    )?;
    let target_id = require_str(params, "target_id")?;
    let source_ids = parse_string_list(params, "source_ids")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let mut target = get_window_or_err(state, target_id)?;
    let mut merged_ids = Vec::new();
    for src_id in &source_ids {
        if src_id == target_id {
            continue;
        }
        let src = get_window_or_err(state, src_id)?;
        target.tab_ids.extend(src.tab_ids.iter().copied());
        merged_ids.push(src_id.clone());
    }
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "target": target,
            "merged_window_ids": merged_ids,
        }));
    }
    for src_id in &merged_ids {
        let _ = daily.store().delete_window(src_id).map_err(map_store_err)?;
    }
    daily.store().put_window(&target).map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({
        "revision": revision,
        "target": target,
        "merged_window_ids": merged_ids,
    }))
}

/// Exit fullscreen mode on a browser window.
pub(crate) async fn handle_exit_fullscreen<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_WINDOWS_EXIT_FULLSCREEN,
    )?;
    let id = require_str(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let mut window = get_window_or_err(state, id)?;
    if window.state == "fullscreen" {
        window.state = "normal".to_owned();
    }
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "window": window,
        }));
    }
    daily.store().put_window(&window).map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "window": window }))
}

/// Release active pointer lock on a browser window.
pub(crate) async fn handle_exit_pointer_lock<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_WINDOWS_EXIT_POINTER_LOCK,
    )?;
    let id = require_str(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let mut window = get_window_or_err(state, id)?;
    window.pointer_locked = false;
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "window": window,
        }));
    }
    daily.store().put_window(&window).map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "window": window }))
}

/// Toggle always-on-top stacking for a browser window.
pub(crate) async fn handle_always_on_top_toggle<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_WINDOWS_ALWAYS_ON_TOP_TOGGLE,
    )?;
    let id = require_str(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let mut window = get_window_or_err(state, id)?;
    window.always_on_top = optional_bool(params, "always_on_top")?.unwrap_or(!window.always_on_top);
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "window": window,
        }));
    }
    daily.store().put_window(&window).map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "window": window }))
}

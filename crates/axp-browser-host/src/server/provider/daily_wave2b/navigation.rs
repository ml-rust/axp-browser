//! Core handlers for `browser.navigation.*` Wave 2b daily-driver capabilities.

use std::time::{SystemTime, UNIX_EPOCH};

use axp_browser_proto::{
    BROWSER_NAVIGATION_BACK, BROWSER_NAVIGATION_FORWARD, BROWSER_NAVIGATION_GET_URL,
    BROWSER_NAVIGATION_HISTORY_DROPDOWN_LIST, BROWSER_NAVIGATION_HISTORY_JUMP,
    BROWSER_NAVIGATION_NAVIGATE, BROWSER_NAVIGATION_OPEN, BROWSER_NAVIGATION_RELOAD,
    BROWSER_NAVIGATION_RELOAD_BYPASS_CACHE, BROWSER_NAVIGATION_STOP,
};
use axp_browser_store::{StoreError, StoredHistoryEntry, TabMetaRecord};
use axp_core::{Error as AxpError, InProcessOutput};
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::handlers::check_cap;
use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::schemas::{
    invalid_params, optional_str, optional_u32, optional_u64, require_str, require_u64,
};
use crate::server::state::BrowserServerState;

pub(super) fn map_store_err(err: StoreError) -> AxpError {
    AxpError::ExecutionFailed {
        reason: err.to_string(),
    }
}

pub(super) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

pub(super) fn get_tab_meta_or_err<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab_id: u64,
) -> Result<TabMetaRecord, AxpError> {
    state
        .daily_store()
        .store()
        .get_tab_meta(tab_id)
        .map_err(map_store_err)?
        .ok_or_else(|| invalid_params(format!("unknown tab_id `{tab_id}`")))
}

fn next_tab_id<A: EngineAdapter + 'static>(state: &BrowserServerState<A>) -> Result<u64, AxpError> {
    let tabs = state
        .daily_store()
        .store()
        .list_tab_meta()
        .map_err(map_store_err)?;
    Ok(tabs.iter().map(|t| t.tab_id).max().unwrap_or(0) + 1)
}

pub(super) fn next_history_id<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
) -> Result<u64, AxpError> {
    let entries = state
        .daily_store()
        .store()
        .list_history(None)
        .map_err(map_store_err)?;
    Ok(entries.iter().map(|e| e.id).max().unwrap_or(0) + 1)
}

pub(super) fn record_history_visit<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    url: &str,
    title: &str,
) -> Result<StoredHistoryEntry, AxpError> {
    let entry = StoredHistoryEntry {
        id: next_history_id(state)?,
        url: url.to_owned(),
        title: title.to_owned(),
        visited_at_millis: now_ms(),
        visit_count: 1,
        closed: false,
    };
    state
        .daily_store()
        .store()
        .append_history(&entry)
        .map_err(map_store_err)?;
    Ok(entry)
}

/// Open a URL in the active or newly targeted tab.
pub(crate) async fn handle_open<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_NAVIGATION_OPEN)?;
    let url = require_str(params, "url")?;
    let tab_id = optional_u64(params, "tab_id")?;
    let window_id = optional_str(params, "window_id")?.unwrap_or("win-1");
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true, "url": url, "tab_id": tab_id, "window_id": window_id,
        }));
    }
    let resolved_id = match tab_id {
        Some(id) => id,
        None => next_tab_id(state)?,
    };
    let mut tab = state
        .daily_store()
        .store()
        .get_tab_meta(resolved_id)
        .map_err(map_store_err)?
        .unwrap_or(TabMetaRecord {
            tab_id: resolved_id,
            window_id: window_id.to_owned(),
            url: String::new(),
            title: String::new(),
            pinned: false,
            muted: false,
            audible: false,
            discarded: false,
            zoom_pct: 100,
            order_index: 0,
            active: true,
            updated_at_ms: now_ms(),
        });
    tab.url = url.to_owned();
    tab.discarded = false;
    tab.active = true;
    tab.updated_at_ms = now_ms();
    state
        .daily_store()
        .store()
        .put_tab_meta(&tab)
        .map_err(map_store_err)?;
    let _ = record_history_visit(state, url, &tab.title)?;
    let revision = state.daily_store().bump_revision();
    let live = state.get_tab(resolved_id).await.is_ok();
    InProcessOutput::json(&json!({ "revision": revision, "tab": tab, "live": live }))
}

/// Navigate an existing tab to a specified URL.
pub(crate) async fn handle_navigate<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_NAVIGATION_NAVIGATE,
    )?;
    let tab_id = require_u64(params, "tab_id")?;
    let url = require_str(params, "url")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut tab = get_tab_meta_or_err(state, tab_id)?;
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true, "tab_id": tab_id, "url": url,
        }));
    }
    tab.url = url.to_owned();
    tab.discarded = false;
    tab.updated_at_ms = now_ms();
    state
        .daily_store()
        .store()
        .put_tab_meta(&tab)
        .map_err(map_store_err)?;
    let _ = record_history_visit(state, url, &tab.title)?;
    let revision = state.daily_store().bump_revision();
    let live = state.get_tab(tab_id).await.is_ok();
    InProcessOutput::json(&json!({ "revision": revision, "tab": tab, "live": live }))
}

/// Navigate back one entry in history.
pub(crate) async fn handle_back<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_NAVIGATION_BACK)?;
    let tab_id = require_u64(params, "tab_id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut tab = get_tab_meta_or_err(state, tab_id)?;
    let history = state
        .daily_store()
        .store()
        .list_history(None)
        .map_err(map_store_err)?;
    let target = history
        .iter()
        .position(|e| e.url == tab.url)
        .and_then(|idx| history.get(idx + 1))
        .or_else(|| history.get(1))
        .or_else(|| history.first());
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true, "tab_id": tab_id, "target_url": target.map(|t| t.url.as_str()),
        }));
    }
    if let Some(entry) = target {
        tab.url = entry.url.clone();
        tab.title = entry.title.clone();
        tab.updated_at_ms = now_ms();
        state
            .daily_store()
            .store()
            .put_tab_meta(&tab)
            .map_err(map_store_err)?;
    }
    let revision = state.daily_store().bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "tab": tab }))
}

/// Navigate forward one entry in history.
pub(crate) async fn handle_forward<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_NAVIGATION_FORWARD,
    )?;
    let tab_id = require_u64(params, "tab_id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut tab = get_tab_meta_or_err(state, tab_id)?;
    let history = state
        .daily_store()
        .store()
        .list_history(None)
        .map_err(map_store_err)?;
    let target = history
        .iter()
        .position(|e| e.url == tab.url)
        .and_then(|idx| idx.checked_sub(1).and_then(|i| history.get(i)))
        .or_else(|| history.first());
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true, "tab_id": tab_id, "target_url": target.map(|t| t.url.as_str()),
        }));
    }
    if let Some(entry) = target {
        tab.url = entry.url.clone();
        tab.title = entry.title.clone();
        tab.updated_at_ms = now_ms();
        state
            .daily_store()
            .store()
            .put_tab_meta(&tab)
            .map_err(map_store_err)?;
    }
    let revision = state.daily_store().bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "tab": tab }))
}

/// Reload the current document using standard cache semantics.
pub(crate) async fn handle_reload<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    reload_impl(state, params, BROWSER_NAVIGATION_RELOAD, false).await
}

/// Reload the current document while bypassing cached resources.
pub(crate) async fn handle_reload_bypass_cache<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    reload_impl(state, params, BROWSER_NAVIGATION_RELOAD_BYPASS_CACHE, true).await
}

async fn reload_impl<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
    cap: &str,
    bypass_cache: bool,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let tab_id = require_u64(params, "tab_id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut tab = get_tab_meta_or_err(state, tab_id)?;
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true, "tab_id": tab_id, "bypass_cache": bypass_cache,
        }));
    }
    tab.discarded = false;
    tab.updated_at_ms = now_ms();
    state
        .daily_store()
        .store()
        .put_tab_meta(&tab)
        .map_err(map_store_err)?;
    let revision = state.daily_store().bump_revision();
    let live = state.get_tab(tab_id).await.is_ok();
    InProcessOutput::json(&json!({
        "revision": revision, "tab": tab, "bypass_cache": bypass_cache, "live": live,
    }))
}

/// Stop an in-progress page load in the current tab.
pub(crate) async fn handle_stop<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_NAVIGATION_STOP)?;
    let tab_id = require_u64(params, "tab_id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let tab = get_tab_meta_or_err(state, tab_id)?;
    if dry_run {
        return InProcessOutput::json(&json!({ "dry_run": true, "tab_id": tab_id }));
    }
    let live = state.get_tab(tab_id).await.is_ok();
    InProcessOutput::json(&json!({ "tab_id": tab.tab_id, "stopped": true, "live": live }))
}

/// Read the current URL of the specified tab.
pub(crate) async fn handle_get_url<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_NAVIGATION_GET_URL,
    )?;
    let tab_id = require_u64(params, "tab_id")?;
    let tab = get_tab_meta_or_err(state, tab_id)?;
    let live = state.get_tab(tab_id).await.is_ok();
    InProcessOutput::json(&json!({
        "tab_id": tab.tab_id, "url": tab.url, "title": tab.title, "live": live,
    }))
}

/// List entries in the tab back or forward history dropdown.
pub(crate) async fn handle_history_dropdown_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_NAVIGATION_HISTORY_DROPDOWN_LIST,
    )?;
    let tab_id = require_u64(params, "tab_id")?;
    let limit = optional_u32(params, "limit")?.map(|n| n as usize);
    let _ = get_tab_meta_or_err(state, tab_id)?;
    let entries = state
        .daily_store()
        .store()
        .list_history(limit)
        .map_err(map_store_err)?;
    InProcessOutput::json(&json!({
        "tab_id": tab_id, "count": entries.len(), "entries": entries,
    }))
}

/// Jump directly to a specific entry in the tab session history.
pub(crate) async fn handle_history_jump<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_NAVIGATION_HISTORY_JUMP,
    )?;
    let tab_id = require_u64(params, "tab_id")?;
    let history_id = require_u64(params, "history_id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut tab = get_tab_meta_or_err(state, tab_id)?;
    let entry = state
        .daily_store()
        .store()
        .get_history(history_id)
        .map_err(map_store_err)?
        .ok_or_else(|| invalid_params(format!("unknown history_id `{history_id}`")))?;
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true, "tab_id": tab_id, "history_id": history_id, "url": entry.url,
        }));
    }
    tab.url = entry.url.clone();
    tab.title = entry.title.clone();
    tab.updated_at_ms = now_ms();
    state
        .daily_store()
        .store()
        .put_tab_meta(&tab)
        .map_err(map_store_err)?;
    let revision = state.daily_store().bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "tab": tab, "entry": entry }))
}

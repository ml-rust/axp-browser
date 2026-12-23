//! Core handlers for the first 13 `browser.tabs.*` Wave 2b daily-driver capabilities.

use axp_browser_proto::{
    BROWSER_TABS_ACTIVATE, BROWSER_TABS_CLOSE, BROWSER_TABS_CLOSE_OTHERS,
    BROWSER_TABS_CLOSE_TO_RIGHT, BROWSER_TABS_CREATE, BROWSER_TABS_DUPLICATE, BROWSER_TABS_LIST,
    BROWSER_TABS_MOVE, BROWSER_TABS_MUTE, BROWSER_TABS_PIN, BROWSER_TABS_REORDER,
    BROWSER_TABS_UNMUTE, BROWSER_TABS_UNPIN,
};
use axp_browser_store::{ClosedTabRecord, StoreError, TabMetaRecord};
use axp_core::{Error as AxpError, InProcessOutput};
use serde_json::{Value, json};

use super::tabs_extra;
use crate::adapter::EngineAdapter;
use crate::server::provider::handlers::check_cap;
use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::schemas::{invalid_params, optional_str, optional_u32};
use crate::server::state::BrowserServerState;

pub(super) fn map_store_err(err: StoreError) -> AxpError {
    AxpError::ExecutionFailed {
        reason: err.to_string(),
    }
}

pub(super) fn require_tab_id(params: &Value) -> Result<u64, AxpError> {
    params
        .get("tab_id")
        .and_then(Value::as_u64)
        .ok_or_else(|| invalid_params("missing or invalid integer parameter `tab_id`"))
}

pub(super) fn get_tab_or_err<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab_id: u64,
) -> Result<TabMetaRecord, AxpError> {
    state
        .daily_store()
        .store()
        .get_tab_meta(tab_id)
        .map_err(map_store_err)?
        .ok_or_else(|| invalid_params(format!("unknown tab id `{tab_id}`")))
}

/// Dispatch any of the 25 `browser.tabs.*` Wave 2b capabilities by name.
pub(super) async fn dispatch_tabs<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: Value,
) -> Option<Result<InProcessOutput, AxpError>> {
    if let Some(res) = dispatch_tabs_core(state, name, &params).await {
        return Some(res);
    }
    tabs_extra::dispatch_tabs_extra(state, name, &params).await
}

async fn dispatch_tabs_core<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<InProcessOutput, AxpError>> {
    match name {
        BROWSER_TABS_CREATE => Some(handle_tabs_create(state, params).await),
        BROWSER_TABS_CLOSE => Some(handle_tabs_close(state, params).await),
        BROWSER_TABS_CLOSE_OTHERS => Some(handle_tabs_close_others(state, params).await),
        BROWSER_TABS_CLOSE_TO_RIGHT => Some(handle_tabs_close_to_right(state, params).await),
        BROWSER_TABS_ACTIVATE => Some(handle_tabs_activate(state, params).await),
        BROWSER_TABS_LIST => Some(handle_tabs_list(state, params).await),
        BROWSER_TABS_DUPLICATE => Some(handle_tabs_duplicate(state, params).await),
        BROWSER_TABS_PIN => Some(handle_tabs_pin(state, params).await),
        BROWSER_TABS_UNPIN => Some(handle_tabs_unpin(state, params).await),
        BROWSER_TABS_MUTE => Some(handle_tabs_mute(state, params).await),
        BROWSER_TABS_UNMUTE => Some(handle_tabs_unmute(state, params).await),
        BROWSER_TABS_MOVE => Some(handle_tabs_move(state, params).await),
        BROWSER_TABS_REORDER => Some(handle_tabs_reorder(state, params).await),
        _ => None,
    }
}

fn next_order_index(tabs: &[TabMetaRecord], window_id: &str) -> u32 {
    tabs.iter()
        .filter(|t| t.window_id == window_id)
        .map(|t| t.order_index)
        .max()
        .map_or(0, |m| m.saturating_add(1))
}

/// Create a new tab in the active or specified window.
pub(super) async fn handle_tabs_create<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_TABS_CREATE)?;
    let daily = state.daily_store();
    let url = optional_str(params, "url")?
        .unwrap_or("about:blank")
        .to_owned();
    let window_id = optional_str(params, "window_id")?
        .unwrap_or("win-default")
        .to_owned();
    let pinned = optional_bool(params, "pinned")?.unwrap_or(false);
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let existing = daily.store().list_tab_meta().map_err(map_store_err)?;
    let tab_id = state.alloc_tab_id();
    let tab = TabMetaRecord {
        tab_id,
        window_id: window_id.clone(),
        url,
        title: String::new(),
        pinned,
        muted: false,
        audible: false,
        discarded: false,
        zoom_pct: 100,
        order_index: next_order_index(&existing, &window_id),
        active: true,
        updated_at_ms: daily.now_millis(),
    };
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "tab": tab,
        }));
    }
    for mut other in existing {
        if other.window_id == window_id && other.active {
            other.active = false;
            daily.store().put_tab_meta(&other).map_err(map_store_err)?;
        }
    }
    daily.store().put_tab_meta(&tab).map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "tab": tab }))
}

fn close_tab_record<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab: &TabMetaRecord,
) -> Result<ClosedTabRecord, AxpError> {
    let daily = state.daily_store();
    let closed = ClosedTabRecord {
        id: daily.next_id("closed-tab"),
        tab_id: tab.tab_id,
        window_id: tab.window_id.clone(),
        url: tab.url.clone(),
        title: tab.title.clone(),
        closed_at_ms: daily.now_millis(),
    };
    daily
        .store()
        .delete_tab_meta(tab.tab_id)
        .map_err(map_store_err)?;
    daily
        .store()
        .put_closed_tab(&closed)
        .map_err(map_store_err)?;
    Ok(closed)
}

/// Close a specific tab and record it in recently closed tabs.
pub(super) async fn handle_tabs_close<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_TABS_CLOSE)?;
    let tab_id = require_tab_id(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let tab = get_tab_or_err(state, tab_id)?;
    let daily = state.daily_store();
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "closed_tab_id": tab_id,
        }));
    }
    let closed = close_tab_record(state, &tab)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "closed": closed }))
}

/// Close all other tabs in the same window except the target tab.
pub(super) async fn handle_tabs_close_others<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_TABS_CLOSE_OTHERS)?;
    let tab_id = require_tab_id(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let target = get_tab_or_err(state, tab_id)?;
    let daily = state.daily_store();
    let others: Vec<TabMetaRecord> = daily
        .store()
        .list_tab_meta()
        .map_err(map_store_err)?
        .into_iter()
        .filter(|t| t.window_id == target.window_id && t.tab_id != tab_id)
        .collect();
    if dry_run {
        let ids: Vec<u64> = others.iter().map(|t| t.tab_id).collect();
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "closed_tab_ids": ids,
        }));
    }
    let mut closed_ids = Vec::with_capacity(others.len());
    for tab in &others {
        close_tab_record(state, tab)?;
        closed_ids.push(tab.tab_id);
    }
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "closed_tab_ids": closed_ids }))
}

/// Close all tabs positioned to the right of the target tab in the same window.
pub(super) async fn handle_tabs_close_to_right<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_TABS_CLOSE_TO_RIGHT,
    )?;
    let tab_id = require_tab_id(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let target = get_tab_or_err(state, tab_id)?;
    let daily = state.daily_store();
    let to_close: Vec<TabMetaRecord> = daily
        .store()
        .list_tab_meta()
        .map_err(map_store_err)?
        .into_iter()
        .filter(|t| t.window_id == target.window_id && t.order_index > target.order_index)
        .collect();
    if dry_run {
        let ids: Vec<u64> = to_close.iter().map(|t| t.tab_id).collect();
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "closed_tab_ids": ids,
        }));
    }
    let mut closed_ids = Vec::with_capacity(to_close.len());
    for tab in &to_close {
        close_tab_record(state, tab)?;
        closed_ids.push(tab.tab_id);
    }
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "closed_tab_ids": closed_ids }))
}

/// Switch focus to the specified tab within its window.
pub(super) async fn handle_tabs_activate<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_TABS_ACTIVATE)?;
    let tab_id = require_tab_id(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut target = get_tab_or_err(state, tab_id)?;
    let daily = state.daily_store();
    target.active = true;
    target.updated_at_ms = daily.now_millis();
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "tab": target,
        }));
    }
    for mut other in daily.store().list_tab_meta().map_err(map_store_err)? {
        if other.window_id == target.window_id && other.tab_id != tab_id && other.active {
            other.active = false;
            daily.store().put_tab_meta(&other).map_err(map_store_err)?;
        }
    }
    daily.store().put_tab_meta(&target).map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "tab": target }))
}

/// List open tabs, optionally filtered by `window_id`.
pub(super) async fn handle_tabs_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_TABS_LIST)?;
    let window_filter = optional_str(params, "window_id")?;
    let mut tabs = state
        .daily_store()
        .store()
        .list_tab_meta()
        .map_err(map_store_err)?;
    if let Some(wid) = window_filter {
        tabs.retain(|t| t.window_id == wid);
    }
    InProcessOutput::json(&json!({ "tabs": tabs }))
}

/// Duplicate an existing tab and its current URL.
pub(super) async fn handle_tabs_duplicate<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_TABS_DUPLICATE)?;
    let tab_id = require_tab_id(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let src = get_tab_or_err(state, tab_id)?;
    let daily = state.daily_store();
    let all = daily.store().list_tab_meta().map_err(map_store_err)?;
    let copy = TabMetaRecord {
        tab_id: state.alloc_tab_id(),
        window_id: src.window_id.clone(),
        url: src.url,
        title: src.title,
        pinned: false,
        muted: src.muted,
        audible: false,
        discarded: false,
        zoom_pct: src.zoom_pct,
        order_index: next_order_index(&all, &src.window_id),
        active: false,
        updated_at_ms: daily.now_millis(),
    };
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "tab": copy,
        }));
    }
    daily.store().put_tab_meta(&copy).map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "tab": copy }))
}

async fn set_tab_flag<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    cap: &str,
    params: &Value,
    apply: impl FnOnce(&mut TabMetaRecord),
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), cap)?;
    let tab_id = require_tab_id(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut tab = get_tab_or_err(state, tab_id)?;
    let daily = state.daily_store();
    apply(&mut tab);
    tab.updated_at_ms = daily.now_millis();
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "tab": tab,
        }));
    }
    daily.store().put_tab_meta(&tab).map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "tab": tab }))
}

/// Pin a tab to the pinned section of its tab strip.
pub(super) async fn handle_tabs_pin<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    set_tab_flag(state, BROWSER_TABS_PIN, params, |t| t.pinned = true).await
}

/// Unpin a previously pinned tab.
pub(super) async fn handle_tabs_unpin<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    set_tab_flag(state, BROWSER_TABS_UNPIN, params, |t| t.pinned = false).await
}

/// Mute audio playback originating from a tab.
pub(super) async fn handle_tabs_mute<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    set_tab_flag(state, BROWSER_TABS_MUTE, params, |t| t.muted = true).await
}

/// Restore audio playback for a muted tab.
pub(super) async fn handle_tabs_unmute<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    set_tab_flag(state, BROWSER_TABS_UNMUTE, params, |t| t.muted = false).await
}

/// Move a tab to another window and/or position index.
pub(super) async fn handle_tabs_move<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_TABS_MOVE)?;
    let tab_id = require_tab_id(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let target_window = optional_str(params, "window_id")?.map(str::to_owned);
    let target_index = optional_u32(params, "index")?;
    let mut tab = get_tab_or_err(state, tab_id)?;
    let daily = state.daily_store();
    if let Some(wid) = target_window {
        tab.window_id = wid;
    }
    if let Some(idx) = target_index {
        tab.order_index = idx;
    }
    tab.updated_at_ms = daily.now_millis();
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "tab": tab,
        }));
    }
    daily.store().put_tab_meta(&tab).map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "tab": tab }))
}

/// Reorder a tab to a new `index` within its current tab strip.
pub(super) async fn handle_tabs_reorder<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_TABS_REORDER)?;
    let tab_id = require_tab_id(params)?;
    let index = optional_u32(params, "index")?
        .ok_or_else(|| invalid_params("missing required integer parameter `index`"))?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut tab = get_tab_or_err(state, tab_id)?;
    let daily = state.daily_store();
    tab.order_index = index;
    tab.updated_at_ms = daily.now_millis();
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "tab": tab,
        }));
    }
    daily.store().put_tab_meta(&tab).map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "tab": tab }))
}

//! Additional handlers for the remaining 12 `browser.tabs.*` Wave 2b capabilities.

use axp_browser_proto::{
    BROWSER_TABS_DETACH_TO_WINDOW, BROWSER_TABS_DISCARD, BROWSER_TABS_FIND_IN_TAB,
    BROWSER_TABS_LIST_AUDIBLE, BROWSER_TABS_MOVE_TO_WINDOW, BROWSER_TABS_RECENTLY_CLOSED_LIST,
    BROWSER_TABS_RESTORE, BROWSER_TABS_SEARCH_ALL_WINDOWS, BROWSER_TABS_WAKE_RELOAD,
    BROWSER_TABS_ZOOM_GET, BROWSER_TABS_ZOOM_RESET, BROWSER_TABS_ZOOM_SET,
};
use axp_browser_store::TabMetaRecord;
use axp_core::{Error as AxpError, InProcessOutput};
use serde_json::{Value, json};

use super::tabs::{get_tab_or_err, map_store_err, require_tab_id};
use crate::adapter::EngineAdapter;
use crate::server::provider::handlers::check_cap;
use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::schemas::{invalid_params, optional_u32, require_str};
use crate::server::state::BrowserServerState;

/// Dispatch the remaining 12 `browser.tabs.*` Wave 2b capabilities by name.
pub(super) async fn dispatch_tabs_extra<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<InProcessOutput, AxpError>> {
    match name {
        BROWSER_TABS_RESTORE => Some(handle_tabs_restore(state, params).await),
        BROWSER_TABS_DISCARD => Some(handle_tabs_discard(state, params).await),
        BROWSER_TABS_FIND_IN_TAB => Some(handle_tabs_find_in_tab(state, params).await),
        BROWSER_TABS_SEARCH_ALL_WINDOWS => {
            Some(handle_tabs_search_all_windows(state, params).await)
        }
        BROWSER_TABS_WAKE_RELOAD => Some(handle_tabs_wake_reload(state, params).await),
        BROWSER_TABS_LIST_AUDIBLE => Some(handle_tabs_list_audible(state, params).await),
        BROWSER_TABS_RECENTLY_CLOSED_LIST => {
            Some(handle_tabs_recently_closed_list(state, params).await)
        }
        BROWSER_TABS_ZOOM_GET => Some(handle_tabs_zoom_get(state, params).await),
        BROWSER_TABS_ZOOM_SET => Some(handle_tabs_zoom_set(state, params).await),
        BROWSER_TABS_ZOOM_RESET => Some(handle_tabs_zoom_reset(state, params).await),
        BROWSER_TABS_DETACH_TO_WINDOW => Some(handle_tabs_detach_to_window(state, params).await),
        BROWSER_TABS_MOVE_TO_WINDOW => Some(handle_tabs_move_to_window(state, params).await),
        _ => None,
    }
}

/// Reopen the most recently closed tab.
pub(super) async fn handle_tabs_restore<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_TABS_RESTORE)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    if dry_run {
        let preview = daily.store().list_closed_tabs().map_err(map_store_err)?;
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "would_restore": preview.first(),
        }));
    }
    let closed = daily
        .store()
        .take_latest_closed_tab()
        .map_err(map_store_err)?
        .ok_or_else(|| invalid_params("no recently closed tab available to restore"))?;
    let tab = TabMetaRecord {
        tab_id: state.alloc_tab_id(),
        window_id: closed.window_id,
        url: closed.url,
        title: closed.title,
        pinned: false,
        muted: false,
        audible: false,
        discarded: false,
        zoom_pct: 100,
        order_index: 0,
        active: true,
        updated_at_ms: daily.now_millis(),
    };
    daily.store().put_tab_meta(&tab).map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "tab": tab }))
}

/// Discard a tab's renderer memory state while keeping it in the tab strip.
pub(super) async fn handle_tabs_discard<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_TABS_DISCARD)?;
    let tab_id = require_tab_id(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut tab = get_tab_or_err(state, tab_id)?;
    let daily = state.daily_store();
    tab.discarded = true;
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

/// Wake a discarded tab and mark it reloaded.
pub(super) async fn handle_tabs_wake_reload<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_TABS_WAKE_RELOAD)?;
    let tab_id = require_tab_id(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut tab = get_tab_or_err(state, tab_id)?;
    let daily = state.daily_store();
    tab.discarded = false;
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

/// Search for matching text within a tab's recorded metadata.
pub(super) async fn handle_tabs_find_in_tab<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_TABS_FIND_IN_TAB)?;
    let tab_id = require_tab_id(params)?;
    let query = require_str(params, "query")?.to_lowercase();
    let tab = get_tab_or_err(state, tab_id)?;
    let title_hits = tab.title.to_lowercase().matches(&query).count();
    let url_hits = tab.url.to_lowercase().matches(&query).count();
    let match_count = title_hits.saturating_add(url_hits);
    InProcessOutput::json(&json!({
        "tab_id": tab_id,
        "query": query,
        "match_count": match_count,
    }))
}

/// Search open tabs across all windows by title or URL substring.
pub(super) async fn handle_tabs_search_all_windows<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_TABS_SEARCH_ALL_WINDOWS,
    )?;
    let query = require_str(params, "query")?.to_lowercase();
    let tabs: Vec<TabMetaRecord> = state
        .daily_store()
        .store()
        .list_tab_meta()
        .map_err(map_store_err)?
        .into_iter()
        .filter(|t| {
            t.title.to_lowercase().contains(&query) || t.url.to_lowercase().contains(&query)
        })
        .collect();
    InProcessOutput::json(&json!({ "tabs": tabs }))
}

/// List tabs currently emitting audio.
pub(super) async fn handle_tabs_list_audible<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    _params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_TABS_LIST_AUDIBLE)?;
    let tabs: Vec<TabMetaRecord> = state
        .daily_store()
        .store()
        .list_tab_meta()
        .map_err(map_store_err)?
        .into_iter()
        .filter(|t| t.audible)
        .collect();
    InProcessOutput::json(&json!({ "tabs": tabs }))
}

/// List recently closed tabs eligible for restoration.
pub(super) async fn handle_tabs_recently_closed_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    _params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_TABS_RECENTLY_CLOSED_LIST,
    )?;
    let tabs = state
        .daily_store()
        .store()
        .list_closed_tabs()
        .map_err(map_store_err)?;
    InProcessOutput::json(&json!({ "tabs": tabs }))
}

/// Read the current zoom level percentage for a tab.
pub(super) async fn handle_tabs_zoom_get<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_TABS_ZOOM_GET)?;
    let tab_id = require_tab_id(params)?;
    let tab = get_tab_or_err(state, tab_id)?;
    InProcessOutput::json(&json!({ "tab_id": tab_id, "zoom_pct": tab.zoom_pct }))
}

/// Set the zoom level percentage for a tab (25..=500).
pub(super) async fn handle_tabs_zoom_set<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_TABS_ZOOM_SET)?;
    let tab_id = require_tab_id(params)?;
    let zoom_pct = optional_u32(params, "zoom_pct")?
        .ok_or_else(|| invalid_params("missing required integer parameter `zoom_pct`"))?;
    if !(25..=500).contains(&zoom_pct) {
        return Err(invalid_params("`zoom_pct` must be between 25 and 500"));
    }
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut tab = get_tab_or_err(state, tab_id)?;
    let daily = state.daily_store();
    tab.zoom_pct = zoom_pct;
    tab.updated_at_ms = daily.now_millis();
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "tab_id": tab_id,
            "zoom_pct": zoom_pct,
        }));
    }
    daily.store().put_tab_meta(&tab).map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({
        "revision": revision,
        "tab_id": tab_id,
        "zoom_pct": zoom_pct,
    }))
}

/// Reset a tab's zoom level back to 100%.
pub(super) async fn handle_tabs_zoom_reset<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_TABS_ZOOM_RESET)?;
    let tab_id = require_tab_id(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut tab = get_tab_or_err(state, tab_id)?;
    let daily = state.daily_store();
    tab.zoom_pct = 100;
    tab.updated_at_ms = daily.now_millis();
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "tab_id": tab_id,
            "zoom_pct": 100,
        }));
    }
    daily.store().put_tab_meta(&tab).map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({
        "revision": revision,
        "tab_id": tab_id,
        "zoom_pct": 100,
    }))
}

/// Detach a tab into a newly allocated window identifier.
pub(super) async fn handle_tabs_detach_to_window<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_TABS_DETACH_TO_WINDOW,
    )?;
    let tab_id = require_tab_id(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut tab = get_tab_or_err(state, tab_id)?;
    let daily = state.daily_store();
    let new_window_id = daily.next_id("win");
    tab.window_id = new_window_id.clone();
    tab.order_index = 0;
    tab.active = true;
    tab.updated_at_ms = daily.now_millis();
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "window_id": new_window_id,
            "tab": tab,
        }));
    }
    daily.store().put_tab_meta(&tab).map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({
        "revision": revision,
        "window_id": new_window_id,
        "tab": tab,
    }))
}

/// Move a tab into an existing target window identifier.
pub(super) async fn handle_tabs_move_to_window<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_TABS_MOVE_TO_WINDOW,
    )?;
    let tab_id = require_tab_id(params)?;
    let window_id = require_str(params, "window_id")?.to_owned();
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut tab = get_tab_or_err(state, tab_id)?;
    let daily = state.daily_store();
    tab.window_id = window_id;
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

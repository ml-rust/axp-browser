//! Handlers for `browser.navigation.find_bar_*` Wave 2b capabilities.

use axp_browser_proto::{
    BROWSER_NAVIGATION_FIND_BAR_CLOSE, BROWSER_NAVIGATION_FIND_BAR_MATCH_COUNT,
    BROWSER_NAVIGATION_FIND_BAR_NEXT, BROWSER_NAVIGATION_FIND_BAR_OPEN,
    BROWSER_NAVIGATION_FIND_BAR_PREV, BROWSER_NAVIGATION_FIND_BAR_SET_QUERY,
    BROWSER_NAVIGATION_FIND_BAR_TOGGLE_CASE, BROWSER_NAVIGATION_FIND_BAR_TOGGLE_WHOLE_WORD,
};
use axp_browser_store::FindBarStateRecord;
use axp_core::{Error as AxpError, InProcessOutput};
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::daily_wave2b::navigation::map_store_err;
use crate::server::provider::handlers::check_cap;
use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::schemas::{optional_str, require_str, require_u64};
use crate::server::state::BrowserServerState;

fn load_or_default<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab_id: u64,
) -> Result<FindBarStateRecord, AxpError> {
    Ok(state
        .daily_store()
        .store()
        .get_find_bar(tab_id)
        .map_err(map_store_err)?
        .unwrap_or(FindBarStateRecord {
            tab_id,
            open: false,
            query: String::new(),
            match_case: false,
            whole_word: false,
            match_count: 0,
            active_index: 0,
        }))
}

/// Open the interactive in-page find bar for a tab.
pub(crate) async fn handle_open<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_NAVIGATION_FIND_BAR_OPEN,
    )?;
    let tab_id = require_u64(params, "tab_id")?;
    let query = optional_str(params, "query")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut rec = load_or_default(state, tab_id)?;
    if let Some(q) = query {
        rec.query = q.to_owned();
    }
    rec.open = true;
    if dry_run {
        return InProcessOutput::json(&json!({ "dry_run": true, "find_bar": rec }));
    }
    state
        .daily_store()
        .store()
        .put_find_bar(&rec)
        .map_err(map_store_err)?;
    let revision = state.daily_store().bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "find_bar": rec }))
}

/// Set the search query in the open find bar.
pub(crate) async fn handle_set_query<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_NAVIGATION_FIND_BAR_SET_QUERY,
    )?;
    let tab_id = require_u64(params, "tab_id")?;
    let query = require_str(params, "query")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut rec = load_or_default(state, tab_id)?;
    rec.open = true;
    rec.query = query.to_owned();
    rec.active_index = 0;
    if dry_run {
        return InProcessOutput::json(&json!({ "dry_run": true, "find_bar": rec }));
    }
    state
        .daily_store()
        .store()
        .put_find_bar(&rec)
        .map_err(map_store_err)?;
    let revision = state.daily_store().bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "find_bar": rec }))
}

/// Advance to the next match in the find bar.
pub(crate) async fn handle_next<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_NAVIGATION_FIND_BAR_NEXT,
    )?;
    let tab_id = require_u64(params, "tab_id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut rec = load_or_default(state, tab_id)?;
    if rec.match_count > 0 {
        rec.active_index = (rec.active_index + 1) % rec.match_count;
    }
    if dry_run {
        return InProcessOutput::json(&json!({ "dry_run": true, "find_bar": rec }));
    }
    state
        .daily_store()
        .store()
        .put_find_bar(&rec)
        .map_err(map_store_err)?;
    let revision = state.daily_store().bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "find_bar": rec }))
}

/// Jump to the previous match in the find bar.
pub(crate) async fn handle_prev<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_NAVIGATION_FIND_BAR_PREV,
    )?;
    let tab_id = require_u64(params, "tab_id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut rec = load_or_default(state, tab_id)?;
    if rec.match_count > 0 {
        rec.active_index = (rec.active_index + rec.match_count - 1) % rec.match_count;
    }
    if dry_run {
        return InProcessOutput::json(&json!({ "dry_run": true, "find_bar": rec }));
    }
    state
        .daily_store()
        .store()
        .put_find_bar(&rec)
        .map_err(map_store_err)?;
    let revision = state.daily_store().bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "find_bar": rec }))
}

/// Toggle case sensitivity in the find bar.
pub(crate) async fn handle_toggle_case<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_NAVIGATION_FIND_BAR_TOGGLE_CASE,
    )?;
    let tab_id = require_u64(params, "tab_id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut rec = load_or_default(state, tab_id)?;
    rec.match_case = !rec.match_case;
    if dry_run {
        return InProcessOutput::json(&json!({ "dry_run": true, "find_bar": rec }));
    }
    state
        .daily_store()
        .store()
        .put_find_bar(&rec)
        .map_err(map_store_err)?;
    let revision = state.daily_store().bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "find_bar": rec }))
}

/// Toggle whole-word matching in the find bar.
pub(crate) async fn handle_toggle_whole_word<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_NAVIGATION_FIND_BAR_TOGGLE_WHOLE_WORD,
    )?;
    let tab_id = require_u64(params, "tab_id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut rec = load_or_default(state, tab_id)?;
    rec.whole_word = !rec.whole_word;
    if dry_run {
        return InProcessOutput::json(&json!({ "dry_run": true, "find_bar": rec }));
    }
    state
        .daily_store()
        .store()
        .put_find_bar(&rec)
        .map_err(map_store_err)?;
    let revision = state.daily_store().bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "find_bar": rec }))
}

/// Read the active match index and total match count from the find bar.
pub(crate) async fn handle_match_count<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_NAVIGATION_FIND_BAR_MATCH_COUNT,
    )?;
    let tab_id = require_u64(params, "tab_id")?;
    let rec = load_or_default(state, tab_id)?;
    InProcessOutput::json(&json!({
        "tab_id": tab_id,
        "open": rec.open,
        "query": rec.query,
        "active_index": rec.active_index,
        "match_count": rec.match_count,
    }))
}

/// Close the interactive in-page find bar.
pub(crate) async fn handle_close<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_NAVIGATION_FIND_BAR_CLOSE,
    )?;
    let tab_id = require_u64(params, "tab_id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut rec = load_or_default(state, tab_id)?;
    rec.open = false;
    if dry_run {
        return InProcessOutput::json(&json!({ "dry_run": true, "find_bar": rec }));
    }
    state
        .daily_store()
        .store()
        .put_find_bar(&rec)
        .map_err(map_store_err)?;
    let revision = state.daily_store().bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "find_bar": rec }))
}

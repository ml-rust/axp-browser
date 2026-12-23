//! Handlers for `browser.navigation.address_bar.*` Wave 2b capabilities.

use axp_browser_proto::{
    BROWSER_NAVIGATION_ADDRESS_BAR_EDIT, BROWSER_NAVIGATION_ADDRESS_BAR_FOCUS,
    BROWSER_NAVIGATION_ADDRESS_BAR_KEYWORD_SEARCH, BROWSER_NAVIGATION_ADDRESS_BAR_SEARCH,
    BROWSER_NAVIGATION_ADDRESS_BAR_SELECT_RESULT, BROWSER_NAVIGATION_ADDRESS_BAR_SUGGESTIONS,
};
use axp_browser_store::SearchEngineRecord;
use axp_core::{Error as AxpError, InProcessOutput};
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::daily_wave2b::navigation::{
    map_store_err, now_ms, record_history_visit,
};
use crate::server::provider::handlers::check_cap;
use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::schemas::{
    invalid_params, optional_str, optional_u32, optional_u64, require_str,
};
use crate::server::state::BrowserServerState;

fn expand_template(template: &str, query: &str) -> String {
    let encoded = query.replace(' ', "+");
    if template.contains("{query}") {
        template.replace("{query}", &encoded)
    } else if template.contains("%s") {
        template.replace("%s", &encoded)
    } else {
        format!("{template}{encoded}")
    }
}

fn default_engine(engines: &[SearchEngineRecord]) -> Option<&SearchEngineRecord> {
    engines
        .iter()
        .find(|e| e.is_default)
        .or_else(|| engines.first())
}

/// Focus the browser address bar for URL or query entry.
pub(crate) async fn handle_focus<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_NAVIGATION_ADDRESS_BAR_FOCUS,
    )?;
    let tab_id = optional_u64(params, "tab_id")?;
    InProcessOutput::json(&json!({ "focused": true, "tab_id": tab_id }))
}

/// Edit the text currently entered in the address bar.
pub(crate) async fn handle_edit<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_NAVIGATION_ADDRESS_BAR_EDIT,
    )?;
    let text = require_str(params, "text")?;
    let tab_id = optional_u64(params, "tab_id")?;
    InProcessOutput::json(&json!({ "tab_id": tab_id, "text": text }))
}

/// Submit a search query through the address bar using the default search engine.
pub(crate) async fn handle_search<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_NAVIGATION_ADDRESS_BAR_SEARCH,
    )?;
    let query = require_str(params, "query")?;
    let tab_id = optional_u64(params, "tab_id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let engines = state
        .daily_store()
        .store()
        .list_search_engines()
        .map_err(map_store_err)?;
    let url = default_engine(&engines)
        .map(|e| expand_template(&e.url_template, query))
        .unwrap_or_else(|| format!("https://search.local/?q={}", query.replace(' ', "+")));
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true, "query": query, "url": url, "tab_id": tab_id,
        }));
    }
    if let Some(id) = tab_id
        && let Some(mut tab) = state
            .daily_store()
            .store()
            .get_tab_meta(id)
            .map_err(map_store_err)?
    {
        tab.url = url.clone();
        tab.updated_at_ms = now_ms();
        state
            .daily_store()
            .store()
            .put_tab_meta(&tab)
            .map_err(map_store_err)?;
    }
    let _ = record_history_visit(state, &url, query)?;
    let revision = state.daily_store().bump_revision();
    InProcessOutput::json(&json!({
        "revision": revision, "query": query, "url": url, "tab_id": tab_id,
    }))
}

/// Return autocomplete suggestions from bookmarks, history, and search engines.
pub(crate) async fn handle_suggestions<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_NAVIGATION_ADDRESS_BAR_SUGGESTIONS,
    )?;
    let query = require_str(params, "query")?.to_lowercase();
    let limit = optional_u32(params, "limit")?.unwrap_or(10) as usize;
    let store = state.daily_store().store();
    let mut suggestions = Vec::new();
    for bm in store.list_bookmarks().map_err(map_store_err)? {
        if bm.url.to_lowercase().contains(&query) || bm.title.to_lowercase().contains(&query) {
            suggestions.push(json!({ "source": "bookmark", "title": bm.title, "url": bm.url }));
        }
    }
    for h in store.list_history(Some(50)).map_err(map_store_err)? {
        if h.url.to_lowercase().contains(&query) || h.title.to_lowercase().contains(&query) {
            suggestions.push(json!({ "source": "history", "title": h.title, "url": h.url }));
        }
    }
    suggestions.truncate(limit);
    InProcessOutput::json(&json!({
        "query": query, "count": suggestions.len(), "suggestions": suggestions,
    }))
}

/// Select an address bar suggestion to navigate or search.
pub(crate) async fn handle_select_result<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_NAVIGATION_ADDRESS_BAR_SELECT_RESULT,
    )?;
    let url = require_str(params, "url")?;
    let title = optional_str(params, "title")?.unwrap_or("");
    let tab_id = optional_u64(params, "tab_id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true, "url": url, "tab_id": tab_id,
        }));
    }
    if let Some(id) = tab_id
        && let Some(mut tab) = state
            .daily_store()
            .store()
            .get_tab_meta(id)
            .map_err(map_store_err)?
    {
        tab.url = url.to_owned();
        if !title.is_empty() {
            tab.title = title.to_owned();
        }
        tab.updated_at_ms = now_ms();
        state
            .daily_store()
            .store()
            .put_tab_meta(&tab)
            .map_err(map_store_err)?;
    }
    let _ = record_history_visit(state, url, title)?;
    let revision = state.daily_store().bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "url": url, "tab_id": tab_id }))
}

/// Execute a keyword-scoped search using a configured search engine.
pub(crate) async fn handle_keyword_search<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_NAVIGATION_ADDRESS_BAR_KEYWORD_SEARCH,
    )?;
    let keyword = require_str(params, "keyword")?;
    let query = require_str(params, "query")?;
    let tab_id = optional_u64(params, "tab_id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let engines = state
        .daily_store()
        .store()
        .list_search_engines()
        .map_err(map_store_err)?;
    let engine = engines
        .iter()
        .find(|e| e.keyword == keyword)
        .ok_or_else(|| invalid_params(format!("unknown search engine keyword `{keyword}`")))?;
    let url = expand_template(&engine.url_template, query);
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true, "keyword": keyword, "engine_id": engine.id, "url": url,
        }));
    }
    if let Some(id) = tab_id
        && let Some(mut tab) = state
            .daily_store()
            .store()
            .get_tab_meta(id)
            .map_err(map_store_err)?
    {
        tab.url = url.clone();
        tab.updated_at_ms = now_ms();
        state
            .daily_store()
            .store()
            .put_tab_meta(&tab)
            .map_err(map_store_err)?;
    }
    let _ = record_history_visit(state, &url, query)?;
    let revision = state.daily_store().bump_revision();
    InProcessOutput::json(&json!({
        "revision": revision, "keyword": keyword, "engine_id": engine.id, "url": url,
    }))
}

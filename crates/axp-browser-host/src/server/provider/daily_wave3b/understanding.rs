//! Wave 3b `browser.understanding.*` capability handlers (10 operations).

use axp_browser_proto::{
    BROWSER_UNDERSTANDING_ACCESSIBILITY_TREE, BROWSER_UNDERSTANDING_COMPARE_PAGES,
    BROWSER_UNDERSTANDING_EXTRACT_DOM, BROWSER_UNDERSTANDING_EXTRACT_LINKS,
    BROWSER_UNDERSTANDING_EXTRACT_TABLES, BROWSER_UNDERSTANDING_INSPECT_ELEMENT,
    BROWSER_UNDERSTANDING_OBSERVE, BROWSER_UNDERSTANDING_QUERY, BROWSER_UNDERSTANDING_READ_TEXT,
    BROWSER_UNDERSTANDING_SEARCH_PAGE,
};
use axp_core::Error as AxpError;
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::handlers::check_cap;
use crate::server::provider::schemas::{invalid_params, optional_str};
use crate::server::state::BrowserServerState;

fn require_tab_id(params: &Value) -> Result<u64, AxpError> {
    params
        .get("tab_id")
        .and_then(Value::as_u64)
        .ok_or_else(|| invalid_params("missing or invalid integer 'tab_id'"))
}

fn store_err(err: impl std::fmt::Display) -> AxpError {
    AxpError::ExecutionFailed {
        reason: err.to_string(),
    }
}

async fn tab_snapshot<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab_id: u64,
) -> (bool, String, String) {
    let live = state.get_tab(tab_id).await.ok();
    let live_ok = live.is_some();
    let (url, title) = match live {
        Some(tab) => {
            let title = state
                .daily_store()
                .store()
                .get_tab_meta(tab_id)
                .ok()
                .flatten()
                .map(|m| m.title)
                .unwrap_or_default();
            (tab.url, title)
        }
        None => (String::new(), String::new()),
    };
    (live_ok, url, title)
}

/// Dispatch a `browser.understanding.*` capability name if matched.
pub(super) async fn dispatch_understanding<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    Some(match name {
        BROWSER_UNDERSTANDING_OBSERVE => handle_observe(state, params).await,
        BROWSER_UNDERSTANDING_QUERY => handle_query(state, params).await,
        BROWSER_UNDERSTANDING_READ_TEXT => handle_read_text(state, params).await,
        BROWSER_UNDERSTANDING_EXTRACT_DOM => handle_extract_dom(state, params).await,
        BROWSER_UNDERSTANDING_EXTRACT_LINKS => handle_extract_links(state, params).await,
        BROWSER_UNDERSTANDING_EXTRACT_TABLES => handle_extract_tables(state, params).await,
        BROWSER_UNDERSTANDING_SEARCH_PAGE => handle_search_page(state, params).await,
        BROWSER_UNDERSTANDING_INSPECT_ELEMENT => handle_inspect_element(state, params).await,
        BROWSER_UNDERSTANDING_COMPARE_PAGES => handle_compare_pages(state, params).await,
        BROWSER_UNDERSTANDING_ACCESSIBILITY_TREE => handle_accessibility_tree(state, params).await,
        _ => return None,
    })
}

pub(super) async fn handle_observe<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_UNDERSTANDING_OBSERVE,
    )?;
    let tab_id = require_tab_id(params)?;
    let (live, url, title) = tab_snapshot(state, tab_id).await;
    let interaction = state
        .daily_store()
        .store()
        .get_interaction_state(tab_id)
        .map_err(store_err)?;
    Ok(json!({
        "tab_id": tab_id,
        "live": live,
        "url": url,
        "title": title,
        "focused_target": interaction.as_ref().and_then(|r| r.focused_target.clone()),
        "selection_text": interaction.as_ref().map(|r| r.selection_text.clone()).unwrap_or_default(),
        "context_menu_open": interaction.as_ref().is_some_and(|r| r.context_menu_open),
    }))
}

pub(super) async fn handle_query<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_UNDERSTANDING_QUERY,
    )?;
    let tab_id = require_tab_id(params)?;
    let selector = optional_str(params, "selector")?.unwrap_or("*");
    let (live, _, _) = tab_snapshot(state, tab_id).await;
    Ok(json!({
        "tab_id": tab_id,
        "live": live,
        "selector": selector,
        "matches": [],
        "count": 0,
    }))
}

pub(super) async fn handle_read_text<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_UNDERSTANDING_READ_TEXT,
    )?;
    let tab_id = require_tab_id(params)?;
    let (live, url, title) = tab_snapshot(state, tab_id).await;
    Ok(json!({
        "tab_id": tab_id,
        "live": live,
        "url": url,
        "text": title,
    }))
}

pub(super) async fn handle_extract_dom<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_UNDERSTANDING_EXTRACT_DOM,
    )?;
    let tab_id = require_tab_id(params)?;
    let (live, url, title) = tab_snapshot(state, tab_id).await;
    Ok(json!({
        "tab_id": tab_id,
        "live": live,
        "url": url,
        "dom": { "tag": "document", "title": title, "children": [] },
    }))
}

pub(super) async fn handle_extract_links<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_UNDERSTANDING_EXTRACT_LINKS,
    )?;
    let tab_id = require_tab_id(params)?;
    let (live, _, _) = tab_snapshot(state, tab_id).await;
    Ok(json!({
        "tab_id": tab_id,
        "live": live,
        "links": [],
        "count": 0,
    }))
}

pub(super) async fn handle_extract_tables<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_UNDERSTANDING_EXTRACT_TABLES,
    )?;
    let tab_id = require_tab_id(params)?;
    let (live, _, _) = tab_snapshot(state, tab_id).await;
    Ok(json!({
        "tab_id": tab_id,
        "live": live,
        "tables": [],
        "count": 0,
    }))
}

pub(super) async fn handle_search_page<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_UNDERSTANDING_SEARCH_PAGE,
    )?;
    let tab_id = require_tab_id(params)?;
    let query = optional_str(params, "query")?.unwrap_or("");
    let (live, _, title) = tab_snapshot(state, tab_id).await;
    let found = !query.is_empty() && title.to_lowercase().contains(&query.to_lowercase());
    let matches = if found { vec![title] } else { Vec::new() };
    let count = matches.len();
    Ok(json!({
        "tab_id": tab_id,
        "live": live,
        "query": query,
        "matches": matches,
        "count": count,
    }))
}

pub(super) async fn handle_inspect_element<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_UNDERSTANDING_INSPECT_ELEMENT,
    )?;
    let tab_id = require_tab_id(params)?;
    let target = optional_str(params, "target")?.unwrap_or("");
    let (live, _, _) = tab_snapshot(state, tab_id).await;
    let interaction = state
        .daily_store()
        .store()
        .get_interaction_state(tab_id)
        .map_err(store_err)?;
    let focused = interaction
        .as_ref()
        .and_then(|r| r.focused_target.as_deref())
        .is_some_and(|f| !target.is_empty() && f == target);
    Ok(json!({
        "tab_id": tab_id,
        "live": live,
        "target": target,
        "focused": focused,
        "attributes": {},
    }))
}

pub(super) async fn handle_compare_pages<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_UNDERSTANDING_COMPARE_PAGES,
    )?;
    let tab_id = require_tab_id(params)?;
    let other_tab_id = params
        .get("other_tab_id")
        .and_then(Value::as_u64)
        .unwrap_or(tab_id);
    let (_, url_a, title_a) = tab_snapshot(state, tab_id).await;
    let (_, url_b, title_b) = tab_snapshot(state, other_tab_id).await;
    Ok(json!({
        "tab_id": tab_id,
        "other_tab_id": other_tab_id,
        "same_url": url_a == url_b,
        "same_title": title_a == title_b,
        "url_a": url_a,
        "url_b": url_b,
    }))
}

pub(super) async fn handle_accessibility_tree<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_UNDERSTANDING_ACCESSIBILITY_TREE,
    )?;
    let tab_id = require_tab_id(params)?;
    let (live, url, title) = tab_snapshot(state, tab_id).await;
    Ok(json!({
        "tab_id": tab_id,
        "live": live,
        "url": url,
        "root": { "role": "RootWebArea", "name": title, "children": [] },
    }))
}

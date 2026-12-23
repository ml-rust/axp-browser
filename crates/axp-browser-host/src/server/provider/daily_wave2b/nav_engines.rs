//! Handlers for search-engine and site/TLS inspection Wave 2b capabilities.

use axp_browser_proto::{
    BROWSER_NAVIGATION_SEARCH_ENGINE_ADD, BROWSER_NAVIGATION_SEARCH_ENGINE_EDIT,
    BROWSER_NAVIGATION_SEARCH_ENGINE_LIST, BROWSER_NAVIGATION_SEARCH_ENGINE_REMOVE,
    BROWSER_NAVIGATION_SEARCH_ENGINE_SET_DEFAULT, BROWSER_NAVIGATION_SITE_INFO_INSPECT,
    BROWSER_NAVIGATION_TLS_CERT_INSPECT,
};
use axp_browser_store::SearchEngineRecord;
use axp_core::{Error as AxpError, InProcessOutput};
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::daily_wave2b::navigation::{get_tab_meta_or_err, map_store_err};
use crate::server::provider::handlers::check_cap;
use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::schemas::{invalid_params, optional_str, require_str, require_u64};
use crate::server::state::BrowserServerState;

fn next_engine_id(engines: &[SearchEngineRecord]) -> String {
    let mut max_n = 0u64;
    for e in engines {
        if let Some(n) = e.id.strip_prefix("se-").and_then(|s| s.parse::<u64>().ok()) {
            max_n = max_n.max(n);
        }
    }
    format!("se-{}", max_n + 1)
}

fn clear_other_defaults<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    keep_id: &str,
) -> Result<(), AxpError> {
    for mut engine in state
        .daily_store()
        .store()
        .list_search_engines()
        .map_err(map_store_err)?
    {
        if engine.id != keep_id && engine.is_default {
            engine.is_default = false;
            state
                .daily_store()
                .store()
                .put_search_engine(&engine)
                .map_err(map_store_err)?;
        }
    }
    Ok(())
}

/// List configured search engines and their keywords.
pub(crate) async fn handle_engine_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    _params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_NAVIGATION_SEARCH_ENGINE_LIST,
    )?;
    let engines = state
        .daily_store()
        .store()
        .list_search_engines()
        .map_err(map_store_err)?;
    InProcessOutput::json(&json!({
        "revision": state.daily_store().revision(),
        "count": engines.len(),
        "engines": engines,
    }))
}

/// Add a custom search engine entry.
pub(crate) async fn handle_engine_add<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_NAVIGATION_SEARCH_ENGINE_ADD,
    )?;
    let name = require_str(params, "name")?;
    let keyword = require_str(params, "keyword")?;
    let url_template = require_str(params, "url_template")?;
    let is_default = optional_bool(params, "is_default")?.unwrap_or(false);
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let existing = state
        .daily_store()
        .store()
        .list_search_engines()
        .map_err(map_store_err)?;
    let engine = SearchEngineRecord {
        id: next_engine_id(&existing),
        name: name.to_owned(),
        keyword: keyword.to_owned(),
        url_template: url_template.to_owned(),
        is_default,
    };
    if dry_run {
        return InProcessOutput::json(&json!({ "dry_run": true, "engine": engine }));
    }
    if is_default {
        clear_other_defaults(state, &engine.id)?;
    }
    state
        .daily_store()
        .store()
        .put_search_engine(&engine)
        .map_err(map_store_err)?;
    let revision = state.daily_store().bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "engine": engine }))
}

/// Edit an existing search engine configuration.
pub(crate) async fn handle_engine_edit<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_NAVIGATION_SEARCH_ENGINE_EDIT,
    )?;
    let id = require_str(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut engine = state
        .daily_store()
        .store()
        .get_search_engine(id)
        .map_err(map_store_err)?
        .ok_or_else(|| invalid_params(format!("unknown search engine id `{id}`")))?;
    if let Some(name) = optional_str(params, "name")? {
        engine.name = name.to_owned();
    }
    if let Some(keyword) = optional_str(params, "keyword")? {
        engine.keyword = keyword.to_owned();
    }
    if let Some(tpl) = optional_str(params, "url_template")? {
        engine.url_template = tpl.to_owned();
    }
    if dry_run {
        return InProcessOutput::json(&json!({ "dry_run": true, "engine": engine }));
    }
    state
        .daily_store()
        .store()
        .put_search_engine(&engine)
        .map_err(map_store_err)?;
    let revision = state.daily_store().bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "engine": engine }))
}

/// Remove a custom search engine entry.
pub(crate) async fn handle_engine_remove<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_NAVIGATION_SEARCH_ENGINE_REMOVE,
    )?;
    let id = require_str(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    if dry_run {
        let exists = state
            .daily_store()
            .store()
            .get_search_engine(id)
            .map_err(map_store_err)?
            .is_some();
        return InProcessOutput::json(&json!({ "dry_run": true, "id": id, "exists": exists }));
    }
    let removed = state
        .daily_store()
        .store()
        .delete_search_engine(id)
        .map_err(map_store_err)?
        .ok_or_else(|| invalid_params(format!("unknown search engine id `{id}`")))?;
    let revision = state.daily_store().bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "removed": removed }))
}

/// Set the default search engine.
pub(crate) async fn handle_engine_set_default<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_NAVIGATION_SEARCH_ENGINE_SET_DEFAULT,
    )?;
    let id = require_str(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let mut engine = state
        .daily_store()
        .store()
        .get_search_engine(id)
        .map_err(map_store_err)?
        .ok_or_else(|| invalid_params(format!("unknown search engine id `{id}`")))?;
    engine.is_default = true;
    if dry_run {
        return InProcessOutput::json(&json!({ "dry_run": true, "engine": engine }));
    }
    clear_other_defaults(state, id)?;
    state
        .daily_store()
        .store()
        .put_search_engine(&engine)
        .map_err(map_store_err)?;
    let revision = state.daily_store().bump_revision();
    InProcessOutput::json(&json!({ "revision": revision, "engine": engine }))
}

fn url_scheme_and_host(url: &str) -> (&str, &str) {
    let (scheme, rest) = url.split_once("://").unwrap_or(("unknown", url));
    let host = rest.split('/').next().unwrap_or(rest);
    (scheme, host)
}

/// Inspect the URL bar site-info popover for a tab.
pub(crate) async fn handle_site_info_inspect<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_NAVIGATION_SITE_INFO_INSPECT,
    )?;
    let tab_id = require_u64(params, "tab_id")?;
    let tab = get_tab_meta_or_err(state, tab_id)?;
    let (scheme, host) = url_scheme_and_host(&tab.url);
    let secure = scheme.eq_ignore_ascii_case("https");
    InProcessOutput::json(&json!({
        "tab_id": tab_id,
        "url": tab.url,
        "scheme": scheme,
        "host": host,
        "secure": secure,
    }))
}

/// Inspect the TLS certificate details for the tab's current origin.
pub(crate) async fn handle_tls_cert_inspect<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_NAVIGATION_TLS_CERT_INSPECT,
    )?;
    let tab_id = require_u64(params, "tab_id")?;
    let tab = get_tab_meta_or_err(state, tab_id)?;
    let (scheme, host) = url_scheme_and_host(&tab.url);
    let is_https = scheme.eq_ignore_ascii_case("https");
    InProcessOutput::json(&json!({
        "tab_id": tab_id,
        "url": tab.url,
        "host": host,
        "tls": is_https,
        "state": if is_https { "secure" } else { "insecure" },
    }))
}

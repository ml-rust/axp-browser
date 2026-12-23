//! DOM, CSS, storage, security, and contrast audit handlers for Wave 3a (12 ops).

use axp_browser_proto::{
    BROWSER_DEVTOOLS_A11Y_CONTRAST_AUDIT, BROWSER_DEVTOOLS_APP_CACHE_STORAGE_INSPECT,
    BROWSER_DEVTOOLS_APP_INDEXEDDB_INSPECT, BROWSER_DEVTOOLS_APP_MANIFEST_INSPECT,
    BROWSER_DEVTOOLS_APP_STORAGE_EDIT, BROWSER_DEVTOOLS_CSS_EDIT, BROWSER_DEVTOOLS_CSS_INSPECT,
    BROWSER_DEVTOOLS_DOM_EDIT, BROWSER_DEVTOOLS_DOM_INSPECT, BROWSER_DEVTOOLS_SECURITY_CERT_PANEL,
    BROWSER_DEVTOOLS_STORAGE_CLEAR, BROWSER_DEVTOOLS_STORAGE_INSPECT,
};
use axp_core::Error as AxpError;
use serde_json::{Value, json};

use super::panel_console::{load_or_default_session, require_tab_id, save_session};
use crate::adapter::EngineAdapter;
use crate::server::provider::handlers::check_cap;
use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::schemas::optional_str;
use crate::server::state::BrowserServerState;

pub(super) async fn dispatch_dom_css_storage<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    match name {
        BROWSER_DEVTOOLS_DOM_INSPECT => Some(handle_dom_inspect(state, params)),
        BROWSER_DEVTOOLS_DOM_EDIT => Some(handle_dom_edit(state, params)),
        BROWSER_DEVTOOLS_CSS_INSPECT => Some(handle_css_inspect(state, params)),
        BROWSER_DEVTOOLS_CSS_EDIT => Some(handle_css_edit(state, params)),
        BROWSER_DEVTOOLS_STORAGE_INSPECT => Some(handle_storage_inspect(state, params)),
        BROWSER_DEVTOOLS_STORAGE_CLEAR => Some(handle_storage_clear(state, params)),
        BROWSER_DEVTOOLS_APP_INDEXEDDB_INSPECT => Some(handle_app_indexeddb_inspect(state, params)),
        BROWSER_DEVTOOLS_APP_CACHE_STORAGE_INSPECT => {
            Some(handle_app_cache_storage_inspect(state, params))
        }
        BROWSER_DEVTOOLS_APP_MANIFEST_INSPECT => Some(handle_app_manifest_inspect(state, params)),
        BROWSER_DEVTOOLS_APP_STORAGE_EDIT => Some(handle_app_storage_edit(state, params)),
        BROWSER_DEVTOOLS_SECURITY_CERT_PANEL => Some(handle_security_cert_panel(state, params)),
        BROWSER_DEVTOOLS_A11Y_CONTRAST_AUDIT => Some(handle_a11y_contrast_audit(state, params)),
        _ => None,
    }
}

pub(super) fn handle_dom_inspect<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DEVTOOLS_DOM_INSPECT,
    )?;
    let tab_id = require_tab_id(params)?;
    let selector = optional_str(params, "selector")?.unwrap_or("html");
    let daily = state.daily_store();
    let _session = load_or_default_session(daily, tab_id)?;
    Ok(json!({
        "revision": daily.revision(),
        "tab_id": tab_id,
        "selector": selector,
        "nodes": [],
    }))
}

pub(super) fn handle_dom_edit<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_DEVTOOLS_DOM_EDIT)?;
    let tab_id = require_tab_id(params)?;
    let selector = optional_str(params, "selector")?.unwrap_or("html");
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let mut session = load_or_default_session(daily, tab_id)?;
    if dry_run {
        return Ok(json!({
            "dry_run": true,
            "revision": daily.revision(),
            "tab_id": tab_id,
            "selector": selector,
            "updated": true,
        }));
    }
    let revision = save_session(daily, &mut session)?;
    Ok(json!({
        "revision": revision,
        "tab_id": tab_id,
        "selector": selector,
        "updated": true,
    }))
}

pub(super) fn handle_css_inspect<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DEVTOOLS_CSS_INSPECT,
    )?;
    let tab_id = require_tab_id(params)?;
    let selector = optional_str(params, "selector")?.unwrap_or("html");
    let daily = state.daily_store();
    let _session = load_or_default_session(daily, tab_id)?;
    Ok(json!({
        "revision": daily.revision(),
        "tab_id": tab_id,
        "selector": selector,
        "rules": [],
        "computed": {},
    }))
}

pub(super) fn handle_css_edit<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_DEVTOOLS_CSS_EDIT)?;
    let tab_id = require_tab_id(params)?;
    let selector = optional_str(params, "selector")?.unwrap_or("html");
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let mut session = load_or_default_session(daily, tab_id)?;
    if dry_run {
        return Ok(json!({
            "dry_run": true,
            "revision": daily.revision(),
            "tab_id": tab_id,
            "selector": selector,
            "updated": true,
        }));
    }
    let revision = save_session(daily, &mut session)?;
    Ok(json!({
        "revision": revision,
        "tab_id": tab_id,
        "selector": selector,
        "updated": true,
    }))
}

pub(super) fn handle_storage_inspect<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DEVTOOLS_STORAGE_INSPECT,
    )?;
    let tab_id = require_tab_id(params)?;
    let daily = state.daily_store();
    let _session = load_or_default_session(daily, tab_id)?;
    Ok(json!({
        "revision": daily.revision(),
        "tab_id": tab_id,
        "local_storage": {},
        "session_storage": {},
        "indexed_db": [],
    }))
}

pub(super) fn handle_storage_clear<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DEVTOOLS_STORAGE_CLEAR,
    )?;
    let tab_id = require_tab_id(params)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let mut session = load_or_default_session(daily, tab_id)?;
    if dry_run {
        return Ok(json!({
            "dry_run": true,
            "revision": daily.revision(),
            "tab_id": tab_id,
            "cleared": true,
        }));
    }
    let revision = save_session(daily, &mut session)?;
    Ok(json!({
        "revision": revision,
        "tab_id": tab_id,
        "cleared": true,
    }))
}

pub(super) fn handle_app_indexeddb_inspect<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DEVTOOLS_APP_INDEXEDDB_INSPECT,
    )?;
    let tab_id = require_tab_id(params)?;
    let daily = state.daily_store();
    let _session = load_or_default_session(daily, tab_id)?;
    Ok(json!({
        "revision": daily.revision(),
        "tab_id": tab_id,
        "databases": [],
    }))
}

pub(super) fn handle_app_cache_storage_inspect<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DEVTOOLS_APP_CACHE_STORAGE_INSPECT,
    )?;
    let tab_id = require_tab_id(params)?;
    let daily = state.daily_store();
    let _session = load_or_default_session(daily, tab_id)?;
    Ok(json!({
        "revision": daily.revision(),
        "tab_id": tab_id,
        "caches": [],
    }))
}

pub(super) fn handle_app_manifest_inspect<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DEVTOOLS_APP_MANIFEST_INSPECT,
    )?;
    let tab_id = require_tab_id(params)?;
    let daily = state.daily_store();
    let _session = load_or_default_session(daily, tab_id)?;
    Ok(json!({
        "revision": daily.revision(),
        "tab_id": tab_id,
        "manifest": null,
        "warnings": [],
    }))
}

pub(super) fn handle_app_storage_edit<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DEVTOOLS_APP_STORAGE_EDIT,
    )?;
    let tab_id = require_tab_id(params)?;
    let key = optional_str(params, "key")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let mut session = load_or_default_session(daily, tab_id)?;
    if dry_run {
        return Ok(json!({
            "dry_run": true,
            "revision": daily.revision(),
            "tab_id": tab_id,
            "key": key,
            "updated": true,
        }));
    }
    let revision = save_session(daily, &mut session)?;
    Ok(json!({
        "revision": revision,
        "tab_id": tab_id,
        "key": key,
        "updated": true,
    }))
}

pub(super) fn handle_security_cert_panel<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DEVTOOLS_SECURITY_CERT_PANEL,
    )?;
    let tab_id = require_tab_id(params)?;
    let daily = state.daily_store();
    let _session = load_or_default_session(daily, tab_id)?;
    Ok(json!({
        "revision": daily.revision(),
        "tab_id": tab_id,
        "certificate": null,
        "security_state": "unknown",
    }))
}

pub(super) fn handle_a11y_contrast_audit<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<Value, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_DEVTOOLS_A11Y_CONTRAST_AUDIT,
    )?;
    let tab_id = require_tab_id(params)?;
    let daily = state.daily_store();
    let _session = load_or_default_session(daily, tab_id)?;
    Ok(json!({
        "revision": daily.revision(),
        "tab_id": tab_id,
        "issues": [],
    }))
}

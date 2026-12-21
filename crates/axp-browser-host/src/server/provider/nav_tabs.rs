//! Handlers for `browser.navigate` (re-navigate existing tab) and `browser.tabs` (list tabs).

use axp_browser_proto::{BROWSER_NAVIGATE, BROWSER_TABS};
use axp_core::{Error as AxpError, InProcessOutput};
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::observe_cache::invalidate_tab_cache;
use crate::server::provider::schemas::{invalid_params, map_host_err, require_str, require_u64};
use crate::server::state::BrowserServerState;

fn validate_navigation_url_scheme(url_str: &str, display_url: &str) -> Result<(), AxpError> {
    let parsed = url::Url::parse(url_str)
        .map_err(|err| invalid_params(format!("invalid navigation URL `{display_url}`: {err}")))?;
    if !matches!(parsed.scheme(), "http" | "https" | "about") {
        return Err(invalid_params(format!(
            "unsupported navigation scheme `{}`; expected http, https, or about",
            parsed.scheme()
        )));
    }
    Ok(())
}

/// Navigate an existing tab's root frame to a new validated URL (`browser.navigate`).
pub(crate) async fn handle_navigate<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    let tab_id = require_u64(params, "tab_id")?;
    let raw_url = require_str(params, "url")?;
    let tab = state.get_tab(tab_id).await.map_err(map_host_err)?;
    state
        .subsystems()
        .check_agent_capability(state.session_id(), &tab.profile_id, BROWSER_NAVIGATE)
        .map_err(map_host_err)?;

    validate_navigation_url_scheme(raw_url, raw_url)?;
    let plan = state
        .subsystems()
        .prepare_navigation(raw_url, Some(&tab.profile_id))
        .map_err(map_host_err)?;
    validate_navigation_url_scheme(&plan.sanitized_url, raw_url)?;
    let nav = state
        .adapter()
        .navigate_in_profile(
            tab_id,
            tab.root_frame_id,
            &tab.profile_id,
            &plan.sanitized_url,
        )
        .await
        .map_err(map_host_err)?;

    state
        .bind_tab_site_isolation(
            tab_id,
            &tab.profile_id,
            nav.frame_id,
            nav.origin_id,
            nav.document_epoch,
            &nav.url,
        )
        .map_err(map_host_err)?;
    invalidate_tab_cache(state, tab_id);

    let viewport_rev = state
        .update_tab_navigation(
            tab_id,
            nav.frame_id,
            nav.origin_id,
            nav.document_epoch,
            &nav.url,
        )
        .await;

    InProcessOutput::json(&json!({
        "tab_id": tab_id,
        "frame_id": nav.frame_id,
        "origin_id": nav.origin_id,
        "document_epoch": nav.document_epoch,
        "url": nav.url,
        "profile_id": tab.profile_id,
        "viewport_rev": viewport_rev,
    }))
}

/// List open browser tabs (`browser.tabs` with `action: "list"`).
pub(super) async fn handle_tabs<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    let action = require_str(params, "action")?;
    if action != "list" {
        return Err(invalid_params(format!(
            "unsupported tabs action `{action}`; expected list"
        )));
    }
    state
        .subsystems()
        .check_agent_capability(state.session_id(), state.default_profile_id(), BROWSER_TABS)
        .map_err(map_host_err)?;

    let snapshots = state.list_snapshots();
    let tabs: Vec<Value> = snapshots
        .iter()
        .map(|s| {
            json!({
                "tab_id": s.tab_id,
                "profile_id": s.profile_id,
                "root_frame_id": s.root_frame_id,
                "origin_id": s.origin_id,
                "document_epoch": s.document_epoch,
                "url": s.url,
                "mutation_seq": s.mutation_seq,
                "cursor": s.cursor,
                "control_generation": s.control_generation,
            })
        })
        .collect();
    let total_count = tabs.len();
    InProcessOutput::json(&json!({
        "tabs": tabs,
        "total_count": total_count,
    }))
}

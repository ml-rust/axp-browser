//! Handlers for `browser.navigate` (URL + session history) and `browser.tabs` (`list`, `switch`, `new`).

use std::sync::{Arc, Mutex as StdMutex};

use axp_browser_proto::{BROWSER_NAVIGATE, BROWSER_TABS, DiscardBlockers, TabLifecycleState};
use axp_core::{Error as AxpError, InProcessOutput};
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::control::{ControlArbiter, TabInFlightTracker};
use crate::error::HostError;
use crate::profile_registry::validate_profile_id_or_ephemeral;
use crate::server::provider::mutation_safety::{check_expected_revision, optional_bool};
use crate::server::provider::observe_cache::invalidate_tab_cache;
use crate::server::provider::schemas::{
    invalid_params, map_host_err, optional_str, require_str, require_u64,
};
use crate::server::state::{BrowserServerState, TabRecord};
use crate::server::tab_history::HistoryState;

enum NavTarget {
    Push(String),
    Step(usize, String),
    Reload(String),
}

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

fn prepare_and_validate_url<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab: &TabRecord,
    url: &str,
) -> Result<String, AxpError> {
    validate_navigation_url_scheme(url, url)?;
    let plan = state
        .subsystems()
        .prepare_navigation(url, Some(&tab.profile_id))
        .map_err(map_host_err)?;
    validate_navigation_url_scheme(&plan.sanitized_url, url)?;
    Ok(plan.sanitized_url)
}

fn resolve_nav_target<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab: &TabRecord,
    raw_url: Option<&str>,
    history_action: Option<&str>,
) -> Result<NavTarget, AxpError> {
    match (raw_url, history_action) {
        (Some(_), Some(_)) => Err(invalid_params(
            "provide either `url` or `history`, not both",
        )),
        (None, None) => Err(invalid_params("provide either `url` or `history`")),
        (Some(url), None) => {
            let sanitized = prepare_and_validate_url(state, tab, url)?;
            Ok(NavTarget::Push(sanitized))
        }
        (None, Some("back")) => {
            let entry = state
                .tab_history
                .lock()
                .ok()
                .and_then(|h| h.peek_back(tab.tab_id));
            let Some((idx, url)) = entry else {
                return Err(invalid_params(format!(
                    "no back history entry for tab {}",
                    tab.tab_id
                )));
            };
            let sanitized = prepare_and_validate_url(state, tab, &url)?;
            Ok(NavTarget::Step(idx, sanitized))
        }
        (None, Some("forward")) => {
            let entry = state
                .tab_history
                .lock()
                .ok()
                .and_then(|h| h.peek_forward(tab.tab_id));
            let Some((idx, url)) = entry else {
                return Err(invalid_params(format!(
                    "no forward history entry for tab {}",
                    tab.tab_id
                )));
            };
            let sanitized = prepare_and_validate_url(state, tab, &url)?;
            Ok(NavTarget::Step(idx, sanitized))
        }
        (None, Some("reload")) => {
            let url = state
                .tab_history
                .lock()
                .ok()
                .and_then(|h| h.current(tab.tab_id))
                .unwrap_or_else(|| tab.url.clone());
            let sanitized = prepare_and_validate_url(state, tab, &url)?;
            Ok(NavTarget::Reload(sanitized))
        }
        (None, Some(other)) => Err(invalid_params(format!(
            "unsupported history action `{other}`; expected back, forward, or reload"
        ))),
    }
}

fn commit_nav_history<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    tab_id: u64,
    target: &NavTarget,
    final_url: &str,
) -> HistoryState {
    let Ok(mut history) = state.tab_history.lock() else {
        return HistoryState::default();
    };
    match target {
        NavTarget::Push(_) => history.push(tab_id, final_url.to_owned()),
        NavTarget::Step(idx, _) => history.commit_index(tab_id, *idx),
        NavTarget::Reload(_) => history.state(tab_id),
    }
}

/// Navigate an existing tab's root frame to a new URL or step its session history (`browser.navigate`).
pub(crate) async fn handle_navigate<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    let tab_id = require_u64(params, "tab_id")?;
    let raw_url = optional_str(params, "url")?;
    let history_action = optional_str(params, "history")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let tab = state.get_tab(tab_id).await.map_err(map_host_err)?;
    state
        .subsystems()
        .check_agent_capability(state.session_id(), &tab.profile_id, BROWSER_NAVIGATE)
        .map_err(map_host_err)?;
    check_expected_revision(params, tab.mutation_seq)?;

    let nav_target = resolve_nav_target(state, &tab, raw_url, history_action)?;
    let target_url = match &nav_target {
        NavTarget::Push(url) | NavTarget::Step(_, url) | NavTarget::Reload(url) => url.as_str(),
    };
    if dry_run {
        return InProcessOutput::json(&json!({
            "tab_id": tab_id,
            "dry_run": true,
            "would_navigate": true,
            "url": target_url,
            "profile_id": tab.profile_id,
            "mutation_seq": tab.mutation_seq,
        }));
    }
    let nav = state
        .adapter()
        .navigate_in_profile(tab_id, tab.root_frame_id, &tab.profile_id, target_url)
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

    let history_state = commit_nav_history(state, tab_id, &nav_target, &nav.url);
    let viewport_rev = state
        .update_tab_navigation(
            tab_id,
            nav.frame_id,
            nav.origin_id,
            nav.document_epoch,
            &nav.url,
        )
        .await;
    let undo_token = state
        .record_undo(tab_id, "navigate", Some(tab.url.clone()))
        .map_err(map_host_err)?;

    InProcessOutput::json(&json!({
        "tab_id": tab_id,
        "frame_id": nav.frame_id,
        "origin_id": nav.origin_id,
        "document_epoch": nav.document_epoch,
        "url": nav.url,
        "profile_id": tab.profile_id,
        "viewport_rev": viewport_rev,
        "history_index": history_state.index,
        "history_len": history_state.len,
        "can_go_back": history_state.can_go_back,
        "can_go_forward": history_state.can_go_forward,
        "undo_token": undo_token,
    }))
}

fn tab_record_json(tab: &TabRecord) -> Value {
    json!({
        "tab_id": tab.tab_id,
        "profile_id": tab.profile_id,
        "root_frame_id": tab.root_frame_id,
        "origin_id": tab.origin_id,
        "document_epoch": tab.document_epoch,
        "url": tab.url,
        "mutation_seq": tab.mutation_seq,
        "cursor": tab.cursor,
        "control_generation": tab.arbiter.control_generation(),
    })
}

async fn handle_tabs_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
) -> Result<InProcessOutput, AxpError> {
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
    let active_tab_id = state
        .tab_history
        .lock()
        .ok()
        .and_then(|h| h.active_tab_id());
    InProcessOutput::json(&json!({
        "tabs": tabs,
        "total_count": total_count,
        "active_tab_id": active_tab_id,
    }))
}

async fn handle_tabs_switch<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    let tab_id = require_u64(params, "tab_id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let tab = state.get_tab(tab_id).await.map_err(map_host_err)?;
    state
        .subsystems()
        .check_agent_capability(state.session_id(), &tab.profile_id, BROWSER_TABS)
        .map_err(map_host_err)?;
    check_expected_revision(params, tab.mutation_seq)?;
    if dry_run {
        return InProcessOutput::json(&json!({
            "active_tab_id": tab_id,
            "dry_run": true,
            "would_switch": true,
            "tab": tab_record_json(&tab),
        }));
    }
    if let Ok(mut history) = state.tab_history.lock() {
        history.set_active_tab(tab_id);
    }
    InProcessOutput::json(&json!({
        "active_tab_id": tab_id,
        "tab": tab_record_json(&tab),
    }))
}

async fn handle_tabs_new<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    let raw_url = optional_str(params, "url")?.unwrap_or("about:blank");
    let requested_profile = optional_str(params, "profile_id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    validate_navigation_url_scheme(raw_url, raw_url)?;
    let plan = state
        .subsystems()
        .prepare_navigation(raw_url, requested_profile)
        .map_err(map_host_err)?;
    validate_navigation_url_scheme(&plan.sanitized_url, raw_url)?;
    validate_profile_id_or_ephemeral(&plan.target_profile_id).map_err(map_host_err)?;
    state
        .subsystems()
        .check_agent_capability(state.session_id(), &plan.target_profile_id, BROWSER_TABS)
        .map_err(map_host_err)?;
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "would_open": true,
            "url": plan.sanitized_url,
            "profile_id": plan.target_profile_id,
            "backend": plan.backend,
        }));
    }
    state
        .subsystems()
        .record_navigation(plan.backend)
        .map_err(map_host_err)?;

    let profile_id = plan.target_profile_id.as_str();
    let tab_id = state.alloc_tab_id();
    let nav = state
        .adapter()
        .open_url_in_profile(tab_id, profile_id, &plan.sanitized_url)
        .await
        .map_err(map_host_err)?;
    if nav.tab_id != tab_id {
        let _ = state.adapter().close(tab_id).await;
        return Err(map_host_err(HostError::Protocol(format!(
            "renderer returned mismatched tab_id {} for requested tab_id {tab_id}",
            nav.tab_id
        ))));
    }
    let swap = match state.bind_tab_site_isolation(
        nav.tab_id,
        profile_id,
        nav.frame_id,
        nav.origin_id,
        nav.document_epoch,
        &nav.url,
    ) {
        Ok(swap) => swap,
        Err(err) => {
            let _ = state.adapter().close(tab_id).await;
            return Err(map_host_err(err));
        }
    };
    let arbiter = ControlArbiter::default();
    let control_generation = arbiter.control_generation();
    let record = TabRecord {
        tab_id: nav.tab_id,
        profile_id: profile_id.to_owned(),
        root_frame_id: nav.frame_id,
        origin_id: nav.origin_id,
        document_epoch: nav.document_epoch,
        url: nav.url.clone(),
        mutation_seq: 1,
        cursor: 0,
        viewport_rev: 0,
        arbiter,
        in_flight: Arc::new(StdMutex::new(TabInFlightTracker::new())),
        surface_token: None,
        lifecycle_state: TabLifecycleState::Active,
        discard_blockers: DiscardBlockers::empty(),
    };
    state.upsert_tab(record).await;
    if let Ok(mut history) = state.tab_history.lock() {
        history.init_tab(nav.tab_id, nav.url.clone());
    }
    InProcessOutput::json(&json!({
        "tab_id": nav.tab_id,
        "profile_id": profile_id,
        "frame_id": nav.frame_id,
        "origin_id": nav.origin_id,
        "document_epoch": nav.document_epoch,
        "url": nav.url,
        "control_generation": control_generation,
        "process_slot": swap.active_slot.as_u64(),
        "backend": plan.backend,
    }))
}

/// List, switch, or open browser tabs (`browser.tabs`).
pub(super) async fn handle_tabs<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    let action = require_str(params, "action")?;
    match action {
        "list" => handle_tabs_list(state).await,
        "switch" => handle_tabs_switch(state, params).await,
        "new" => handle_tabs_new(state, params).await,
        other => Err(invalid_params(format!(
            "unsupported tabs action `{other}`; expected list, switch, or new"
        ))),
    }
}

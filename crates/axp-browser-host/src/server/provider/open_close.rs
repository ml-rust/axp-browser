//! `M1` tab lifecycle capability handlers (`open`, `close`).

use std::sync::{Arc, Mutex as StdMutex};

use axp_browser_proto::{BROWSER_CLOSE, BROWSER_OPEN, DiscardBlockers, TabLifecycleState};
use axp_core::{Error as AxpError, InProcessOutput};
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::control::{ControlArbiter, TabInFlightTracker};
use crate::error::HostError;
use crate::profile_registry::validate_profile_id_or_ephemeral;
use crate::server::provider::handlers::check_cap;
use crate::server::provider::mutation_safety::{check_expected_revision, optional_bool};
use crate::server::provider::schemas::{map_host_err, optional_str, require_str, require_u64};
use crate::server::state::{BrowserServerState, TabRecord};

pub(crate) async fn handle_open<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    let url = require_str(params, "url")?;
    let requested_profile = optional_str(params, "profile_id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let plan = state
        .subsystems()
        .prepare_navigation(url, requested_profile)
        .map_err(map_host_err)?;
    validate_profile_id_or_ephemeral(&plan.target_profile_id).map_err(map_host_err)?;
    check_cap(state, &plan.target_profile_id, BROWSER_OPEN)?;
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
    let undo_token = state
        .record_undo(nav.tab_id, "open", None)
        .map_err(map_host_err)?;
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
        "undo_token": undo_token,
    }))
}

pub(crate) async fn handle_close<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    let tab_id = require_u64(params, "tab_id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let tab = state.get_tab(tab_id).await.map_err(map_host_err)?;
    check_cap(state, &tab.profile_id, BROWSER_CLOSE)?;
    check_expected_revision(params, tab.mutation_seq)?;
    if dry_run {
        return InProcessOutput::json(&json!({
            "tab_id": tab_id,
            "closed": false,
            "dry_run": true,
            "mutation_seq": tab.mutation_seq,
        }));
    }
    if let Err(err) = state.adapter().close(tab_id).await {
        if matches!(err, HostError::TransportClosed) {
            state.remove_tab(tab_id).await;
        }
        return Err(map_host_err(err));
    }
    state.remove_tab(tab_id).await;
    InProcessOutput::json(&json!({
        "tab_id": tab_id,
        "closed": true,
    }))
}

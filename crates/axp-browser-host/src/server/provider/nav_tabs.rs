//! Handlers for `browser.navigate` (URL + session history) and `browser.tabs`
//! (`list`, `switch`, `new`), delegating to [`BrowserServerState::commands`].

use axp_browser_proto::{BROWSER_NAVIGATE, BROWSER_TABS};
use axp_core::{Error as AxpError, InProcessOutput};
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::commands::{ActorContext, ExecOptions, NavKind};
use crate::server::provider::mutation_safety::{check_expected_revision, optional_bool};
use crate::server::provider::schemas::{
    invalid_params, map_host_err, optional_str, require_str, require_u64,
};
use crate::server::state::{BrowserServerState, TabRecord};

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
        .check_agent_capability(state.active_session_id(), &tab.profile_id, BROWSER_NAVIGATE)
        .map_err(map_host_err)?;
    check_expected_revision(params, tab.mutation_seq)?;

    let nav_kind = match (raw_url, history_action) {
        (Some(_), Some(_)) => {
            return Err(invalid_params(
                "provide either `url` or `history`, not both",
            ));
        }
        (None, None) => {
            return Err(invalid_params("provide either `url` or `history`"));
        }
        (Some(url), None) => NavKind::Push(url),
        (None, Some("back")) => NavKind::Back,
        (None, Some("forward")) => NavKind::Forward,
        (None, Some("reload")) => NavKind::Reload,
        (None, Some(other)) => {
            return Err(invalid_params(format!(
                "unsupported history action `{other}`; expected back, forward, or reload"
            )));
        }
    };
    let actor = ActorContext::Agent {
        session_id: state.active_session_id(),
    };
    let opts = ExecOptions {
        dry_run,
        expected_revision: params.get("expected_revision").and_then(Value::as_u64),
        idempotency_key: params
            .get("idempotency_key")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
    };
    let outcome = state
        .commands()
        .execute_navigation(&actor, tab_id, nav_kind, &opts)
        .await
        .map_err(map_host_err)?;
    if dry_run {
        return InProcessOutput::json(&json!({
            "tab_id": tab_id,
            "dry_run": true,
            "would_navigate": true,
            "url": outcome.command.url,
            "profile_id": outcome.profile_id,
            "mutation_seq": tab.mutation_seq,
        }));
    }
    let undo_token = state
        .record_undo(tab_id, "navigate", Some(outcome.previous_url))
        .map_err(map_host_err)?;
    InProcessOutput::json(&json!({
        "tab_id": tab_id,
        "frame_id": outcome.command.frame_id,
        "origin_id": outcome.origin_id,
        "document_epoch": outcome.command.document_epoch,
        "url": outcome.command.url,
        "profile_id": outcome.profile_id,
        "viewport_rev": outcome.viewport_rev,
        "history_index": outcome.history.index,
        "history_len": outcome.history.len,
        "can_go_back": outcome.history.can_go_back,
        "can_go_forward": outcome.history.can_go_forward,
        "control_generation": tab.arbiter.control_generation(),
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
        .check_agent_capability(
            state.active_session_id(),
            state.default_profile_id(),
            BROWSER_TABS,
        )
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
    let active_tab_id = state.active_tab_id(1).or_else(|| {
        state
            .tab_history
            .lock()
            .ok()
            .and_then(|h| h.active_tab_id())
    });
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
        .check_agent_capability(state.active_session_id(), &tab.profile_id, BROWSER_TABS)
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
    let actor = ActorContext::Agent {
        session_id: state.active_session_id(),
    };
    let opts = ExecOptions {
        dry_run: false,
        expected_revision: None,
        idempotency_key: None,
    };
    state
        .commands()
        .activate_tab(&actor, tab.window_id, tab_id, &opts)
        .await
        .map_err(map_host_err)?;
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
    let actor = ActorContext::Agent {
        session_id: state.active_session_id(),
    };
    let opts = ExecOptions {
        dry_run,
        expected_revision: None,
        idempotency_key: None,
    };
    let outcome = state
        .commands()
        .create_tab_detailed(
            &actor,
            1,
            requested_profile,
            raw_url,
            &opts,
            Some(BROWSER_TABS),
        )
        .await
        .map_err(map_host_err)?;
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "would_open": true,
            "url": outcome.command.url,
            "profile_id": outcome.command.profile_id,
            "backend": outcome.backend.as_str(),
        }));
    }
    InProcessOutput::json(&json!({
        "tab_id": outcome.command.tab_id,
        "profile_id": outcome.command.profile_id,
        "frame_id": outcome.command.frame_id,
        "origin_id": outcome.origin_id,
        "document_epoch": outcome.command.document_epoch,
        "url": outcome.command.url,
        "control_generation": outcome.control_generation,
        "process_slot": outcome.process_slot,
        "backend": outcome.backend.as_str(),
    }))
}

fn tabs_exec_opts(params: &Value) -> Result<ExecOptions, AxpError> {
    Ok(ExecOptions {
        dry_run: optional_bool(params, "dry_run")?.unwrap_or(false),
        expected_revision: crate::server::provider::schemas::optional_u64(
            params,
            "expected_revision",
        )?,
        idempotency_key: optional_str(params, "idempotency_key")?.map(str::to_owned),
    })
}

async fn handle_tabs_duplicate<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    let tab_id = require_u64(params, "tab_id")?;
    let tab = state.get_tab(tab_id).await.map_err(map_host_err)?;
    state
        .subsystems()
        .check_agent_capability(state.active_session_id(), &tab.profile_id, BROWSER_TABS)
        .map_err(map_host_err)?;
    let actor = ActorContext::Agent {
        session_id: state.active_session_id(),
    };
    let opts = tabs_exec_opts(params)?;
    let result = state
        .commands()
        .duplicate_tab(&actor, tab_id, &opts)
        .await
        .map_err(map_host_err)?;
    InProcessOutput::json(&result)
}

async fn handle_tabs_reopen<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    state
        .subsystems()
        .check_agent_capability(
            state.active_session_id(),
            state.default_profile_id(),
            BROWSER_TABS,
        )
        .map_err(map_host_err)?;
    let actor = ActorContext::Agent {
        session_id: state.active_session_id(),
    };
    let opts = tabs_exec_opts(params)?;
    let result = state
        .commands()
        .reopen_closed_tab(&actor, &opts)
        .await
        .map_err(map_host_err)?;
    InProcessOutput::json(&result)
}

async fn handle_tabs_flag<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
    pinned: Option<bool>,
    muted: Option<bool>,
) -> Result<InProcessOutput, AxpError> {
    let tab_id = require_u64(params, "tab_id")?;
    let tab = state.get_tab(tab_id).await.map_err(map_host_err)?;
    state
        .subsystems()
        .check_agent_capability(state.active_session_id(), &tab.profile_id, BROWSER_TABS)
        .map_err(map_host_err)?;
    let actor = ActorContext::Agent {
        session_id: state.active_session_id(),
    };
    let opts = tabs_exec_opts(params)?;
    let result = match (pinned, muted) {
        (Some(flag), _) => state
            .commands()
            .set_tab_pinned(&actor, tab_id, flag, &opts)
            .await
            .map_err(map_host_err)?,
        (_, Some(flag)) => state
            .commands()
            .set_tab_muted(&actor, tab_id, flag, &opts)
            .await
            .map_err(map_host_err)?,
        (None, None) => {
            return Err(invalid_params("missing tab flag update"));
        }
    };
    InProcessOutput::json(&result)
}

/// List, switch, open, duplicate, reopen, pin/unpin, or mute/unmute browser tabs (`browser.tabs`).
pub(super) async fn handle_tabs<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    let action = require_str(params, "action")?;
    match action {
        "list" => handle_tabs_list(state).await,
        "switch" => handle_tabs_switch(state, params).await,
        "new" => handle_tabs_new(state, params).await,
        "duplicate" => handle_tabs_duplicate(state, params).await,
        "reopen" => handle_tabs_reopen(state, params).await,
        "pin" => handle_tabs_flag(state, params, Some(true), None).await,
        "unpin" => handle_tabs_flag(state, params, Some(false), None).await,
        "mute" => handle_tabs_flag(state, params, None, Some(true)).await,
        "unmute" => handle_tabs_flag(state, params, None, Some(false)).await,
        "close_extra" => handle_tabs_close_extra(state, params).await,
        other => Err(invalid_params(format!(
            "unsupported tabs action `{other}`; expected list, switch, new, duplicate, reopen, pin, unpin, mute, unmute, or close_extra"
        ))),
    }
}

async fn handle_tabs_close_extra<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    state
        .subsystems()
        .check_agent_capability(
            state.active_session_id(),
            state.default_profile_id(),
            BROWSER_TABS,
        )
        .map_err(map_host_err)?;
    let actor = ActorContext::Agent {
        session_id: state.active_session_id(),
    };
    let opts = tabs_exec_opts(params)?;
    let keep_count = params
        .get("keep_count")
        .and_then(Value::as_u64)
        .map_or(1usize, |n| usize::try_from(n).unwrap_or(usize::MAX));
    let mut snapshots = state.list_snapshots();
    snapshots.sort_by_key(|s| s.tab_id);
    let primary_id = if keep_count > 0 {
        snapshots.first().map(|s| s.tab_id)
    } else {
        None
    };
    let mut closed_ids = Vec::new();
    for snap in snapshots.into_iter().skip(keep_count) {
        if !opts.dry_run {
            state
                .commands()
                .close_tab(&actor, snap.tab_id, &opts)
                .await
                .map_err(map_host_err)?;
        }
        closed_ids.push(snap.tab_id);
    }
    if let Some(keep_id) = primary_id
        && !opts.dry_run
    {
        let _ = state
            .commands()
            .activate_tab(&actor, 1, keep_id, &opts)
            .await;
    }
    InProcessOutput::json(&json!({
        "kept_tab_id": primary_id,
        "closed_tab_ids": closed_ids,
        "closed_count": closed_ids.len(),
        "dry_run": opts.dry_run,
    }))
}

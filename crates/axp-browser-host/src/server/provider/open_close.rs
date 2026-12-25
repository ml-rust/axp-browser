//! `M1` tab lifecycle capability handlers (`open`, `close`) delegating to
//! [`BrowserServerState::commands`].

use axp_browser_proto::{BROWSER_CLOSE, BROWSER_OPEN};
use axp_core::{Error as AxpError, InProcessOutput};
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::commands::{ActorContext, ExecOptions};
use crate::server::provider::handlers::check_cap;
use crate::server::provider::mutation_safety::{check_expected_revision, optional_bool};
use crate::server::provider::schemas::{map_host_err, optional_str, require_str, require_u64};
use crate::server::state::BrowserServerState;

pub(crate) async fn handle_open<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    let url = require_str(params, "url")?;
    let requested_profile = optional_str(params, "profile_id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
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
        .create_tab_detailed(&actor, 1, requested_profile, url, &opts, Some(BROWSER_OPEN))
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
    let undo_token = state
        .record_undo(outcome.command.tab_id, "open", None)
        .map_err(map_host_err)?;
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
    let actor = ActorContext::Agent {
        session_id: state.active_session_id(),
    };
    let opts = ExecOptions {
        dry_run: false,
        expected_revision: params.get("expected_revision").and_then(Value::as_u64),
        idempotency_key: params
            .get("idempotency_key")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
    };
    state
        .commands()
        .close_tab(&actor, tab_id, &opts)
        .await
        .map_err(map_host_err)?;
    InProcessOutput::json(&json!({
        "tab_id": tab_id,
        "closed": true,
    }))
}

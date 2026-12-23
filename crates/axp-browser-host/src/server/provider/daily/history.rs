//! Handlers for `browser.history.*` Wave 1 daily-driver capabilities.

use axp_browser_proto::{
    BROWSER_HISTORY_CLEAR, BROWSER_HISTORY_DELETE_ENTRY, BROWSER_HISTORY_LIST,
    BROWSER_HISTORY_RESTORE, BROWSER_HISTORY_REVISIT, BROWSER_HISTORY_SEARCH,
};
use axp_browser_store::{StoreError, StoredHistoryEntry};
use axp_core::{Error as AxpError, InProcessOutput};
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::handlers::check_cap;
use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::schemas::{invalid_params, optional_u32, require_str, require_u64};
use crate::server::state::BrowserServerState;

fn map_store_err(err: StoreError) -> AxpError {
    AxpError::ExecutionFailed {
        reason: err.to_string(),
    }
}

/// Search browsing history by case-insensitive substring match on title or URL.
pub(crate) async fn handle_history_search<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_HISTORY_SEARCH)?;
    let query = require_str(params, "query")?;
    let limit = optional_u32(params, "limit")?.map(|n| n as usize);
    let entries = state
        .daily_store()
        .store()
        .search_history(query, limit)
        .map_err(map_store_err)?;
    InProcessOutput::json(&json!({
        "revision": state.daily_store().revision(),
        "query": query,
        "count": entries.len(),
        "entries": entries,
    }))
}

/// List recent browsing history entries, most recent first.
pub(crate) async fn handle_history_list<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_HISTORY_LIST)?;
    let limit = optional_u32(params, "limit")?.map(|n| n as usize);
    let entries = state
        .daily_store()
        .store()
        .list_history(limit)
        .map_err(map_store_err)?;
    InProcessOutput::json(&json!({
        "revision": state.daily_store().revision(),
        "count": entries.len(),
        "entries": entries,
    }))
}

/// Revisit a history entry by `id`, bumping its visit count and timestamp.
pub(crate) async fn handle_history_revisit<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_HISTORY_REVISIT)?;
    let id = require_u64(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let mut entry = daily
        .store()
        .get_history(id)
        .map_err(map_store_err)?
        .ok_or_else(|| invalid_params(format!("unknown history id `{id}`")))?;
    entry.visit_count = entry.visit_count.saturating_add(1);
    entry.visited_at_millis = daily.now_millis();
    entry.closed = false;
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "entry": entry,
        }));
    }
    daily
        .store()
        .append_history(&entry)
        .map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({
        "revision": revision,
        "entry": entry,
    }))
}

/// Restore the most recently closed history entry.
pub(crate) async fn handle_history_restore<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_HISTORY_RESTORE)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
        }));
    }
    let Some(mut entry): Option<StoredHistoryEntry> =
        daily.store().take_closed_history().map_err(map_store_err)?
    else {
        return InProcessOutput::json(&json!({
            "revision": daily.revision(),
            "restored": Value::Null,
        }));
    };
    entry.closed = false;
    entry.visited_at_millis = daily.now_millis();
    daily
        .store()
        .append_history(&entry)
        .map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({
        "revision": revision,
        "restored": entry,
    }))
}

/// Delete a single history entry by `id`.
pub(crate) async fn handle_history_delete_entry<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(
        state,
        state.default_profile_id(),
        BROWSER_HISTORY_DELETE_ENTRY,
    )?;
    let id = require_u64(params, "id")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    let existing = daily
        .store()
        .get_history(id)
        .map_err(map_store_err)?
        .ok_or_else(|| invalid_params(format!("unknown history id `{id}`")))?;
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "deleted": existing,
        }));
    }
    let deleted = daily
        .store()
        .delete_history_entry(id)
        .map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({
        "revision": revision,
        "deleted": deleted,
    }))
}

/// Clear all browsing history and closed-history entries.
pub(crate) async fn handle_history_clear<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, state.default_profile_id(), BROWSER_HISTORY_CLEAR)?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let daily = state.daily_store();
    if dry_run {
        return InProcessOutput::json(&json!({
            "dry_run": true,
            "revision": daily.revision(),
            "cleared": false,
        }));
    }
    daily.store().clear_history().map_err(map_store_err)?;
    let revision = daily.bump_revision();
    InProcessOutput::json(&json!({
        "revision": revision,
        "cleared": true,
    }))
}

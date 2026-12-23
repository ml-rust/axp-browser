//! Handler for `browser.undo` using single-use `undo_token` entries.

use axp_browser_proto::BROWSER_UNDO;
use axp_core::{Error as AxpError, InProcessOutput};
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::error::HostError;
use crate::server::provider::handlers::check_cap;
use crate::server::provider::mutation_safety::optional_bool;
use crate::server::provider::observe_cache::invalidate_tab_cache;
use crate::server::provider::schemas::{invalid_params, map_host_err, require_str};
use crate::server::state::BrowserServerState;

/// Revert a prior `browser.navigate` or `browser.open` action using its single-use `undo_token`.
pub(crate) async fn handle_undo<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    let undo_token = require_str(params, "undo_token")?;
    let dry_run = optional_bool(params, "dry_run")?.unwrap_or(false);
    let peeked = state
        .peek_undo(undo_token)
        .map_err(map_host_err)?
        .ok_or_else(|| invalid_params(format!("unknown or consumed undo_token `{undo_token}`")))?;
    let cap_profile = match state.get_tab(peeked.tab_id).await {
        Ok(tab) => tab.profile_id,
        Err(_) => state.default_profile_id().to_owned(),
    };
    check_cap(state, &cap_profile, BROWSER_UNDO)?;

    if dry_run {
        return InProcessOutput::json(&json!({
            "undo_token": undo_token,
            "dry_run": true,
            "would_undo": true,
            "kind": peeked.kind,
            "tab_id": peeked.tab_id,
        }));
    }

    let entry = state
        .take_undo(undo_token)
        .map_err(map_host_err)?
        .ok_or_else(|| invalid_params(format!("unknown or consumed undo_token `{undo_token}`")))?;

    match entry.kind.as_str() {
        "navigate" => {
            let previous_url = entry.previous_url.ok_or_else(|| {
                map_host_err(HostError::Storage(format!(
                    "undo entry `{undo_token}` missing previous_url"
                )))
            })?;
            let tab = state.get_tab(entry.tab_id).await.map_err(map_host_err)?;
            let nav = state
                .adapter()
                .navigate_in_profile(
                    entry.tab_id,
                    tab.root_frame_id,
                    &tab.profile_id,
                    &previous_url,
                )
                .await
                .map_err(map_host_err)?;
            state
                .bind_tab_site_isolation(
                    entry.tab_id,
                    &tab.profile_id,
                    nav.frame_id,
                    nav.origin_id,
                    nav.document_epoch,
                    &nav.url,
                )
                .map_err(map_host_err)?;
            invalidate_tab_cache(state, entry.tab_id);
            let viewport_rev = state
                .update_tab_navigation(
                    entry.tab_id,
                    nav.frame_id,
                    nav.origin_id,
                    nav.document_epoch,
                    &nav.url,
                )
                .await;
            InProcessOutput::json(&json!({
                "undone": true,
                "kind": "navigate",
                "tab_id": entry.tab_id,
                "url": nav.url,
                "viewport_rev": viewport_rev,
            }))
        }
        "open" => {
            state
                .adapter()
                .close(entry.tab_id)
                .await
                .map_err(map_host_err)?;
            let removed = state.remove_tab(entry.tab_id).await;
            invalidate_tab_cache(state, entry.tab_id);
            InProcessOutput::json(&json!({
                "undone": true,
                "kind": "open",
                "tab_id": entry.tab_id,
                "closed": removed,
            }))
        }
        other => Err(invalid_params(format!("unsupported undo kind `{other}`"))),
    }
}

//! Thin AXP handlers for Priority 2-4 read-only advanced domains (`frames`, `devtools`,
//! `diagnostics`, `extensions`), delegating to [`BrowserServerState::commands`].

use std::time::Duration;

use axp_browser_proto::{
    BROWSER_DEVTOOLS, BROWSER_DIAGNOSTICS, BROWSER_EXTENSIONS, BROWSER_FRAMES,
};
use axp_core::{Error as AxpError, InProcessOutput, InvocationContext};
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::provider::schemas::{
    invalid_params, map_host_err, optional_str, optional_u64, require_str, require_u64,
};
use crate::server::state::BrowserServerState;

fn check_cap<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    capability: &str,
) -> Result<(), AxpError> {
    state
        .subsystems()
        .check_agent_capability(
            state.active_session_id(),
            state.default_profile_id(),
            capability,
        )
        .map_err(map_host_err)
}

/// Handle `browser.frames` (`list`).
pub(crate) async fn handle_frames<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, BROWSER_FRAMES)?;
    let action = require_str(params, "action")?;
    match action {
        "list" => {
            let tab_id = optional_u64(params, "tab_id")?;
            let frames = state.commands().list_frames(tab_id).map_err(map_host_err)?;
            InProcessOutput::json(&json!({
                "frames": frames,
                "total_count": frames.len(),
            }))
        }
        other => Err(invalid_params(format!(
            "unsupported browser.frames action `{other}`"
        ))),
    }
}

/// Handle `browser.devtools` (`snapshot`, `console`, `network`, `perf`).
pub(crate) async fn handle_devtools<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    enum DevtoolsAction {
        Snapshot,
        Console,
        Network,
        Perf,
    }

    check_cap(state, BROWSER_DEVTOOLS)?;
    let action = match require_str(params, "action")? {
        "snapshot" => DevtoolsAction::Snapshot,
        "console" => DevtoolsAction::Console,
        "network" => DevtoolsAction::Network,
        "perf" => DevtoolsAction::Perf,
        other => {
            return Err(invalid_params(format!(
                "unsupported browser.devtools action `{other}`"
            )));
        }
    };
    let tab_id = require_u64(params, "tab_id")?;
    let snapshot = state
        .commands()
        .query_devtools(tab_id)
        .await
        .map_err(map_host_err)?;
    match action {
        DevtoolsAction::Snapshot => InProcessOutput::json(&snapshot),
        DevtoolsAction::Console => InProcessOutput::json(&json!({
            "tab_id": tab_id,
            "entries": snapshot.console,
            "total_count": snapshot.console.len(),
        })),
        DevtoolsAction::Network => InProcessOutput::json(&json!({
            "tab_id": tab_id,
            "entries": snapshot.network,
            "total_count": snapshot.network.len(),
        })),
        DevtoolsAction::Perf => InProcessOutput::json(&json!({
            "tab_id": tab_id,
            "perf": snapshot.perf,
        })),
    }
}

/// Handle `browser.diagnostics` (`processes`, `summary`, `monitor`).
pub(crate) async fn handle_diagnostics<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
    ctx: InvocationContext,
) -> Result<InProcessOutput, AxpError> {
    enum DiagnosticsAction {
        Summary,
        Processes,
        Monitor,
    }

    check_cap(state, BROWSER_DIAGNOSTICS)?;
    let action = match optional_str(params, "action")?.unwrap_or("summary") {
        "summary" => DiagnosticsAction::Summary,
        "processes" => DiagnosticsAction::Processes,
        "monitor" => DiagnosticsAction::Monitor,
        other => {
            return Err(invalid_params(format!(
                "unsupported browser.diagnostics action `{other}`"
            )));
        }
    };
    if matches!(action, DiagnosticsAction::Monitor) {
        return handle_diagnostics_monitor(state, params, ctx).await;
    }
    let summary = state
        .commands()
        .diagnostics_summary()
        .await
        .map_err(map_host_err)?;
    match action {
        DiagnosticsAction::Summary | DiagnosticsAction::Monitor => InProcessOutput::json(&summary),
        DiagnosticsAction::Processes => {
            let tabs: Vec<Value> = state
                .list_snapshots()
                .into_iter()
                .map(|snap| {
                    json!({
                        "tab_id": snap.tab_id,
                        "profile_id": snap.profile_id,
                        "root_frame_id": snap.root_frame_id,
                        "origin_id": snap.origin_id,
                        "document_epoch": snap.document_epoch,
                    })
                })
                .collect();
            InProcessOutput::json(&json!({
                "live_tab_count": summary.live_tab_count,
                "frame_count": summary.frame_count,
                "presentation_mode": summary.presentation_mode,
                "tabs": tabs,
                "sandbox_enforced_by": summary.sandbox_enforced_by,
                "sandbox_granted_tier": summary.sandbox_granted_tier,
            }))
        }
    }
}

async fn handle_diagnostics_monitor<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
    ctx: InvocationContext,
) -> Result<InProcessOutput, AxpError> {
    let duration_ms = optional_u64(params, "duration_ms")?
        .unwrap_or(2_000)
        .clamp(50, 30_000);
    let started = tokio::time::Instant::now();
    let deadline = started + Duration::from_millis(duration_ms);
    let mut rx = state.subscribe_state_events();
    let mut observed_events: Vec<Value> = Vec::new();
    let mut lagged_events: u64 = 0;

    loop {
        if ctx.cancel_token.is_cancelled() {
            return Err(AxpError::JobCancelled);
        }
        tokio::select! {
            biased;
            () = ctx.cancel_token.cancelled() => return Err(AxpError::JobCancelled),
            () = tokio::time::sleep_until(deadline) => break,
            recv = rx.recv() => match recv {
                Ok(event) => {
                    if observed_events.len() < 128 {
                        observed_events.push(json!({
                            "uri": event.uri,
                            "revision": event.revision,
                        }));
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                    lagged_events = lagged_events.saturating_add(skipped);
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    }

    let summary = state
        .commands()
        .diagnostics_summary()
        .await
        .map_err(map_host_err)?;
    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(duration_ms);
    InProcessOutput::json(&json!({
        "monitored_ms": elapsed_ms,
        "event_count": observed_events.len(),
        "lagged_events": lagged_events,
        "observed_events": observed_events,
        "summary": summary,
    }))
}

/// Handle `browser.extensions` (`list`, `ext`, `install_mv3`, `uninstall`, `check_url`).
pub(crate) async fn handle_extensions<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    params: &Value,
) -> Result<InProcessOutput, AxpError> {
    check_cap(state, BROWSER_EXTENSIONS)?;
    let action = optional_str(params, "action")?.unwrap_or("list");
    let explicit_data_dir = optional_str(params, "data_dir")?;
    let data_dir = std::path::PathBuf::from(explicit_data_dir.unwrap_or(".axp-browser"));
    match action {
        "list" | "ext" => {
            #[cfg(feature = "ext")]
            if let Some(dir) = explicit_data_dir {
                let extensions =
                    crate::ext_list(std::path::Path::new(dir)).map_err(map_host_err)?;
                return InProcessOutput::json(&json!({
                    "extensions": extensions,
                    "total_count": extensions.len(),
                    "data_dir": dir,
                }));
            }
            let extensions = state.commands().list_extensions().map_err(map_host_err)?;
            InProcessOutput::json(&json!({
                "extensions": extensions,
                "total_count": extensions.len(),
            }))
        }
        "install_mv3" => {
            let manifest_path = require_str(params, "manifest_path")?;
            let rules_path = optional_str(params, "rules_path")?;
            #[cfg(feature = "ext")]
            {
                let summary = crate::ext_install_mv3(
                    &data_dir,
                    std::path::Path::new(manifest_path),
                    rules_path.map(std::path::Path::new),
                )
                .map_err(map_host_err)?;
                InProcessOutput::json(&json!({
                    "extension": summary,
                    "data_dir": data_dir.display().to_string(),
                }))
            }
            #[cfg(not(feature = "ext"))]
            {
                let _ = (manifest_path, rules_path, &data_dir);
                Err(AxpError::ExecutionFailed {
                    reason: "browser.extensions install_mv3 requires the `ext` feature".to_owned(),
                })
            }
        }
        "uninstall" => {
            let id = require_str(params, "id")?;
            #[cfg(feature = "ext")]
            {
                let removed = crate::ext_uninstall(&data_dir, id).map_err(map_host_err)?;
                InProcessOutput::json(&json!({
                    "id": id,
                    "removed": removed,
                    "data_dir": data_dir.display().to_string(),
                }))
            }
            #[cfg(not(feature = "ext"))]
            {
                let _ = (id, &data_dir);
                Err(AxpError::ExecutionFailed {
                    reason: "browser.extensions uninstall requires the `ext` feature".to_owned(),
                })
            }
        }
        "check_url" => {
            let url = require_str(params, "url")?;
            #[cfg(feature = "ext")]
            {
                let report = crate::ext_check_url(&data_dir, url).map_err(map_host_err)?;
                InProcessOutput::json(&report)
            }
            #[cfg(not(feature = "ext"))]
            {
                let _ = (url, &data_dir);
                Err(AxpError::ExecutionFailed {
                    reason: "browser.extensions check_url requires the `ext` feature".to_owned(),
                })
            }
        }
        other => Err(invalid_params(format!(
            "unsupported browser.extensions action `{other}`"
        ))),
    }
}

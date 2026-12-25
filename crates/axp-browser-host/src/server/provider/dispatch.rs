//! Direct in-process capability dispatch against [`BrowserServerState`].

use std::sync::Arc;

use axp_browser_proto::{
    BROWSER_ACT, BROWSER_BATCH, BROWSER_BOOKMARKS, BROWSER_CAPTURE, BROWSER_CLOSE, BROWSER_CONTROL,
    BROWSER_COOKIES, BROWSER_DEVTOOLS, BROWSER_DIAGNOSTICS, BROWSER_DOWNLOADS, BROWSER_EXTENSIONS,
    BROWSER_FIND, BROWSER_FRAMES, BROWSER_HISTORY, BROWSER_NAVIGATE, BROWSER_OBSERVE, BROWSER_OPEN,
    BROWSER_PERMISSIONS, BROWSER_PROFILES, BROWSER_QUERY, BROWSER_SETTINGS, BROWSER_TABS,
    BROWSER_TRANSFER, BROWSER_UI_CHROME_CONTROL_INVOKE, BROWSER_UI_CHROME_CONTROLS_LIST,
    BROWSER_UI_MENU_INVOKE, BROWSER_UI_MENU_LIST, BROWSER_UI_SHORTCUT_INVOKE, BROWSER_UNDO,
    BROWSER_WAIT, BROWSER_WINDOWS,
};
use axp_core::{
    CancellationToken, CapabilitySet, Error as AxpError, InProcessOutput, InvocationContext,
};
use serde_json::Value;

use crate::adapter::EngineAdapter;
use crate::error::HostError;
use crate::server::provider::advanced::{
    handle_devtools, handle_diagnostics, handle_extensions, handle_frames,
};
use crate::server::provider::batch::handle_batch;
use crate::server::provider::capture::handle_capture;
use crate::server::provider::control_transfer::{handle_control, handle_transfer};
use crate::server::provider::cookies::handle_cookies;
use crate::server::provider::handlers::{handle_act, handle_find, handle_observe, handle_wait};
use crate::server::provider::nav_tabs::{handle_navigate, handle_tabs};
use crate::server::provider::open_close::{handle_close, handle_open};
use crate::server::provider::priority1::{
    handle_bookmarks, handle_downloads, handle_history, handle_permissions, handle_profiles,
    handle_settings, handle_windows,
};
use crate::server::provider::query::handle_query;
use crate::server::provider::ui::{
    handle_chrome_control_invoke, handle_chrome_controls_list, handle_menu_invoke,
    handle_menu_list, handle_shortcut_invoke,
};
use crate::server::provider::undo::handle_undo;
use crate::server::provider::wave7_domains::dispatch_wave7_capability;
use crate::server::provider::wave8_domains::dispatch_wave8_capability;
use crate::server::state::BrowserServerState;

const IN_PROCESS_BYTE_CAP: usize = 2 * 1024 * 1024;

/// Invoke a `browser.*` capability handler directly against `state` and return its JSON payload.
pub async fn dispatch_browser_capability<A: EngineAdapter + 'static>(
    state: &Arc<BrowserServerState<A>>,
    capability: &str,
    params: &Value,
) -> Result<Value, HostError> {
    let ctx = InvocationContext {
        session_id: axp_proto::SessionId("in-process".to_owned()),
        job_id: axp_proto::JobId("in-process".to_owned()),
        session_extensions: Arc::default(),
        workspace: None,
        cwd: None,
        effective_capabilities: CapabilitySet::default(),
        cancel_token: CancellationToken::new(),
        byte_cap: IN_PROCESS_BYTE_CAP,
        deadline: None,
        emitter: None,
        dry_run: false,
    };
    let output = match capability {
        BROWSER_OPEN => handle_open(state, params).await,
        BROWSER_OBSERVE => handle_observe(state, params, ctx).await,
        BROWSER_FIND => handle_find(state, params).await,
        BROWSER_QUERY => handle_query(state, params).await,
        BROWSER_ACT => handle_act(state, params).await,
        BROWSER_BATCH => handle_batch(state, params).await,
        BROWSER_WAIT => handle_wait(state, params, ctx).await,
        BROWSER_CLOSE => handle_close(state, params).await,
        BROWSER_CONTROL => handle_control(state, params).await,
        BROWSER_TRANSFER => handle_transfer(state, params).await,
        BROWSER_CAPTURE => handle_capture(state, params).await,
        BROWSER_NAVIGATE => handle_navigate(state, params).await,
        BROWSER_TABS => handle_tabs(state, params).await,
        BROWSER_COOKIES => handle_cookies(state, params).await,
        BROWSER_UNDO => handle_undo(state, params).await,
        BROWSER_UI_CHROME_CONTROLS_LIST => handle_chrome_controls_list(state, params).await,
        BROWSER_UI_CHROME_CONTROL_INVOKE => handle_chrome_control_invoke(state, params).await,
        BROWSER_UI_SHORTCUT_INVOKE => handle_shortcut_invoke(state, params).await,
        BROWSER_UI_MENU_LIST => handle_menu_list(state, params).await,
        BROWSER_UI_MENU_INVOKE => handle_menu_invoke(state, params).await,
        other => dispatch_extended_capability(state, other, params, ctx)
            .await
            .ok_or_else(|| {
                HostError::InvalidParams(format!("unsupported browser capability `{other}`"))
            })?,
    }
    .map_err(|err| HostError::Server(err.to_string()))?;
    output.result.ok_or_else(|| {
        HostError::Server(format!("capability `{capability}` returned empty output"))
    })
}

async fn dispatch_extended_capability<A: EngineAdapter + 'static>(
    state: &Arc<BrowserServerState<A>>,
    capability: &str,
    params: &Value,
    ctx: InvocationContext,
) -> Option<Result<InProcessOutput, AxpError>> {
    if let Some(res) = dispatch_priority1_capability(state, capability, params).await {
        return Some(res);
    }
    if let Some(res) = dispatch_advanced_capability(state, capability, params, ctx).await {
        return Some(res);
    }
    if let Some(res) = dispatch_wave7_capability(state, capability, params).await {
        return Some(res);
    }
    dispatch_wave8_capability(state, capability, params).await
}

async fn dispatch_priority1_capability<A: EngineAdapter + 'static>(
    state: &Arc<BrowserServerState<A>>,
    capability: &str,
    params: &Value,
) -> Option<Result<InProcessOutput, AxpError>> {
    match capability {
        BROWSER_WINDOWS => Some(handle_windows(state, params).await),
        BROWSER_BOOKMARKS => Some(handle_bookmarks(state, params).await),
        BROWSER_HISTORY => Some(handle_history(state, params).await),
        BROWSER_DOWNLOADS => Some(handle_downloads(state, params).await),
        BROWSER_PERMISSIONS => Some(handle_permissions(state, params).await),
        BROWSER_PROFILES => Some(handle_profiles(state, params).await),
        BROWSER_SETTINGS => Some(handle_settings(state, params).await),
        _ => None,
    }
}

async fn dispatch_advanced_capability<A: EngineAdapter + 'static>(
    state: &Arc<BrowserServerState<A>>,
    capability: &str,
    params: &Value,
    ctx: InvocationContext,
) -> Option<Result<InProcessOutput, AxpError>> {
    match capability {
        BROWSER_FRAMES => Some(handle_frames(state, params).await),
        BROWSER_DEVTOOLS => Some(handle_devtools(state, params).await),
        BROWSER_DIAGNOSTICS => Some(handle_diagnostics(state, params, ctx).await),
        BROWSER_EXTENSIONS => Some(handle_extensions(state, params).await),
        _ => None,
    }
}

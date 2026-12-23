//! Direct dispatch for all 65 Wave 3b daily-driver capabilities.

use axp_core::Error as AxpError;
use serde_json::Value;

use crate::adapter::EngineAdapter;
use crate::server::state::BrowserServerState;

/// Dispatch a Wave 3b daily-driver capability name to its handler if matched.
pub(crate) async fn dispatch_daily_wave3b<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    if let Some(res) = super::interaction::dispatch_interaction(state, name, params).await {
        return Some(res);
    }
    if let Some(res) = super::forms::dispatch_forms(state, name, params).await {
        return Some(res);
    }
    if let Some(res) = super::understanding::dispatch_understanding(state, name, params).await {
        return Some(res);
    }
    super::clipboard::dispatch_clipboard(state, name, params).await
}

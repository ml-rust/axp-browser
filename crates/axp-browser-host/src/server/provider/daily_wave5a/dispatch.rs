//! Direct dispatch and capability registration for all 63 Wave 5a daily-driver capabilities.

use std::sync::Arc;

use axp_core::{Error as AxpError, InProcessProviderBuilder};
use serde_json::Value;

use crate::adapter::EngineAdapter;
use crate::server::state::BrowserServerState;

/// Dispatch a Wave 5a daily-driver capability name to its handler if matched.
pub(crate) async fn dispatch_daily_wave5a<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    if let Some(res) = super::credentials::dispatch_credentials(state, name, params).await {
        return Some(res);
    }
    if let Some(res) = super::prompts::dispatch_prompts(state, name, params).await {
        return Some(res);
    }
    if let Some(res) = super::diagnostics_collab::dispatch_diag_collab(state, name, params).await {
        return Some(res);
    }
    super::ai_perms::dispatch_ai_perms(state, name, params).await
}

/// Register all 63 Wave 5a daily-driver capabilities on `builder`.
pub(crate) fn register_daily_wave5a_capabilities<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let builder = super::schemas_a::register_wave5a_schemas_a(builder, state);
    super::schemas_b::register_wave5a_schemas_b(builder, state)
}

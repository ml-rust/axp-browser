//! Direct dispatch and capability registration for all 49 Wave 5b daily-driver capabilities.

use std::sync::Arc;

use axp_core::{Error as AxpError, InProcessProviderBuilder};
use serde_json::Value;

use crate::adapter::EngineAdapter;
use crate::server::state::BrowserServerState;

/// Dispatch a Wave 5b daily-driver capability name to its handler if matched.
pub(crate) async fn dispatch_daily_wave5b<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    if let Some(res) = super::capture_print::dispatch_capture_print(state, name, params).await {
        return Some(res);
    }
    if let Some(res) = super::pdf::dispatch_pdf(state, name, params).await {
        return Some(res);
    }
    super::ext_sync_life::dispatch_ext_sync_life(state, name, params).await
}

/// Register all 49 Wave 5b daily-driver capabilities on `builder`.
pub(crate) fn register_daily_wave5b_capabilities<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let builder = super::schemas_a::register_wave5b_schemas_a(builder, state);
    super::schemas_b::register_wave5b_schemas_b(builder, state)
}

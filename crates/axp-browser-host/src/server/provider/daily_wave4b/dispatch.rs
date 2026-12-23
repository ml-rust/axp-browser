//! Direct dispatch and capability registration for all 40 Wave 4b daily-driver capabilities.

use std::sync::Arc;

use axp_core::{Error as AxpError, InProcessProviderBuilder};
use serde_json::Value;

use crate::adapter::EngineAdapter;
use crate::server::state::BrowserServerState;

/// Dispatch a Wave 4b daily-driver capability name to its handler if matched.
pub(crate) async fn dispatch_daily_wave4b<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    if let Some(res) = super::privacy::dispatch_privacy(state, name, params).await {
        return Some(res);
    }
    super::auth::dispatch_auth(state, name, params).await
}

/// Register all 40 Wave 4b daily-driver capabilities on `builder`.
pub(crate) fn register_daily_wave4b_capabilities<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let builder = super::schemas_privacy::register_privacy_schemas(builder, state);
    super::schemas_auth::register_auth_schemas(builder, state)
}

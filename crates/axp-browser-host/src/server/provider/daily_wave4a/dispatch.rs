//! Direct dispatch and capability registration for all 78 Wave 4a daily-driver capabilities.

use std::sync::Arc;

use axp_core::{Error as AxpError, InProcessProviderBuilder};
use serde_json::Value;

use crate::adapter::EngineAdapter;
use crate::server::state::BrowserServerState;

/// Dispatch a Wave 4a daily-driver capability name to its handler if matched.
pub(crate) async fn dispatch_daily_wave4a<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    if let Some(res) = super::media::dispatch_media(state, name, params).await {
        return Some(res);
    }
    if let Some(res) = super::page_actions::dispatch_page_actions(state, name, params).await {
        return Some(res);
    }
    super::frames::dispatch_frames(state, name, params).await
}

/// Register all 78 Wave 4a daily-driver capabilities on `builder`.
pub(crate) fn register_daily_wave4a_capabilities<A: EngineAdapter + 'static>(
    builder: InProcessProviderBuilder,
    state: &Arc<BrowserServerState<A>>,
) -> InProcessProviderBuilder {
    let builder = super::schemas_media::register_media_schemas(builder, state);
    let builder = super::schemas_page_actions::register_page_actions_schemas(builder, state);
    super::schemas_frames::register_frames_schemas(builder, state)
}

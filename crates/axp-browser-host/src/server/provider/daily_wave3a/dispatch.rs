//! Direct dispatch for all 55 Wave 3a daily-driver `browser.devtools.*` capabilities.

use axp_core::Error as AxpError;
use serde_json::Value;

use crate::adapter::EngineAdapter;
use crate::server::state::BrowserServerState;

/// Dispatch a Wave 3a daily-driver capability name to its handler if matched.
pub(crate) async fn dispatch_daily_wave3a<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    name: &str,
    params: &Value,
) -> Option<Result<Value, AxpError>> {
    if let Some(res) = super::panel_console::dispatch_part_a(state, name, params).await {
        return Some(res);
    }
    if let Some(res) = super::debugger::dispatch_debugger(state, name, params).await {
        return Some(res);
    }
    super::emulation_perf::dispatch_emulation_perf(state, name, params).await
}

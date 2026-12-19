//! AXP runtime assembly and Unix-domain socket server helpers.

use std::future::Future;
use std::path::Path;
use std::sync::Arc;

use axp_core::{AxpRuntime, ProviderRegistry};
use axp_proto::EnforcementTier;
use axp_transport::{AppState, ServerPolicy};

use crate::adapter::EngineAdapter;
use crate::error::HostError;
use crate::server::provider::{M1_BROWSER_CAPABILITIES, build_browser_provider};
use crate::server::state::BrowserServerState;
use crate::server::state_provider::BrowserStateProvider;

/// Build an [`AxpRuntime`] populated with the in-process `browser.*` provider and state views.
pub fn build_browser_runtime<A: EngineAdapter + 'static>(
    adapter: Arc<A>,
) -> Result<(AxpRuntime, Arc<BrowserServerState<A>>), HostError> {
    let state = Arc::new(BrowserServerState::new(adapter)?);
    let provider = Arc::new(build_browser_provider(Arc::clone(&state))?);
    let runtime = AxpRuntime::with_registry(ProviderRegistry::new());
    state.set_state_store(runtime.state().clone());
    runtime
        .register_provider(provider)
        .map_err(|err| HostError::Server(err.to_string()))?;
    runtime.state().register_provider(
        "browser",
        Arc::new(BrowserStateProvider::new(Arc::clone(&state))),
    );
    Ok((runtime, state))
}

/// Build an [`AppState`] configured with native AXP v1.0 policy for `axp-browser`.
pub fn build_browser_app_state<A: EngineAdapter + 'static>(
    adapter: Arc<A>,
) -> Result<AppState, HostError> {
    let (runtime, _state) = build_browser_runtime(adapter)?;
    let default_caps: Vec<axp_proto::Capability> = M1_BROWSER_CAPABILITIES
        .iter()
        .map(|cap| axp_proto::Capability(format!("tool:{cap}")))
        .collect();
    let policy = ServerPolicy::default()
        .with_min_protocol_version(axp_proto::PROTOCOL_VERSION)
        .with_allow_dev_none(true)
        .with_allow_in_process_providers(true)
        .with_default_workspace_empty()
        .with_default_sandbox_tier(EnforcementTier::DevNone)
        .with_default_capabilities_wire(&default_caps)
        .map_err(|err| HostError::Server(err.to_string()))?
        .with_title("axp-browser")
        .map_err(|err| HostError::Server(err.to_string()))?
        .with_summary("Standalone Rust browser serving AXP 1.0 natively")
        .map_err(|err| HostError::Server(err.to_string()))?
        .with_mcp_edge(false);
    AppState::with_runtime(runtime)
        .try_with_policy(policy)
        .map_err(|err| HostError::Server(err.to_string()))
}

/// Serve the AXP browser host over a Unix domain socket until process termination.
#[cfg(unix)]
pub async fn serve_browser_unix(socket_path: &Path, app_state: AppState) -> std::io::Result<()> {
    axp_transport::serve_unix(socket_path, app_state).await
}

/// Serve the AXP browser host over a Unix domain socket until `shutdown` resolves.
#[cfg(unix)]
pub async fn serve_browser_unix_with_shutdown<F>(
    socket_path: &Path,
    app_state: AppState,
    shutdown: F,
) -> std::io::Result<()>
where
    F: Future<Output = ()> + Send + 'static,
{
    axp_transport::serve_unix_with_shutdown(socket_path, app_state, shutdown).await
}

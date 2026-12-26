//! AXP runtime assembly and Unix-domain socket server helpers.

#[cfg(unix)]
use std::future::Future;
#[cfg(unix)]
use std::path::Path;
use std::sync::Arc;

use axp_browser_proto::{
    BROWSER_ACT, BROWSER_BATCH, BROWSER_CAPTURE, BROWSER_CLOSE, BROWSER_CONTROL, BROWSER_FIND,
    BROWSER_NAVIGATE, BROWSER_OBSERVE, BROWSER_OPEN, BROWSER_QUERY, BROWSER_TABS, BROWSER_WAIT,
};
use axp_core::{AxpRuntime, ProviderRegistry};
use axp_proto::EnforcementTier;
use axp_transport::{AppState, ServerPolicy};

use crate::adapter::EngineAdapter;
use crate::error::HostError;
use crate::server::provider::{
    BROWSER_CAPABILITIES, SessionScopedBrowserProvider, build_browser_provider,
};
use crate::server::state::{BrowserServerOptions, BrowserServerState};
use crate::server::state_provider::RegisteredStateProvider;

/// Least-privilege capability list granted by default to MCP edge auto-sessions.
///
/// Omits `browser.cookies` and `browser.transfer` unless granted explicitly.
pub const MCP_DEFAULT_BROWSER_CAPABILITIES: &[&str] = &[
    BROWSER_OPEN,
    BROWSER_NAVIGATE,
    BROWSER_TABS,
    BROWSER_OBSERVE,
    BROWSER_FIND,
    BROWSER_QUERY,
    BROWSER_ACT,
    BROWSER_BATCH,
    BROWSER_WAIT,
    BROWSER_CAPTURE,
    BROWSER_CONTROL,
    BROWSER_CLOSE,
];

/// Build an [`AxpRuntime`] populated with the in-process `browser.*` provider and state views.
pub fn build_browser_runtime<A: EngineAdapter + 'static>(
    adapter: Arc<A>,
) -> Result<(AxpRuntime, Arc<BrowserServerState<A>>), HostError> {
    build_browser_runtime_with_options(adapter, BrowserServerOptions::default())
}

/// Build an [`AxpRuntime`] using explicit [`BrowserServerOptions`].
pub fn build_browser_runtime_with_options<A: EngineAdapter + 'static>(
    adapter: Arc<A>,
    options: BrowserServerOptions,
) -> Result<(AxpRuntime, Arc<BrowserServerState<A>>), HostError> {
    let state = Arc::new(BrowserServerState::with_options(adapter, options)?);
    let inner_provider = build_browser_provider(Arc::clone(&state))?;
    let provider = Arc::new(SessionScopedBrowserProvider::new(
        inner_provider,
        Arc::clone(&state),
    ));
    let runtime = AxpRuntime::with_registry(ProviderRegistry::new())
        .with_artifacts(state.artifact_store().clone());
    state.set_state_store(runtime.state().clone());
    runtime
        .register_provider(provider)
        .map_err(|err| HostError::Server(err.to_string()))?;
    runtime.state().register_provider(
        "browser",
        Arc::new(RegisteredStateProvider(Arc::downgrade(&state))),
    );
    Ok((runtime, state))
}

/// Build an [`AppState`] configured with native AXP v1.0 policy for `axp-browser`.
pub fn build_browser_app_state<A: EngineAdapter + 'static>(
    adapter: Arc<A>,
) -> Result<AppState, HostError> {
    build_browser_app_state_with_options(adapter, BrowserServerOptions::default())
}

/// Build an [`AppState`] configured with native AXP v1.0 policy and explicit
/// [`BrowserServerOptions`].
pub fn build_browser_app_state_with_options<A: EngineAdapter + 'static>(
    adapter: Arc<A>,
    options: BrowserServerOptions,
) -> Result<AppState, HostError> {
    build_browser_app_state_and_state_with_options(adapter, options).map(|(app, _)| app)
}

/// Build an [`AppState`] together with its backing [`BrowserServerState`] handle.
pub fn build_browser_app_state_and_state_with_options<A: EngineAdapter + 'static>(
    adapter: Arc<A>,
    mut options: BrowserServerOptions,
) -> Result<(AppState, Arc<BrowserServerState<A>>), HostError> {
    let state_dir = options.state_dir.clone();
    let mcp_edge = options.mcp_edge;
    let mcp_token = if mcp_edge {
        let token = options
            .mcp_bootstrap_token
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .ok_or_else(|| {
                HostError::Server(
                    "mcp_edge requires a non-empty mcp_bootstrap_token (fail-closed)".to_owned(),
                )
            })?
            .to_owned();
        // Force fail-closed agent grant enforcement whenever MCP edge is exposed.
        options.enforce_agent_grants = true;
        Some(token)
    } else {
        None
    };

    let (runtime, state) = build_browser_runtime_with_options(adapter, options)?;
    let (default_sandbox_tier, allow_dev_none) =
        resolve_policy_sandbox_tier(state.sandbox_report());
    let cap_names = if mcp_edge {
        MCP_DEFAULT_BROWSER_CAPABILITIES
    } else {
        BROWSER_CAPABILITIES
    };
    let default_caps: Vec<axp_proto::Capability> = cap_names
        .iter()
        .map(|cap| axp_proto::Capability(format!("tool:{cap}")))
        .collect();
    let mut policy = ServerPolicy::default()
        .with_min_protocol_version(axp_proto::PROTOCOL_VERSION)
        .with_allow_dev_none(allow_dev_none)
        .with_allow_in_process_providers(true)
        .with_default_workspace_empty()
        .with_default_sandbox_tier(default_sandbox_tier)
        .with_default_capabilities_wire(&default_caps)
        .map_err(|err| HostError::Server(err.to_string()))?
        .with_title("axp-browser")
        .map_err(|err| HostError::Server(err.to_string()))?
        .with_summary("Standalone Rust browser serving AXP 1.0 natively")
        .map_err(|err| HostError::Server(err.to_string()))?
        .with_mcp_edge(mcp_edge)
        .with_allow_unauthenticated_mcp_auto_session(false);
    if let Some(dir) = state_dir {
        policy = policy.with_state_dir(Some(dir));
    }
    if let Some(token) = mcp_token {
        policy = policy
            .with_bootstrap_token(&token)
            .map_err(|err| HostError::Server(err.to_string()))?;
    }
    let app_state = AppState::with_runtime(runtime)
        .try_with_policy(policy)
        .map_err(|err| HostError::Server(err.to_string()))?;
    Ok((app_state, state))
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

fn resolve_policy_sandbox_tier(
    report: Option<&axp_browser_sandbox::SandboxReport>,
) -> (EnforcementTier, bool) {
    let Some(report) = report else {
        return (EnforcementTier::DevNone, true);
    };
    let (_granted_tier, enforced_by) = axp_browser_sandbox::sandbox_enforcement_tier(report);
    if !report.degraded && enforced_by == "os" {
        (EnforcementTier::KernelLsm, false)
    } else {
        (EnforcementTier::DevNone, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axp_browser_sandbox::{LandlockStatus, SandboxBackendKind, SandboxReport};

    fn sample_report(landlock_status: Option<LandlockStatus>, degraded: bool) -> SandboxReport {
        SandboxReport {
            backend: SandboxBackendKind::Linux,
            landlock_status,
            degraded,
            stages_applied: Vec::new(),
            seccomp_instructions: 0,
        }
    }

    #[test]
    fn policy_tier_defaults_to_dev_none_without_report() {
        assert_eq!(
            resolve_policy_sandbox_tier(None),
            (EnforcementTier::DevNone, true)
        );
    }

    #[test]
    fn policy_tier_uses_kernel_lsm_when_os_enforced() {
        let full = sample_report(Some(LandlockStatus::FullyEnforced), false);
        assert_eq!(
            resolve_policy_sandbox_tier(Some(&full)),
            (EnforcementTier::KernelLsm, false)
        );

        let partial = sample_report(Some(LandlockStatus::PartiallyEnforced), false);
        assert_eq!(
            resolve_policy_sandbox_tier(Some(&partial)),
            (EnforcementTier::KernelLsm, false)
        );
    }

    #[test]
    fn policy_tier_falls_back_to_dev_none_when_degraded_or_unenforced() {
        let degraded = sample_report(Some(LandlockStatus::Unsupported), true);
        assert_eq!(
            resolve_policy_sandbox_tier(Some(&degraded)),
            (EnforcementTier::DevNone, true)
        );

        let unsupported = sample_report(Some(LandlockStatus::Unsupported), false);
        assert_eq!(
            resolve_policy_sandbox_tier(Some(&unsupported)),
            (EnforcementTier::DevNone, true)
        );
    }
}

//! Task-local active agent session scoping and transport capability synchronization.

use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::sync::Arc;

use axp_browser_proto::{
    ALL_BROWSER_CAPABILITIES, AgentGrantScope, BROWSER_ACT, BROWSER_BATCH, BROWSER_CAPTURE,
    BROWSER_DEVTOOLS, BROWSER_DIAGNOSTICS, BROWSER_FIND, BROWSER_OBSERVE, BROWSER_QUERY,
    BROWSER_WAIT, ModalityKind,
};
use axp_core::{
    CapabilityListing, CapabilitySet, ExecutionTrust, InProcessFuture, InProcessProvider,
    InvocationContext, Provider, ResolvedCommand, RuntimeCapability,
};
use axp_proto::CapabilityDetail;
use serde_json::Value;

use crate::adapter::EngineAdapter;
use crate::error::HostError;
use crate::server::provider::mutation_safety::map_host_err;
use crate::server::state::BrowserServerState;

/// Tracks runtime `u64` agent session IDs assigned to transport AXP sessions and their
/// last-synchronized negotiated browser capability sets.
#[derive(Debug)]
pub(crate) struct TransportSessionTable {
    next_id: u64,
    sessions: HashMap<String, (u64, BTreeSet<String>)>,
}

impl Default for TransportSessionTable {
    fn default() -> Self {
        Self {
            next_id: 2,
            sessions: HashMap::new(),
        }
    }
}

/// Bind `axp_session_id` to a runtime `u64` agent session ID and synchronize its negotiated
/// `tool:<browser.*>` capabilities from `effective_caps` into `state.subsystems().agent_grants()`.
///
/// Transport sessions are allocated IDs starting at `2` so they never collide with the
/// direct in-process session (`1`). Existing sessions only update their grant scope when
/// the negotiated capability set changes, preserving action counters and per-tab grants.
fn sync_transport_session_grants<A: EngineAdapter + 'static>(
    state: &BrowserServerState<A>,
    axp_session_id: &str,
    effective_caps: &CapabilitySet,
) -> Result<u64, HostError> {
    let negotiated: BTreeSet<String> = effective_caps
        .grants()
        .iter()
        .filter_map(|grant| match grant {
            RuntimeCapability::Tool(name) if ALL_BROWSER_CAPABILITIES.contains(&name.as_str()) => {
                Some(name.clone())
            }
            _ => None,
        })
        .collect();

    let (runtime_id, needs_sync) = {
        let mut table = state
            .transport_sessions
            .lock()
            .map_err(|_| HostError::Server("transport_sessions lock poisoned".to_owned()))?;
        if let Some((id, prev_caps)) = table.sessions.get_mut(axp_session_id) {
            if *prev_caps == negotiated {
                (*id, false)
            } else {
                *prev_caps = negotiated.clone();
                (*id, true)
            }
        } else {
            let id = table.next_id;
            table.next_id += 1;
            table
                .sessions
                .insert(axp_session_id.to_owned(), (id, negotiated.clone()));
            (id, true)
        }
    };

    if needs_sync {
        let mut scope = AgentGrantScope::default();
        scope
            .allowed_profiles
            .insert(state.default_profile_id().to_owned());
        scope.modalities = derive_modalities_for_capabilities(&negotiated);
        scope.capabilities = negotiated;
        state
            .subsystems()
            .agent_grants()
            .lock()
            .map_err(|_| HostError::Server("agent_grants lock poisoned".to_owned()))?
            .grant_session(runtime_id, scope);
    }
    Ok(runtime_id)
}

tokio::task_local! {
    static ACTIVE_AGENT_SESSION_ID: u64;
}

/// Return the active task-local agent session identifier, or `fallback` when none is bound.
#[must_use]
pub(crate) fn current_agent_session_id(fallback: u64) -> u64 {
    ACTIVE_AGENT_SESSION_ID
        .try_with(|&id| id)
        .unwrap_or(fallback)
}

/// Execute `fut` with `session_id` bound as the active agent session for grant checks.
pub(crate) async fn scope_agent_session<F: Future>(session_id: u64, fut: F) -> F::Output {
    ACTIVE_AGENT_SESSION_ID.scope(session_id, fut).await
}

/// Derive independent [`ModalityKind`] grants from a set of negotiated `browser.*` capabilities.
///
/// Only grants modalities required by the capabilities actually present in `capabilities`.
#[must_use]
pub(crate) fn derive_modalities_for_capabilities(
    capabilities: &BTreeSet<String>,
) -> BTreeSet<ModalityKind> {
    let mut modalities = BTreeSet::new();
    let has_semantic = [
        BROWSER_OBSERVE,
        BROWSER_FIND,
        BROWSER_QUERY,
        BROWSER_ACT,
        BROWSER_BATCH,
        BROWSER_WAIT,
    ]
    .iter()
    .any(|cap| capabilities.contains(*cap));
    if has_semantic {
        modalities.insert(ModalityKind::Semantic);
    }
    if capabilities.contains(BROWSER_CAPTURE) {
        modalities.insert(ModalityKind::Image);
    }
    let has_events = [
        BROWSER_OBSERVE,
        BROWSER_WAIT,
        BROWSER_DEVTOOLS,
        BROWSER_DIAGNOSTICS,
    ]
    .iter()
    .any(|cap| capabilities.contains(*cap));
    if has_events {
        modalities.insert(ModalityKind::Events);
    }
    modalities
}

/// [`Provider`] wrapper around [`InProcessProvider`] that binds each transport session's
/// negotiated `effective_capabilities` into `state.subsystems().agent_grants()` before
/// invoking any `browser.*` handler.
pub(crate) struct SessionScopedBrowserProvider<A: EngineAdapter + 'static> {
    inner: InProcessProvider,
    state: Arc<BrowserServerState<A>>,
}

impl<A: EngineAdapter + 'static> std::fmt::Debug for SessionScopedBrowserProvider<A> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionScopedBrowserProvider")
            .field("id", &self.inner.id())
            .finish_non_exhaustive()
    }
}

impl<A: EngineAdapter + 'static> SessionScopedBrowserProvider<A> {
    /// Wrap an in-process `browser` provider with per-session grant synchronization.
    #[must_use]
    pub(crate) fn new(inner: InProcessProvider, state: Arc<BrowserServerState<A>>) -> Self {
        Self { inner, state }
    }
}

impl<A: EngineAdapter + 'static> Provider for SessionScopedBrowserProvider<A> {
    fn id(&self) -> &str {
        self.inner.id()
    }

    fn index(&self) -> axp_core::Result<Vec<CapabilityListing>> {
        self.inner.index()
    }

    fn describe(&self, local_name: &str) -> axp_core::Result<CapabilityDetail> {
        self.inner.describe(local_name)
    }

    fn resolve(&self, local_name: &str, params: &Value) -> axp_core::Result<ResolvedCommand> {
        self.inner.resolve(local_name, params)
    }

    fn trust(&self) -> ExecutionTrust {
        self.inner.trust()
    }

    fn invoke_in_process<'a>(
        &'a self,
        local_name: &'a str,
        params: &'a Value,
        ctx: InvocationContext,
    ) -> InProcessFuture<'a> {
        let state = Arc::clone(&self.state);
        let axp_session_id = ctx.session_id.0.clone();
        let effective_caps = ctx.effective_capabilities.clone();
        Box::pin(async move {
            let runtime_session_id =
                sync_transport_session_grants(&state, &axp_session_id, &effective_caps)
                    .map_err(map_host_err)?;
            scope_agent_session(
                runtime_session_id,
                self.inner.invoke_in_process(local_name, params, ctx),
            )
            .await
        })
    }
}

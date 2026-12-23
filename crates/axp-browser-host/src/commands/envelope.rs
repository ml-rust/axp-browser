//! Shared command envelopes, actor context, execution options, and result structs.

use axp_browser_proto::ControlOwner;
use serde::{Deserialize, Serialize};

use crate::adapter::EngineAdapter;
use crate::error::HostError;
use crate::server::state::{BrowserServerState, TabRecord};

/// Actor that originated a browser command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActorContext {
    /// Human user operating native viewer, keyboard, pointer, or assistive tech.
    Human,
    /// Automated agent operating an authenticated AXP session.
    Agent {
        /// Identifier of the originating AXP session.
        session_id: u64,
    },
    /// Internal host subsystem action (recovery, startup, teardown).
    System,
}

/// Execution guards applied uniformly across browser commands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExecOptions {
    /// When `true`, validate preconditions without mutating state, calling the
    /// adapter, bumping revision, or storing an idempotency key.
    pub dry_run: bool,
    /// Optional optimistic concurrency check against the authoritative host revision.
    pub expected_revision: Option<u64>,
    /// Optional client-supplied idempotency key replaying exact outcomes on retry.
    pub idempotency_key: Option<String>,
}

/// Authoritative outcome returned by tab creation, activation, and listing commands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabCommandResult {
    /// Host-assigned tab identifier (`0` on `dry_run` creation previews).
    pub tab_id: u64,
    /// Owning window identifier.
    pub window_id: u64,
    /// Owning profile identifier.
    pub profile_id: String,
    /// Root frame identifier (`0` on `dry_run` creation previews).
    pub frame_id: u64,
    /// Active document epoch for the root frame.
    pub document_epoch: u64,
    /// Committed or previewed URL string.
    pub url: String,
    /// Whether this tab is the active tab in its window.
    pub active: bool,
    /// Authoritative host state revision after the command (or current on `dry_run`).
    pub revision: u64,
    /// Whether this result is a non-mutating `dry_run` preview.
    pub dry_run: bool,
}

/// Authoritative outcome returned by [`BrowserCommandService::close_tab`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloseTabResult {
    /// Target tab identifier.
    pub tab_id: u64,
    /// Whether the tab was actually closed (`false` on `dry_run`).
    pub closed: bool,
    /// Next active tab identifier remaining in the closed tab's window, if any.
    pub next_active_tab_id: Option<u64>,
    /// Authoritative host state revision after the command (or current on `dry_run`).
    pub revision: u64,
    /// Whether this result is a non-mutating `dry_run` preview.
    pub dry_run: bool,
}

/// Authoritative outcome returned by navigation commands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NavCommandResult {
    /// Target tab identifier.
    pub tab_id: u64,
    /// Active root frame identifier after navigation.
    pub frame_id: u64,
    /// Active document epoch after navigation.
    pub document_epoch: u64,
    /// Committed or previewed URL string.
    pub url: String,
    /// Whether stepping backward in tab history is possible.
    pub can_go_back: bool,
    /// Whether stepping forward in tab history is possible.
    pub can_go_forward: bool,
    /// Authoritative host state revision after the command (or current on `dry_run`).
    pub revision: u64,
    /// Whether this result is a non-mutating `dry_run` preview.
    pub dry_run: bool,
}

/// Borrowed façade over [`BrowserServerState`] exposing authoritative browser commands.
pub struct BrowserCommandService<'a, A: EngineAdapter + 'static> {
    pub(crate) state: &'a BrowserServerState<A>,
}

impl<'a, A: EngineAdapter + 'static> BrowserCommandService<'a, A> {
    /// Construct a new command service bound to `state`.
    #[must_use]
    pub const fn new(state: &'a BrowserServerState<A>) -> Self {
        Self { state }
    }

    pub(crate) fn check_expected_revision(&self, opts: &ExecOptions) -> Result<(), HostError> {
        if let Some(expected) = opts.expected_revision {
            let actual = self.state.revision();
            if expected != actual {
                return Err(HostError::RevisionConflict { expected, actual });
            }
        }
        Ok(())
    }

    pub(crate) fn check_expected_uri_revision(
        &self,
        uri: &str,
        opts: &ExecOptions,
    ) -> Result<(), HostError> {
        if let Some(expected) = opts.expected_revision {
            let actual = self.state.uri_revision(uri);
            if expected != actual {
                return Err(HostError::RevisionConflict { expected, actual });
            }
        }
        Ok(())
    }

    pub(crate) fn check_actor_control(
        &self,
        actor: &ActorContext,
        tab: &TabRecord,
    ) -> Result<(), HostError> {
        if matches!(actor, ActorContext::Agent { .. }) && tab.arbiter.owner() == ControlOwner::Human
        {
            return Err(HostError::HumanControlActive {
                generation: tab.arbiter.control_generation(),
            });
        }
        Ok(())
    }

    pub(crate) fn lookup_idempotency<T: serde::de::DeserializeOwned>(
        &self,
        opts: &ExecOptions,
        digest: &str,
    ) -> Result<Option<T>, HostError> {
        if opts.dry_run {
            return Ok(None);
        }
        let Some(key) = opts.idempotency_key.as_deref() else {
            return Ok(None);
        };
        let store = self
            .state
            .command_idempotency
            .lock()
            .map_err(|_| HostError::Server("command idempotency mutex poisoned".to_owned()))?;
        let Some(value) = store.lookup(key, digest)? else {
            return Ok(None);
        };
        serde_json::from_value(value.clone())
            .map(Some)
            .map_err(|err| HostError::Server(format!("idempotency replay decode failed: {err}")))
    }

    pub(crate) fn record_idempotency<T: Serialize>(
        &self,
        opts: &ExecOptions,
        digest: String,
        outcome: &T,
    ) -> Result<(), HostError> {
        if opts.dry_run {
            return Ok(());
        }
        let Some(key) = opts.idempotency_key.clone() else {
            return Ok(());
        };
        let value = serde_json::to_value(outcome)
            .map_err(|err| HostError::Server(format!("idempotency encode failed: {err}")))?;
        let mut store = self
            .state
            .command_idempotency
            .lock()
            .map_err(|_| HostError::Server("command idempotency mutex poisoned".to_owned()))?;
        store.record(key, digest, value);
        Ok(())
    }
}

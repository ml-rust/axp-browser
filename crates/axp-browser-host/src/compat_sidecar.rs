//! Strictly optional, separately-installable compatibility sidecar adapter.
//!
//! Keeps zero Chromium build dependencies in `axp-browser` while enforcing
//! regular-file checks, explicit per-origin user opt-in, fresh-session isolation,
//! and receipt fencing when switching from `Core` to `Compat`.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use axp_browser_proto::{CompatSwitchFencingOutcome, EngineBackendKind, MissingCapabilityEvent};

use crate::backend_router::{BackendUsageMetrics, CompatOptInResult, EngineBackendRouter};
use crate::error::HostError;
use crate::receipts::ReceiptLedger;

/// Configuration for an optional external compatibility sidecar binary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompatSidecarConfig {
    /// Filesystem path to the separately-installed sidecar executable.
    pub binary_path: PathBuf,
    /// Optional command-line arguments passed when launching the sidecar.
    pub args: Vec<String>,
    /// Bounded timeout for sidecar startup readiness checks.
    pub startup_timeout: Duration,
}

impl CompatSidecarConfig {
    /// Create a sidecar configuration pointing at `binary_path`.
    pub fn new(binary_path: impl Into<PathBuf>) -> Self {
        Self {
            binary_path: binary_path.into(),
            args: Vec::new(),
            startup_timeout: Duration::from_secs(10),
        }
    }

    /// Append command-line arguments passed to the sidecar process.
    #[must_use]
    pub fn with_args(mut self, args: Vec<String>) -> Self {
        self.args = args;
        self
    }

    /// Override the startup readiness timeout.
    #[must_use]
    pub const fn with_startup_timeout(mut self, startup_timeout: Duration) -> Self {
        self.startup_timeout = startup_timeout;
        self
    }
}

/// Optional adapter guarding access to a separately-installed `Compat` sidecar.
#[derive(Debug)]
pub struct CompatSidecarAdapter {
    config: CompatSidecarConfig,
    router: EngineBackendRouter,
}

impl CompatSidecarAdapter {
    /// Construct a [`CompatSidecarAdapter`] after checking that the configured
    /// binary exists and is a regular, non-symlink file.
    pub fn new(config: CompatSidecarConfig) -> Result<Self, HostError> {
        validate_sidecar_binary(&config.binary_path)?;
        let router = EngineBackendRouter::new(Some(config.binary_path.clone()));
        Ok(Self { config, router })
    }

    /// Return the adapter configuration.
    #[must_use]
    pub const fn config(&self) -> &CompatSidecarConfig {
        &self.config
    }

    /// Borrow the underlying [`EngineBackendRouter`].
    #[must_use]
    pub const fn router(&self) -> &EngineBackendRouter {
        &self.router
    }

    /// Mutably borrow the underlying [`EngineBackendRouter`].
    pub const fn router_mut(&mut self) -> &mut EngineBackendRouter {
        &mut self.router
    }

    /// Route `(profile_id, origin)` between `Core` and `Compat`.
    #[must_use]
    pub fn route(&self, profile_id: &str, origin: &str) -> EngineBackendKind {
        self.router.route(profile_id, origin)
    }

    /// Record an explicit per-origin user opt-in to the `Compat` sidecar.
    pub fn opt_in_origin(
        &mut self,
        profile_id: &str,
        origin: &str,
        user_explicitly_confirmed: bool,
        has_authenticated_session: bool,
    ) -> Result<CompatOptInResult, HostError> {
        validate_sidecar_binary(&self.config.binary_path)?;
        self.router.opt_in_compat(
            profile_id,
            origin,
            user_explicitly_confirmed,
            has_authenticated_session,
        )
    }

    /// Revoke a previous `Compat` opt-in for `(profile_id, origin)`.
    pub fn revoke_origin(&mut self, profile_id: &str, origin: &str) -> bool {
        self.router.revoke_compat_opt_in(profile_id, origin)
    }

    /// Opt in `(profile_id, origin)` to `Compat` and fence active in-flight receipts.
    ///
    /// Transitions every `Dispatched` receipt in `in_flight_op_ids` to
    /// `ActionStatus::OutcomeUnknown` and bumps the document epoch so stale
    /// pre-switch `OpaqueRef` handles fail closed.
    #[allow(clippy::too_many_arguments)]
    pub fn switch_to_compat(
        &mut self,
        profile_id: &str,
        origin: &str,
        user_explicitly_confirmed: bool,
        has_authenticated_session: bool,
        ledger: &ReceiptLedger,
        current_document_epoch: u64,
        in_flight_op_ids: &[String],
    ) -> Result<(CompatOptInResult, CompatSwitchFencingOutcome), HostError> {
        let opt_in = self.opt_in_origin(
            profile_id,
            origin,
            user_explicitly_confirmed,
            has_authenticated_session,
        )?;
        let fencing = EngineBackendRouter::fence_backend_switch(
            ledger,
            current_document_epoch,
            in_flight_op_ids,
        )?;
        Ok((opt_in, fencing))
    }

    /// Record a missing `Core` engine capability locally without network telemetry.
    pub fn record_missing_capability(
        &mut self,
        origin: &str,
        capability: &str,
        timestamp_epoch_secs: u64,
    ) {
        self.router
            .record_missing_capability(origin, capability, timestamp_epoch_secs);
    }

    /// Return a FIFO snapshot of locally recorded missing-capability events.
    #[must_use]
    pub fn missing_capabilities(&self) -> Vec<MissingCapabilityEvent> {
        self.router.missing_capabilities()
    }

    /// Return separate `Core` and `Compat` navigation metrics.
    #[must_use]
    pub const fn metrics(&self) -> BackendUsageMetrics {
        self.router.metrics()
    }
}

fn validate_sidecar_binary(path: &Path) -> Result<(), HostError> {
    let meta = fs::symlink_metadata(path).map_err(|err| {
        HostError::InvalidInput(format!(
            "compat sidecar binary not installed: {} ({err})",
            path.display()
        ))
    })?;
    let file_type = meta.file_type();
    if file_type.is_symlink() {
        return Err(HostError::InvalidInput(format!(
            "compat sidecar binary not installed: symlink rejected at {}",
            path.display()
        )));
    }
    if !file_type.is_file() {
        return Err(HostError::InvalidInput(format!(
            "compat sidecar binary not installed: non-regular file at {}",
            path.display()
        )));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 == 0 {
            return Err(HostError::InvalidInput(format!(
                "compat sidecar binary not installed: not executable at {}",
                path.display()
            )));
        }
    }
    Ok(())
}

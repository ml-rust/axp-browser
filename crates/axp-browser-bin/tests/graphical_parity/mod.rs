//! Cross-mode graphical parity integration tests covering all 40 AXP browser operations.
//!
//! Each domain module exercises the authoritative `BrowserServerState` / capability dispatch
//! path and asserts that graphical-facing state projections (`build_state_snapshot`,
//! `desktop_tabs_snapshot`, `HostEvent::StateChanged`, `ControlRegistry`, and
//! `ShellControlCommand` wire framing) reflect the exact same state without shadow drift.

mod bookmarks_history_groups;
mod core_nav_tabs;
mod interaction_query;
mod privacy_downloads_perms;
mod subsystems_observe_recovery;
mod ui_chrome_windows_settings;

use std::num::NonZeroU32;
use std::sync::Arc;

use axp_browser_host::{
    BrowserServerOptions, BrowserServerState, CredentialVault, InProcessTestAdapter,
    ProfileRegistry, derive_key_pbkdf2, dispatch_browser_capability,
};
use axp_browser_proto::{
    HostEvent, ShellControlCommand, decode_control_frame, encode_control_frame,
};
use serde_json::Value;

pub(crate) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Shared test harness pairing an authoritative `BrowserServerState` with its `HostEvent` stream.
pub(crate) struct ParityHarness {
    pub(crate) state: Arc<BrowserServerState<InProcessTestAdapter>>,
    pub(crate) event_rx: tokio::sync::mpsc::Receiver<HostEvent>,
}

impl ParityHarness {
    pub(crate) fn new() -> TestResult<Self> {
        let adapter = Arc::new(InProcessTestAdapter::new());
        let (event_tx, event_rx) = tokio::sync::mpsc::channel(128);
        let mut options = BrowserServerOptions::insecure_for_tests();
        options.download_event_tx = Some(event_tx);
        options.profile_registry = Some(Arc::new(ProfileRegistry::in_memory("default")?));
        let state = Arc::new(BrowserServerState::with_options(adapter, options)?);
        let iterations = NonZeroU32::new(1_000).ok_or("nonzero pbkdf2 iterations")?;
        let key = derive_key_pbkdf2(b"parity-test-passphrase", b"axp-parity-salt", iterations);
        let vault = Arc::new(CredentialVault::in_memory(key)?);
        state.subsystems().set_vault(Some(vault))?;
        Ok(Self { state, event_rx })
    }

    pub(crate) async fn call(&self, cap: &str, params: Value) -> TestResult<Value> {
        Ok(dispatch_browser_capability(&self.state, cap, &params).await?)
    }

    pub(crate) async fn snapshot_json(&self, uri: &str) -> TestResult<Value> {
        let raw = self
            .state
            .build_state_snapshot(uri)
            .await
            .ok_or_else(|| format!("missing state snapshot for `{uri}`"))?;
        Ok(serde_json::from_str(&raw)?)
    }

    pub(crate) fn drain_events(&mut self) -> Vec<HostEvent> {
        let mut out = Vec::new();
        while let Ok(ev) = self.event_rx.try_recv() {
            out.push(ev);
        }
        out
    }

    pub(crate) fn assert_state_changed(events: &[HostEvent], expected_uri: &str) {
        let matched = events.iter().any(|ev| {
            matches!(ev, HostEvent::StateChanged { uri, revision } if uri == expected_uri && *revision > 0)
        });
        assert!(
            matched,
            "expected HostEvent::StateChanged for `{expected_uri}` with revision > 0, got: {events:?}"
        );
    }

    pub(crate) fn roundtrip_shell_cmd(
        cmd: &ShellControlCommand,
    ) -> TestResult<ShellControlCommand> {
        let frame = encode_control_frame(cmd)?;
        Ok(decode_control_frame(&frame)?)
    }
}

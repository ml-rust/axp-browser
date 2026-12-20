//! Lazy `axp_core::StateProvider` exposing `browser://tabs/{tab_id}/{summary,rev,metrics}`.

use std::sync::Arc;

use axp_browser_sandbox::{LandlockStatus, SandboxReport};
use axp_core::StateProvider;
use axp_proto::{StateEntry, StateSummary};
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::state::BrowserServerState;

const TABS_URI_PREFIX: &str = "browser://tabs/";

fn sandbox_report_json(report: Option<&SandboxReport>) -> Value {
    let Some(report) = report else {
        return Value::Null;
    };
    let landlock_status = report.landlock_status.map(|status| match status {
        LandlockStatus::FullyEnforced => "fully_enforced",
        LandlockStatus::PartiallyEnforced => "partially_enforced",
        LandlockStatus::Unsupported => "unsupported",
    });
    json!({
        "backend": report.backend.as_str(),
        "landlock_status": landlock_status,
        "degraded": report.degraded,
        "stages_applied": report.stages_applied,
        "seccomp_instructions": report.seccomp_instructions,
    })
}

/// Lazy state provider serving per-tab summary, revision, and metrics views over `state.*`.
pub struct BrowserStateProvider<A: EngineAdapter + 'static> {
    state: Arc<BrowserServerState<A>>,
}

impl<A: EngineAdapter + 'static> BrowserStateProvider<A> {
    /// Create a new [`BrowserStateProvider`] backed by `state`.
    #[must_use]
    pub fn new(state: Arc<BrowserServerState<A>>) -> Self {
        Self { state }
    }
}

impl<A: EngineAdapter + 'static> StateProvider for BrowserStateProvider<A> {
    fn list(&self, prefix: Option<&str>) -> Vec<StateSummary> {
        let mut out = Vec::new();
        for snap in self.state.list_snapshots() {
            let summary_uri = format!("{TABS_URI_PREFIX}{}/summary", snap.tab_id);
            let rev_uri = format!("{TABS_URI_PREFIX}{}/rev", snap.tab_id);
            let metrics_uri = format!("{TABS_URI_PREFIX}{}/metrics", snap.tab_id);
            for uri in [summary_uri, rev_uri, metrics_uri] {
                if prefix.is_none_or(|p| uri.starts_with(p)) {
                    out.push(StateSummary::new(uri, "application/json", snap.revision));
                }
            }
        }
        out
    }

    fn read(&self, uri: &str) -> Option<StateEntry> {
        let rest = uri.strip_prefix(TABS_URI_PREFIX)?;
        let (tab_str, leaf) = rest.split_once('/')?;
        let tab_id: u64 = tab_str.parse().ok()?;
        let snap = self.state.get_snapshot(tab_id)?;
        let value = match leaf {
            "summary" => json!({
                "tab_id": snap.tab_id,
                "profile_id": snap.profile_id,
                "frame_id": snap.root_frame_id,
                "origin_id": snap.origin_id,
                "document_epoch": snap.document_epoch,
                "url": snap.url,
                "mutation_seq": snap.mutation_seq,
                "cursor": snap.cursor,
                "control_generation": snap.control_generation,
            }),
            "rev" => json!({
                "tab_id": snap.tab_id,
                "revision": snap.revision,
                "document_epoch": snap.document_epoch,
                "mutation_seq": snap.mutation_seq,
                "cursor": snap.cursor,
            }),
            "metrics" => json!({
                "tab_id": snap.tab_id,
                "profile_id": snap.profile_id,
                "sandbox": sandbox_report_json(self.state.sandbox_report()),
            }),
            _ => return None,
        };
        Some(StateEntry::new(
            uri.to_owned(),
            "application/json",
            snap.revision,
            value,
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex as StdMutex};

    use axp_browser_sandbox::SandboxBackendKind;

    use super::*;
    use crate::adapter::InProcessTestAdapter;
    use crate::control::{ControlArbiter, TabInFlightTracker};
    use crate::server::state::{BrowserServerOptions, TabRecord};
    use axp_browser_proto::{DiscardBlockers, TabLifecycleState};

    async fn seed_tab(state: &BrowserServerState<InProcessTestAdapter>, tab_id: u64) {
        state
            .upsert_tab(TabRecord {
                tab_id,
                profile_id: "default".to_owned(),
                root_frame_id: 1,
                origin_id: 1,
                document_epoch: 1,
                url: "https://example.test/".to_owned(),
                mutation_seq: 1,
                cursor: 1,
                viewport_rev: 0,
                arbiter: ControlArbiter::default(),
                in_flight: Arc::new(StdMutex::new(TabInFlightTracker::default())),
                surface_token: None,
                lifecycle_state: TabLifecycleState::Active,
                discard_blockers: DiscardBlockers::empty(),
            })
            .await;
    }

    #[tokio::test]
    async fn metrics_uri_surfaces_null_without_sandbox_report() {
        let state = Arc::new(
            BrowserServerState::new(Arc::new(InProcessTestAdapter::new())).expect("state"),
        );
        seed_tab(&state, 42).await;
        let provider = BrowserStateProvider::new(state);

        let listed: Vec<String> = provider
            .list(Some("browser://tabs/42/"))
            .into_iter()
            .map(|item| item.uri)
            .collect();
        assert!(listed.contains(&"browser://tabs/42/metrics".to_owned()));

        let entry = provider
            .read("browser://tabs/42/metrics")
            .expect("metrics entry");
        assert_eq!(entry.value["tab_id"], 42);
        assert_eq!(entry.value["profile_id"], "default");
        assert!(entry.value["sandbox"].is_null());
    }

    #[tokio::test]
    async fn metrics_uri_surfaces_sandbox_report_fields() {
        let report = SandboxReport {
            backend: SandboxBackendKind::Linux,
            degraded: true,
            stages_applied: vec!["unshare_namespaces", "install_seccomp"],
            landlock_status: Some(LandlockStatus::Unsupported),
            seccomp_instructions: 128,
        };
        let options = BrowserServerOptions {
            sandbox_report: Some(report),
            ..BrowserServerOptions::default()
        };
        let state = Arc::new(
            BrowserServerState::with_options(Arc::new(InProcessTestAdapter::new()), options)
                .expect("state"),
        );
        seed_tab(&state, 7).await;
        let provider = BrowserStateProvider::new(state);

        let entry = provider
            .read("browser://tabs/7/metrics")
            .expect("metrics entry");
        assert_eq!(entry.value["sandbox"]["backend"], "linux");
        assert_eq!(entry.value["sandbox"]["landlock_status"], "unsupported");
        assert_eq!(entry.value["sandbox"]["degraded"], true);
        assert_eq!(
            entry.value["sandbox"]["stages_applied"],
            json!(["unshare_namespaces", "install_seccomp"])
        );
        assert_eq!(entry.value["sandbox"]["seccomp_instructions"], 128);
    }
}

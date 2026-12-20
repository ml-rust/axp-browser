//! Lazy `axp_core::StateProvider` exposing `browser://tabs/{tab_id}/{summary,rev}`.

use std::sync::Arc;

use axp_core::StateProvider;
use axp_proto::{StateEntry, StateSummary};
use serde_json::json;

use crate::adapter::EngineAdapter;
use crate::server::state::BrowserServerState;

const TABS_URI_PREFIX: &str = "browser://tabs/";

/// Lazy state provider serving per-tab summary and revision views over `state.*`.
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
            for uri in [summary_uri, rev_uri] {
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

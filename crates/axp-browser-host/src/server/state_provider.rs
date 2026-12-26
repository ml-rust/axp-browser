//! Lazy `axp_core::StateProvider` exposing canonical `state://` URIs for host and tabs.

use std::collections::BTreeMap;
use std::pin::pin;
use std::sync::{Arc, Weak};
use std::task::{Context, Poll, Waker};

use axp_browser_proto::ControlOwner;
use axp_browser_sandbox::{LandlockStatus, SandboxReport, sandbox_enforcement_tier};
use axp_core::StateProvider;
use axp_proto::{StateEntry, StateSummary};
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::commands::{
    AI_URI, COOKIES_URI, CREDENTIALS_URI, DiagnosticsSummary, PROMPTS_URI, RECOVERY_URI, SYNC_URI,
    TAB_GROUPS_URI, WORKSPACES_URI, presentation_mode_label,
};
use crate::error::HostError;
use crate::frame_tree::FrameEntry;
use crate::server::frame_scope::{MAX_OBSERVE_FRAME_DEPTH, MAX_OBSERVE_FRAMES};
use crate::server::state::BrowserServerState;

pub(super) const PRESENCE_URI: &str = "state://host/presence";
pub(super) const TABS_LIST_URI: &str = "state://browser/tabs";
pub(crate) const UI_URI: &str = "state://browser/ui";
const SESSION_URI: &str = "state://browser/session";
const WINDOWS_URI: &str = "state://browser/windows";
pub(crate) const BOOKMARKS_URI: &str = "state://browser/bookmarks";
const HISTORY_URI: &str = "state://browser/history";
const DOWNLOADS_URI: &str = "state://browser/downloads";
const PERMISSIONS_URI: &str = "state://browser/permissions";
const PROFILES_URI: &str = "state://browser/profiles";
pub(crate) const SETTINGS_URI: &str = "state://browser/settings";
const FRAMES_URI: &str = "state://browser/frames";
const DIAGNOSTICS_URI: &str = "state://browser/diagnostics";
const EXTENSIONS_URI: &str = "state://browser/extensions";
pub(crate) const TRANSFERS_URI: &str = "state://browser/transfers";
pub(super) const TABS_URI_PREFIX: &str = "state://browser/tabs/";
pub(super) const TAB_LEAVES: [&str; 5] = ["summary", "rev", "metrics", "console", "network"];

fn sandbox_report_json(report: Option<&SandboxReport>) -> Value {
    let Some(report) = report else {
        return Value::Null;
    };
    let landlock_status = report.landlock_status.map(|status| match status {
        LandlockStatus::FullyEnforced => "fully_enforced",
        LandlockStatus::PartiallyEnforced => "partially_enforced",
        LandlockStatus::Unsupported => "unsupported",
    });
    let (granted_tier, enforced_by) = sandbox_enforcement_tier(report);
    json!({
        "backend": report.backend.as_str(),
        "landlock_status": landlock_status,
        "degraded": report.degraded,
        "granted_tier": granted_tier,
        "enforced_by": enforced_by,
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

/// [`BrowserStateProvider`] registered with the runtime, without keeping the server state alive.
///
/// The server state holds the runtime's state store. A strong reference back from that store
/// would mean neither is ever dropped, and with them the renderers and temporary directories.
pub(super) struct RegisteredStateProvider<A: EngineAdapter + 'static>(
    pub(super) Weak<BrowserServerState<A>>,
);

impl<A: EngineAdapter + 'static> RegisteredStateProvider<A> {
    fn provider(&self) -> Option<BrowserStateProvider<A>> {
        self.0.upgrade().map(BrowserStateProvider::new)
    }
}

impl<A: EngineAdapter + 'static> StateProvider for RegisteredStateProvider<A> {
    fn list(&self, prefix: Option<&str>) -> Vec<StateSummary> {
        self.provider()
            .map(|provider| provider.list(prefix))
            .unwrap_or_default()
    }

    fn read(&self, uri: &str) -> Option<StateEntry> {
        self.provider()?.read(uri)
    }
}

impl<A: EngineAdapter + 'static> StateProvider for BrowserStateProvider<A> {
    fn list(&self, prefix: Option<&str>) -> Vec<StateSummary> {
        let snaps = self.state.list_snapshots();
        let mut out = Vec::new();
        for uri in [
            PRESENCE_URI,
            TABS_LIST_URI,
            UI_URI,
            SESSION_URI,
            WINDOWS_URI,
            BOOKMARKS_URI,
            HISTORY_URI,
            DOWNLOADS_URI,
            PERMISSIONS_URI,
            PROFILES_URI,
            SETTINGS_URI,
            FRAMES_URI,
            DIAGNOSTICS_URI,
            EXTENSIONS_URI,
            TAB_GROUPS_URI,
            WORKSPACES_URI,
            COOKIES_URI,
            TRANSFERS_URI,
            CREDENTIALS_URI,
            PROMPTS_URI,
            SYNC_URI,
            AI_URI,
            RECOVERY_URI,
        ] {
            if prefix.is_none_or(|p| uri.starts_with(p)) {
                out.push(StateSummary::new(
                    uri.to_owned(),
                    "application/json",
                    self.state.uri_revision(uri),
                ));
            }
        }
        for snap in snaps {
            for leaf in TAB_LEAVES {
                let uri = format!("{TABS_URI_PREFIX}{}/{leaf}", snap.tab_id);
                if prefix.is_none_or(|p| uri.starts_with(p)) {
                    out.push(StateSummary::new(uri, "application/json", snap.revision));
                }
            }
        }
        out
    }

    fn read(&self, uri: &str) -> Option<StateEntry> {
        if let Some(entry) = self.read_host_uri(uri) {
            return Some(entry);
        }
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
            "console" => {
                let (entries, updated_at_revision) = match self.state.get_devtools_snapshot(tab_id)
                {
                    Some((dev, rev)) => (json!(dev.console), rev),
                    None => (json!([]), snap.revision),
                };
                json!({
                    "tab_id": snap.tab_id,
                    "updated_at_revision": updated_at_revision,
                    "entries": entries,
                })
            }
            "network" => {
                let (entries, updated_at_revision) = match self.state.get_devtools_snapshot(tab_id)
                {
                    Some((dev, rev)) => (json!(dev.network), rev),
                    None => (json!([]), snap.revision),
                };
                json!({
                    "tab_id": snap.tab_id,
                    "updated_at_revision": updated_at_revision,
                    "entries": entries,
                })
            }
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

impl<A: EngineAdapter + 'static> BrowserStateProvider<A> {
    fn read_host_uri(&self, uri: &str) -> Option<StateEntry> {
        let snaps = self.state.list_snapshots();
        let entry_rev = self.state.uri_revision(uri);
        let value = match uri {
            PRESENCE_URI => {
                let control_generation = snaps
                    .iter()
                    .map(|s| s.control_generation)
                    .max()
                    .unwrap_or(0);
                let (actor, busy) = if snaps.iter().any(|s| s.control_owner == ControlOwner::Human)
                {
                    ("human", true)
                } else if snaps.iter().any(|s| s.control_owner == ControlOwner::Agent) {
                    ("agent", true)
                } else {
                    ("idle", false)
                };
                json!({
                    "actor": actor,
                    "busy": busy,
                    "updated_at_millis": self.state.domain_revs.presence_updated_at_millis(),
                    "reason": Value::Null,
                    "control_generation": control_generation,
                })
            }
            TABS_LIST_URI => {
                let active_tab_id = self
                    .state
                    .active_tab_id(1)
                    .or_else(|| snaps.first().map(|s| s.tab_id));
                let tabs: Vec<Value> = snaps
                    .iter()
                    .map(|s| {
                        json!({
                            "tab_id": s.tab_id,
                            "profile_id": s.profile_id,
                            "url": s.url,
                            "revision": s.revision,
                            "control_generation": s.control_generation,
                        })
                    })
                    .collect();
                json!({
                    "active_tab_id": active_tab_id,
                    "tabs": tabs,
                })
            }
            UI_URI => {
                let active_tab_id = self
                    .state
                    .active_tab_id(1)
                    .or_else(|| snaps.first().map(|s| s.tab_id));
                let history = active_tab_id
                    .and_then(|id| self.state.tab_history.lock().ok().map(|h| h.state(id)))
                    .unwrap_or_default();
                self.state
                    .with_ui_state(|ui| {
                        let artifacts = ui.ensure_ui_capture_artifacts(
                            &snaps,
                            active_tab_id,
                            self.state.artifact_store(),
                        );
                        ui.snapshot_with_artifacts(
                            &snaps,
                            active_tab_id,
                            history.can_go_back,
                            history.can_go_forward,
                            artifacts,
                        )
                    })
                    .unwrap_or_else(|_| json!({ "error": "ui state unavailable" }))
            }
            SESSION_URI => json!({
                "mode": "headless",
                "tab_count": snaps.len(),
                "durable": self.state.is_durable(),
            }),
            other => self.read_priority1_uri(other, entry_rev, &snaps)?,
        };
        Some(StateEntry::new(
            uri.to_owned(),
            "application/json",
            entry_rev,
            value,
        ))
    }

    fn read_priority1_uri(
        &self,
        uri: &str,
        entry_rev: u64,
        snaps: &[crate::server::tab_snapshot::TabSnapshot],
    ) -> Option<Value> {
        match uri {
            WINDOWS_URI => Some(self.read_windows_value(entry_rev)),
            BOOKMARKS_URI => {
                let bookmarks = self.state.commands().list_bookmarks(None).ok()?;
                Some(json!({
                    "bookmarks": bookmarks,
                    "total_count": bookmarks.len(),
                }))
            }
            HISTORY_URI => {
                let entries = self.state.commands().list_history(None, None).ok()?;
                Some(json!({
                    "entries": entries,
                    "total_count": entries.len(),
                }))
            }
            DOWNLOADS_URI => Some(self.read_downloads_value(entry_rev)),
            PERMISSIONS_URI => {
                let permissions = self.state.commands().list_permissions();
                Some(json!({
                    "permissions": permissions,
                    "total_count": permissions.len(),
                }))
            }
            PROFILES_URI => Some(self.read_profiles_value(snaps)),
            SETTINGS_URI => {
                let snap = self.state.commands().get_settings().ok()?;
                Some(json!({
                    "settings": snap.settings,
                    "theme_dark": snap.theme_dark,
                    "javascript_enabled": snap.javascript_enabled,
                    "do_not_track": snap.do_not_track,
                }))
            }
            other => self.read_advanced_uri(other, snaps),
        }
    }

    fn read_advanced_uri(
        &self,
        uri: &str,
        snaps: &[crate::server::tab_snapshot::TabSnapshot],
    ) -> Option<Value> {
        match uri {
            FRAMES_URI => {
                let frames = self.state.commands().list_frames(None).ok()?;
                Some(json!({
                    "frames": frames,
                    "total_count": frames.len(),
                }))
            }
            DIAGNOSTICS_URI => {
                let frame_count = self.state.live_frame_count().ok()?;
                let presentation_mode = presentation_mode_label(self.state.presentation_mode());
                let (sandbox_granted_tier, sandbox_enforced_by) = self
                    .state
                    .sandbox_report()
                    .map(sandbox_enforcement_tier)
                    .map(|(tier, enforced)| (Some(tier.to_owned()), Some(enforced.to_owned())))
                    .unwrap_or((None, None));
                let summary = DiagnosticsSummary {
                    live_tab_count: snaps.len(),
                    frame_count,
                    presentation_mode: presentation_mode.to_owned(),
                    sandbox_enforced_by,
                    sandbox_granted_tier,
                };
                serde_json::to_value(summary).ok()
            }
            EXTENSIONS_URI => {
                let extensions = self.state.commands().list_extensions().ok()?;
                Some(json!({
                    "extensions": extensions,
                    "total_count": extensions.len(),
                }))
            }
            TAB_GROUPS_URI => {
                let tab_groups = self.state.commands().list_tab_groups().ok()?;
                Some(json!({
                    "tab_groups": tab_groups,
                    "total_count": tab_groups.len(),
                }))
            }
            WORKSPACES_URI => {
                let workspaces = self.state.commands().list_workspaces().ok()?;
                Some(json!({
                    "workspaces": workspaces,
                    "total_count": workspaces.len(),
                }))
            }
            COOKIES_URI => {
                let cookies = self
                    .state
                    .commands()
                    .list_cookies_metadata(None, None)
                    .ok()?;
                Some(json!({
                    "cookies": cookies,
                    "total_count": cookies.len(),
                }))
            }
            SYNC_URI => {
                let status = self.state.commands().sync_status().ok()?;
                serde_json::to_value(status).ok()
            }
            TRANSFERS_URI => {
                let (total_count, committed_count, staged_count, cancelled_count) =
                    self.state.domain_revs.transfer_counts();
                Some(json!({
                    "transfers": self.state.domain_revs.committed_transfer_ids(),
                    "total_count": total_count,
                    "committed_count": committed_count,
                    "staged_count": staged_count,
                    "cancelled_count": cancelled_count,
                }))
            }
            CREDENTIALS_URI => {
                let accounts = self.state.commands().list_credentials(None).ok()?;
                Some(json!({
                    "accounts": accounts,
                    "total_count": accounts.len(),
                }))
            }
            PROMPTS_URI => {
                let prompts = self.state.commands().list_permission_prompts().ok()?;
                Some(json!({
                    "prompts": prompts,
                    "pending_count": prompts.len(),
                    "resolved_count": self.state.domain_revs.prompts_resolved_count(),
                }))
            }
            AI_URI => Some(self.state.persistent_store().snapshot_ai()),
            RECOVERY_URI => {
                let crashes = self.state.commands().list_crashes().ok()?;
                let receipts = self.state.commands().inspect_receipts().ok()?;
                Some(json!({
                    "crashes": crashes,
                    "crash_count": crashes.len(),
                    "receipts": receipts,
                }))
            }
            _ => None,
        }
    }

    fn read_windows_value(&self, host_rev: u64) -> Value {
        let tab_counts = self.state.tabs.try_lock().ok().map(|tabs| {
            let mut counts: BTreeMap<u64, usize> = BTreeMap::new();
            for tab in tabs.values() {
                *counts.entry(tab.window_id).or_insert(0) += 1;
            }
            counts
        });
        let mut windows = self
            .state
            .windows_mutex()
            .lock()
            .map(|guard| guard.values().cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        for win in &mut windows {
            win.active_tab_id = self.state.active_tab_id(win.window_id);
            if let Some(counts) = &tab_counts {
                win.tab_count = counts.get(&win.window_id).copied().unwrap_or(0);
            }
            win.revision = host_rev;
        }
        windows.sort_by_key(|w| w.window_id);
        json!({
            "windows": windows,
            "total_count": windows.len(),
        })
    }

    fn read_downloads_value(&self, host_rev: u64) -> Value {
        let Ok(manager) = self.state.downloads_mutex().try_lock() else {
            return json!({ "downloads": [], "total_count": 0, "busy": true, "revision": host_rev });
        };
        let mut cx = Context::from_waker(Waker::noop());
        let fut = pin!(manager.list());
        match fut.poll(&mut cx) {
            Poll::Ready(downloads) => json!({
                "downloads": downloads,
                "total_count": downloads.len(),
            }),
            Poll::Pending => {
                json!({ "downloads": [], "total_count": 0, "busy": true, "revision": host_rev })
            }
        }
    }

    fn read_profiles_value(&self, snaps: &[crate::server::tab_snapshot::TabSnapshot]) -> Value {
        let default_id = self.state.default_profile_id();
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        counts.insert(default_id.to_owned(), 0);
        if let Some(registry) = self.state.profile_registry_ref() {
            for id in registry.list_ids() {
                counts.entry(id).or_insert(0);
            }
        }
        for snap in snaps {
            *counts.entry(snap.profile_id.clone()).or_insert(0) += 1;
        }
        let profiles: Vec<Value> = counts
            .into_iter()
            .map(|(profile_id, active_tab_count)| {
                json!({
                    "profile_id": profile_id,
                    "is_default": profile_id == default_id,
                    "active_tab_count": active_tab_count,
                })
            })
            .collect();
        json!({
            "profiles": profiles,
            "total_count": profiles.len(),
        })
    }
}

impl<A: EngineAdapter + 'static> BrowserServerState<A> {
    /// Return live `(frame_id, FrameEntry)` pairs from the host-owned frame tree.
    pub(crate) fn list_frame_entries(
        &self,
        tab_id: Option<u64>,
    ) -> Result<Vec<(u64, FrameEntry)>, HostError> {
        let snaps = self.list_snapshots();
        let tree = self
            .frame_tree
            .lock()
            .map_err(|_| HostError::Server("frame_tree lock poisoned".to_owned()))?;
        let mut out = Vec::new();
        for snap in snaps {
            if tab_id.is_some_and(|filter| filter != snap.tab_id) {
                continue;
            }
            let ids = tree.subtree_frame_ids_bounded(
                snap.root_frame_id,
                MAX_OBSERVE_FRAME_DEPTH,
                MAX_OBSERVE_FRAMES,
            );
            if ids.is_empty() {
                if let Some(entry) = tree.get(snap.root_frame_id) {
                    out.push((snap.root_frame_id, *entry));
                }
            } else {
                for frame_id in ids {
                    if let Some(entry) = tree.get(frame_id) {
                        out.push((frame_id, *entry));
                    }
                }
            }
        }
        Ok(out)
    }

    /// Return the total number of live frames tracked in the host-owned frame tree.
    pub(crate) fn live_frame_count(&self) -> Result<usize, HostError> {
        let tree = self
            .frame_tree
            .lock()
            .map_err(|_| HostError::Server("frame_tree lock poisoned".to_owned()))?;
        Ok(tree.len())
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
                window_id: 1,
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
                pinned: false,
                muted: false,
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
            .list(Some("state://browser/tabs/42/"))
            .into_iter()
            .map(|item| item.uri)
            .collect();
        assert!(listed.contains(&"state://browser/tabs/42/metrics".to_owned()));
        assert!(listed.contains(&"state://browser/tabs/42/console".to_owned()));
        assert!(listed.contains(&"state://browser/tabs/42/network".to_owned()));

        let entry = provider
            .read("state://browser/tabs/42/metrics")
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
            .read("state://browser/tabs/7/metrics")
            .expect("metrics entry");
        assert_eq!(entry.value["sandbox"]["backend"], "linux");
        assert_eq!(entry.value["sandbox"]["landlock_status"], "unsupported");
        assert_eq!(entry.value["sandbox"]["degraded"], true);
        assert_eq!(entry.value["sandbox"]["granted_tier"], "degraded");
        assert_eq!(entry.value["sandbox"]["enforced_by"], "process");
        assert_eq!(
            entry.value["sandbox"]["stages_applied"],
            json!(["unshare_namespaces", "install_seccomp"])
        );
        assert_eq!(entry.value["sandbox"]["seccomp_instructions"], 128);
    }

    #[tokio::test]
    async fn host_uris_present_at_zero_tabs() {
        let state = Arc::new(
            BrowserServerState::new(Arc::new(InProcessTestAdapter::new())).expect("state"),
        );
        let provider = BrowserStateProvider::new(state);

        let listed: Vec<String> = provider.list(None).into_iter().map(|i| i.uri).collect();
        assert!(listed.contains(&"state://host/presence".to_owned()));
        assert!(listed.contains(&"state://browser/tabs".to_owned()));
        assert!(listed.contains(&"state://browser/session".to_owned()));

        let presence = provider
            .read("state://host/presence")
            .expect("presence entry");
        assert_eq!(presence.value["actor"], "idle");
        assert_eq!(presence.value["busy"], false);
        assert!(presence.value["updated_at_millis"].is_u64());
        assert!(presence.value["control_generation"].is_u64());

        let tabs = provider.read("state://browser/tabs").expect("tabs entry");
        assert!(tabs.value["active_tab_id"].is_null());
        assert_eq!(tabs.value["tabs"], json!([]));

        let session = provider
            .read("state://browser/session")
            .expect("session entry");
        assert_eq!(session.value["mode"], "headless");
        assert_eq!(session.value["tab_count"], 0);
        assert_eq!(session.value["durable"], false);
        assert!(provider.read("state://browser/tabs/999/summary").is_none());
    }

    #[tokio::test]
    async fn presence_uri_reflects_live_control_owner() {
        let state = Arc::new(
            BrowserServerState::new(Arc::new(InProcessTestAdapter::new())).expect("state"),
        );
        let provider = BrowserStateProvider::new(Arc::clone(&state));

        seed_tab(&state, 1).await;
        let agent_presence = provider
            .read("state://host/presence")
            .expect("agent presence");
        assert_eq!(agent_presence.value["actor"], "agent");
        assert_eq!(agent_presence.value["busy"], true);

        let mut human_arbiter = ControlArbiter::default();
        let human_gen = human_arbiter.request_human_control();
        state
            .upsert_tab(TabRecord {
                tab_id: 2,
                window_id: 1,
                profile_id: "default".to_owned(),
                root_frame_id: 1,
                origin_id: 1,
                document_epoch: 1,
                url: "https://example.test/human".to_owned(),
                mutation_seq: 1,
                cursor: 1,
                viewport_rev: 0,
                arbiter: human_arbiter,
                in_flight: Arc::new(StdMutex::new(TabInFlightTracker::default())),
                surface_token: None,
                lifecycle_state: TabLifecycleState::Active,
                discard_blockers: DiscardBlockers::empty(),
                pinned: false,
                muted: false,
            })
            .await;

        let human_presence = provider
            .read("state://host/presence")
            .expect("human presence");
        assert_eq!(human_presence.value["actor"], "human");
        assert_eq!(human_presence.value["busy"], true);
        assert_eq!(human_presence.value["control_generation"], human_gen);
    }
}

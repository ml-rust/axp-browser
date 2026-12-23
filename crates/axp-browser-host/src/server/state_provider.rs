//! Lazy `axp_core::StateProvider` exposing canonical `state://` URIs for host and tabs.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axp_browser_proto::ControlOwner;
use axp_browser_sandbox::{LandlockStatus, SandboxReport, sandbox_enforcement_tier};
use axp_core::StateProvider;
use axp_proto::{StateEntry, StateSummary};
use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::state::BrowserServerState;

pub(super) const PRESENCE_URI: &str = "state://host/presence";
pub(super) const TABS_LIST_URI: &str = "state://browser/tabs";
const SESSION_URI: &str = "state://browser/session";
pub(super) const UI_URI: &str = "state://browser/ui";
pub(super) const BOOKMARKS_URI: &str = "state://browser/bookmarks";
pub(super) const HISTORY_URI: &str = "state://browser/history";
pub(super) const TAB_GROUPS_URI: &str = "state://browser/tab_groups";
pub(super) const WORKSPACES_URI: &str = "state://browser/workspaces";
pub(super) const SETTINGS_URI: &str = "state://browser/settings";
pub(super) const DOWNLOADS_URI: &str = "state://browser/downloads";
pub(super) const PROFILES_URI: &str = "state://browser/profiles";
pub(super) const WINDOWS_URI: &str = "state://browser/windows";
pub(super) const TABS_META_URI: &str = "state://browser/tabs_meta";
pub(super) const SEARCH_ENGINES_URI: &str = "state://browser/search_engines";
pub(super) const DEVTOOLS_URI: &str = "state://browser/devtools";
pub(super) const CLIPBOARD_URI: &str = "state://browser/clipboard";
pub(super) const DIALOGS_URI: &str = "state://browser/dialogs";
pub(super) const MEDIA_URI: &str = "state://browser/media";
pub(super) const READING_LIST_URI: &str = "state://browser/reading_list";
pub(super) const FRAMES_URI: &str = "state://browser/frames";
pub(super) const PRIVACY_URI: &str = "state://browser/privacy";
pub(super) const AUTH_URI: &str = "state://browser/auth";
pub(super) const PROMPTS_URI: &str = "state://browser/prompts";
pub(super) const PERMISSIONS_URI: &str = "state://browser/permissions";
pub(super) const DIAGNOSTICS_URI: &str = "state://browser/diagnostics";
pub(super) const AI_URI: &str = "state://browser/ai";
pub(super) const EXTENSIONS_URI: &str = "state://browser/extensions";
pub(super) const SYNC_URI: &str = "state://browser/sync";
pub(super) const LIFECYCLE_URI: &str = "state://browser/lifecycle";
pub(super) const TABS_URI_PREFIX: &str = "state://browser/tabs/";
pub(super) const TAB_LEAVES: [&str; 5] = ["summary", "rev", "metrics", "console", "network"];

fn unix_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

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

impl<A: EngineAdapter + 'static> StateProvider for BrowserStateProvider<A> {
    fn list(&self, prefix: Option<&str>) -> Vec<StateSummary> {
        let snaps = self.state.list_snapshots();
        let max_rev = snaps.iter().map(|s| s.revision).max().unwrap_or(0);
        let mut out = Vec::new();
        for uri in [PRESENCE_URI, TABS_LIST_URI, SESSION_URI] {
            if prefix.is_none_or(|p| uri.starts_with(p)) {
                out.push(StateSummary::new(
                    uri.to_owned(),
                    "application/json",
                    max_rev,
                ));
            }
        }
        if prefix.is_none_or(|p| UI_URI.starts_with(p)) {
            let ui_rev = self.state.with_ui_state(|ui| ui.revision()).unwrap_or(0);
            out.push(StateSummary::new(
                UI_URI.to_owned(),
                "application/json",
                ui_rev,
            ));
        }
        let daily_rev = self.state.daily_store().revision();
        for uri in [
            BOOKMARKS_URI,
            HISTORY_URI,
            TAB_GROUPS_URI,
            WORKSPACES_URI,
            SETTINGS_URI,
            DOWNLOADS_URI,
            PROFILES_URI,
            WINDOWS_URI,
            TABS_META_URI,
            SEARCH_ENGINES_URI,
            DEVTOOLS_URI,
            CLIPBOARD_URI,
            DIALOGS_URI,
            MEDIA_URI,
            READING_LIST_URI,
            FRAMES_URI,
            PRIVACY_URI,
            AUTH_URI,
            PROMPTS_URI,
            PERMISSIONS_URI,
            DIAGNOSTICS_URI,
            AI_URI,
            EXTENSIONS_URI,
            SYNC_URI,
            LIFECYCLE_URI,
        ] {
            if prefix.is_none_or(|p| uri.starts_with(p)) {
                out.push(StateSummary::new(
                    uri.to_owned(),
                    "application/json",
                    daily_rev,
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
            "console" | "network" => json!({
                "tab_id": snap.tab_id,
                "entries": [],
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

impl<A: EngineAdapter + 'static> BrowserStateProvider<A> {
    fn read_daily_uri(&self, uri: &str) -> Option<StateEntry> {
        let ds = self.state.daily_store();
        let value = match uri {
            BOOKMARKS_URI => ds.snapshot_bookmarks(),
            HISTORY_URI => ds.snapshot_history(),
            TAB_GROUPS_URI => ds.snapshot_tab_groups(),
            WORKSPACES_URI => ds.snapshot_workspaces(),
            SETTINGS_URI => ds.snapshot_settings(),
            _ => return self.read_wave2_uri(uri),
        };
        Some(StateEntry::new(
            uri.to_owned(),
            "application/json",
            ds.revision(),
            value,
        ))
    }

    fn read_wave2_uri(&self, uri: &str) -> Option<StateEntry> {
        let ds = self.state.daily_store();
        let value = match uri {
            DOWNLOADS_URI => ds.snapshot_downloads(),
            PROFILES_URI => ds.snapshot_profiles(),
            WINDOWS_URI => ds.snapshot_windows(),
            TABS_META_URI => ds.snapshot_tabs_meta(),
            SEARCH_ENGINES_URI => ds.snapshot_search_engines(),
            DEVTOOLS_URI => ds.snapshot_devtools(),
            CLIPBOARD_URI => ds.snapshot_clipboard(),
            DIALOGS_URI => ds.snapshot_dialogs(),
            MEDIA_URI => ds.snapshot_media(),
            READING_LIST_URI => ds.snapshot_reading_list(),
            FRAMES_URI => ds.snapshot_frames(),
            PRIVACY_URI => ds.snapshot_privacy(),
            AUTH_URI => ds.snapshot_auth(),
            PROMPTS_URI => ds.snapshot_prompts(),
            PERMISSIONS_URI => ds.snapshot_permissions(),
            DIAGNOSTICS_URI => ds.snapshot_diagnostics(),
            AI_URI => ds.snapshot_ai(),
            EXTENSIONS_URI => ds.snapshot_extensions(),
            SYNC_URI => ds.snapshot_sync(),
            LIFECYCLE_URI => ds.snapshot_lifecycle(),
            _ => return None,
        };
        Some(StateEntry::new(
            uri.to_owned(),
            "application/json",
            ds.revision(),
            value,
        ))
    }

    fn read_host_uri(&self, uri: &str) -> Option<StateEntry> {
        if let Some(entry) = self.read_daily_uri(uri) {
            return Some(entry);
        }
        let snaps = self.state.list_snapshots();
        let max_rev = snaps.iter().map(|s| s.revision).max().unwrap_or(0);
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
                    "updated_at_millis": unix_millis(),
                    "reason": Value::Null,
                    "control_generation": control_generation,
                })
            }
            TABS_LIST_URI => {
                let active_tab_id = snaps.first().map(|s| s.tab_id);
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
            SESSION_URI => json!({
                "mode": "headless",
                "tab_count": snaps.len(),
                "durable": self.state.is_durable(),
            }),
            UI_URI => {
                let (ui_rev, value) = self
                    .state
                    .with_ui_state(|ui| (ui.revision(), ui.snapshot()))
                    .ok()?;
                return Some(StateEntry::new(
                    uri.to_owned(),
                    "application/json",
                    ui_rev,
                    value,
                ));
            }
            _ => return None,
        };
        Some(StateEntry::new(
            uri.to_owned(),
            "application/json",
            max_rev,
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

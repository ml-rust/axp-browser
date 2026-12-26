//! Compact bounded JSON snapshot builders for `HostEvent::StateSnapshot`.

use std::collections::BTreeMap;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use serde_json::{Value, json};

use crate::adapter::EngineAdapter;
use crate::server::state::BrowserServerState;

/// Maximum number of list entries included in a pushed `StateSnapshot` payload.
const MAX_SNAPSHOT_ITEMS: usize = 200;

fn take_tail<T>(mut items: Vec<T>, limit: usize) -> (Vec<T>, usize) {
    let total = items.len();
    if total > limit {
        let start = total - limit;
        items.drain(..start);
    }
    (items, total)
}

impl<A: EngineAdapter + 'static> BrowserServerState<A> {
    /// Build a compact JSON snapshot for a canonical `state://browser/*` URI.
    ///
    /// Returns `None` for URIs without a snapshot builder or when host state is unavailable.
    pub async fn build_state_snapshot(&self, uri: &str) -> Option<String> {
        let value = match uri {
            "state://browser/tabs" => self.snapshot_tabs_value(),
            "state://browser/bookmarks" => self.snapshot_bookmarks_value()?,
            "state://browser/history" => self.snapshot_history_value()?,
            "state://browser/tab_groups" => self.snapshot_tab_groups_value()?,
            "state://browser/workspaces" => self.snapshot_workspaces_value()?,
            "state://browser/downloads" => self.snapshot_downloads_value(),
            "state://browser/settings" => self.snapshot_settings_value()?,
            "state://browser/profiles" => self.snapshot_profiles_value(),
            "state://browser/sync" => self.snapshot_sync_value()?,
            _ => return None,
        };
        serde_json::to_string(&value).ok()
    }

    fn snapshot_tabs_value(&self) -> Value {
        let snaps = self.list_snapshots();
        let active_tab_id = self
            .active_tab_id(1)
            .or_else(|| snaps.first().map(|s| s.tab_id));
        let (bounded, total_count) = take_tail(snaps, MAX_SNAPSHOT_ITEMS);
        let tabs: Vec<Value> = bounded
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
            "total_count": total_count,
        })
    }

    fn snapshot_bookmarks_value(&self) -> Option<Value> {
        let bookmarks = self.commands().list_bookmarks(None).ok()?;
        let (bounded, total_count) = take_tail(bookmarks, MAX_SNAPSHOT_ITEMS);
        Some(json!({
            "bookmarks": bounded,
            "total_count": total_count,
        }))
    }

    fn snapshot_history_value(&self) -> Option<Value> {
        let entries = self.commands().list_history(None, None).ok()?;
        let (bounded, total_count) = take_tail(entries, MAX_SNAPSHOT_ITEMS);
        Some(json!({
            "entries": bounded,
            "total_count": total_count,
        }))
    }

    fn snapshot_tab_groups_value(&self) -> Option<Value> {
        let groups = self.commands().list_tab_groups().ok()?;
        let (bounded, total_count) = take_tail(groups, MAX_SNAPSHOT_ITEMS);
        Some(json!({
            "tab_groups": bounded,
            "total_count": total_count,
        }))
    }

    fn snapshot_workspaces_value(&self) -> Option<Value> {
        let workspaces = self.commands().list_workspaces().ok()?;
        let (bounded, total_count) = take_tail(workspaces, MAX_SNAPSHOT_ITEMS);
        Some(json!({
            "workspaces": bounded,
            "total_count": total_count,
        }))
    }

    fn snapshot_downloads_value(&self) -> Value {
        let Ok(manager) = self.downloads_mutex().try_lock() else {
            return json!({ "downloads": [], "total_count": 0, "busy": true });
        };
        let mut cx = Context::from_waker(Waker::noop());
        let fut = pin!(manager.list());
        match fut.poll(&mut cx) {
            Poll::Ready(downloads) => {
                let (bounded, total_count) = take_tail(downloads, MAX_SNAPSHOT_ITEMS);
                json!({
                    "downloads": bounded,
                    "total_count": total_count,
                })
            }
            Poll::Pending => json!({ "downloads": [], "total_count": 0, "busy": true }),
        }
    }

    fn snapshot_settings_value(&self) -> Option<Value> {
        let snap = self.commands().get_settings().ok()?;
        Some(json!({
            "settings": snap.settings,
            "theme_dark": snap.theme_dark,
            "javascript_enabled": snap.javascript_enabled,
            "do_not_track": snap.do_not_track,
        }))
    }

    fn snapshot_profiles_value(&self) -> Value {
        let snaps = self.list_snapshots();
        let default_id = self.default_profile_id();
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        counts.insert(default_id.to_owned(), 0);
        if let Some(registry) = self.profile_registry_ref() {
            for id in registry.list_ids() {
                counts.entry(id).or_insert(0);
            }
        }
        for snap in &snaps {
            *counts.entry(snap.profile_id.clone()).or_insert(0) += 1;
        }
        let profiles: Vec<Value> = counts
            .into_iter()
            .take(MAX_SNAPSHOT_ITEMS)
            .map(|(profile_id, active_tab_count)| {
                json!({
                    "profile_id": profile_id,
                    "is_default": profile_id == default_id,
                    "active_tab_count": active_tab_count,
                })
            })
            .collect();
        let total_count = profiles.len();
        json!({
            "profiles": profiles,
            "total_count": total_count,
        })
    }

    fn snapshot_sync_value(&self) -> Option<Value> {
        let status = self.commands().sync_status().ok()?;
        serde_json::to_value(status).ok()
    }
}

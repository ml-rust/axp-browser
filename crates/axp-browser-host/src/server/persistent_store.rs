//! Handle wrapping the persistent [`BrowserStore`] with monotonic revision and ID counters.

#![allow(dead_code)]

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use axp_browser_store::{BrowserStore, StoredSetting};
use serde_json::{Value, json};

use crate::error::HostError;

const HOST_REV_KEY: &str = "__axp_host_rev";

/// Shared handle providing revision tracking, monotonic IDs, and state snapshots
/// over the daily-driver [`BrowserStore`].
pub struct PersistentStoreHandle {
    store: Arc<BrowserStore>,
    revision: AtomicU64,
    id_seq: AtomicU64,
}

impl PersistentStoreHandle {
    /// Wrap an existing durable [`BrowserStore`], or open an in-memory fallback.
    pub fn new(durable: Option<Arc<BrowserStore>>) -> Result<Self, HostError> {
        let store = match durable {
            Some(store) => store,
            None => Arc::new(
                BrowserStore::in_memory()
                    .map_err(|e| HostError::Server(format!("init daily store: {e}")))?,
            ),
        };
        let persisted_rev = store
            .get_setting(HOST_REV_KEY)
            .ok()
            .flatten()
            .and_then(|s| s.value.as_u64())
            .unwrap_or(0);
        Ok(Self {
            store,
            revision: AtomicU64::new(persisted_rev),
            id_seq: AtomicU64::new(1),
        })
    }

    /// Borrow the underlying [`BrowserStore`].
    #[must_use]
    pub fn store(&self) -> &BrowserStore {
        &self.store
    }

    /// Return the current daily-store revision counter.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    /// Atomically increment the revision counter, persist it, and return the new revision.
    pub fn bump_revision(&self) -> u64 {
        let next = self.revision.fetch_add(1, Ordering::AcqRel) + 1;
        self.persist_revision(next);
        next
    }

    /// Advance the revision counter to at least `rev` and persist if it increased.
    pub(crate) fn record_revision(&self, rev: u64) {
        let prev = self.revision.fetch_max(rev, Ordering::AcqRel);
        if rev > prev {
            self.persist_revision(rev);
        }
    }

    /// Persist `rev` to the underlying [`BrowserStore`] under [`HOST_REV_KEY`].
    pub(crate) fn persist_revision(&self, rev: u64) {
        let setting = StoredSetting {
            key: HOST_REV_KEY.to_owned(),
            value: json!(rev),
            category: "internal".to_owned(),
            updated_at_millis: self.now_millis(),
        };
        if let Err(err) = self.store.set_setting(&setting) {
            eprintln!("axp-browser-host: failed to persist revision {rev}: {err}");
        }
    }

    /// Generate a monotonically increasing identifier with the given prefix.
    pub fn next_id(&self, prefix: &str) -> String {
        let seq = self.id_seq.fetch_add(1, Ordering::Relaxed);
        format!("{prefix}-{seq}")
    }

    /// Return the current wall-clock time in Unix milliseconds.
    #[must_use]
    pub fn now_millis(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
    }

    /// Serialize stored bookmark folders and bookmarks for `state://browser/bookmarks`.
    #[must_use]
    pub fn snapshot_bookmarks(&self) -> Value {
        let folders = self.store.list_bookmark_folders().unwrap_or_default();
        let bookmarks = self.store.list_bookmarks().unwrap_or_default();
        json!({
            "revision": self.revision(),
            "folders": folders,
            "bookmarks": bookmarks,
        })
    }

    /// Serialize stored browsing history for `state://browser/history`.
    #[must_use]
    pub fn snapshot_history(&self) -> Value {
        let entries = self.store.list_history(None).unwrap_or_default();
        json!({
            "revision": self.revision(),
            "entries": entries,
        })
    }

    /// Serialize stored tab groups for `state://browser/tab_groups`.
    #[must_use]
    pub fn snapshot_tab_groups(&self) -> Value {
        let groups = self.store.list_tab_groups().unwrap_or_default();
        json!({
            "revision": self.revision(),
            "groups": groups,
        })
    }

    /// Serialize stored workspaces for `state://browser/workspaces`.
    #[must_use]
    pub fn snapshot_workspaces(&self) -> Value {
        let workspaces = self.store.list_workspaces().unwrap_or_default();
        json!({
            "revision": self.revision(),
            "workspaces": workspaces,
        })
    }

    /// Serialize stored settings for `state://browser/settings`.
    #[must_use]
    pub fn snapshot_settings(&self) -> Value {
        let settings = self.store.list_settings().unwrap_or_default();
        json!({
            "revision": self.revision(),
            "settings": settings,
        })
    }

    /// Serialize stored downloads for `state://browser/downloads`.
    #[must_use]
    pub(crate) fn snapshot_downloads(&self) -> Value {
        let downloads = self.store.list_downloads().unwrap_or_default();
        json!({
            "revision": self.revision(),
            "downloads": downloads,
        })
    }

    /// Serialize stored profiles for `state://browser/profiles`.
    #[must_use]
    pub(crate) fn snapshot_profiles(&self) -> Value {
        let profiles = self.store.list_profiles().unwrap_or_default();
        json!({
            "revision": self.revision(),
            "profiles": profiles,
        })
    }

    /// Serialize stored windows and closed windows for `state://browser/windows`.
    #[must_use]
    pub(crate) fn snapshot_windows(&self) -> Value {
        let windows = self.store.list_windows().unwrap_or_default();
        let closed_windows = self.store.list_closed_windows().unwrap_or_default();
        json!({
            "revision": self.revision(),
            "windows": windows,
            "closed_windows": closed_windows,
        })
    }

    /// Serialize stored tab metadata and closed tabs for `state://browser/tabs_meta`.
    #[must_use]
    pub(crate) fn snapshot_tabs_meta(&self) -> Value {
        let tabs_meta = self.store.list_tab_meta().unwrap_or_default();
        let closed_tabs = self.store.list_closed_tabs().unwrap_or_default();
        json!({
            "revision": self.revision(),
            "tabs_meta": tabs_meta,
            "closed_tabs": closed_tabs,
        })
    }

    /// Serialize stored search engines for `state://browser/search_engines`.
    #[must_use]
    pub(crate) fn snapshot_search_engines(&self) -> Value {
        let engines = self.store.list_search_engines().unwrap_or_default();
        json!({
            "revision": self.revision(),
            "engines": engines,
        })
    }

    /// Serialize stored devtools sessions, breakpoints, and network rules for `state://browser/devtools`.
    #[must_use]
    pub(crate) fn snapshot_devtools(&self) -> Value {
        let sessions = self.store.list_devtools_sessions().unwrap_or_default();
        let breakpoints = self
            .store
            .list_devtools_breakpoints(None)
            .unwrap_or_default();
        let net_rules = self.store.list_devtools_net_rules(None).unwrap_or_default();
        json!({
            "revision": self.revision(),
            "sessions": sessions,
            "breakpoints": breakpoints,
            "net_rules": net_rules,
        })
    }

    /// Serialize the current clipboard entry for `state://browser/clipboard`.
    #[must_use]
    pub(crate) fn snapshot_clipboard(&self) -> Value {
        let current = self.store.get_clipboard("current").ok().flatten();
        json!({
            "revision": self.revision(),
            "current": current,
        })
    }

    /// Serialize active dialog and interaction states for `state://browser/dialogs`.
    #[must_use]
    pub(crate) fn snapshot_dialogs(&self) -> Value {
        let states = self.store.list_interaction_states().unwrap_or_default();
        let dialogs: Vec<_> = self
            .store
            .list_dialogs()
            .unwrap_or_default()
            .into_iter()
            .filter(|d| d.open)
            .collect();
        json!({
            "revision": self.revision(),
            "dialogs": dialogs,
            "states": states,
        })
    }

    /// Serialize stored media states for `state://browser/media`.
    #[must_use]
    pub(crate) fn snapshot_media(&self) -> Value {
        let states = self.store.list_media_states().unwrap_or_default();
        json!({
            "revision": self.revision(),
            "states": states,
        })
    }

    /// Serialize stored reading list items for `state://browser/reading_list`.
    #[must_use]
    pub(crate) fn snapshot_reading_list(&self) -> Value {
        let items = self.store.list_reading_list().unwrap_or_default();
        json!({
            "revision": self.revision(),
            "items": items,
        })
    }

    /// Serialize stored frames states for `state://browser/frames`.
    #[must_use]
    pub(crate) fn snapshot_frames(&self) -> Value {
        let states = self.store.list_frames_states().unwrap_or_default();
        json!({
            "revision": self.revision(),
            "states": states,
        })
    }

    /// Serialize privacy config and cookie count for `state://browser/privacy`.
    #[must_use]
    pub(crate) fn snapshot_privacy(&self) -> Value {
        let config = self.store.get_privacy_config().ok().flatten();
        let cookie_count = self.store.list_cookies().map(|c| c.len()).unwrap_or(0);
        json!({
            "revision": self.revision(),
            "config": config,
            "cookie_count": cookie_count,
        })
    }

    /// Serialize containers and passkey metadata (no secrets) for `state://browser/auth`.
    #[must_use]
    pub(crate) fn snapshot_auth(&self) -> Value {
        let containers = self.store.list_containers().unwrap_or_default();
        let passkeys: Vec<Value> = self
            .store
            .list_passkeys()
            .unwrap_or_default()
            .into_iter()
            .map(|p| {
                json!({
                    "id": p.id,
                    "rp_id": p.rp_id,
                    "user_name": p.user_name,
                    "label": p.label,
                    "created_at_ms": p.created_at_ms,
                })
            })
            .collect();
        json!({
            "revision": self.revision(),
            "containers": containers,
            "passkeys": passkeys,
        })
    }

    /// Serialize stored prompt items for `state://browser/prompts`.
    #[must_use]
    pub(crate) fn snapshot_prompts(&self) -> Value {
        let items = self.store.list_prompt_items().unwrap_or_default();
        json!({
            "revision": self.revision(),
            "items": items,
        })
    }

    /// Serialize stored site permissions for `state://browser/permissions`.
    #[must_use]
    pub(crate) fn snapshot_permissions(&self) -> Value {
        let permissions = self.store.list_site_permissions().unwrap_or_default();
        json!({
            "revision": self.revision(),
            "permissions": permissions,
        })
    }

    /// Serialize diagnostics settings for `state://browser/diagnostics`.
    #[must_use]
    pub(crate) fn snapshot_diagnostics(&self) -> Value {
        let settings: Vec<Value> = self
            .store
            .list_settings()
            .unwrap_or_default()
            .into_iter()
            .filter(|s| s.key.starts_with("diagnostics."))
            .map(|s| json!({ "key": s.key, "value": s.value }))
            .collect();
        json!({
            "revision": self.revision(),
            "settings": settings,
        })
    }

    /// Serialize AI settings (with secret fields redacted) and approval queue for `state://browser/ai`.
    #[must_use]
    pub(crate) fn snapshot_ai(&self) -> Value {
        let settings: Vec<Value> = self
            .store
            .list_settings()
            .unwrap_or_default()
            .into_iter()
            .filter(|s| s.key.starts_with("ai.") && s.key != "ai.approval_queue")
            .map(|s| json!({ "key": s.key, "value": redact_ai_secrets(s.value) }))
            .collect();
        let approval_queue = self
            .store
            .get_setting("ai.approval_queue")
            .ok()
            .flatten()
            .map_or_else(|| json!([]), |s| redact_ai_secrets(s.value));
        json!({
            "settings": settings,
            "approval_queue": approval_queue,
        })
    }

    /// Serialize installed extensions for `state://browser/extensions`.
    #[must_use]
    pub(crate) fn snapshot_extensions(&self) -> Value {
        let extensions = self.store.list_extensions().unwrap_or_default();
        json!({
            "revision": self.revision(),
            "extensions": extensions,
        })
    }

    /// Serialize sync settings (with secret fields redacted) for `state://browser/sync`.
    #[must_use]
    pub(crate) fn snapshot_sync(&self) -> Value {
        let settings: Vec<Value> = self
            .store
            .list_settings()
            .unwrap_or_default()
            .into_iter()
            .filter(|s| s.key.starts_with("sync."))
            .map(|s| json!({ "key": s.key, "value": redact_ai_secrets(s.value) }))
            .collect();
        json!({
            "revision": self.revision(),
            "settings": settings,
        })
    }

    /// Serialize lifecycle settings for `state://browser/lifecycle`.
    #[must_use]
    pub(crate) fn snapshot_lifecycle(&self) -> Value {
        let settings: Vec<Value> = self
            .store
            .list_settings()
            .unwrap_or_default()
            .into_iter()
            .filter(|s| s.key.starts_with("lifecycle."))
            .map(|s| json!({ "key": s.key, "value": s.value }))
            .collect();
        json!({
            "revision": self.revision(),
            "settings": settings,
        })
    }
}

fn is_secret_key(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "api_key" | "token" | "secret" | "password" | "authorization"
    )
}

fn redact_ai_secrets(value: Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(k, v)| {
                    let v = if is_secret_key(&k) {
                        Value::String("[REDACTED]".to_owned())
                    } else {
                        redact_ai_secrets(v)
                    };
                    (k, v)
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.into_iter().map(redact_ai_secrets).collect()),
        other => other,
    }
}

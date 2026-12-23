//! Per-URI monotonic state revision tracker isolating unrelated `state://` domains.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const PRESENCE_URI: &str = "state://host/presence";

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// Tracks the highest monotonic revision recorded for each `state://` URI.
#[derive(Debug)]
pub(crate) struct DomainRevTracker {
    baseline: u64,
    revs: Mutex<BTreeMap<String, u64>>,
    presence_updated_at_millis: AtomicU64,
}

impl Default for DomainRevTracker {
    fn default() -> Self {
        Self::with_baseline(0)
    }
}

impl DomainRevTracker {
    /// Create a tracker seeded with a persisted `baseline` revision floor.
    #[must_use]
    pub(crate) fn with_baseline(baseline: u64) -> Self {
        Self {
            baseline,
            revs: Mutex::new(BTreeMap::new()),
            presence_updated_at_millis: AtomicU64::new(now_millis()),
        }
    }

    /// Record `rev` for `uri`, retaining `max(existing, rev, baseline)` so revisions never regress.
    pub(crate) fn record(&self, uri: &str, rev: u64) {
        if let Ok(mut guard) = self.revs.lock() {
            let entry = guard.entry(uri.to_owned()).or_insert(self.baseline);
            *entry = (*entry).max(rev.max(self.baseline));
        }
        if uri == PRESENCE_URI {
            self.presence_updated_at_millis
                .store(now_millis(), Ordering::Release);
        }
    }

    /// Return the last recorded Unix epoch millisecond timestamp for `state://host/presence`.
    #[must_use]
    pub(crate) fn presence_updated_at_millis(&self) -> u64 {
        self.presence_updated_at_millis.load(Ordering::Acquire)
    }

    /// Return the last recorded monotonic revision for `uri`, or `baseline` if never updated.
    #[must_use]
    pub(crate) fn get(&self, uri: &str) -> u64 {
        self.revs
            .lock()
            .ok()
            .and_then(|guard| guard.get(uri).copied())
            .unwrap_or(self.baseline)
    }
}

/// Hydrate in-memory [`axp_browser_proto::BrowserSettings`] from persisted store rows on boot.
#[must_use]
pub(crate) fn hydrate_settings(
    store: &axp_browser_store::BrowserStore,
) -> axp_browser_proto::BrowserSettings {
    let mut settings = axp_browser_proto::BrowserSettings::default();
    let Ok(rows) = store.list_settings() else {
        return settings;
    };
    for row in rows {
        match row.key.as_str() {
            "theme_dark" => {
                if let Some(dark) = row.value.as_bool() {
                    settings.theme = if dark {
                        axp_browser_proto::ThemePreference::Dark
                    } else {
                        axp_browser_proto::ThemePreference::Light
                    };
                }
            }
            "home_url" => {
                if let Some(url) = row.value.as_str() {
                    url.clone_into(&mut settings.home_url);
                }
            }
            "default_zoom" => {
                if let Some(zoom) = row.value.as_u64().and_then(|v| u16::try_from(v).ok()) {
                    settings.default_zoom_percent = zoom;
                }
            }
            "search_suggestions" => {
                if let Some(v) = row.value.as_bool() {
                    settings.search_suggestions = v;
                }
            }
            "show_home_button" => {
                if let Some(v) = row.value.as_bool() {
                    settings.show_home_button = v;
                }
            }
            "check_for_updates" => {
                if let Some(v) = row.value.as_bool() {
                    settings.check_for_updates = v;
                }
            }
            "ask_download_location" => {
                if let Some(v) = row.value.as_bool() {
                    settings.ask_download_location = v;
                }
            }
            "onboarding_completed" => {
                if let Some(v) = row.value.as_bool() {
                    settings.onboarding_completed = v;
                }
            }
            "max_concurrent_downloads" => {
                if let Some(max) = row.value.as_u64().and_then(|v| u8::try_from(v).ok()) {
                    settings.max_concurrent_downloads = max;
                }
            }
            "download_dir" => {
                if row.value.is_null() {
                    settings.download_dir = None;
                } else if let Some(path) = row.value.as_str() {
                    settings.download_dir = Some(path.to_owned());
                }
            }
            _ => {}
        }
    }
    settings
}

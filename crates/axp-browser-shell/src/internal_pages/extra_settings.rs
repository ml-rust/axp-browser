//! Extended desktop-shell settings and host snapshot parsers for `browsr://` pages.

use axp_browser_proto::{BrowserSettings, ExtensionEntry, LastTabCloseBehavior};
use serde_json::Value;

/// Extended desktop-shell settings synchronized from `state://browser/settings`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopExtraSettings {
    /// Startup page behavior (`"new_tab"`, `"continue_session"`, `"home_page"`).
    pub open_on_startup: String,
    /// Whether to prompt before closing a window with multiple tabs.
    pub confirm_before_closing: bool,
    /// Toolbar density (`"standard"`, `"compact"`, `"comfortable"`).
    pub toolbar_density: String,
    /// Whether the bookmarks bar is visible.
    pub bookmarks_bar: bool,
    /// Whether tab hover previews are enabled.
    pub show_tab_previews: bool,
    /// Whether pinned tabs are restored on startup.
    pub restore_pinned_tabs: bool,
}

impl Default for DesktopExtraSettings {
    fn default() -> Self {
        Self {
            open_on_startup: "new_tab".to_owned(),
            confirm_before_closing: true,
            toolbar_density: "standard".to_owned(),
            bookmarks_bar: false,
            show_tab_previews: true,
            restore_pinned_tabs: true,
        }
    }
}

/// Apply any `DesktopExtraSettings` keys present on a `state://browser/settings` JSON payload.
///
/// Checks both top-level fields, nested `"settings"` object fields, and `"settings"` array entries.
pub(crate) fn reconcile_extra_settings(extra: &mut DesktopExtraSettings, value: &Value) {
    apply_extra_from_object(extra, value);
    if let Some(settings_val) = value.get("settings") {
        if settings_val.is_object() {
            apply_extra_from_object(extra, settings_val);
        } else if let Some(entries) = settings_val.as_array() {
            for entry in entries {
                let Some(key) = entry.get("key").and_then(Value::as_str) else {
                    continue;
                };
                let Some(val) = entry.get("value") else {
                    continue;
                };
                apply_extra_kv(extra, key, val);
            }
        }
    }
}

fn apply_extra_from_object(extra: &mut DesktopExtraSettings, obj: &Value) {
    for key in [
        "open_on_startup",
        "confirm_before_closing",
        "toolbar_density",
        "bookmarks_bar",
        "show_tab_previews",
        "restore_pinned_tabs",
    ] {
        if let Some(val) = obj.get(key) {
            apply_extra_kv(extra, key, val);
        }
    }
}

fn apply_extra_kv(extra: &mut DesktopExtraSettings, key: &str, val: &Value) {
    match key {
        "open_on_startup" => {
            if let Some(s) = val.as_str() {
                extra.open_on_startup = s.to_owned();
            }
        }
        "confirm_before_closing" => {
            if let Some(b) = val.as_bool() {
                extra.confirm_before_closing = b;
            }
        }
        "toolbar_density" => {
            if let Some(s) = val.as_str() {
                extra.toolbar_density = s.to_owned();
            }
        }
        "bookmarks_bar" => {
            if let Some(b) = val.as_bool() {
                extra.bookmarks_bar = b;
            }
        }
        "show_tab_previews" => {
            if let Some(b) = val.as_bool() {
                extra.show_tab_previews = b;
            }
        }
        "restore_pinned_tabs" => {
            if let Some(b) = val.as_bool() {
                extra.restore_pinned_tabs = b;
            }
        }
        _ => {}
    }
}

/// Parse a `state://browser/extensions` JSON snapshot into [`ExtensionEntry`] records.
#[must_use]
pub(crate) fn parse_extensions_snapshot(value: &Value) -> Option<Vec<ExtensionEntry>> {
    let items = value.get("extensions").and_then(Value::as_array)?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        if let Ok(entry) = serde_json::from_value::<ExtensionEntry>(item.clone()) {
            out.push(entry);
            continue;
        }
        let Some(id) = item.get("id").and_then(Value::as_str) else {
            continue;
        };
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(id)
            .to_owned();
        let version = item
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or("0.0.0")
            .to_owned();
        let enabled = item.get("enabled").and_then(Value::as_bool).unwrap_or(true);
        let permissions = item
            .get("permissions")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        out.push(ExtensionEntry {
            id: id.to_owned(),
            name,
            version,
            enabled,
            permissions,
        });
    }
    Some(out)
}

/// Apply key/value entry arrays from `state://browser/settings` snapshots onto [`BrowserSettings`].
pub(crate) fn apply_settings_entries(settings: &mut BrowserSettings, entries: &[Value]) {
    for entry in entries {
        let Some(key) = entry.get("key").and_then(Value::as_str) else {
            continue;
        };
        let Some(val) = entry.get("value") else {
            continue;
        };
        match key {
            "default_zoom_percent" => {
                if let Some(z) = val.as_u64().and_then(|v| u16::try_from(v).ok()) {
                    settings.default_zoom_percent = z;
                }
            }
            "show_home_button" => {
                if let Some(b) = val.as_bool() {
                    settings.show_home_button = b;
                }
            }
            "home_url" => {
                if let Some(s) = val.as_str() {
                    settings.home_url = s.to_owned();
                }
            }
            "ask_download_location" => {
                if let Some(b) = val.as_bool() {
                    settings.ask_download_location = b;
                }
            }
            "last_tab_close_behavior" => {
                if let Some(s) = val.as_str() {
                    settings.last_tab_close_behavior = match s.trim().to_ascii_lowercase().as_str()
                    {
                        "close_window" | "closewindow" => LastTabCloseBehavior::CloseWindow,
                        _ => LastTabCloseBehavior::ShowHomePage,
                    };
                }
            }
            _ => {}
        }
    }
}

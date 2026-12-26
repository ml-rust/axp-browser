//! Route normalization and internal URL recognition for `browsr://` and `axp://` pages.

use axp_browser_proto::{
    BOOKMARKS_URL, CRASHES_URL, DOWNLOADS_URL, EXTENSIONS_URL, HISTORY_URL, PASSWORDS_URL,
    REPORT_SITE_URL, SETTINGS_URL, SettingsCategory, WELCOME_URL,
};

use crate::agent_sessions::AGENT_ROUTES;
use crate::exceptions::exception_spec;

use super::library_pages::LIBRARY_ROUTES;
use super::onboarding::ONBOARDING_ROUTES;
use super::settings_specs::SETTINGS_ROUTES;
use super::sync_settings::SYNC_SETTINGS_URL;

/// Normalize a `browsr://` or `axp://` URL into a canonical route identifier.
///
/// Preserves `#sync` on `settings#sync` as `"sync"`, resolves `settings?section=<name>`
/// into its canonical settings route when recognized, and strips trailing `/`, `?`, and `#`.
pub(super) fn normalize_internal_route(url: &str) -> Option<&str> {
    let rest = url
        .strip_prefix("browsr://")
        .or_else(|| url.strip_prefix("axp://"))?;
    let trimmed = rest.trim_end_matches('/');
    if trimmed == "settings#sync" {
        return Some("sync");
    }
    let route = trimmed
        .split(['?', '#'])
        .next()
        .unwrap_or(trimmed)
        .trim_end_matches('/');
    if route == "settings"
        && let Some(section) = extract_settings_section(trimmed)
        && SETTINGS_ROUTES.iter().any(|(id, _)| *id == section)
    {
        return Some(section);
    }
    let canonical = match route {
        "onboarding" => "welcome",
        "autofill" => "addresses",
        "tab-groups" => "groups",
        "task-manager" => "tasks",
        "reading-list" => "reading",
        "external-links" => "routes",
        other => other,
    };
    (!canonical.is_empty()).then_some(canonical)
}

fn extract_settings_section(rest: &str) -> Option<&str> {
    let query_and_frag = rest.split_once('?')?.1;
    let query = query_and_frag.split('#').next().unwrap_or(query_and_frag);
    for pair in query.split('&') {
        if let Some(val) = pair.strip_prefix("section=") {
            let trimmed = val.trim().trim_end_matches('/');
            if !trimmed.is_empty() {
                return Some(canonical_settings_section(trimmed));
            }
        }
    }
    None
}

fn canonical_settings_section(section: &str) -> &str {
    match section {
        "tabs" => "tabs-settings",
        "profiles" => "profile-settings",
        "search" => "engines",
        "storage" => "storage-settings",
        "autofill" => "autofill-settings",
        "downloads" => "download-settings",
        "performance" => "performance-settings",
        "extensions" => "extension-settings",
        other => other,
    }
}

/// Map a legacy [`SettingsCategory`] to its unified settings route identifier.
pub(super) const fn settings_route_for_category(cat: SettingsCategory) -> &'static str {
    match cat {
        SettingsCategory::Appearance => "appearance",
        SettingsCategory::Search => "engines",
        SettingsCategory::ContentBlocking => "privacy",
        SettingsCategory::PrivacySecurity => "privacy",
        SettingsCategory::Profiles => "profile-settings",
        SettingsCategory::AgentAxp => "axp",
        SettingsCategory::Sync => "sync",
        SettingsCategory::Downloads => "download-settings",
    }
}

/// Return `true` when `url` is a built-in `browsr://` or `axp://` screen rendered by the shell.
#[must_use]
pub fn is_internal_url(url: &str) -> bool {
    if matches!(
        url,
        WELCOME_URL
            | SETTINGS_URL
            | SYNC_SETTINGS_URL
            | BOOKMARKS_URL
            | HISTORY_URL
            | DOWNLOADS_URL
            | PASSWORDS_URL
            | EXTENSIONS_URL
            | CRASHES_URL
            | REPORT_SITE_URL
    ) {
        return true;
    }
    let Some(route_id) = normalize_internal_route(url) else {
        return false;
    };
    route_id == "home"
        || route_id == "settings"
        || route_id == "crashes"
        || route_id == "report"
        || LIBRARY_ROUTES.iter().any(|(id, _)| *id == route_id)
        || SETTINGS_ROUTES.iter().any(|(id, _)| *id == route_id)
        || AGENT_ROUTES.contains(&route_id)
        || exception_spec(route_id).is_some()
        || ONBOARDING_ROUTES.contains(&route_id)
}

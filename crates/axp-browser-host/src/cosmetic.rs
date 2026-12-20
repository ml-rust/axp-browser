//! Host-side helper computing active cosmetic ad-blocking selectors for a navigation URL.

use axp_browser_net::FilterEngine;
use axp_browser_proto::BrowserSettings;
use url::Url;

/// Return the active cosmetic CSS selectors for `nav_url` after applying
/// `settings.content_blocking.shield_mode` and per-site overrides on `filter`.
#[must_use]
pub fn cosmetic_rules_for_url(
    filter: &FilterEngine,
    nav_url: &str,
    settings: &BrowserSettings,
) -> Vec<String> {
    let Ok(parsed) = Url::parse(nav_url) else {
        return Vec::new();
    };
    let Some(host) = parsed.host_str() else {
        return Vec::new();
    };
    filter
        .cosmetic_selectors_for_site(host, settings.content_blocking.shield_mode)
        .into_iter()
        .map(str::to_owned)
        .collect()
}

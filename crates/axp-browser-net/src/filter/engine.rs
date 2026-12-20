//! Compiled immutable network filter snapshot and O(1) empty fast-path engine.

use std::collections::HashMap;
use std::sync::Arc;

use axp_browser_proto::{BrowserSettings, ShieldMode};
use serde_json::Value;
use url::Url;

use super::cosmetic::CosmeticRuleIndex;
use super::types::{FilterDecision, FilterRequest, FilterResourceType};

#[derive(Debug, Clone)]
enum Pattern {
    DomainAnchor(String),
    DomainPathAnchor { domain: String, rest: String },
    Prefix(String),
    Substring(String),
}

#[derive(Debug, Clone)]
struct CompiledRule {
    raw: String,
    is_exception: bool,
    pattern: Pattern,
    third_party: Option<bool>,
    resource_types: Vec<FilterResourceType>,
    include_domains: Vec<String>,
    exclude_domains: Vec<String>,
}

#[derive(Debug, Default)]
struct FilterSnapshot {
    block_rules: Vec<CompiledRule>,
    allow_rules: Vec<CompiledRule>,
    cosmetic: CosmeticRuleIndex,
    site_overrides: HashMap<String, ShieldMode>,
}

/// Pre-resolve network filter engine supporting EasyList/EasyPrivacy/uBlock rules
/// and minimal MV3 `declarativeNetRequest` JSON rules.
///
/// An empty engine holds `snapshot: None`, making [`FilterEngine::check`] an O(1)
/// zero-allocation return of [`FilterDecision::Allow`].
#[derive(Debug, Clone, Default)]
pub struct FilterEngine {
    snapshot: Option<Arc<FilterSnapshot>>,
}

impl FilterEngine {
    /// Construct an empty filter engine with zero-cost O(1) pass-through checks.
    #[must_use]
    pub const fn empty() -> Self {
        Self { snapshot: None }
    }

    /// Return `true` when no compiled filter snapshot is attached.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.snapshot.is_none()
    }

    /// Compile filter rules from persisted [`BrowserSettings`].
    ///
    /// Returns [`FilterEngine::empty`] when `shield_mode` is [`ShieldMode::Off`].
    #[must_use]
    pub fn from_settings(settings: &BrowserSettings) -> Self {
        let cb = &settings.content_blocking;
        if cb.shield_mode == ShieldMode::Off {
            return Self::empty();
        }
        let mut combined = String::new();
        for list in &cb.enabled_lists {
            combined.push_str(list.builtin_rules());
            combined.push('\n');
        }
        let custom = cb.combined_custom_easylist();
        if !custom.is_empty() {
            combined.push_str(&custom);
            combined.push('\n');
        }
        Self::from_easylist(&combined)
    }

    /// Compile EasyList/EasyPrivacy/uBlock rule lines (network + cosmetic) into a new engine.
    #[must_use]
    pub fn from_easylist(rules: &str) -> Self {
        let mut snapshot = FilterSnapshot::default();
        for line in rules.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('!') || trimmed.starts_with('[') {
                continue;
            }
            if snapshot.cosmetic.parse_and_insert(trimmed) {
                continue;
            }
            if let Some(compiled) = compile_easylist_rule(trimmed) {
                if compiled.is_exception {
                    snapshot.allow_rules.push(compiled);
                } else {
                    snapshot.block_rules.push(compiled);
                }
            }
        }
        Self::from_snapshot_if_nonempty(snapshot)
    }

    /// Compile a minimal MV3 `declarativeNetRequest` JSON array of rule objects.
    ///
    /// Supported fields per rule: `id`, `action.type` (`block`/`allow`),
    /// `condition.urlFilter`, `condition.domains`, and `condition.resourceTypes`.
    #[must_use]
    pub fn from_mv3_dnr_json(json: &str) -> Self {
        let Ok(Value::Array(items)) = serde_json::from_str::<Value>(json) else {
            return Self::empty();
        };
        let mut snapshot = FilterSnapshot::default();
        for item in items {
            if let Some(compiled) = compile_dnr_rule(&item) {
                if compiled.is_exception {
                    snapshot.allow_rules.push(compiled);
                } else {
                    snapshot.block_rules.push(compiled);
                }
            }
        }
        Self::from_snapshot_if_nonempty(snapshot)
    }

    /// Return a new engine with a per-site [`ShieldMode`] override applied.
    #[must_use]
    pub fn with_site_override(&self, host: &str, mode: ShieldMode) -> Self {
        let mut snapshot = FilterSnapshot {
            block_rules: self
                .snapshot
                .as_ref()
                .map_or_else(Vec::new, |s| s.block_rules.clone()),
            allow_rules: self
                .snapshot
                .as_ref()
                .map_or_else(Vec::new, |s| s.allow_rules.clone()),
            cosmetic: self
                .snapshot
                .as_ref()
                .map_or_else(CosmeticRuleIndex::empty, |s| s.cosmetic.clone()),
            site_overrides: self
                .snapshot
                .as_ref()
                .map_or_else(HashMap::new, |s| s.site_overrides.clone()),
        };
        let normalized = normalize_host(host);
        if !normalized.is_empty() {
            snapshot.site_overrides.insert(normalized, mode);
        }
        Self {
            snapshot: Some(Arc::new(snapshot)),
        }
    }

    /// Evaluate `req` against the compiled rules.
    ///
    /// Returns [`FilterDecision::Allow`] immediately in O(1) when empty or when
    /// the effective shield mode for the site is [`ShieldMode::Off`].
    #[must_use]
    pub fn check(&self, req: &FilterRequest<'_>, default_mode: ShieldMode) -> FilterDecision {
        let Some(snapshot) = &self.snapshot else {
            return FilterDecision::Allow;
        };
        let effective_mode = effective_shield_mode(snapshot, req, default_mode);
        if effective_mode == ShieldMode::Off {
            return FilterDecision::Allow;
        }
        if snapshot.block_rules.is_empty() {
            return FilterDecision::Allow;
        }

        let url_str = req.url.as_str();
        let target_host = req.url.host_str().map(normalize_host).unwrap_or_default();
        let site_host = req
            .top_site
            .or(req.initiator_origin)
            .map(extract_host_normalized)
            .unwrap_or_default();

        let matched_block = snapshot
            .block_rules
            .iter()
            .find(|rule| rule_matches(rule, url_str, &target_host, &site_host, req));
        let Some(block_rule) = matched_block else {
            return FilterDecision::Allow;
        };

        if snapshot
            .allow_rules
            .iter()
            .any(|rule| rule_matches(rule, url_str, &target_host, &site_host, req))
        {
            return FilterDecision::Allow;
        }

        FilterDecision::Block {
            rule: block_rule.raw.clone(),
        }
    }

    /// Return the indexed cosmetic CSS selectors matching `host`.
    #[must_use]
    pub fn cosmetic_selectors_for_host(&self, host: &str) -> Vec<&str> {
        let Some(snapshot) = &self.snapshot else {
            return Vec::new();
        };
        snapshot.cosmetic.selectors_for_host(host)
    }

    /// Return cosmetic CSS selectors active for `host` after applying per-site
    /// [`ShieldMode`] overrides and `default_mode`.
    #[must_use]
    pub fn cosmetic_selectors_for_site(&self, host: &str, default_mode: ShieldMode) -> Vec<&str> {
        let Some(snapshot) = &self.snapshot else {
            return Vec::new();
        };
        let effective = effective_shield_mode_for_host(snapshot, host, default_mode);
        if effective == ShieldMode::Off {
            return Vec::new();
        }
        snapshot.cosmetic.selectors_for_host(host)
    }

    fn from_snapshot_if_nonempty(snapshot: FilterSnapshot) -> Self {
        if snapshot.block_rules.is_empty()
            && snapshot.allow_rules.is_empty()
            && snapshot.cosmetic.is_empty()
            && snapshot.site_overrides.is_empty()
        {
            Self::empty()
        } else {
            Self {
                snapshot: Some(Arc::new(snapshot)),
            }
        }
    }
}

fn effective_shield_mode(
    snapshot: &FilterSnapshot,
    req: &FilterRequest<'_>,
    default_mode: ShieldMode,
) -> ShieldMode {
    if snapshot.site_overrides.is_empty() {
        return default_mode;
    }
    let Some(raw_site) = req
        .top_site
        .or(req.initiator_origin)
        .or_else(|| req.url.host_str())
    else {
        return default_mode;
    };
    let host = extract_host_normalized(raw_site);
    effective_shield_mode_for_host(snapshot, &host, default_mode)
}

fn effective_shield_mode_for_host(
    snapshot: &FilterSnapshot,
    raw_host: &str,
    default_mode: ShieldMode,
) -> ShieldMode {
    if snapshot.site_overrides.is_empty() {
        return default_mode;
    }
    let host = extract_host_normalized(raw_host);
    let mut cursor = host.as_str();
    loop {
        if let Some(&mode) = snapshot.site_overrides.get(cursor) {
            return mode;
        }
        match cursor.split_once('.') {
            Some((_, parent)) => cursor = parent,
            None => return default_mode,
        }
    }
}

fn compile_easylist_rule(raw: &str) -> Option<CompiledRule> {
    let (is_exception, body) = match raw.strip_prefix("@@") {
        Some(rest) => (true, rest),
        None => (false, raw),
    };
    let (pattern_part, options_part) = match body.split_once('$') {
        Some((p, o)) => (p.trim(), Some(o.trim())),
        None => (body.trim(), None),
    };
    if pattern_part.is_empty() {
        return None;
    }

    let pattern = parse_pattern(pattern_part);
    let mut third_party = None;
    let mut resource_types = Vec::new();
    let mut include_domains = Vec::new();
    let mut exclude_domains = Vec::new();

    if let Some(opts) = options_part {
        for opt in opts.split(',') {
            let trimmed = opt.trim();
            if trimmed.eq_ignore_ascii_case("third-party") || trimmed.eq_ignore_ascii_case("3p") {
                third_party = Some(true);
            } else if trimmed.eq_ignore_ascii_case("~third-party")
                || trimmed.eq_ignore_ascii_case("first-party")
                || trimmed.eq_ignore_ascii_case("1p")
            {
                third_party = Some(false);
            } else if let Some(domain_list) = trimmed
                .strip_prefix("domain=")
                .or_else(|| trimmed.strip_prefix("DOMAIN="))
            {
                for item in domain_list.split('|') {
                    let norm = normalize_host(item.trim_start_matches('~'));
                    if norm.is_empty() {
                        continue;
                    }
                    if item.starts_with('~') {
                        exclude_domains.push(norm);
                    } else {
                        include_domains.push(norm);
                    }
                }
            } else if let Some(rtype) = parse_resource_type(trimmed) {
                resource_types.push(rtype);
            }
        }
    }

    Some(CompiledRule {
        raw: raw.to_owned(),
        is_exception,
        pattern,
        third_party,
        resource_types,
        include_domains,
        exclude_domains,
    })
}

fn compile_dnr_rule(value: &Value) -> Option<CompiledRule> {
    let obj = value.as_object()?;
    let id = obj
        .get("id")
        .and_then(Value::as_u64)
        .map_or_else(|| "dnr".to_owned(), |n| format!("dnr:{n}"));
    let action_type = obj
        .get("action")
        .and_then(|a| a.get("type"))
        .and_then(Value::as_str)?;
    let is_exception = match action_type {
        "block" => false,
        "allow" => true,
        _ => return None,
    };

    let condition = obj.get("condition")?.as_object()?;
    let url_filter = condition.get("urlFilter").and_then(Value::as_str)?;
    if url_filter.is_empty() {
        return None;
    }

    let include_domains = condition
        .get("domains")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(normalize_host)
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();

    let resource_types = condition
        .get("resourceTypes")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .filter_map(parse_resource_type)
                .collect()
        })
        .unwrap_or_default();

    Some(CompiledRule {
        raw: id,
        is_exception,
        pattern: parse_pattern(url_filter),
        third_party: None,
        resource_types,
        include_domains,
        exclude_domains: Vec::new(),
    })
}

fn parse_pattern(raw: &str) -> Pattern {
    if let Some(rest_after_anchor) = raw.strip_prefix("||") {
        let lower = rest_after_anchor.to_ascii_lowercase();
        let split_idx = lower.find(['^', '/', '?']);
        return match split_idx {
            None => Pattern::DomainAnchor(lower),
            Some(idx) => {
                let domain = lower.get(..idx).unwrap_or_default().to_owned();
                let tail = lower.get(idx..).unwrap_or_default();
                if tail == "^" {
                    Pattern::DomainAnchor(domain)
                } else {
                    let rest = tail.trim_start_matches('^').to_owned();
                    if rest.is_empty() {
                        Pattern::DomainAnchor(domain)
                    } else {
                        Pattern::DomainPathAnchor { domain, rest }
                    }
                }
            }
        };
    }
    if let Some(rest) = raw.strip_prefix('|') {
        return Pattern::Prefix(rest.trim_end_matches('^').to_ascii_lowercase());
    }
    Pattern::Substring(raw.trim_end_matches('^').to_ascii_lowercase())
}

fn parse_resource_type(raw: &str) -> Option<FilterResourceType> {
    match raw.to_ascii_lowercase().as_str() {
        "document" | "main_frame" => Some(FilterResourceType::Document),
        "subdocument" | "sub_frame" => Some(FilterResourceType::SubDocument),
        "script" => Some(FilterResourceType::Script),
        "stylesheet" => Some(FilterResourceType::Stylesheet),
        "image" => Some(FilterResourceType::Image),
        "xmlhttprequest" | "xhr" | "fetch" => Some(FilterResourceType::XmlHttpRequest),
        "other" => Some(FilterResourceType::Other),
        _ => None,
    }
}

fn rule_matches(
    rule: &CompiledRule,
    url_str: &str,
    target_host: &str,
    site_host: &str,
    req: &FilterRequest<'_>,
) -> bool {
    if let Some(want_third_party) = rule.third_party
        && req.is_third_party != want_third_party
    {
        return false;
    }
    if !rule.resource_types.is_empty() && !rule.resource_types.contains(&req.resource_type) {
        return false;
    }
    if !rule.include_domains.is_empty()
        && !rule
            .include_domains
            .iter()
            .any(|d| host_matches_domain(site_host, d))
    {
        return false;
    }
    if rule
        .exclude_domains
        .iter()
        .any(|d| host_matches_domain(site_host, d))
    {
        return false;
    }

    match &rule.pattern {
        Pattern::DomainAnchor(domain) => host_matches_domain(target_host, domain),
        Pattern::DomainPathAnchor { domain, rest } => {
            host_matches_domain(target_host, domain) && path_query_matches(req.url, rest)
        }
        Pattern::Prefix(prefix) => url_str.to_ascii_lowercase().starts_with(prefix),
        Pattern::Substring(sub) => url_str.to_ascii_lowercase().contains(sub),
    }
}

fn path_query_matches(url: &Url, rest: &str) -> bool {
    let mut path_and_query = url.path().to_ascii_lowercase();
    if let Some(query) = url.query() {
        path_and_query.push('?');
        path_and_query.push_str(&query.to_ascii_lowercase());
    }
    let query_match_target = if rest.starts_with('?') && url.path() == "/" {
        path_and_query.strip_prefix('/').unwrap_or(&path_and_query)
    } else {
        path_and_query.as_str()
    };
    if !rest.contains('^') {
        return query_match_target.starts_with(rest);
    }
    let Some((prefix, _)) = rest.split_once('^') else {
        return query_match_target.starts_with(rest);
    };
    if let Some(after) = query_match_target.strip_prefix(prefix) {
        return after
            .as_bytes()
            .first()
            .is_none_or(|b| matches!(b, b'/' | b'?' | b'&' | b'=' | b':' | b'#' | b';'));
    }
    false
}

fn host_matches_domain(host: &str, domain: &str) -> bool {
    !host.is_empty() && (host == domain || host.ends_with(&format!(".{domain}")))
}

fn normalize_host(raw: &str) -> String {
    raw.trim().trim_end_matches('.').to_ascii_lowercase()
}

fn extract_host_normalized(raw: &str) -> String {
    if let Ok(parsed) = Url::parse(raw)
        && let Some(host) = parsed.host_str()
    {
        return normalize_host(host);
    }
    normalize_host(raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req<'a>(url: &'a Url, top_site: Option<&'a str>, is_third_party: bool) -> FilterRequest<'a> {
        FilterRequest {
            url,
            top_site,
            initiator_origin: top_site,
            resource_type: FilterResourceType::Script,
            is_third_party,
        }
    }

    #[test]
    fn empty_engine_allows_in_o1() -> Result<(), url::ParseError> {
        let engine = FilterEngine::empty();
        assert!(engine.is_empty());
        let url = Url::parse("https://tracker.example/beacon.js")?;
        assert_eq!(
            engine.check(
                &req(&url, Some("https://site.example"), true),
                ShieldMode::Standard
            ),
            FilterDecision::Allow
        );
        Ok(())
    }

    #[test]
    fn domain_anchor_exceptions_and_third_party_modifier() -> Result<(), url::ParseError> {
        let engine = FilterEngine::from_easylist(
            "\
! EasyList sample
||tracker.example^$third-party,script
@@||allowed.tracker.example^
||ads.example^$domain=news.example|~clean.example
",
        );

        let tracker = Url::parse("https://sub.tracker.example/t.js")?;
        assert!(matches!(
            engine.check(
                &req(&tracker, Some("https://site.example"), true),
                ShieldMode::Standard
            ),
            FilterDecision::Block { .. }
        ));
        // First-party request is allowed because of `$third-party`.
        assert_eq!(
            engine.check(
                &req(&tracker, Some("https://tracker.example"), false),
                ShieldMode::Standard
            ),
            FilterDecision::Allow
        );

        let allowed = Url::parse("https://allowed.tracker.example/ok.js")?;
        assert_eq!(
            engine.check(
                &req(&allowed, Some("https://site.example"), true),
                ShieldMode::Standard
            ),
            FilterDecision::Allow
        );

        let ads = Url::parse("https://ads.example/banner.js")?;
        assert!(matches!(
            engine.check(
                &req(&ads, Some("https://news.example"), true),
                ShieldMode::Standard
            ),
            FilterDecision::Block { .. }
        ));
        assert_eq!(
            engine.check(
                &req(&ads, Some("https://other.example"), true),
                ShieldMode::Standard
            ),
            FilterDecision::Allow
        );

        // ShieldMode::Off bypasses rules.
        let off_engine = engine.with_site_override("news.example", ShieldMode::Off);
        assert_eq!(
            off_engine.check(
                &req(&ads, Some("https://news.example"), true),
                ShieldMode::Standard
            ),
            FilterDecision::Allow
        );
        Ok(())
    }

    #[test]
    fn mv3_dnr_json_block_and_allow() -> Result<(), url::ParseError> {
        let dnr = r#"[
            {"id": 1, "action": {"type": "block"}, "condition": {"urlFilter": "||doubleclick.example^", "resourceTypes": ["script"]}},
            {"id": 2, "action": {"type": "allow"}, "condition": {"urlFilter": "||safe.doubleclick.example^"}}
        ]"#;
        let engine = FilterEngine::from_mv3_dnr_json(dnr);
        let blocked = Url::parse("https://ad.doubleclick.example/tag.js")?;
        assert_eq!(
            engine.check(&req(&blocked, None, true), ShieldMode::Standard),
            FilterDecision::Block {
                rule: "dnr:1".to_owned()
            }
        );

        let allowed = Url::parse("https://safe.doubleclick.example/tag.js")?;
        assert_eq!(
            engine.check(&req(&allowed, None, true), ShieldMode::Standard),
            FilterDecision::Allow
        );
        Ok(())
    }

    #[test]
    fn domain_path_and_query_anchors_do_not_overmatch() -> Result<(), url::ParseError> {
        let engine = FilterEngine::from_easylist("||example.com/ad.js\n||example.com?a=1\n");

        let exact_path = Url::parse("https://example.com/ad.js")?;
        assert!(matches!(
            engine.check(&req(&exact_path, None, true), ShieldMode::Standard),
            FilterDecision::Block { .. }
        ));
        let sub_path = Url::parse("https://sub.example.com/ad.js")?;
        assert!(matches!(
            engine.check(&req(&sub_path, None, true), ShieldMode::Standard),
            FilterDecision::Block { .. }
        ));

        let lookalike = Url::parse("https://evil-example.com/ad.js")?;
        assert_eq!(
            engine.check(&req(&lookalike, None, true), ShieldMode::Standard),
            FilterDecision::Allow
        );
        let embedded = Url::parse("https://other.com/?u=example.com/ad.js")?;
        assert_eq!(
            engine.check(&req(&embedded, None, true), ShieldMode::Standard),
            FilterDecision::Allow
        );

        let query_match = Url::parse("https://example.com/?a=1")?;
        assert!(matches!(
            engine.check(&req(&query_match, None, true), ShieldMode::Standard),
            FilterDecision::Block { .. }
        ));
        let query_miss = Url::parse("https://evil-example.com/?a=1")?;
        assert_eq!(
            engine.check(&req(&query_miss, None, true), ShieldMode::Standard),
            FilterDecision::Allow
        );
        Ok(())
    }

    #[test]
    fn from_settings_off_mode_allows_all() -> Result<(), url::ParseError> {
        let mut settings = BrowserSettings::default();
        settings.content_blocking.shield_mode = ShieldMode::Off;
        let engine = FilterEngine::from_settings(&settings);
        assert!(engine.is_empty());

        let ad = Url::parse("https://pagead2.googlesyndication.com/pagead/js/adsbygoogle.js")?;
        assert_eq!(
            engine.check(
                &req(&ad, Some("https://news.example"), true),
                settings.content_blocking.shield_mode
            ),
            FilterDecision::Allow
        );
        Ok(())
    }

    #[test]
    fn from_settings_applies_enabled_lists_and_custom_rules() -> Result<(), url::ParseError> {
        use axp_browser_proto::FilterListKind;

        let mut settings = BrowserSettings::default();
        settings.content_blocking.enabled_lists = vec![FilterListKind::EasyPrivacy];
        settings.content_blocking.custom_rules = vec![
            "||custom-block.example^".to_owned(),
            "@@||ok.custom-block.example^".to_owned(),
        ];

        let engine = FilterEngine::from_settings(&settings);
        let tracker = Url::parse("https://www.google-analytics.com/analytics.js")?;
        assert!(matches!(
            engine.check(
                &req(&tracker, Some("https://site.example"), true),
                ShieldMode::Standard
            ),
            FilterDecision::Block { .. }
        ));

        // EasyList is disabled in this config so doubleclick is not blocked by built-in rules.
        let ad = Url::parse("https://securepubads.g.doubleclick.net/tag/js/gpt.js")?;
        assert_eq!(
            engine.check(
                &req(&ad, Some("https://site.example"), true),
                ShieldMode::Standard
            ),
            FilterDecision::Allow
        );

        let custom_blocked = Url::parse("https://cdn.custom-block.example/t.js")?;
        assert!(matches!(
            engine.check(
                &req(&custom_blocked, Some("https://site.example"), true),
                ShieldMode::Standard
            ),
            FilterDecision::Block { .. }
        ));

        let custom_allowed = Url::parse("https://ok.custom-block.example/t.js")?;
        assert_eq!(
            engine.check(
                &req(&custom_allowed, Some("https://site.example"), true),
                ShieldMode::Standard
            ),
            FilterDecision::Allow
        );
        Ok(())
    }

    #[test]
    fn cosmetic_selectors_for_site_honors_per_site_shield_off() {
        let engine = FilterEngine::from_easylist("##.ad-banner\nnews.example##.sponsored\n");
        let overridden = engine.with_site_override("news.example", ShieldMode::Off);
        assert!(
            overridden
                .cosmetic_selectors_for_site("news.example", ShieldMode::Standard)
                .is_empty()
        );
        let active = overridden.cosmetic_selectors_for_site("other.example", ShieldMode::Standard);
        assert!(active.contains(&".ad-banner"));
        assert!(
            overridden
                .cosmetic_selectors_for_site("other.example", ShieldMode::Off)
                .is_empty()
        );
    }
}

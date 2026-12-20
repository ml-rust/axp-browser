//! Deterministic link router with tracking-param stripping, cross-profile isolation,
//! and redirect re-evaluation.

use axp_browser_net::{sanitize_redirect_headers, strip_tracking_params};
use axp_browser_proto::ShieldMode;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::oopif::OpenerRegistry;

/// Hostname matching rule for a [`LinkRouteRule`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostPattern {
    /// Exact ASCII case-insensitive host match.
    Exact(String),
    /// Matches the domain itself or any dot-boundary subdomain (never `notexample.com`).
    SuffixWildcard(String),
}

impl HostPattern {
    fn matches(&self, host: &str) -> bool {
        let host = host.to_ascii_lowercase();
        match self {
            Self::Exact(expected) => host == expected.to_ascii_lowercase(),
            Self::SuffixWildcard(suffix) => {
                let suffix = suffix.trim_start_matches('.').to_ascii_lowercase();
                host == suffix
                    || host
                        .strip_suffix(&suffix)
                        .is_some_and(|prefix| prefix.ends_with('.'))
            }
        }
    }
}

/// Source constraint specifying which navigations a rule applies to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteSource {
    /// External OS link launch.
    ExternalOs,
    /// Any in-browser tab regardless of profile.
    AnyTab,
    /// Only navigations originating from the named profile.
    FromProfile(String),
}

impl RouteSource {
    fn matches(&self, source_profile_id: Option<&str>) -> bool {
        match self {
            Self::ExternalOs => source_profile_id.is_none(),
            Self::AnyTab => source_profile_id.is_some(),
            Self::FromProfile(expected) => source_profile_id == Some(expected.as_str()),
        }
    }
}

/// Single ordered routing rule evaluated by [`LinkRouter`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkRouteRule {
    /// Rule identifier for debugging and audit.
    pub id: String,
    /// Evaluation priority (ascending order; first match wins).
    pub order: u32,
    /// Disabled rules are skipped.
    pub enabled: bool,
    /// Source filter.
    pub source: RouteSource,
    /// Host matching pattern.
    pub host_pattern: HostPattern,
    /// Optional path prefix filter.
    pub path_prefix: Option<String>,
    /// Optional substring filter applied to the query string *after* tracking-param stripping.
    pub query_match: Option<String>,
    /// Profile identifier selected when this rule matches.
    pub target_profile_id: String,
    /// Whether this rule is re-evaluated on HTTP redirects.
    pub re_evaluate_on_redirect: bool,
}

/// Result produced by [`LinkRouter`] evaluation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouteDecision {
    /// Matching rule identifier, if any.
    pub matched_rule_id: Option<String>,
    /// Target profile selected for the navigation.
    pub target_profile_id: String,
    /// Normalized destination URL with tracking parameters stripped.
    pub sanitized_url: String,
    /// `true` when navigation crosses profile boundaries and must strip `Referer`.
    pub strip_referer: bool,
    /// `true` when navigation crosses profile boundaries and must sever `opener`.
    pub sever_opener: bool,
}

/// Ordered URL-pattern link router enforcing cross-profile opener and `Referer` isolation.
#[derive(Clone, Debug, Default)]
pub struct LinkRouter {
    rules: Vec<LinkRouteRule>,
    default_profile_id: String,
}

impl LinkRouter {
    /// Create a router with `default_profile_id` and `rules` sorted by ascending `order`.
    #[must_use]
    pub fn new(default_profile_id: String, mut rules: Vec<LinkRouteRule>) -> Self {
        rules.sort_by_key(|r| r.order);
        Self {
            rules,
            default_profile_id,
        }
    }

    /// Evaluate all enabled rules against `raw_url` after stripping tracking parameters.
    #[must_use]
    pub fn evaluate(&self, raw_url: &str, source_profile_id: Option<&str>) -> RouteDecision {
        self.evaluate_internal(raw_url, source_profile_id, false)
    }

    /// Sanitize redirect headers and re-evaluate rules marked `re_evaluate_on_redirect`.
    #[must_use]
    pub fn evaluate_redirect(
        &self,
        current_origin: &str,
        next_url: &str,
        source_profile_id: &str,
        headers: &mut Vec<(String, String)>,
    ) -> RouteDecision {
        let next_origin = Url::parse(next_url)
            .ok()
            .map(|u| u.origin().ascii_serialization())
            .unwrap_or_default();
        let _ = sanitize_redirect_headers(current_origin, &next_origin, headers);
        self.evaluate_internal(next_url, Some(source_profile_id), true)
    }

    fn evaluate_internal(
        &self,
        raw_url: &str,
        source_profile_id: Option<&str>,
        redirect_only: bool,
    ) -> RouteDecision {
        let mut sanitized_url = raw_url.to_owned();
        let parsed = Url::parse(raw_url).ok().map(|mut url| {
            let _ = strip_tracking_params(&mut url, None, ShieldMode::Standard);
            sanitized_url = url.to_string();
            url
        });

        let matched = parsed.as_ref().and_then(|url| {
            let host = url.host_str()?;
            let path = url.path();
            let query = url.query().unwrap_or("");
            self.rules.iter().find(|rule| {
                rule.enabled
                    && (!redirect_only || rule.re_evaluate_on_redirect)
                    && rule.source.matches(source_profile_id)
                    && rule.host_pattern.matches(host)
                    && rule
                        .path_prefix
                        .as_deref()
                        .is_none_or(|prefix| path.starts_with(prefix))
                    && rule
                        .query_match
                        .as_deref()
                        .is_none_or(|needle| query.contains(needle))
            })
        });

        let (matched_rule_id, target_profile_id) = match matched {
            Some(rule) => (Some(rule.id.clone()), rule.target_profile_id.clone()),
            None => (
                None,
                source_profile_id
                    .unwrap_or(&self.default_profile_id)
                    .to_owned(),
            ),
        };
        let is_cross_profile = source_profile_id.is_some_and(|src| src != target_profile_id);

        RouteDecision {
            matched_rule_id,
            target_profile_id,
            sanitized_url,
            strip_referer: is_cross_profile,
            sever_opener: is_cross_profile,
        }
    }
}

/// Sever the `OpenerEdge` for `popup_tab_id` and strip `Referer` headers (case-insensitive).
pub fn apply_cross_profile_isolation(
    opener_registry: &mut OpenerRegistry,
    popup_tab_id: u64,
    headers: &mut Vec<(String, String)>,
) {
    let _ = opener_registry.remove(popup_tab_id);
    headers.retain(|(name, _)| !name.eq_ignore_ascii_case("referer"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oopif::OpenerEdge;

    #[test]
    fn suffix_wildcard_enforces_dot_boundary() {
        let pattern = HostPattern::SuffixWildcard("example.com".to_owned());
        assert!(pattern.matches("example.com"));
        assert!(pattern.matches("sub.example.com"));
        assert!(pattern.matches("a.b.EXAMPLE.COM"));
        assert!(!pattern.matches("notexample.com"));
    }

    #[test]
    fn strips_tracking_params_before_matching_and_respects_order() {
        let router = LinkRouter::new(
            "personal".to_owned(),
            vec![
                LinkRouteRule {
                    id: "fallback".to_owned(),
                    order: 20,
                    enabled: true,
                    source: RouteSource::AnyTab,
                    host_pattern: HostPattern::SuffixWildcard("corp.test".to_owned()),
                    path_prefix: None,
                    query_match: None,
                    target_profile_id: "work".to_owned(),
                    re_evaluate_on_redirect: true,
                },
                LinkRouteRule {
                    id: "tracker-check".to_owned(),
                    order: 10,
                    enabled: true,
                    source: RouteSource::AnyTab,
                    host_pattern: HostPattern::Exact("app.corp.test".to_owned()),
                    path_prefix: Some("/admin".to_owned()),
                    query_match: Some("fbclid".to_owned()),
                    target_profile_id: "admin".to_owned(),
                    re_evaluate_on_redirect: false,
                },
            ],
        );

        let decision = router.evaluate("https://app.corp.test/admin?fbclid=123", Some("personal"));
        assert_eq!(decision.matched_rule_id.as_deref(), Some("fallback"));
        assert_eq!(decision.target_profile_id, "work");
        assert!(!decision.sanitized_url.contains("fbclid"));
        assert!(decision.strip_referer);
        assert!(decision.sever_opener);
    }

    #[test]
    fn redirect_sanitizes_headers_and_cross_profile_isolation_severs_opener() {
        let router = LinkRouter::new(
            "personal".to_owned(),
            vec![LinkRouteRule {
                id: "sso".to_owned(),
                order: 1,
                enabled: true,
                source: RouteSource::FromProfile("personal".to_owned()),
                host_pattern: HostPattern::Exact("sso.work.test".to_owned()),
                path_prefix: None,
                query_match: None,
                target_profile_id: "work".to_owned(),
                re_evaluate_on_redirect: true,
            }],
        );
        let mut headers = vec![
            ("Authorization".to_owned(), "Bearer tok".to_owned()),
            (
                "Referer".to_owned(),
                "https://personal.test/page".to_owned(),
            ),
            ("Accept".to_owned(), "text/html".to_owned()),
        ];
        let decision = router.evaluate_redirect(
            "https://personal.test",
            "https://sso.work.test/login",
            "personal",
            &mut headers,
        );
        assert_eq!(decision.target_profile_id, "work");
        assert!(decision.strip_referer);
        assert!(decision.sever_opener);
        assert!(
            !headers
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("authorization"))
        );

        let mut openers = OpenerRegistry::new();
        openers
            .register(OpenerEdge {
                opener_tab_id: 1,
                popup_tab_id: 2,
                opener_origin_id: 10,
                popup_origin_id: 20,
                closed: false,
            })
            .expect("register");
        apply_cross_profile_isolation(&mut openers, 2, &mut headers);
        assert!(openers.get(2).is_none());
        assert!(
            !headers
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("referer"))
        );
    }
}

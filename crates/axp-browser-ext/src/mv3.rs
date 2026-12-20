//! Manifest V3 metadata parser and `declarativeNetRequest` compiler.

use std::collections::HashSet;

use axp_browser_net::FilterEngine;
use serde::{Deserialize, Serialize};

use crate::ExtError;

/// Maximum number of `declarativeNetRequest` rules permitted in a single ruleset.
pub const MAX_DNR_RULES: usize = 10_000;

/// Background execution entry point declared in a Manifest V3 package.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mv3Background {
    /// Optional JavaScript service worker script path inside the extension package.
    #[serde(default)]
    pub service_worker: Option<String>,
    /// Optional WebAssembly module path inside the extension package.
    #[serde(default)]
    pub wasm_module: Option<String>,
}

/// Content script declaration specifying URL match patterns and assets to inject.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mv3ContentScript {
    /// Match patterns (`<all_urls>` or `scheme://host/path` with `*` wildcards).
    #[serde(default)]
    pub matches: Vec<String>,
    /// JavaScript asset paths (or Wasm hook identifiers) to dispatch on match.
    #[serde(default)]
    pub js: Vec<String>,
    /// Stylesheet paths or inline CSS entries to inject on match.
    #[serde(default)]
    pub css: Vec<String>,
    /// Optional injection timing (`document_start`, `document_end`, `document_idle`).
    #[serde(default)]
    pub run_at: Option<String>,
}

/// Single static ruleset resource entry inside `declarative_net_request.rule_resources`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mv3DnrRuleResource {
    /// Logical ruleset identifier.
    pub id: String,
    /// Whether this ruleset is enabled by default.
    #[serde(default)]
    pub enabled: bool,
    /// Relative path to the JSON file containing DNR rules.
    pub path: String,
}

/// Optional `declarative_net_request` section inside a Manifest V3 package.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mv3DeclarativeNetRequest {
    /// Static ruleset JSON resources packaged with the extension.
    #[serde(default)]
    pub rule_resources: Vec<Mv3DnrRuleResource>,
}

/// Parsed Manifest V3 extension descriptor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mv3Manifest {
    /// Must equal `3`.
    pub manifest_version: u32,
    /// Human-readable extension name.
    pub name: String,
    /// Extension version string.
    pub version: String,
    /// Optional extension description.
    #[serde(default)]
    pub description: Option<String>,
    /// Requested permissions list.
    #[serde(default)]
    pub permissions: Vec<String>,
    /// Optional host permission patterns.
    #[serde(default)]
    pub host_permissions: Vec<String>,
    /// Optional background service worker or Wasm module configuration.
    #[serde(default)]
    pub background: Option<Mv3Background>,
    /// Optional content script definitions matched against navigated URLs.
    #[serde(default)]
    pub content_scripts: Vec<Mv3ContentScript>,
    /// Optional `declarative_net_request` static ruleset declarations.
    #[serde(default)]
    pub declarative_net_request: Option<Mv3DeclarativeNetRequest>,
}

/// Supported MV3 `declarativeNetRequest` action types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DnrActionType {
    /// Block matching requests prior to resolution.
    Block,
    /// Allow matching requests, overriding block rules.
    Allow,
}

/// Action object inside an MV3 `declarativeNetRequest` rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DnrAction {
    /// Action kind (`block` or `allow`).
    #[serde(rename = "type")]
    pub action_type: DnrActionType,
}

/// Match condition object inside an MV3 `declarativeNetRequest` rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DnrCondition {
    /// URL filter pattern (substring or EasyList-style domain anchor).
    #[serde(rename = "urlFilter")]
    pub url_filter: String,
    /// Optional list of initiator domains where this rule applies.
    #[serde(default)]
    pub domains: Vec<String>,
    /// Optional list of resource types where this rule applies.
    #[serde(default, rename = "resourceTypes")]
    pub resource_types: Vec<String>,
}

/// Single MV3 `declarativeNetRequest` rule entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DnrRule {
    /// Positive unique rule identifier.
    pub id: u64,
    /// Rule action.
    pub action: DnrAction,
    /// Rule matching condition.
    pub condition: DnrCondition,
}

/// Parse and validate a Manifest V3 JSON document.
pub fn parse_mv3_manifest(json: &str) -> Result<Mv3Manifest, ExtError> {
    let manifest: Mv3Manifest =
        serde_json::from_str(json).map_err(|err| ExtError::InvalidManifest(err.to_string()))?;
    if manifest.manifest_version != 3 {
        return Err(ExtError::InvalidManifest(format!(
            "unsupported manifest_version {}, expected 3",
            manifest.manifest_version
        )));
    }
    if manifest.name.trim().is_empty() {
        return Err(ExtError::InvalidManifest(
            "manifest name must not be empty".to_owned(),
        ));
    }
    if manifest.version.trim().is_empty() {
        return Err(ExtError::InvalidManifest(
            "manifest version must not be empty".to_owned(),
        ));
    }
    Ok(manifest)
}

const VALID_DNR_RESOURCE_TYPES: &[&str] = &[
    "document",
    "main_frame",
    "subdocument",
    "sub_frame",
    "script",
    "stylesheet",
    "image",
    "xmlhttprequest",
    "xhr",
    "fetch",
    "other",
];

fn is_valid_dnr_resource_type(resource_type: &str) -> bool {
    VALID_DNR_RESOURCE_TYPES
        .iter()
        .any(|allowed| resource_type.eq_ignore_ascii_case(allowed))
}

/// Validate and compile MV3 `declarativeNetRequest` rules into a [`FilterEngine`].
///
/// Matching `allow` rules take precedence over matching `block` rules within
/// the compiled [`FilterEngine`].
pub fn compile_dnr_rules(rules: &[DnrRule]) -> Result<FilterEngine, ExtError> {
    if rules.len() > MAX_DNR_RULES {
        return Err(ExtError::InvalidRule(format!(
            "ruleset has {} rules, exceeding max {MAX_DNR_RULES}",
            rules.len()
        )));
    }
    let mut seen_ids = HashSet::with_capacity(rules.len());
    for rule in rules {
        if rule.id == 0 {
            return Err(ExtError::InvalidRule(
                "rule id must be greater than zero".to_owned(),
            ));
        }
        if !seen_ids.insert(rule.id) {
            return Err(ExtError::InvalidRule(format!(
                "duplicate rule id {}",
                rule.id
            )));
        }
        if rule.condition.url_filter.trim().is_empty() {
            return Err(ExtError::InvalidRule(format!(
                "rule {} has an empty urlFilter",
                rule.id
            )));
        }
        for resource_type in &rule.condition.resource_types {
            if !is_valid_dnr_resource_type(resource_type) {
                return Err(ExtError::InvalidRule(format!(
                    "rule {} has unknown resourceType `{resource_type}`",
                    rule.id
                )));
            }
        }
    }
    let json =
        serde_json::to_string(rules).map_err(|err| ExtError::Serialization(err.to_string()))?;
    Ok(FilterEngine::from_mv3_dnr_json(&json))
}

/// Returns `true` when `url` matches an MV3 match pattern.
///
/// Supports `<all_urls>` and `scheme://host/path` with `*` wildcards in scheme,
/// host (including `*.example.com`), and path segments.
#[must_use]
pub fn matches_url_pattern(pattern: &str, url: &str) -> bool {
    let Some((url_scheme, url_rest)) = url.split_once("://") else {
        return false;
    };
    if pattern == "<all_urls>" {
        return matches!(
            url_scheme.to_ascii_lowercase().as_str(),
            "http" | "https" | "ws" | "wss" | "file" | "ftp"
        );
    }
    let Some((pat_scheme, pat_rest)) = pattern.split_once("://") else {
        return false;
    };
    if !scheme_matches(pat_scheme, url_scheme) {
        return false;
    }
    let (pat_host, pat_path) = split_host_and_path(pat_rest);
    let (url_host, url_path) = split_host_and_path(url_rest);
    if !host_matches(pat_host, url_host) {
        return false;
    }
    wildcard_matches(pat_path, url_path)
}

fn scheme_matches(pattern_scheme: &str, url_scheme: &str) -> bool {
    if pattern_scheme == "*" {
        return url_scheme.eq_ignore_ascii_case("http") || url_scheme.eq_ignore_ascii_case("https");
    }
    pattern_scheme.eq_ignore_ascii_case(url_scheme)
}

fn split_host_and_path(rest: &str) -> (&str, &str) {
    match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    }
}

fn host_matches(pattern_host: &str, url_host: &str) -> bool {
    if pattern_host == "*" {
        return true;
    }
    let clean_url_host = strip_default_or_any_port(pattern_host, url_host);
    if let Some(suffix) = pattern_host.strip_prefix("*.") {
        return clean_url_host.eq_ignore_ascii_case(suffix)
            || clean_url_host
                .to_ascii_lowercase()
                .ends_with(&format!(".{}", suffix.to_ascii_lowercase()));
    }
    pattern_host.eq_ignore_ascii_case(clean_url_host)
}

fn strip_default_or_any_port<'a>(pattern_host: &str, url_host: &'a str) -> &'a str {
    if pattern_host.contains(':') {
        return url_host;
    }
    match url_host.rsplit_once(':') {
        Some((host, port)) if !host.contains(']') && port.bytes().all(|b| b.is_ascii_digit()) => {
            host
        }
        _ => url_host,
    }
}

fn wildcard_matches(pattern: &str, text: &str) -> bool {
    let p = pattern.as_bytes();
    let t = text.as_bytes();
    let mut pi = 0usize;
    let mut ti = 0usize;
    let mut star_idx: Option<usize> = None;
    let mut match_idx = 0usize;

    while ti < t.len() {
        if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star_idx = Some(pi);
            match_idx = ti;
            pi += 1;
        } else if let Some(star) = star_idx {
            pi = star + 1;
            match_idx += 1;
            ti = match_idx;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

#[cfg(test)]
mod tests {
    use axp_browser_net::{FilterDecision, FilterRequest, FilterResourceType};
    use axp_browser_proto::ShieldMode;
    use url::Url;

    use super::*;

    #[test]
    fn parses_valid_mv3_manifest_and_rejects_invalid() {
        let valid = r#"{
            "manifest_version": 3,
            "name": "Tracker Blocker",
            "version": "1.2.0",
            "permissions": ["declarativeNetRequest", "storage"]
        }"#;
        let parsed = parse_mv3_manifest(valid);
        assert!(parsed.is_ok());

        let v2 = r#"{"manifest_version": 2, "name": "Old", "version": "1.0"}"#;
        assert!(matches!(
            parse_mv3_manifest(v2),
            Err(ExtError::InvalidManifest(_))
        ));

        let empty_name = r#"{"manifest_version": 3, "name": "  ", "version": "1.0"}"#;
        assert!(matches!(
            parse_mv3_manifest(empty_name),
            Err(ExtError::InvalidManifest(_))
        ));

        let empty_version = r#"{"manifest_version": 3, "name": "Ok", "version": ""}"#;
        assert!(matches!(
            parse_mv3_manifest(empty_version),
            Err(ExtError::InvalidManifest(_))
        ));
    }

    #[test]
    fn rejects_zero_duplicate_and_empty_filter_rule_ids() {
        let zero = vec![DnrRule {
            id: 0,
            action: DnrAction {
                action_type: DnrActionType::Block,
            },
            condition: DnrCondition {
                url_filter: "tracker.example".to_owned(),
                domains: Vec::new(),
                resource_types: Vec::new(),
            },
        }];
        assert!(matches!(
            compile_dnr_rules(&zero),
            Err(ExtError::InvalidRule(_))
        ));

        let dup = vec![
            DnrRule {
                id: 1,
                action: DnrAction {
                    action_type: DnrActionType::Block,
                },
                condition: DnrCondition {
                    url_filter: "a.example".to_owned(),
                    domains: Vec::new(),
                    resource_types: Vec::new(),
                },
            },
            DnrRule {
                id: 1,
                action: DnrAction {
                    action_type: DnrActionType::Allow,
                },
                condition: DnrCondition {
                    url_filter: "b.example".to_owned(),
                    domains: Vec::new(),
                    resource_types: Vec::new(),
                },
            },
        ];
        assert!(matches!(
            compile_dnr_rules(&dup),
            Err(ExtError::InvalidRule(_))
        ));

        let empty = vec![DnrRule {
            id: 2,
            action: DnrAction {
                action_type: DnrActionType::Block,
            },
            condition: DnrCondition {
                url_filter: "   ".to_owned(),
                domains: Vec::new(),
                resource_types: Vec::new(),
            },
        }];
        assert!(matches!(
            compile_dnr_rules(&empty),
            Err(ExtError::InvalidRule(_))
        ));
    }

    #[test]
    fn compiled_dnr_blocks_tracker_and_honors_allow_exception()
    -> Result<(), Box<dyn std::error::Error>> {
        let rules = vec![
            DnrRule {
                id: 1,
                action: DnrAction {
                    action_type: DnrActionType::Block,
                },
                condition: DnrCondition {
                    url_filter: "||tracker.example/".to_owned(),
                    domains: Vec::new(),
                    resource_types: vec!["script".to_owned()],
                },
            },
            DnrRule {
                id: 2,
                action: DnrAction {
                    action_type: DnrActionType::Allow,
                },
                condition: DnrCondition {
                    url_filter: "||tracker.example/safe.js".to_owned(),
                    domains: Vec::new(),
                    resource_types: vec!["script".to_owned()],
                },
            },
        ];
        let engine = compile_dnr_rules(&rules)?;

        let blocked_url = Url::parse("https://tracker.example/beacon.js")?;
        let blocked_req = FilterRequest {
            url: &blocked_url,
            top_site: Some("https://site.example"),
            initiator_origin: Some("https://site.example"),
            resource_type: FilterResourceType::Script,
            is_third_party: true,
        };
        assert_eq!(
            engine.check(&blocked_req, ShieldMode::Standard),
            FilterDecision::Block {
                rule: "dnr:1".to_owned()
            }
        );

        let allowed_url = Url::parse("https://tracker.example/safe.js")?;
        let allowed_req = FilterRequest {
            url: &allowed_url,
            top_site: Some("https://site.example"),
            initiator_origin: Some("https://site.example"),
            resource_type: FilterResourceType::Script,
            is_third_party: true,
        };
        assert_eq!(
            engine.check(&allowed_req, ShieldMode::Standard),
            FilterDecision::Allow
        );
        Ok(())
    }
}

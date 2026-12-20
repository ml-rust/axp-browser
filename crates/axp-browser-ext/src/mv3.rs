//! Manifest V3 metadata parser and `declarativeNetRequest` compiler.

use std::collections::HashSet;

use axp_browser_net::FilterEngine;
use serde::{Deserialize, Serialize};

use crate::ExtError;

/// Maximum number of `declarativeNetRequest` rules permitted in a single ruleset.
pub const MAX_DNR_RULES: usize = 10_000;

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

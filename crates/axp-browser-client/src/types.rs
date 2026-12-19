//! Typed request and response payloads for `browser.*` AXP `1.0` capabilities.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Result returned by `browser.open`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenResult {
    /// Host-assigned tab identifier.
    pub tab_id: u64,
    /// Resolved URL loaded in the tab, if reported.
    #[serde(default)]
    pub url: Option<String>,
    /// Document title, if reported.
    #[serde(default)]
    pub title: Option<String>,
}

/// Result returned by `browser.observe`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ObserveResult {
    /// Observed semantic nodes in the active frame.
    #[serde(default)]
    pub nodes: Vec<Value>,
    /// Monotonic projection revision, if reported.
    #[serde(default)]
    pub revision: Option<u64>,
    /// Document navigation epoch, if reported.
    #[serde(default)]
    pub document_epoch: Option<u64>,
}

/// Single element match returned by `browser.find`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FindMatch {
    /// Authenticated opaque element reference token.
    pub opaque_ref: String,
    /// ARIA or semantic role, if reported.
    #[serde(default)]
    pub role: Option<String>,
    /// Accessible name or label, if reported.
    #[serde(default)]
    pub name: Option<String>,
}

/// Result returned by `browser.find`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FindResult {
    /// Ranked list of matching semantic elements.
    #[serde(default)]
    pub matches: Vec<FindMatch>,
}

/// Structured filter parameters for `browser.query`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueryFilter {
    /// Optional semantic role filter (for example `"button"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// Optional case-insensitive substring match against accessible name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name_contains: Option<String>,
    /// Optional maximum number of rows to return.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// Result returned by `browser.query`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueryResult {
    /// Matching semantic rows returned by the host.
    #[serde(default)]
    pub rows: Vec<Value>,
}

/// Parameters for `browser.act`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActParams {
    /// Authenticated opaque element reference obtained from `observe`, `find`, or `query`.
    pub opaque_ref: String,
    /// Action verb (for example `"activate"` or `"input_text"`).
    pub action: String,
    /// Optional text payload for text-entry actions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

impl ActParams {
    /// Construct an `"activate"` action for `opaque_ref`.
    #[must_use]
    pub fn activate(opaque_ref: impl Into<String>) -> Self {
        Self {
            opaque_ref: opaque_ref.into(),
            action: "activate".to_owned(),
            text: None,
        }
    }

    /// Construct an `"input_text"` action for `opaque_ref` with `text`.
    #[must_use]
    pub fn input_text(opaque_ref: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            opaque_ref: opaque_ref.into(),
            action: "input_text".to_owned(),
            text: Some(text.into()),
        }
    }
}

/// Result returned by `browser.control`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlResult {
    /// Active controller (`"agent"` or `"human"`).
    pub owner: String,
    /// Monotonic control generation fence.
    #[serde(default)]
    pub control_generation: u64,
    /// Per-surface sideband authentication token, when a visual surface is attached.
    #[serde(default)]
    pub surface_token: Option<String>,
    /// Whether the renderer acknowledged the control generation sync.
    #[serde(default)]
    pub renderer_synced: Option<bool>,
}

/// Result returned by `browser.close`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloseResult {
    /// Whether the target tab was closed.
    pub closed: bool,
}

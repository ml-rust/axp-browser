//! Semantic extraction formatting for `browser.observe` (`mode: "extract"`).

use axp_browser_ipc::{WireNodeEntry, WireObservation, WireProjectionPatch};
use axp_browser_present::{classify_sensitive_field, mask_semantic_value};
use axp_core::Error as AxpError;
use serde::Serialize;
use serde_json::Value;

use crate::server::provider::schemas::{invalid_params, optional_str};

/// Observation output mode accepted by `browser.observe`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ObserveMode {
    /// Structured semantic node array (default, backwards compatible).
    #[default]
    Nodes,
    /// Structured nodes plus redacted extracted text payload.
    Extract,
}

/// Output format used when `browser.observe` runs with `mode: "extract"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ObserveExtractFormat {
    #[default]
    Markdown,
    Json,
    Text,
}

#[derive(Debug, Serialize)]
struct ExtractJsonNode {
    slot_index: u32,
    role: String,
    label: String,
    value: Option<String>,
    sensitive: bool,
}

#[derive(Debug, Serialize)]
struct ExtractJsonOutput {
    url: String,
    frame_id: u64,
    cursor: u64,
    mutation_seq: u64,
    nodes: Vec<ExtractJsonNode>,
}

/// Parse optional `mode` parameter (`"nodes"` or `"extract"`).
pub(crate) fn parse_observe_mode(params: &Value) -> Result<ObserveMode, AxpError> {
    match optional_str(params, "mode")? {
        None | Some("nodes") => Ok(ObserveMode::Nodes),
        Some("extract") => Ok(ObserveMode::Extract),
        Some(other) => Err(invalid_params(format!(
            "unsupported browser.observe mode `{other}`; expected `nodes` or `extract`"
        ))),
    }
}

/// Parse optional `extract_format` parameter (`"markdown"`, `"json"`, or `"text"`).
pub(crate) fn parse_extract_format(params: &Value) -> Result<ObserveExtractFormat, AxpError> {
    match optional_str(params, "extract_format")? {
        None | Some("markdown") => Ok(ObserveExtractFormat::Markdown),
        Some("json") => Ok(ObserveExtractFormat::Json),
        Some("text") => Ok(ObserveExtractFormat::Text),
        Some(other) => Err(invalid_params(format!(
            "unsupported browser.observe extract_format `{other}`; expected `markdown`, `json`, or `text`"
        ))),
    }
}

/// Return the wire name for an [`ObserveExtractFormat`].
pub(crate) const fn extract_format_name(format: ObserveExtractFormat) -> &'static str {
    match format {
        ObserveExtractFormat::Markdown => "markdown",
        ObserveExtractFormat::Json => "json",
        ObserveExtractFormat::Text => "text",
    }
}

/// Format a live [`WireObservation`] (plus any child frame patches) into redacted
/// markdown, JSON, or plain text matching `axp-browser extract`.
pub(crate) fn format_observation_extract(
    url: &str,
    observation: &WireObservation,
    child_patches: &[WireProjectionPatch],
    format: ObserveExtractFormat,
) -> Result<String, AxpError> {
    let (frame_id, cursor, mutation_seq, root_nodes) = match observation {
        WireObservation::Patch(patch) => (
            patch.frame_id,
            patch.cursor,
            patch.mutation_seq,
            patch.nodes.as_slice(),
        ),
        WireObservation::Unchanged {
            frame_id,
            cursor,
            mutation_seq,
        } => (*frame_id, *cursor, *mutation_seq, [].as_slice()),
        WireObservation::ResetRequired { frame_id, .. } => (*frame_id, 0, 0, [].as_slice()),
    };

    let all_nodes: Vec<&WireNodeEntry> = root_nodes
        .iter()
        .chain(child_patches.iter().flat_map(|p| p.nodes.iter()))
        .collect();

    match format {
        ObserveExtractFormat::Json => {
            let out_nodes: Vec<ExtractJsonNode> =
                all_nodes.iter().map(|node| node_to_json(node)).collect();
            let payload = ExtractJsonOutput {
                url: url.to_owned(),
                frame_id,
                cursor,
                mutation_seq,
                nodes: out_nodes,
            };
            serde_json::to_string_pretty(&payload)
                .map(|mut s| {
                    s.push('\n');
                    s
                })
                .map_err(|err| AxpError::ExecutionFailed {
                    reason: format!("failed to serialize extract JSON: {err}"),
                })
        }
        ObserveExtractFormat::Markdown => Ok(format_markdown(url, &all_nodes)),
        ObserveExtractFormat::Text => Ok(format_text(&all_nodes)),
    }
}

fn node_is_sensitive(node: &WireNodeEntry) -> bool {
    if node.value.as_deref() == Some("[REDACTED]") {
        return true;
    }
    let role_lower = node.role.to_ascii_lowercase();
    let label_lower = node.label.to_ascii_lowercase();
    let input_type = if role_lower.contains("password") || label_lower.contains("password") {
        Some("password")
    } else {
        None
    };
    classify_sensitive_field(input_type, None, None, false).is_some()
}

fn masked_node_value(node: &WireNodeEntry) -> Option<String> {
    let reason = if node_is_sensitive(node) {
        classify_sensitive_field(Some("password"), None, None, false)
    } else {
        None
    };
    node.value
        .as_deref()
        .map(|val| mask_semantic_value(val, reason))
}

fn node_to_json(node: &WireNodeEntry) -> ExtractJsonNode {
    let sensitive = node_is_sensitive(node);
    ExtractJsonNode {
        slot_index: node.slot_index,
        role: node.role.clone(),
        label: node.label.clone(),
        value: masked_node_value(node),
        sensitive,
    }
}

fn format_markdown(url: &str, nodes: &[&WireNodeEntry]) -> String {
    let mut out = format!("# {url}\n\n");
    for node in nodes {
        let label = node.label.trim();
        let value = masked_node_value(node);
        let role = node.role.as_str();
        match (role, value.as_deref()) {
            ("heading", Some(val)) if !val.trim().is_empty() => {
                out.push_str(&format!("## {}\n\n", val.trim()));
            }
            ("heading", _) if !label.is_empty() => {
                out.push_str(&format!("## {label}\n\n"));
            }
            ("paragraph", Some(val)) if !val.trim().is_empty() => {
                out.push_str(&format!("{}\n\n", val.trim()));
            }
            (_, Some(val)) if !label.is_empty() => {
                out.push_str(&format!("- **{role}** {label}: {val}\n"));
            }
            (_, Some(val)) if !val.trim().is_empty() => {
                out.push_str(&format!("- **{role}**: {}\n", val.trim()));
            }
            _ if !label.is_empty() => {
                out.push_str(&format!("- **{role}**: {label}\n"));
            }
            _ => {}
        }
    }
    out
}

fn format_text(nodes: &[&WireNodeEntry]) -> String {
    let mut out = String::new();
    for node in nodes {
        let label = node.label.trim();
        let value = masked_node_value(node);
        match (label.is_empty(), value.as_deref()) {
            (false, Some(val)) => out.push_str(&format!("{label}: {val}\n")),
            (false, None) => out.push_str(&format!("{label}\n")),
            (true, Some(val)) if !val.trim().is_empty() => {
                out.push_str(&format!("{}\n", val.trim()));
            }
            _ => {}
        }
    }
    out
}

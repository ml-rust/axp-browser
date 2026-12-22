//! Semantic-only content extraction command (`axp-browser extract`).

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axp_browser_engine_core::CoreRenderer;
use axp_browser_host::{EngineAdapter, SocketPairAdapter};
use axp_browser_ipc::{FramedTransport, WireNodeEntry, WireObservation};
use axp_browser_net::CookieJar;
use axp_browser_present::{classify_sensitive_field, mask_semantic_value};
use serde::Serialize;

use crate::cli::ExtractFormat;

const EXTRACT_BUILD_ID: &str = concat!("axp-browser-", env!("CARGO_PKG_VERSION"));
const RENDERER_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);
const EXTRACT_TAB_ID: u64 = 1;

#[derive(Debug, Serialize)]
struct ExtractJsonNode {
    slot_index: u32,
    role: String,
    label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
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

/// Run the semantic-only `axp-browser extract` CLI command.
pub fn run_extract(
    url: String,
    format: ExtractFormat,
    output: Option<PathBuf>,
    allow_loopback: bool,
    max_nodes: u32,
    proxy: Option<String>,
    browser_headers: bool,
) -> ExitCode {
    if url.trim().is_empty() {
        eprintln!("axp-browser extract: URL must not be empty");
        return ExitCode::from(2);
    }
    if max_nodes == 0 {
        eprintln!("axp-browser extract: --max-nodes must be >= 1");
        return ExitCode::from(2);
    }

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("failed to build tokio runtime: {err}");
            return ExitCode::from(1);
        }
    };

    match runtime.block_on(extract_async_with_options(
        &url,
        format,
        allow_loopback,
        max_nodes,
        proxy.as_deref(),
        browser_headers,
    )) {
        Ok(rendered) => {
            if let Some(path) = output {
                if let Err(err) = std::fs::write(&path, &rendered) {
                    eprintln!(
                        "axp-browser extract failed to write {}: {err}",
                        path.display()
                    );
                    return ExitCode::from(1);
                }
            } else {
                print!("{rendered}");
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("axp-browser extract failed: {err}");
            ExitCode::from(1)
        }
    }
}

/// Open `url` in an in-process renderer and extract its semantic observation
/// without triggering visual paint or capture.
pub async fn extract_async(
    url: &str,
    format: ExtractFormat,
    allow_loopback: bool,
    max_nodes: u32,
) -> Result<String, String> {
    extract_async_with_options(url, format, allow_loopback, max_nodes, None, true).await
}

/// Open `url` in an in-process renderer with explicit proxy and browser-header options
/// and extract its semantic observation without triggering visual paint or capture.
pub async fn extract_async_with_options(
    url: &str,
    format: ExtractFormat,
    allow_loopback: bool,
    max_nodes: u32,
    proxy: Option<&str>,
    browser_headers: bool,
) -> Result<String, String> {
    let (host_tx, renderer_tx) = FramedTransport::pair().map_err(|err| err.to_string())?;
    let mut renderer = CoreRenderer::new();
    let mut renderer_task = tokio::spawn(async move {
        let _ = renderer.serve_loop(renderer_tx, EXTRACT_BUILD_ID).await;
    });

    let cookie_jar = Arc::new(Mutex::new(CookieJar::new()));
    let adapter_res = SocketPairAdapter::connect_with_cookie_jar_and_options(
        host_tx,
        EXTRACT_BUILD_ID,
        allow_loopback,
        cookie_jar,
        proxy,
        browser_headers,
    )
    .await;
    let adapter = match adapter_res {
        Ok(adapter) => adapter,
        Err(err) => {
            shutdown_renderer(&mut renderer_task).await;
            return Err(err.to_string());
        }
    };

    let result = async {
        let nav = adapter
            .open_url(EXTRACT_TAB_ID, url)
            .await
            .map_err(|err| err.to_string())?;
        let obs = adapter
            .observe(nav.frame_id, None, max_nodes)
            .await
            .map_err(|err| err.to_string())?;
        let _ = adapter.close(EXTRACT_TAB_ID).await;
        format_observation(&nav.url, &obs, format)
    }
    .await;

    // The renderer exits once the host side of its transport closes.
    drop(adapter);
    shutdown_renderer(&mut renderer_task).await;
    result
}

/// Format a [`WireObservation`] as markdown, JSON, or plain text with sensitive
/// values masked via [`mask_semantic_value`].
pub fn format_observation(
    url: &str,
    observation: &WireObservation,
    format: ExtractFormat,
) -> Result<String, String> {
    let (frame_id, cursor, mutation_seq, nodes) = match observation {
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

    match format {
        ExtractFormat::Json => {
            let out_nodes: Vec<ExtractJsonNode> = nodes.iter().map(node_to_json).collect();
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
                .map_err(|err| format!("failed to serialize extract JSON: {err}"))
        }
        ExtractFormat::Markdown => Ok(format_markdown(url, nodes)),
        ExtractFormat::Text => Ok(format_text(nodes)),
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

fn format_markdown(url: &str, nodes: &[WireNodeEntry]) -> String {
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

fn format_text(nodes: &[WireNodeEntry]) -> String {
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

async fn shutdown_renderer(task: &mut tokio::task::JoinHandle<()>) {
    if tokio::time::timeout(RENDERER_SHUTDOWN_TIMEOUT, &mut *task)
        .await
        .is_err()
    {
        task.abort();
        let _ = task.await;
    }
}

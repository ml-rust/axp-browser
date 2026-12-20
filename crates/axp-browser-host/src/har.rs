//! HAR 1.2 JSON exporter for captured DevTools network entries.

use axp_browser_proto::DevToolsNetworkEntry;
use serde::Serialize;

use crate::error::HostError;

/// Maximum number of network entries permitted in a single HAR 1.2 export.
pub const MAX_HAR_ENTRIES: usize = 4_096;

#[derive(Serialize)]
struct HarArchive<'a> {
    log: HarLog<'a>,
}

#[derive(Serialize)]
struct HarLog<'a> {
    version: &'static str,
    creator: HarCreator<'a>,
    entries: Vec<HarEntry<'a>>,
}

#[derive(Serialize)]
struct HarCreator<'a> {
    name: &'a str,
    version: &'a str,
}

#[derive(Serialize)]
struct HarEntry<'a> {
    #[serde(rename = "startedDateTime")]
    started_date_time: &'static str,
    time: u32,
    request: HarRequest<'a>,
    response: HarResponse,
    cache: HarCache,
    timings: HarTimings,
}

#[derive(Serialize)]
struct HarRequest<'a> {
    method: &'a str,
    url: &'a str,
    #[serde(rename = "httpVersion")]
    http_version: &'static str,
    headers: &'static [(); 0],
    #[serde(rename = "queryString")]
    query_string: &'static [(); 0],
    cookies: &'static [(); 0],
    #[serde(rename = "headersSize")]
    headers_size: i64,
    #[serde(rename = "bodySize")]
    body_size: i64,
}

#[derive(Serialize)]
struct HarResponse {
    status: u16,
    #[serde(rename = "statusText")]
    status_text: &'static str,
    #[serde(rename = "httpVersion")]
    http_version: &'static str,
    headers: &'static [(); 0],
    cookies: &'static [(); 0],
    content: HarContent,
    #[serde(rename = "redirectURL")]
    redirect_url: &'static str,
    #[serde(rename = "headersSize")]
    headers_size: i64,
    #[serde(rename = "bodySize")]
    body_size: u64,
}

#[derive(Serialize)]
struct HarContent {
    size: u64,
    #[serde(rename = "mimeType")]
    mime_type: &'static str,
}

#[derive(Serialize)]
struct HarCache {}

#[derive(Serialize)]
struct HarTimings {
    send: u32,
    wait: u32,
    receive: u32,
}

fn status_text(status: u16) -> &'static str {
    http::StatusCode::from_u16(status)
        .ok()
        .and_then(|code| code.canonical_reason())
        .unwrap_or("")
}

/// Export `entries` as a valid HAR 1.2 JSON document.
///
/// Returns [`HostError::InvalidInput`] when `entries.len()` exceeds [`MAX_HAR_ENTRIES`].
pub fn export_har_1_2(
    creator_name: &str,
    creator_version: &str,
    entries: &[DevToolsNetworkEntry],
) -> Result<String, HostError> {
    if entries.len() > MAX_HAR_ENTRIES {
        return Err(HostError::InvalidInput(format!(
            "HAR export entry count {} exceeds maximum {MAX_HAR_ENTRIES}",
            entries.len()
        )));
    }
    let har_entries = entries
        .iter()
        .map(|entry| HarEntry {
            started_date_time: "1970-01-01T00:00:00.000Z",
            time: entry.duration_ms,
            request: HarRequest {
                method: &entry.method,
                url: &entry.url,
                http_version: "HTTP/1.1",
                headers: &[],
                query_string: &[],
                cookies: &[],
                headers_size: -1,
                body_size: -1,
            },
            response: HarResponse {
                status: entry.status,
                status_text: status_text(entry.status),
                http_version: "HTTP/1.1",
                headers: &[],
                cookies: &[],
                content: HarContent {
                    size: entry.bytes,
                    mime_type: "",
                },
                redirect_url: "",
                headers_size: -1,
                body_size: entry.bytes,
            },
            cache: HarCache {},
            timings: HarTimings {
                send: 0,
                wait: entry.duration_ms,
                receive: 0,
            },
        })
        .collect();

    let archive = HarArchive {
        log: HarLog {
            version: "1.2",
            creator: HarCreator {
                name: creator_name,
                version: creator_version,
            },
            entries: har_entries,
        },
    };

    serde_json::to_string_pretty(&archive)
        .map_err(|err| HostError::InvalidInput(format!("HAR JSON serialization failed: {err}")))
}

//! Host network bridge routing HTTP/HTTPS navigation and POST requests through `NetworkClient`.

use std::sync::{Arc, Mutex};

use axp_browser_ipc::MAX_FRAME_BYTES;
use axp_browser_net::{
    CookieJar, IpFilterPolicy, NetworkClient, NetworkClientConfig, NetworkRequest, SingleFlightKey,
};
use http::Method;

use crate::adapter::ActionResult;
use crate::error::HostError;

pub(crate) const MAX_IPC_HTML_BYTES: usize = MAX_FRAME_BYTES - 64 * 1024;
const MAX_POST_RESPONSE_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OriginTuple {
    pub(crate) scheme: String,
    pub(crate) host: String,
    pub(crate) port: u16,
}

pub(crate) fn build_default_network_client() -> Result<NetworkClient, String> {
    let config = NetworkClientConfig {
        max_body_bytes: MAX_IPC_HTML_BYTES,
        ..NetworkClientConfig::default()
    };
    let jar = Arc::new(Mutex::new(CookieJar::new()));
    NetworkClient::new(config)
        .map(|client| client.with_cookie_jar(jar))
        .map_err(|err| err.to_string())
}

pub(crate) fn build_loopback_network_client() -> Result<NetworkClient, String> {
    let config = NetworkClientConfig {
        ip_policy: IpFilterPolicy::AllowLoopback,
        max_body_bytes: MAX_IPC_HTML_BYTES,
        ..NetworkClientConfig::default()
    };
    let jar = Arc::new(Mutex::new(CookieJar::new()));
    NetworkClient::new(config)
        .map(|client| client.with_cookie_jar(jar))
        .map_err(|err| err.to_string())
}

pub(crate) fn require_network_client(
    slot: &Result<NetworkClient, String>,
) -> Result<&NetworkClient, HostError> {
    slot.as_ref().map_err(|msg| HostError::RendererError {
        code: 4,
        message: format!("network client initialization failed: {msg}"),
    })
}

pub(crate) fn should_fetch_url(url: &str, fetch_https: bool) -> bool {
    let is_http = url
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("http://"));
    let is_https = fetch_https
        && url
            .get(..8)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("https://"));
    is_http || is_https
}

pub(crate) async fn fetch_document_html(
    client: &NetworkClient,
    url: &str,
    fetch_https: bool,
) -> Result<Option<String>, HostError> {
    if !should_fetch_url(url, fetch_https) {
        return Ok(None);
    }
    let mut request = NetworkRequest::get(url);
    request.max_body_bytes = Some(MAX_IPC_HTML_BYTES);
    let origin_str = parse_origin(url)
        .as_ref()
        .map_or_else(|| "default".to_owned(), format_origin);
    request.cookie_context = Some(("default".to_owned(), origin_str.clone()));
    let key = SingleFlightKey::new("default", origin_str, url);
    let resp =
        client
            .send_deduped_get(key, request)
            .await
            .map_err(|err| HostError::RendererError {
                code: 4,
                message: err.to_string(),
            })?;
    if resp.status >= 400 {
        return Err(HostError::RendererError {
            code: 4,
            message: format!("HTTP status {} for {}", resp.status, resp.final_url),
        });
    }
    let html = std::str::from_utf8(&resp.body)
        .map_err(|err| HostError::RendererError {
            code: 4,
            message: format!("invalid UTF-8 in HTTP response: {err}"),
        })?
        .to_owned();
    Ok(Some(html))
}

pub(crate) async fn execute_host_post(
    client: &NetworkClient,
    url: &str,
    payload_json: &str,
    mutation_seq: u64,
) -> Result<ActionResult, HostError> {
    let payload: serde_json::Value =
        serde_json::from_str(payload_json).map_err(|err| HostError::RendererError {
            code: 4,
            message: format!("invalid JSON payload from renderer: {err}"),
        })?;
    let body = serde_json::to_vec(&payload).map_err(|err| HostError::RendererError {
        code: 4,
        message: format!("failed to serialize JSON payload: {err}"),
    })?;
    let parsed_origin = parse_origin(url).as_ref().map(format_origin);
    let origin_str = parsed_origin
        .clone()
        .unwrap_or_else(|| "default".to_owned());
    let request = NetworkRequest {
        method: Method::POST,
        url: url.to_owned(),
        headers: vec![("content-type".to_owned(), "application/json".to_owned())],
        body: Some(body),
        max_body_bytes: Some(MAX_POST_RESPONSE_BYTES),
        cookie_context: Some(("default".to_owned(), origin_str)),
        cors_request_origin: parsed_origin,
    };
    let resp = client
        .send(request)
        .await
        .map_err(|err| HostError::RendererError {
            code: 4,
            message: err.to_string(),
        })?;
    let resp_body = String::from_utf8(resp.body).map_err(|err| HostError::RendererError {
        code: 4,
        message: format!("invalid UTF-8 in HTTP response: {err}"),
    })?;
    let detail = format!("http {}: {resp_body}", resp.status);
    let applied = (200..300).contains(&resp.status);
    Ok(ActionResult {
        applied,
        mutation_seq,
        detail: Some(detail),
    })
}

pub(crate) fn parse_origin(raw_url: &str) -> Option<OriginTuple> {
    let (scheme, rest) = raw_url.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    let default_port = match scheme.as_str() {
        "http" => 80,
        "https" => 443,
        _ => return None,
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let (host_raw, port) = if let Some(after_open) = authority.strip_prefix('[') {
        let close = after_open.find(']')?;
        let host = &after_open[..close];
        let tail = &after_open[close + 1..];
        let port = if tail.is_empty() {
            default_port
        } else {
            tail.strip_prefix(':')?.parse::<u16>().ok()?
        };
        (host, port)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        (h, p.parse::<u16>().ok()?)
    } else {
        (authority, default_port)
    };
    if host_raw.is_empty() {
        return None;
    }
    let host = host_raw.to_ascii_lowercase();
    Some(OriginTuple { scheme, host, port })
}

fn format_origin(origin: &OriginTuple) -> String {
    let host = if origin.host.contains(':') {
        format!("[{}]", origin.host)
    } else {
        origin.host.clone()
    };
    let is_default_port = (origin.scheme == "http" && origin.port == 80)
        || (origin.scheme == "https" && origin.port == 443);
    if is_default_port {
        format!("{}://{host}", origin.scheme)
    } else {
        format!("{}://{host}:{}", origin.scheme, origin.port)
    }
}

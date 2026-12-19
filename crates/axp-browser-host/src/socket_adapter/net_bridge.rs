//! Host network bridge routing HTTP/HTTPS navigation and POST requests through `NetworkClient`.

use std::sync::{Arc, Mutex};

use axp_browser_ipc::{MAX_FRAME_BYTES, RendererToHost};
use axp_browser_net::{
    CookieJar, IpFilterPolicy, NetworkClient, NetworkClientConfig, NetworkRequest, SingleFlightKey,
};
use http::Method;

use crate::adapter::{ActionResult, NavigatedState};
use crate::error::HostError;

pub(crate) const MAX_IPC_HTML_BYTES: usize = MAX_FRAME_BYTES - 64 * 1024;
pub(crate) const MAX_HTML_IMG_SUBRESOURCES: usize = 16;
const MAX_POST_RESPONSE_BYTES: usize = 64 * 1024;
const MAX_SUBRESOURCE_IMAGE_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OriginTuple {
    pub(crate) scheme: String,
    pub(crate) host: String,
    pub(crate) port: u16,
}

pub(crate) fn build_default_network_client() -> Result<NetworkClient, String> {
    build_default_network_client_with_jar(Arc::new(Mutex::new(CookieJar::new())))
}

pub(crate) fn build_default_network_client_with_jar(
    jar: Arc<Mutex<CookieJar>>,
) -> Result<NetworkClient, String> {
    let config = NetworkClientConfig {
        max_body_bytes: MAX_IPC_HTML_BYTES,
        ..NetworkClientConfig::default()
    };
    NetworkClient::new(config)
        .map(|client| client.with_cookie_jar(jar))
        .map_err(|err| err.to_string())
}

pub(crate) fn build_loopback_network_client() -> Result<NetworkClient, String> {
    build_loopback_network_client_with_jar(Arc::new(Mutex::new(CookieJar::new())))
}

pub(crate) fn build_loopback_network_client_with_jar(
    jar: Arc<Mutex<CookieJar>>,
) -> Result<NetworkClient, String> {
    let config = NetworkClientConfig {
        ip_policy: IpFilterPolicy::AllowLoopback,
        max_body_bytes: MAX_IPC_HTML_BYTES,
        ..NetworkClientConfig::default()
    };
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
    initiator_origin: Option<String>,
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
    let origin_str = initiator_origin
        .clone()
        .or_else(|| parse_origin(url).as_ref().map(format_origin))
        .unwrap_or_else(|| "default".to_owned());
    let request = NetworkRequest {
        method: Method::POST,
        url: url.to_owned(),
        headers: vec![("content-type".to_owned(), "application/json".to_owned())],
        body: Some(body),
        max_body_bytes: Some(MAX_POST_RESPONSE_BYTES),
        cookie_context: Some(("default".to_owned(), origin_str)),
        cors_request_origin: initiator_origin,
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

pub(crate) fn format_origin(origin: &OriginTuple) -> String {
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

pub(crate) fn check_same_origin_post(
    frame_id: u64,
    frame_origin: Option<&OriginTuple>,
    target_url: &str,
) -> Result<String, HostError> {
    let target_origin = parse_origin(target_url).ok_or_else(|| {
        HostError::SiteIsolationViolation(format!(
            "invalid origin in renderer HTTP POST target `{target_url}`"
        ))
    })?;
    let frame_origin = frame_origin.ok_or_else(|| {
        HostError::SiteIsolationViolation(format!(
            "frame {frame_id} has no committed origin for HTTP POST"
        ))
    })?;
    let src = format_origin(frame_origin);
    if frame_origin != &target_origin {
        let dst = format_origin(&target_origin);
        return Err(HostError::SiteIsolationViolation(format!(
            "cross-origin HTTP POST blocked: frame origin {src} vs target {dst}"
        )));
    }
    Ok(src)
}

pub(crate) async fn fetch_page_images(
    client: &NetworkClient,
    base_url: &str,
    srcs: Vec<String>,
    fetch_https: bool,
) -> Vec<(String, String, Vec<u8>)> {
    if srcs.is_empty() {
        return Vec::new();
    }
    let origin_str = parse_origin(base_url)
        .as_ref()
        .map_or_else(|| "default".to_owned(), format_origin);
    let mut fetched = Vec::new();
    for raw_src in srcs {
        let Some(resolved) = resolve_subresource_url(base_url, &raw_src) else {
            continue;
        };
        if !should_fetch_url(&resolved, fetch_https) {
            continue;
        }
        let mut request = NetworkRequest::get(&resolved);
        request.max_body_bytes = Some(MAX_SUBRESOURCE_IMAGE_BYTES);
        request.cookie_context = Some(("default".to_owned(), origin_str.clone()));
        let key = SingleFlightKey::new("default", origin_str.clone(), &resolved);
        let Ok(resp) = client.send_deduped_get(key, request).await else {
            continue;
        };
        if !(200..300).contains(&resp.status) {
            continue;
        }
        let content_type = response_content_type(&resp.headers).unwrap_or("image/png");
        fetched.push((raw_src, content_type.to_owned(), resp.body.clone()));
    }
    fetched
}

fn response_content_type(headers: &[(String, String)]) -> Option<&str> {
    headers.iter().find_map(|(name, value)| {
        let trimmed = value.trim();
        (name.eq_ignore_ascii_case("content-type") && !trimmed.is_empty()).then_some(trimmed)
    })
}

pub(crate) fn extract_img_srcs(html: &str, max_count: usize) -> Vec<String> {
    if max_count == 0 {
        return Vec::new();
    }
    let mut srcs = Vec::new();
    let mut pos = 0;
    while pos < html.len() && srcs.len() < max_count {
        let Some(rel_lt) = html[pos..].find('<') else {
            break;
        };
        let tag_start = pos + rel_lt + 1;
        let Some(rest) = html.get(tag_start..) else {
            break;
        };
        if rest.len() >= 4
            && rest
                .get(..3)
                .is_some_and(|tag| tag.eq_ignore_ascii_case("img"))
            && rest.as_bytes()[3].is_ascii_whitespace()
        {
            let attr_slice = &rest[3..];
            let end_offset = find_tag_end(attr_slice);
            if let Some(raw) = extract_src_attr(&attr_slice[..end_offset]) {
                let trimmed = raw.trim();
                let is_data = trimmed
                    .get(..5)
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:"));
                if !trimmed.is_empty() && !is_data && !srcs.iter().any(|seen| seen == trimmed) {
                    srcs.push(trimmed.to_owned());
                }
            }
            pos = tag_start + 3 + end_offset.saturating_add(1);
        } else {
            pos = tag_start;
        }
    }
    srcs
}

fn find_tag_end(slice: &str) -> usize {
    let mut quote: Option<u8> = None;
    for (idx, &byte) in slice.as_bytes().iter().enumerate() {
        match quote {
            Some(q) if byte == q => quote = None,
            Some(_) => {}
            None if byte == b'"' || byte == b'\'' => quote = Some(byte),
            None if byte == b'>' => return idx,
            None => {}
        }
    }
    slice.len()
}

fn extract_src_attr(attrs: &str) -> Option<&str> {
    let bytes = attrs.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'/'
        {
            i += 1;
        }
        let name = attrs.get(name_start..i)?;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let (value, next_i) = read_attr_value(attrs, i);
        i = next_i;
        if name.eq_ignore_ascii_case("src") {
            return Some(value);
        }
    }
    None
}

fn read_attr_value(attrs: &str, start: usize) -> (&str, usize) {
    let bytes = attrs.as_bytes();
    if start >= bytes.len() {
        return ("", start);
    }
    let first = bytes[start];
    if first == b'"' || first == b'\'' {
        let val_start = start + 1;
        if let Some(rel_end) = attrs[val_start..].find(first as char) {
            let val_end = val_start + rel_end;
            return (&attrs[val_start..val_end], val_end + 1);
        }
        return (&attrs[val_start..], bytes.len());
    }
    let mut end = start;
    while end < bytes.len() && !bytes[end].is_ascii_whitespace() {
        end += 1;
    }
    (&attrs[start..end], end)
}

pub(crate) fn resolve_subresource_url(base_url: &str, raw_src: &str) -> Option<String> {
    let trimmed = raw_src.trim();
    if trimmed.is_empty() {
        return None;
    }
    if should_fetch_url(trimmed, true) {
        return parse_origin(trimmed).map(|_| trimmed.to_owned());
    }
    if trimmed.starts_with("//") {
        let base_origin = parse_origin(base_url)?;
        let candidate = format!("{}:{trimmed}", base_origin.scheme);
        return parse_origin(&candidate).map(|_| candidate);
    }
    if has_scheme_prefix(trimmed) || trimmed.starts_with('#') {
        return None;
    }
    let base_origin = parse_origin(base_url)?;
    let origin_prefix = format_origin(&base_origin);
    if trimmed.starts_with('/') {
        return Some(format!("{origin_prefix}{trimmed}"));
    }
    let (base_path, _) = split_base_path(base_url)?;
    if trimmed.starts_with('?') {
        let clean_path = if base_path.is_empty() { "/" } else { base_path };
        return Some(format!("{origin_prefix}{clean_path}{trimmed}"));
    }
    let dir = match base_path.rfind('/') {
        Some(idx) => &base_path[..=idx],
        None => "/",
    };
    let (rel_path, suffix) = match trimmed.find(['?', '#']) {
        Some(idx) => (&trimmed[..idx], &trimmed[idx..]),
        None => (trimmed, ""),
    };
    let normalized = normalize_url_path(&format!("{dir}{rel_path}"));
    Some(format!("{origin_prefix}{normalized}{suffix}"))
}

fn has_scheme_prefix(raw: &str) -> bool {
    let Some(colon) = raw.find(':') else {
        return false;
    };
    let before = &raw[..colon];
    if before.is_empty() || before.contains(['/', '?', '#']) {
        return false;
    }
    let bytes = before.as_bytes();
    bytes[0].is_ascii_alphabetic()
        && bytes
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
}

fn split_base_path(base_url: &str) -> Option<(&str, &str)> {
    let (_, rest) = base_url.split_once("://")?;
    let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let after_auth = &rest[auth_end..];
    let path_end = after_auth.find(['?', '#']).unwrap_or(after_auth.len());
    Some((&after_auth[..path_end], &after_auth[path_end..]))
}

fn normalize_url_path(path: &str) -> String {
    let trailing_slash = path.ends_with('/') && path.len() > 1;
    let mut segments: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            other => segments.push(other),
        }
    }
    if segments.is_empty() {
        return "/".to_owned();
    }
    let mut out = format!("/{}", segments.join("/"));
    if trailing_slash {
        out.push('/');
    }
    out
}

pub(crate) fn nav_to_wire(nav: NavigatedState) -> RendererToHost {
    RendererToHost::Navigated {
        tab_id: nav.tab_id,
        frame_id: nav.frame_id,
        origin_id: nav.origin_id,
        document_epoch: nav.document_epoch,
        url: nav.url,
    }
}

pub(crate) fn expect_navigated(reply: RendererToHost) -> Result<NavigatedState, HostError> {
    match reply {
        RendererToHost::Navigated {
            tab_id,
            frame_id,
            origin_id,
            document_epoch,
            url,
        } => Ok(NavigatedState {
            tab_id,
            frame_id,
            origin_id,
            document_epoch,
            url,
        }),
        other => Err(unexpected_or_error(other, "Navigated")),
    }
}

pub(crate) fn unexpected_or_error(reply: RendererToHost, expected: &'static str) -> HostError {
    match reply {
        RendererToHost::Error { code, message } => HostError::RendererError { code, message },
        _ => HostError::UnexpectedReply(expected),
    }
}

pub(crate) fn host_error_to_wire(err: HostError) -> RendererToHost {
    let code = match err {
        HostError::StaleControlGeneration { .. } => 1,
        HostError::UnknownFrame(_) => 2,
        HostError::InvalidPatch(_) => 3,
        _ => 4,
    };
    RendererToHost::Error {
        code,
        message: err.to_string(),
    }
}

pub(crate) fn check_subresource_ack(
    reply: RendererToHost,
    stream_id: u64,
) -> Result<(), HostError> {
    match reply {
        RendererToHost::ActionOutcome { applied: true, .. } => Ok(()),
        RendererToHost::ActionOutcome { detail, .. } => Err(HostError::RendererError {
            code: 4,
            message: detail.unwrap_or_else(|| format!("subresource stream {stream_id} rejected")),
        }),
        RendererToHost::SubresourceCancel { stream_id: id } => Err(HostError::RendererError {
            code: 4,
            message: format!("renderer cancelled subresource stream {id}"),
        }),
        other => Err(unexpected_or_error(other, "ActionOutcome")),
    }
}

#[cfg(test)]
mod tests {
    use super::{extract_img_srcs, resolve_subresource_url};

    #[test]
    fn extract_img_srcs_handles_quotes_case_data_and_cap() {
        let html = r#"
            <IMG SRC="/a.png">
            <img alt="x > y" src='b.jpg'>
            <img data-src="ignored.png" src="c.webp">
            <img src="data:image/png;base64,AAAA">
            <img src="DATA:image/gif;base64,BBBB">
            <img src="   ">
            <image src="/not-img.png">
            <img src="/a.png">
        "#;
        assert_eq!(
            extract_img_srcs(html, 16),
            vec!["/a.png", "b.jpg", "c.webp"]
        );
        assert_eq!(extract_img_srcs(html, 2), vec!["/a.png", "b.jpg"]);
        assert!(extract_img_srcs(html, 0).is_empty());
    }

    #[test]
    fn resolve_subresource_url_resolves_absolute_protocol_root_and_relative() {
        let base = "http://Example.COM:80/dir/sub/page.html?x=1#top";
        assert_eq!(
            resolve_subresource_url(base, "logo.png").as_deref(),
            Some("http://example.com/dir/sub/logo.png")
        );
        assert_eq!(
            resolve_subresource_url(base, "../img/pic.png?v=2").as_deref(),
            Some("http://example.com/dir/img/pic.png?v=2")
        );
        assert_eq!(
            resolve_subresource_url(base, "/static/a.png").as_deref(),
            Some("http://example.com/static/a.png")
        );
        assert_eq!(
            resolve_subresource_url(base, "//cdn.example.net/x.png").as_deref(),
            Some("http://cdn.example.net/x.png")
        );
        assert_eq!(
            resolve_subresource_url(base, "https://other.test/y.png").as_deref(),
            Some("https://other.test/y.png")
        );
        assert_eq!(
            resolve_subresource_url(base, "data:image/png;base64,AA"),
            None
        );
        assert_eq!(resolve_subresource_url(base, "javascript:void(0)"), None);
        assert_eq!(resolve_subresource_url(base, "   "), None);
        assert_eq!(resolve_subresource_url("about:blank", "a.png"), None);
    }
}

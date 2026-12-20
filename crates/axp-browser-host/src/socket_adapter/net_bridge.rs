//! Host network bridge routing HTTP/HTTPS navigation and POST requests through `NetworkClient`.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axp_browser_ipc::{MAX_FRAME_BYTES, WireSubresourceHint, WireSubresourceKind};
use axp_browser_net::{
    CookieJar, IpFilterPolicy, NetworkClient, NetworkClientConfig, NetworkRequest, SingleFlightKey,
};
use http::Method;

use crate::adapter::ActionResult;
use crate::error::HostError;

pub(crate) const MAX_IPC_HTML_BYTES: usize = MAX_FRAME_BYTES - 64 * 1024;
const MAX_POST_RESPONSE_BYTES: usize = 64 * 1024;
const MAX_SUBRESOURCE_BYTES: usize = 1024 * 1024;
const MAX_CONCURRENT_SUBRESOURCES: usize = 4;
const MAX_FETCH_RESPONSE_HEADERS: usize = 64;
const MIN_FETCH_TIMEOUT_MS: u32 = 1;
const MAX_FETCH_TIMEOUT_MS: u32 = 30_000;
const CORS_SAFELISTED_RESPONSE_HEADERS: &[&str] = &[
    "cache-control",
    "content-language",
    "content-length",
    "content-type",
    "expires",
    "last-modified",
    "pragma",
];

pub(crate) struct FetchedSubresource {
    pub(crate) kind: WireSubresourceKind,
    pub(crate) raw_url: String,
    pub(crate) status: u16,
    pub(crate) content_type: Option<String>,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Vec<u8>,
    pub(crate) method: Option<String>,
    pub(crate) body_hash: Option<String>,
    pub(crate) timed_out: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OriginTuple {
    pub(crate) scheme: String,
    pub(crate) host: String,
    pub(crate) port: u16,
}

fn active_profile(client: &NetworkClient, fallback: &str) -> String {
    client
        .attached_cookie_profile()
        .unwrap_or_else(|| fallback.to_owned())
}

#[derive(Clone)]
struct FetchCtx {
    client: NetworkClient,
    profile: String,
    cookie_origin: String,
    page_origin: Option<String>,
}

fn net_err(message: impl Into<String>) -> HostError {
    HostError::RendererError {
        code: 4,
        message: message.into(),
    }
}

fn build_network_client(
    allow_loopback: bool,
    jar: Arc<Mutex<CookieJar>>,
) -> Result<NetworkClient, String> {
    let mut config = NetworkClientConfig {
        max_body_bytes: MAX_IPC_HTML_BYTES,
        ..NetworkClientConfig::default()
    };
    if allow_loopback {
        config.ip_policy = IpFilterPolicy::AllowLoopback;
    }
    NetworkClient::new(config)
        .map(|client| client.with_cookie_jar(jar))
        .map_err(|err| err.to_string())
}

pub(crate) fn build_default_network_client() -> Result<NetworkClient, String> {
    build_network_client(false, Arc::new(Mutex::new(CookieJar::new())))
}

pub(crate) fn build_default_network_client_with_jar(
    jar: Arc<Mutex<CookieJar>>,
) -> Result<NetworkClient, String> {
    build_network_client(false, jar)
}

pub(crate) fn build_loopback_network_client() -> Result<NetworkClient, String> {
    build_network_client(true, Arc::new(Mutex::new(CookieJar::new())))
}

pub(crate) fn build_loopback_network_client_with_jar(
    jar: Arc<Mutex<CookieJar>>,
) -> Result<NetworkClient, String> {
    build_network_client(true, jar)
}

pub(crate) fn require_network_client(
    slot: &Result<NetworkClient, String>,
) -> Result<&NetworkClient, HostError> {
    slot.as_ref()
        .map_err(|msg| net_err(format!("network client initialization failed: {msg}")))
}

pub(crate) fn should_fetch_url(url: &str, fetch_https: bool) -> bool {
    url.get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("http://"))
        || (fetch_https
            && url
                .get(..8)
                .is_some_and(|p| p.eq_ignore_ascii_case("https://")))
}

pub(crate) async fn fetch_document_html(
    client: &NetworkClient,
    url: &str,
    fetch_https: bool,
    profile_id: &str,
) -> Result<Option<String>, HostError> {
    if !should_fetch_url(url, fetch_https) {
        return Ok(None);
    }
    let mut request = NetworkRequest::get(url);
    request.max_body_bytes = Some(MAX_IPC_HTML_BYTES);
    let active_profile = active_profile(client, profile_id);
    let origin_str = parse_origin(url)
        .as_ref()
        .map_or_else(|| "default".to_owned(), format_origin);
    request.cookie_context = Some((active_profile.clone(), origin_str.clone()));
    let key = SingleFlightKey::new(active_profile, origin_str, url);
    let resp = client
        .send_deduped_get(key, request)
        .await
        .map_err(|err| net_err(err.to_string()))?;
    if resp.status >= 400 {
        return Err(net_err(format!(
            "HTTP status {} for {}",
            resp.status, resp.final_url
        )));
    }
    let html = std::str::from_utf8(&resp.body)
        .map_err(|err| net_err(format!("invalid UTF-8 in HTTP response: {err}")))?
        .to_owned();
    Ok(Some(html))
}

pub(crate) async fn execute_host_post(
    client: &NetworkClient,
    url: &str,
    payload_json: &str,
    mutation_seq: u64,
    initiator_origin: Option<String>,
    profile_id: &str,
) -> Result<ActionResult, HostError> {
    let payload: serde_json::Value = serde_json::from_str(payload_json)
        .map_err(|err| net_err(format!("invalid JSON payload from renderer: {err}")))?;
    let body = serde_json::to_vec(&payload)
        .map_err(|err| net_err(format!("failed to serialize JSON payload: {err}")))?;
    let active_profile = active_profile(client, profile_id);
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
        cookie_context: Some((active_profile, origin_str)),
        cors_request_origin: initiator_origin,
    };
    let resp = client
        .send(request)
        .await
        .map_err(|err| net_err(err.to_string()))?;
    let resp_body = String::from_utf8(resp.body)
        .map_err(|err| net_err(format!("invalid UTF-8 in HTTP response: {err}")))?;
    Ok(ActionResult {
        applied: (200..300).contains(&resp.status),
        mutation_seq,
        detail: Some(format!("http {}: {resp_body}", resp.status)),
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
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);
    if host_port.is_empty() {
        return None;
    }
    let (host_raw, port) = if let Some(after_open) = host_port.strip_prefix('[') {
        let close = after_open.find(']')?;
        let host = &after_open[..close];
        let tail = &after_open[close + 1..];
        let port = if tail.is_empty() {
            default_port
        } else {
            tail.strip_prefix(':')?.parse::<u16>().ok()?
        };
        (host, port)
    } else if let Some((h, p)) = host_port.rsplit_once(':') {
        (h, p.parse::<u16>().ok()?)
    } else {
        (host_port, default_port)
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

fn fnv1a_64_hex(bytes: &[u8]) -> Option<String> {
    (!bytes.is_empty()).then(|| axp_browser_ipc::fnv1a_64_hex(bytes))
}

fn fetch_body_hash(kind: WireSubresourceKind, body: Option<&[u8]>) -> Option<String> {
    (kind == WireSubresourceKind::Fetch)
        .then_some(body)
        .flatten()
        .and_then(fnv1a_64_hex)
}

fn is_forbidden_fetch_header(lower: &str) -> bool {
    lower.starts_with("x-axp-") || lower == "set-cookie" || lower == "set-cookie2"
}

fn parse_exposed_headers(
    headers: &[(String, String)],
    with_credentials: bool,
) -> (bool, Vec<String>) {
    let (mut allow_all, mut exposed) = (false, Vec::new());
    for (name, value) in headers {
        if !name.eq_ignore_ascii_case("access-control-expose-headers") {
            continue;
        }
        for token in value.split(',').map(str::trim).filter(|t| !t.is_empty()) {
            if token == "*" && !with_credentials {
                allow_all = true;
            } else {
                exposed.push(token.to_ascii_lowercase());
            }
        }
    }
    (allow_all, exposed)
}

fn has_allow_credentials_true(headers: &[(String, String)]) -> bool {
    headers.iter().any(|(name, value)| {
        name.eq_ignore_ascii_case("access-control-allow-credentials")
            && value.trim().eq_ignore_ascii_case("true")
    })
}

pub(crate) fn sanitize_fetch_response_headers(
    headers: &[(String, String)],
    is_cross_origin: bool,
    with_credentials: bool,
) -> Vec<(String, String)> {
    let (allow_all, exposed) = if is_cross_origin {
        parse_exposed_headers(headers, with_credentials)
    } else {
        (false, Vec::new())
    };
    let mut out = Vec::new();
    for (name, value) in headers {
        if out.len() >= MAX_FETCH_RESPONSE_HEADERS {
            break;
        }
        let lower = name.to_ascii_lowercase();
        if is_forbidden_fetch_header(&lower) || (!is_cross_origin && lower == "content-type") {
            continue;
        }
        let allowed = !is_cross_origin
            || allow_all
            || CORS_SAFELISTED_RESPONSE_HEADERS.contains(&lower.as_str())
            || exposed.iter().any(|h| h == &lower);
        if allowed {
            out.push((lower, value.clone()));
        }
    }
    out
}

fn normalized_fetch_method(raw: Option<&str>) -> String {
    match raw {
        Some(m) if !m.trim().is_empty() => m.trim().to_ascii_uppercase(),
        _ => "GET".to_owned(),
    }
}

fn failed_fetch_subresource(
    raw_url: String,
    method: String,
    body_hash: Option<String>,
    timed_out: bool,
) -> FetchedSubresource {
    FetchedSubresource {
        kind: WireSubresourceKind::Fetch,
        raw_url,
        status: 0,
        content_type: None,
        headers: Vec::new(),
        body: Vec::new(),
        method: Some(method),
        body_hash,
        timed_out,
    }
}

fn record_failed_fetch(
    ordered: &mut [Option<FetchedSubresource>],
    idx: usize,
    hint: &WireSubresourceHint,
) {
    if hint.kind == WireSubresourceKind::Fetch
        && let Some(slot) = ordered.get_mut(idx)
    {
        let method = normalized_fetch_method(hint.method.as_deref());
        let body_hash = fetch_body_hash(hint.kind, hint.body.as_deref());
        *slot = Some(failed_fetch_subresource(
            hint.raw_url.clone(),
            method,
            body_hash,
            false,
        ));
    }
}

type RawSubresourceResponse = (u16, Option<String>, Vec<(String, String)>, Vec<u8>);

enum SubresourceSendOutcome {
    Response(RawSubresourceResponse),
    TimedOut,
    Failed,
}

async fn send_subresource_request(
    ctx: &FetchCtx,
    request: NetworkRequest,
    resolved: &str,
    use_dedup: bool,
    timeout_ms: Option<u32>,
) -> SubresourceSendOutcome {
    let fut = async {
        if use_dedup {
            let key =
                SingleFlightKey::new(ctx.profile.clone(), ctx.cookie_origin.clone(), resolved);
            ctx.client.send_deduped_get(key, request).await.map(|resp| {
                let ct = response_content_type(&resp.headers).map(str::to_owned);
                (resp.status, ct, resp.headers.clone(), resp.body.clone())
            })
        } else {
            ctx.client.send(request).await.map(|resp| {
                let ct = response_content_type(&resp.headers).map(str::to_owned);
                (resp.status, ct, resp.headers, resp.body)
            })
        }
    };
    let result = match timeout_ms {
        Some(ms) => {
            let dur = Duration::from_millis(u64::from(
                ms.clamp(MIN_FETCH_TIMEOUT_MS, MAX_FETCH_TIMEOUT_MS),
            ));
            match tokio::time::timeout(dur, fut).await {
                Ok(res) => res,
                Err(_) => return SubresourceSendOutcome::TimedOut,
            }
        }
        None => fut.await,
    };
    match result {
        Ok(resp) => SubresourceSendOutcome::Response(resp),
        Err(_) => SubresourceSendOutcome::Failed,
    }
}

async fn fetch_single_subresource(
    ctx: FetchCtx,
    hint: WireSubresourceHint,
    resolved: String,
) -> Option<FetchedSubresource> {
    let is_fetch = hint.kind == WireSubresourceKind::Fetch;
    let method_str = normalized_fetch_method(hint.method.as_deref());
    let body_hash = fetch_body_hash(hint.kind, hint.body.as_deref());
    let Ok(method) = Method::from_bytes(method_str.as_bytes()) else {
        return is_fetch
            .then(|| failed_fetch_subresource(hint.raw_url, method_str, body_hash, false));
    };
    let is_cross_origin = parse_origin(&resolved).map(|o| format_origin(&o)) != ctx.page_origin;
    let cookie_context = if is_fetch && is_cross_origin && !hint.with_credentials {
        None
    } else {
        Some((ctx.profile.clone(), ctx.cookie_origin.clone()))
    };
    let use_dedup = method == Method::GET
        && hint.headers.is_empty()
        && hint.body.is_none()
        && !(is_fetch && is_cross_origin);
    let timeout_ms = is_fetch.then_some(hint.timeout_ms).flatten();
    let request = NetworkRequest {
        method,
        url: resolved.clone(),
        headers: hint.headers,
        body: hint.body,
        max_body_bytes: Some(MAX_SUBRESOURCE_BYTES),
        cookie_context,
        cors_request_origin: ctx.page_origin.clone(),
    };
    let (status, content_type, headers, body) =
        match send_subresource_request(&ctx, request, &resolved, use_dedup, timeout_ms).await {
            SubresourceSendOutcome::Response(resp) => resp,
            SubresourceSendOutcome::TimedOut => {
                return is_fetch
                    .then(|| failed_fetch_subresource(hint.raw_url, method_str, body_hash, true));
            }
            SubresourceSendOutcome::Failed => {
                return is_fetch
                    .then(|| failed_fetch_subresource(hint.raw_url, method_str, body_hash, false));
            }
        };
    if is_fetch && is_cross_origin && hint.with_credentials && !has_allow_credentials_true(&headers)
    {
        return Some(failed_fetch_subresource(
            hint.raw_url,
            method_str,
            body_hash,
            false,
        ));
    }
    if !is_fetch && !(200..300).contains(&status) {
        return None;
    }
    Some(FetchedSubresource {
        kind: hint.kind,
        raw_url: hint.raw_url,
        status,
        content_type,
        headers: if is_fetch {
            sanitize_fetch_response_headers(&headers, is_cross_origin, hint.with_credentials)
        } else {
            Vec::new()
        },
        body,
        method: is_fetch.then_some(method_str),
        body_hash,
        timed_out: false,
    })
}

pub(crate) async fn fetch_page_subresources(
    client: &NetworkClient,
    base_url: &str,
    hints: Vec<WireSubresourceHint>,
    fetch_https: bool,
    profile_id: &str,
) -> (Vec<FetchedSubresource>, u64) {
    if hints.is_empty() {
        return (Vec::new(), 0);
    }
    let page_origin = parse_origin(base_url).as_ref().map(format_origin);
    let ctx = FetchCtx {
        client: client.clone(),
        profile: active_profile(client, profile_id),
        cookie_origin: page_origin.clone().unwrap_or_else(|| "default".to_owned()),
        page_origin,
    };
    let semaphore = Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_SUBRESOURCES));
    let mut join_set = tokio::task::JoinSet::new();
    let mut ordered: Vec<Option<FetchedSubresource>> = (0..hints.len()).map(|_| None).collect();
    let mut failures = 0u64;

    for (idx, hint) in hints.into_iter().enumerate() {
        if is_data_url(&hint.raw_url) {
            continue;
        }
        let Some(resolved) = resolve_subresource_url(base_url, &hint.raw_url) else {
            failures = failures.saturating_add(1);
            record_failed_fetch(&mut ordered, idx, &hint);
            continue;
        };
        if !should_fetch_url(&resolved, fetch_https) {
            if hint.kind == WireSubresourceKind::Fetch {
                failures = failures.saturating_add(1);
                record_failed_fetch(&mut ordered, idx, &hint);
            }
            continue;
        }
        record_failed_fetch(&mut ordered, idx, &hint);
        let permit_sem = Arc::clone(&semaphore);
        let ctx_clone = ctx.clone();
        join_set.spawn(async move {
            let Ok(_permit) = permit_sem.acquire_owned().await else {
                return (idx, None);
            };
            (
                idx,
                fetch_single_subresource(ctx_clone, hint, resolved).await,
            )
        });
    }

    while let Some(joined) = join_set.join_next().await {
        match joined {
            Ok((idx, Some(item))) => {
                if item.status == 0 {
                    failures = failures.saturating_add(1);
                }
                if let Some(slot) = ordered.get_mut(idx) {
                    *slot = Some(item);
                }
            }
            Ok((_, None)) | Err(_) => failures = failures.saturating_add(1),
        }
    }
    (ordered.into_iter().flatten().collect(), failures)
}

fn is_data_url(raw_url: &str) -> bool {
    raw_url
        .trim()
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
}

pub(crate) fn build_subresource_headers(
    item: &FetchedSubresource,
    frame_id: u64,
) -> Vec<(String, String)> {
    let kind_str = match item.kind {
        WireSubresourceKind::Image => "image",
        WireSubresourceKind::Stylesheet => "stylesheet",
        WireSubresourceKind::Script => "script",
        WireSubresourceKind::Fetch => "fetch",
    };
    let mut headers = vec![
        ("x-axp-url".to_owned(), item.raw_url.clone()),
        ("x-axp-kind".to_owned(), kind_str.to_owned()),
        ("x-axp-frame-id".to_owned(), frame_id.to_string()),
    ];
    if let Some(method) = &item.method {
        headers.push(("x-axp-method".to_owned(), method.clone()));
    } else if item.kind == WireSubresourceKind::Fetch {
        headers.push(("x-axp-method".to_owned(), "GET".to_owned()));
    }
    if let Some(hash) = &item.body_hash {
        headers.push(("x-axp-body-hash".to_owned(), hash.clone()));
    }
    if item.timed_out {
        headers.push(("x-axp-timeout".to_owned(), "1".to_owned()));
    }
    if let Some(ct) = &item.content_type {
        headers.push(("content-type".to_owned(), ct.clone()));
    } else if item.kind == WireSubresourceKind::Image {
        headers.push(("content-type".to_owned(), "image/png".to_owned()));
    }
    for (name, value) in item.headers.iter().take(MAX_FETCH_RESPONSE_HEADERS) {
        let lower = name.to_ascii_lowercase();
        if !is_forbidden_fetch_header(&lower) && lower != "content-type" {
            headers.push((lower, value.clone()));
        }
    }
    headers
}

fn response_content_type(headers: &[(String, String)]) -> Option<&str> {
    headers.iter().find_map(|(name, value)| {
        let trimmed = value.trim();
        (name.eq_ignore_ascii_case("content-type") && !trimmed.is_empty()).then_some(trimmed)
    })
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
    let dir = base_path.rfind('/').map_or("/", |idx| &base_path[..=idx]);
    let (rel_path, suffix) = trimmed
        .find(['?', '#'])
        .map_or((trimmed, ""), |idx| (&trimmed[..idx], &trimmed[idx..]));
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

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use axp_browser_ipc::{RendererToHost, WireSubresourceHint, WireSubresourceKind};
    use axp_browser_net::CookieJar;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::super::wire_codec::check_subresource_ack;
    use super::{
        FetchedSubresource, OriginTuple, build_loopback_network_client,
        build_loopback_network_client_with_jar, build_subresource_headers, execute_host_post,
        fetch_document_html, fetch_page_subresources, fnv1a_64_hex, parse_origin,
        resolve_subresource_url, sanitize_fetch_response_headers,
    };

    #[test]
    fn build_subresource_headers_emits_fetch_kind() {
        let item = FetchedSubresource {
            kind: WireSubresourceKind::Fetch,
            raw_url: "/api/items.json".to_owned(),
            status: 200,
            content_type: Some("application/json".to_owned()),
            headers: vec![("X-Custom".to_owned(), "w15".to_owned())],
            body: br#"{"items":[]}"#.to_vec(),
            method: Some("GET".to_owned()),
            body_hash: None,
            timed_out: false,
        };
        let headers = build_subresource_headers(&item, 42);
        assert!(headers.contains(&("x-axp-kind".to_owned(), "fetch".to_owned())));
        assert!(headers.contains(&("x-axp-url".to_owned(), "/api/items.json".to_owned())));
        assert!(headers.contains(&("x-axp-frame-id".to_owned(), "42".to_owned())));
        assert!(headers.contains(&("x-axp-method".to_owned(), "GET".to_owned())));
        assert!(headers.contains(&("content-type".to_owned(), "application/json".to_owned())));
        assert!(headers.contains(&("x-custom".to_owned(), "w15".to_owned())));
        assert!(!headers.iter().any(|(k, _)| k == "x-axp-body-hash"));
    }

    #[test]
    fn build_subresource_headers_emits_post_method_for_fetch_hint() {
        let post_item = FetchedSubresource {
            kind: WireSubresourceKind::Fetch,
            raw_url: "/api/submit".to_owned(),
            status: 201,
            content_type: Some("application/json".to_owned()),
            headers: Vec::new(),
            body: br#"{"ok":true}"#.to_vec(),
            method: Some("POST".to_owned()),
            body_hash: None,
            timed_out: false,
        };
        let post_headers = build_subresource_headers(&post_item, 7);
        assert!(post_headers.contains(&("x-axp-method".to_owned(), "POST".to_owned())));

        let img_item = FetchedSubresource {
            kind: WireSubresourceKind::Image,
            raw_url: "/logo.png".to_owned(),
            status: 200,
            content_type: None,
            headers: Vec::new(),
            body: Vec::new(),
            method: None,
            body_hash: None,
            timed_out: false,
        };
        let img_headers = build_subresource_headers(&img_item, 7);
        assert!(!img_headers.iter().any(|(k, _)| k == "x-axp-method"));
    }

    #[test]
    fn build_subresource_headers_emits_body_hash_only_for_non_empty_body() {
        let expected_hash = fnv1a_64_hex(b"a");
        assert_eq!(expected_hash.as_deref(), Some("af63dc4c8601ec8c"));
        assert_eq!(fnv1a_64_hex(b""), None);

        let post_item = FetchedSubresource {
            kind: WireSubresourceKind::Fetch,
            raw_url: "/api/submit".to_owned(),
            status: 200,
            content_type: Some("application/json".to_owned()),
            headers: Vec::new(),
            body: br#"{"ok":true}"#.to_vec(),
            method: Some("POST".to_owned()),
            body_hash: expected_hash,
            timed_out: false,
        };
        let post_headers = build_subresource_headers(&post_item, 3);
        assert!(
            post_headers.contains(&("x-axp-body-hash".to_owned(), "af63dc4c8601ec8c".to_owned(),))
        );

        let empty_post_item = FetchedSubresource {
            kind: WireSubresourceKind::Fetch,
            raw_url: "/api/submit".to_owned(),
            status: 200,
            content_type: None,
            headers: Vec::new(),
            body: Vec::new(),
            method: Some("POST".to_owned()),
            body_hash: fnv1a_64_hex(b""),
            timed_out: false,
        };
        let empty_headers = build_subresource_headers(&empty_post_item, 3);
        assert!(!empty_headers.iter().any(|(k, _)| k == "x-axp-body-hash"));

        let get_item = FetchedSubresource {
            kind: WireSubresourceKind::Fetch,
            raw_url: "/api/items".to_owned(),
            status: 200,
            content_type: None,
            headers: Vec::new(),
            body: Vec::new(),
            method: Some("GET".to_owned()),
            body_hash: None,
            timed_out: false,
        };
        let get_headers = build_subresource_headers(&get_item, 3);
        assert!(!get_headers.iter().any(|(k, _)| k == "x-axp-body-hash"));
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

    #[test]
    fn parse_origin_strips_userinfo_and_normalizes() {
        assert_eq!(
            parse_origin("http://user:pass@Example.COM:80/secret"),
            Some(OriginTuple {
                scheme: "http".to_owned(),
                host: "example.com".to_owned(),
                port: 80,
            })
        );
        assert_eq!(
            parse_origin("https://alice@Example.COM:8443/app"),
            Some(OriginTuple {
                scheme: "https".to_owned(),
                host: "example.com".to_owned(),
                port: 8443,
            })
        );
        assert_eq!(
            parse_origin("http://user:pass@[::1]:80/a"),
            Some(OriginTuple {
                scheme: "http".to_owned(),
                host: "::1".to_owned(),
                port: 80,
            })
        );
        assert_eq!(
            parse_origin("http://a@b@Example.COM/path"),
            Some(OriginTuple {
                scheme: "http".to_owned(),
                host: "example.com".to_owned(),
                port: 80,
            })
        );
        assert_eq!(parse_origin("http://user@"), None);
    }

    async fn serve_staggered_subresources(
        listener: TcpListener,
        active: Arc<AtomicUsize>,
        max_active: Arc<AtomicUsize>,
    ) {
        while let Ok((mut stream, _)) = listener.accept().await {
            let active_c = Arc::clone(&active);
            let max_c = Arc::clone(&max_active);
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");
                let idx: usize = path
                    .strip_prefix("/s")
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0);
                let cur = active_c.fetch_add(1, Ordering::SeqCst) + 1;
                max_c.fetch_max(cur, Ordering::SeqCst);
                let delay_ms = 60u64.saturating_sub((idx as u64).saturating_mul(10));
                if delay_ms > 0 {
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                }
                active_c.fetch_sub(1, Ordering::SeqCst);
                let body = format!("body-{idx}");
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    }

    #[tokio::test]
    async fn fetch_page_subresources_runs_in_parallel_and_preserves_order() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback listener");
        let addr = listener.local_addr().expect("listener addr");
        let active = Arc::new(AtomicUsize::new(0));
        let max_active = Arc::new(AtomicUsize::new(0));
        let server = tokio::spawn(serve_staggered_subresources(
            listener,
            Arc::clone(&active),
            Arc::clone(&max_active),
        ));

        let client = build_loopback_network_client().expect("loopback client");
        let base_url = format!("http://{addr}/index.html");
        let hints: Vec<WireSubresourceHint> = (0..6)
            .map(|i| WireSubresourceHint::get(WireSubresourceKind::Image, format!("/s{i}")))
            .collect();

        let (fetched, failures) =
            fetch_page_subresources(&client, &base_url, hints, false, "default").await;
        server.abort();

        assert_eq!(failures, 0);
        assert_eq!(fetched.len(), 6);
        for (i, item) in fetched.iter().enumerate() {
            assert_eq!(item.raw_url, format!("/s{i}"));
            assert_eq!(item.body, format!("body-{i}").into_bytes());
        }
        let peak = max_active.load(Ordering::SeqCst);
        assert!(peak >= 2, "expected parallel fetches, observed peak={peak}");
        assert!(
            peak <= 4,
            "expected concurrency cap of 4, observed peak={peak}"
        );
    }

    #[tokio::test]
    async fn fetch_page_subresources_counts_non_2xx_and_unresolvable_failures() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback listener");
        let addr = listener.local_addr().expect("listener addr");
        let server = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 1024];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let resp = match path {
                        "/ok" => {
                            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                        }
                        "/missing" => {
                            "HTTP/1.1 404 Not Found\r\nContent-Type: text/plain\r\nContent-Length: 7\r\nConnection: close\r\n\r\nmissing"
                        }
                        _ => {
                            "HTTP/1.1 500 Internal Server Error\r\nContent-Type: text/plain\r\nContent-Length: 4\r\nConnection: close\r\n\r\nboom"
                        }
                    };
                    let _ = stream.write_all(resp.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });

        let client = build_loopback_network_client().expect("loopback client");
        let base_url = format!("http://{addr}/index.html");
        let hints = vec![
            WireSubresourceHint::get(WireSubresourceKind::Stylesheet, "/ok"),
            WireSubresourceHint::get(WireSubresourceKind::Image, "/missing"),
            WireSubresourceHint::get(WireSubresourceKind::Script, "/boom"),
            WireSubresourceHint::get(WireSubresourceKind::Image, "data:image/png;base64,AA"),
            WireSubresourceHint::get(WireSubresourceKind::Stylesheet, "  DATA:text/css,body{}"),
            WireSubresourceHint::get(WireSubresourceKind::Script, "javascript:void(0)"),
        ];

        let (fetched, failures) =
            fetch_page_subresources(&client, &base_url, hints, false, "default").await;

        assert_eq!(fetched.len(), 1);
        assert_eq!(fetched[0].raw_url, "/ok");
        assert_eq!(failures, 3);

        let data_only = vec![
            WireSubresourceHint::get(WireSubresourceKind::Image, "data:image/png;base64,AA"),
            WireSubresourceHint::get(WireSubresourceKind::Image, "  DATA:image/svg+xml,<svg/>"),
        ];
        let (data_fetched, data_failures) =
            fetch_page_subresources(&client, &base_url, data_only, false, "default").await;
        server.abort();

        assert!(data_fetched.is_empty());
        assert_eq!(data_failures, 0);
    }

    #[tokio::test]
    async fn net_bridge_uses_ephemeral_profile_id_in_cookie_context() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback listener");
        let addr = listener.local_addr().expect("listener addr");
        let server = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 1024];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let cookie = match path {
                        "/page" => "doc=1; Path=/",
                        "/asset.css" => "sub=2; Path=/",
                        _ => "post=3; Path=/",
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nSet-Cookie: {cookie}\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });

        let jar = Arc::new(Mutex::new(CookieJar::new()));
        let client =
            build_loopback_network_client_with_jar(Arc::clone(&jar)).expect("loopback client");
        let origin = format!("http://{addr}");
        let page_url = format!("{origin}/page");
        let post_url = format!("{origin}/submit");

        let html = fetch_document_html(&client, &page_url, false, "ephemeral-prof")
            .await
            .expect("fetch document");
        assert_eq!(html.as_deref(), Some("ok"));

        let hints = vec![WireSubresourceHint::get(
            WireSubresourceKind::Stylesheet,
            "/asset.css",
        )];
        let (fetched, failures) =
            fetch_page_subresources(&client, &page_url, hints, false, "ephemeral-prof").await;
        assert_eq!(fetched.len(), 1);
        assert_eq!(failures, 0);

        let action = execute_host_post(
            &client,
            &post_url,
            r#"{"ok":true}"#,
            1,
            Some(origin.clone()),
            "ephemeral-prof",
        )
        .await
        .expect("execute post");
        assert!(action.applied);
        server.abort();

        let guard = jar.lock().expect("lock cookie jar");
        let custom_names: Vec<&str> = guard
            .cookies_for("ephemeral-prof", &origin, &origin)
            .into_iter()
            .map(|c| c.name.as_str())
            .collect();
        assert!(custom_names.contains(&"doc"));
        assert!(custom_names.contains(&"sub"));
        assert!(custom_names.contains(&"post"));
        assert!(guard.cookies_for("default", &origin, &origin).is_empty());
    }

    async fn read_full_http_request(stream: &mut tokio::net::TcpStream) -> Vec<u8> {
        let mut raw = Vec::new();
        let mut chunk = [0u8; 1024];
        let mut header_end = None;
        let mut content_len = 0usize;
        while let Ok(n) = stream.read(&mut chunk).await {
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&chunk[..n]);
            if header_end.is_none()
                && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
            {
                let end = pos + 4;
                header_end = Some(end);
                let head = String::from_utf8_lossy(&raw[..pos]);
                for line in head.lines().skip(1) {
                    if let Some((name, val)) = line.split_once(':')
                        && name.trim().eq_ignore_ascii_case("content-length")
                    {
                        content_len = val.trim().parse().unwrap_or(0);
                    }
                }
            }
            if let Some(end) = header_end
                && raw.len() >= end + content_len
            {
                break;
            }
        }
        raw
    }

    #[tokio::test]
    async fn fetch_page_subresources_delivers_fetch_post_method_headers_and_body() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback listener");
        let addr = listener.local_addr().expect("listener addr");
        let captured = Arc::new(Mutex::new(Vec::<u8>::new()));
        let captured_c = Arc::clone(&captured);
        let server = tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let req = read_full_http_request(&mut stream).await;
                *captured_c.lock().expect("lock captured") = req;
                let body = r#"{"created":true}"#;
                let resp = format!(
                    "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });

        let client = build_loopback_network_client().expect("loopback client");
        let base_url = format!("http://{addr}/index.html");
        let payload = br#"{"name":"widget"}"#.to_vec();
        let hints = vec![WireSubresourceHint {
            kind: WireSubresourceKind::Fetch,
            raw_url: "/api/items".to_owned(),
            method: Some("POST".to_owned()),
            headers: vec![
                ("x-axp-test".to_owned(), "w11".to_owned()),
                ("content-type".to_owned(), "application/json".to_owned()),
            ],
            body: Some(payload),
            with_credentials: false,
            timeout_ms: None,
        }];

        let (fetched, failures) =
            fetch_page_subresources(&client, &base_url, hints, false, "default").await;
        server.abort();

        assert_eq!(failures, 0);
        assert_eq!(fetched.len(), 1);
        assert_eq!(fetched[0].kind, WireSubresourceKind::Fetch);
        assert_eq!(fetched[0].raw_url, "/api/items");
        assert_eq!(fetched[0].status, 201);
        assert_eq!(fetched[0].method.as_deref(), Some("POST"));
        assert_eq!(fetched[0].body_hash, fnv1a_64_hex(br#"{"name":"widget"}"#));
        assert_eq!(fetched[0].body, br#"{"created":true}"#);

        let raw_req = captured.lock().expect("lock captured").clone();
        let req_text = String::from_utf8(raw_req).expect("utf-8 request");
        let (head, body) = req_text
            .split_once("\r\n\r\n")
            .expect("http header/body separator");
        let mut lines = head.lines();
        let req_line = lines.next().expect("request line");
        assert!(
            req_line.starts_with("POST /api/items "),
            "unexpected request line: {req_line}"
        );
        let has_custom_header = lines.any(|line| {
            line.split_once(':').is_some_and(|(k, v)| {
                k.trim().eq_ignore_ascii_case("x-axp-test") && v.trim() == "w11"
            })
        });
        assert!(has_custom_header, "missing x-axp-test: w11 in:\n{head}");
        assert_eq!(body, r#"{"name":"widget"}"#);
    }

    #[tokio::test]
    async fn fetch_page_subresources_preserves_non_2xx_status_for_fetch_kind() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback listener");
        let addr = listener.local_addr().expect("listener addr");
        let server = tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let _ = read_full_http_request(&mut stream).await;
                let body = r#"{"error":"not found"}"#;
                let resp = format!(
                    "HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });

        let client = build_loopback_network_client().expect("loopback client");
        let base_url = format!("http://{addr}/index.html");
        let hints = vec![WireSubresourceHint::get(
            WireSubresourceKind::Fetch,
            "/api/missing",
        )];

        let (fetched, failures) =
            fetch_page_subresources(&client, &base_url, hints, false, "default").await;
        server.abort();

        assert_eq!(failures, 0);
        assert_eq!(fetched.len(), 1);
        assert_eq!(fetched[0].kind, WireSubresourceKind::Fetch);
        assert_eq!(fetched[0].raw_url, "/api/missing");
        assert_eq!(fetched[0].status, 404);
        assert_eq!(fetched[0].method.as_deref(), Some("GET"));
        assert_eq!(fetched[0].content_type.as_deref(), Some("application/json"));
        assert_eq!(fetched[0].body, br#"{"error":"not found"}"#);
    }

    #[tokio::test]
    async fn fetch_page_subresources_returns_status_zero_sentinel_on_fetch_transport_failure() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback listener");
        let closed_addr = listener.local_addr().expect("listener addr");
        drop(listener);

        let client = build_loopback_network_client().expect("loopback client");
        let base_url = format!("http://{closed_addr}/index.html");
        let hints = vec![
            WireSubresourceHint {
                kind: WireSubresourceKind::Fetch,
                raw_url: "/api/submit".to_owned(),
                method: Some("post".to_owned()),
                headers: Vec::new(),
                body: Some(br#"{"a":1}"#.to_vec()),
                with_credentials: false,
                timeout_ms: None,
            },
            WireSubresourceHint::get(WireSubresourceKind::Image, "/logo.png"),
            WireSubresourceHint::get(WireSubresourceKind::Fetch, "javascript:void(0)"),
        ];

        let (fetched, failures) =
            fetch_page_subresources(&client, &base_url, hints, false, "default").await;

        assert_eq!(failures, 3);
        assert_eq!(fetched.len(), 2);

        assert_eq!(fetched[0].kind, WireSubresourceKind::Fetch);
        assert_eq!(fetched[0].raw_url, "/api/submit");
        assert_eq!(fetched[0].status, 0);
        assert!(fetched[0].content_type.is_none());
        assert!(fetched[0].body.is_empty());
        assert_eq!(fetched[0].method.as_deref(), Some("POST"));
        assert_eq!(fetched[0].body_hash, fnv1a_64_hex(br#"{"a":1}"#));

        assert_eq!(fetched[1].kind, WireSubresourceKind::Fetch);
        assert_eq!(fetched[1].raw_url, "javascript:void(0)");
        assert_eq!(fetched[1].status, 0);
        assert!(fetched[1].content_type.is_none());
        assert!(fetched[1].body.is_empty());
        assert_eq!(fetched[1].method.as_deref(), Some("GET"));
        assert!(fetched[1].body_hash.is_none());
    }

    #[tokio::test]
    async fn fetch_page_subresources_emits_status_zero_sentinel_when_https_disallowed() {
        let client = build_loopback_network_client().expect("loopback client");
        let base_url = "http://127.0.0.1:1/index.html";
        let hints = vec![
            WireSubresourceHint {
                kind: WireSubresourceKind::Fetch,
                raw_url: "https://example.com/api".to_owned(),
                method: Some("post".to_owned()),
                headers: Vec::new(),
                body: Some(b"a".to_vec()),
                with_credentials: false,
                timeout_ms: None,
            },
            WireSubresourceHint::get(WireSubresourceKind::Fetch, "https://example.com/get"),
            WireSubresourceHint::get(WireSubresourceKind::Image, "https://example.com/img.png"),
        ];

        let (fetched, failures) =
            fetch_page_subresources(&client, base_url, hints, false, "default").await;

        assert_eq!(failures, 2);
        assert_eq!(fetched.len(), 2);

        assert_eq!(fetched[0].kind, WireSubresourceKind::Fetch);
        assert_eq!(fetched[0].raw_url, "https://example.com/api");
        assert_eq!(fetched[0].status, 0);
        assert!(fetched[0].content_type.is_none());
        assert!(fetched[0].body.is_empty());
        assert_eq!(fetched[0].method.as_deref(), Some("POST"));
        assert_eq!(fetched[0].body_hash.as_deref(), Some("af63dc4c8601ec8c"));

        assert_eq!(fetched[1].kind, WireSubresourceKind::Fetch);
        assert_eq!(fetched[1].raw_url, "https://example.com/get");
        assert_eq!(fetched[1].status, 0);
        assert!(fetched[1].content_type.is_none());
        assert!(fetched[1].body.is_empty());
        assert_eq!(fetched[1].method.as_deref(), Some("GET"));
        assert!(fetched[1].body_hash.is_none());
    }

    #[test]
    fn check_subresource_ack_extracts_credits_writes_and_rejects_legacy_or_mismatch() {
        let writes = vec![
            ("k1".to_owned(), Some("v1".to_owned())),
            ("k2".to_owned(), None),
        ];
        let (credits, ok_writes) = check_subresource_ack(
            RendererToHost::SubresourceAck {
                stream_id: 7,
                credits: 3,
                local_storage_writes: writes.clone(),
            },
            7,
        )
        .expect("matching stream_id ack");
        assert_eq!(credits, 3);
        assert_eq!(ok_writes, writes);

        let mismatch = check_subresource_ack(
            RendererToHost::SubresourceAck {
                stream_id: 8,
                credits: 1,
                local_storage_writes: Vec::new(),
            },
            7,
        );
        assert!(mismatch.is_err());

        let legacy = check_subresource_ack(
            RendererToHost::ActionOutcome {
                applied: true,
                mutation_seq: 1,
                detail: None,
            },
            7,
        );
        assert!(legacy.is_err());

        let cancelled =
            check_subresource_ack(RendererToHost::SubresourceCancel { stream_id: 7 }, 7);
        assert!(cancelled.is_err());
    }

    #[test]
    fn sanitize_fetch_response_headers_enforces_cors_expose_headers_and_same_origin() {
        let raw = vec![
            ("Content-Type".to_owned(), "application/json".to_owned()),
            ("Cache-Control".to_owned(), "no-cache".to_owned()),
            ("X-Public-Hdr".to_owned(), "visible".to_owned()),
            ("X-Secret-Hdr".to_owned(), "hidden".to_owned()),
            (
                "Access-Control-Expose-Headers".to_owned(),
                " X-Public-Hdr , Set-Cookie , X-Axp-Url ".to_owned(),
            ),
            ("Set-Cookie".to_owned(), "sid=1".to_owned()),
            ("Set-Cookie2".to_owned(), "sid2=2".to_owned()),
            ("X-Axp-Url".to_owned(), "spoofed".to_owned()),
        ];

        let cross = sanitize_fetch_response_headers(&raw, true, false);
        assert!(cross.contains(&("content-type".to_owned(), "application/json".to_owned())));
        assert!(cross.contains(&("cache-control".to_owned(), "no-cache".to_owned())));
        assert!(cross.contains(&("x-public-hdr".to_owned(), "visible".to_owned())));
        assert!(!cross.iter().any(|(k, _)| k == "x-secret-hdr"));
        assert!(!cross.iter().any(|(k, _)| k == "set-cookie"));
        assert!(!cross.iter().any(|(k, _)| k == "set-cookie2"));
        assert!(!cross.iter().any(|(k, _)| k.starts_with("x-axp-")));

        let same = sanitize_fetch_response_headers(&raw, false, false);
        assert!(same.contains(&("x-public-hdr".to_owned(), "visible".to_owned())));
        assert!(same.contains(&("x-secret-hdr".to_owned(), "hidden".to_owned())));
        assert!(!same.iter().any(|(k, _)| k == "content-type"));
        assert!(!same.iter().any(|(k, _)| k == "set-cookie"));
        assert!(!same.iter().any(|(k, _)| k == "set-cookie2"));
        assert!(!same.iter().any(|(k, _)| k.starts_with("x-axp-")));

        let wildcard_raw = vec![
            ("X-Secret-Hdr".to_owned(), "allowed-by-star".to_owned()),
            ("Access-Control-Expose-Headers".to_owned(), "*".to_owned()),
            ("Set-Cookie".to_owned(), "sid=1".to_owned()),
            ("X-Axp-Kind".to_owned(), "spoof".to_owned()),
        ];
        let wildcard = sanitize_fetch_response_headers(&wildcard_raw, true, false);
        assert!(wildcard.contains(&("x-secret-hdr".to_owned(), "allowed-by-star".to_owned())));
        assert!(!wildcard.iter().any(|(k, _)| k == "set-cookie"));
        assert!(!wildcard.iter().any(|(k, _)| k.starts_with("x-axp-")));
    }

    #[test]
    fn sanitize_fetch_response_headers_credentialed_wildcard_is_literal() {
        let raw = vec![
            ("Cache-Control".to_owned(), "no-store".to_owned()),
            ("X-Secret-Hdr".to_owned(), "hidden-when-cred".to_owned()),
            ("X-Public-Hdr".to_owned(), "named".to_owned()),
            (
                "Access-Control-Expose-Headers".to_owned(),
                "*, X-Public-Hdr".to_owned(),
            ),
            ("Set-Cookie".to_owned(), "sid=1".to_owned()),
        ];

        let uncred = sanitize_fetch_response_headers(&raw, true, false);
        assert!(uncred.contains(&("x-secret-hdr".to_owned(), "hidden-when-cred".to_owned())));
        assert!(uncred.contains(&("x-public-hdr".to_owned(), "named".to_owned())));
        assert!(!uncred.iter().any(|(k, _)| k == "set-cookie"));

        let cred = sanitize_fetch_response_headers(&raw, true, true);
        assert!(cred.contains(&("cache-control".to_owned(), "no-store".to_owned())));
        assert!(cred.contains(&("x-public-hdr".to_owned(), "named".to_owned())));
        assert!(!cred.iter().any(|(k, _)| k == "x-secret-hdr"));
        assert!(!cred.iter().any(|(k, _)| k == "set-cookie"));
    }

    #[tokio::test]
    async fn fetch_page_subresources_credentialed_cross_origin_requires_allow_credentials() {
        let missing_listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind missing-acac listener");
        let missing_addr = missing_listener.local_addr().expect("missing addr");
        let ok_listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind ok-acac listener");
        let ok_addr = ok_listener.local_addr().expect("ok addr");

        let base_origin = "http://127.0.0.1:1".to_owned();
        let base_origin_missing = base_origin.clone();
        let missing_srv = tokio::spawn(async move {
            if let Ok((mut stream, _)) = missing_listener.accept().await {
                let _ = read_full_http_request(&mut stream).await;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nAccess-Control-Allow-Origin: {base_origin_missing}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });
        let base_origin_ok = base_origin.clone();
        let ok_srv = tokio::spawn(async move {
            if let Ok((mut stream, _)) = ok_listener.accept().await {
                let _ = read_full_http_request(&mut stream).await;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nAccess-Control-Allow-Origin: {base_origin_ok}\r\nAccess-Control-Allow-Credentials: TRUE\r\nAccess-Control-Expose-Headers: *\r\nX-Secret-Hdr: hidden\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });

        let client = build_loopback_network_client().expect("loopback client");
        let base_url = format!("{base_origin}/index.html");
        let hints = vec![
            WireSubresourceHint {
                kind: WireSubresourceKind::Fetch,
                raw_url: format!("http://{missing_addr}/no-acac"),
                method: Some("GET".to_owned()),
                headers: Vec::new(),
                body: None,
                with_credentials: true,
                timeout_ms: None,
            },
            WireSubresourceHint {
                kind: WireSubresourceKind::Fetch,
                raw_url: format!("http://{ok_addr}/with-acac"),
                method: Some("GET".to_owned()),
                headers: Vec::new(),
                body: None,
                with_credentials: true,
                timeout_ms: None,
            },
        ];

        let (fetched, failures) =
            fetch_page_subresources(&client, &base_url, hints, false, "default").await;
        missing_srv.abort();
        ok_srv.abort();

        assert_eq!(failures, 1);
        assert_eq!(fetched.len(), 2);

        assert_eq!(fetched[0].status, 0);
        assert!(!fetched[0].timed_out);
        assert!(fetched[0].body.is_empty());

        assert_eq!(fetched[1].status, 200);
        assert!(!fetched[1].timed_out);
        let ok_hdrs = build_subresource_headers(&fetched[1], 1);
        assert!(!ok_hdrs.iter().any(|(k, _)| k == "x-secret-hdr"));
    }

    #[tokio::test]
    async fn fetch_page_subresources_enforces_fetch_timeout_ms() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind delayed listener");
        let addr = listener.local_addr().expect("delayed addr");
        let server = tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let _ = read_full_http_request(&mut stream).await;
                tokio::time::sleep(Duration::from_millis(250)).await;
                let resp = "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 4\r\nConnection: close\r\n\r\nlate";
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });

        let client = build_loopback_network_client().expect("loopback client");
        let base_url = format!("http://{addr}/index.html");
        let hints = vec![WireSubresourceHint {
            kind: WireSubresourceKind::Fetch,
            raw_url: "/slow".to_owned(),
            method: Some("GET".to_owned()),
            headers: Vec::new(),
            body: None,
            with_credentials: false,
            timeout_ms: Some(25),
        }];

        let (fetched, failures) =
            fetch_page_subresources(&client, &base_url, hints, false, "default").await;
        server.abort();

        assert_eq!(failures, 1);
        assert_eq!(fetched.len(), 1);
        assert_eq!(fetched[0].kind, WireSubresourceKind::Fetch);
        assert_eq!(fetched[0].raw_url, "/slow");
        assert_eq!(fetched[0].status, 0);
        assert!(fetched[0].timed_out);
        assert!(fetched[0].body.is_empty());

        let hdrs = build_subresource_headers(&fetched[0], 9);
        assert!(hdrs.contains(&("x-axp-timeout".to_owned(), "1".to_owned())));
    }

    #[tokio::test]
    async fn fetch_page_subresources_filters_cross_origin_fetch_headers_by_cors_expose() {
        let same_listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind same-origin listener");
        let same_addr = same_listener.local_addr().expect("same addr");
        let cross_listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind cross-origin listener");
        let cross_addr = cross_listener.local_addr().expect("cross addr");

        let same_srv = tokio::spawn(async move {
            if let Ok((mut stream, _)) = same_listener.accept().await {
                let _ = read_full_http_request(&mut stream).await;
                let resp = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nX-Public-Hdr: pub\r\nX-Secret-Hdr: sec\r\nSet-Cookie: s=1\r\nX-Axp-Spoof: bad\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}";
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });
        let cross_srv = tokio::spawn(async move {
            if let Ok((mut stream, _)) = cross_listener.accept().await {
                let _ = read_full_http_request(&mut stream).await;
                let resp = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Expose-Headers: X-Public-Hdr\r\nX-Public-Hdr: pub\r\nX-Secret-Hdr: sec\r\nSet-Cookie: c=1\r\nX-Axp-Spoof: bad\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}";
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });

        let client = build_loopback_network_client().expect("loopback client");
        let base_url = format!("http://{same_addr}/index.html");
        let cross_url = format!("http://{cross_addr}/api");
        let hints = vec![
            WireSubresourceHint::get(WireSubresourceKind::Fetch, "/same"),
            WireSubresourceHint::get(WireSubresourceKind::Fetch, cross_url),
        ];

        let (fetched, failures) =
            fetch_page_subresources(&client, &base_url, hints, false, "default").await;
        same_srv.abort();
        cross_srv.abort();

        assert_eq!(failures, 0);
        assert_eq!(fetched.len(), 2);

        let same_hdrs = build_subresource_headers(&fetched[0], 1);
        assert!(same_hdrs.contains(&("x-public-hdr".to_owned(), "pub".to_owned())));
        assert!(same_hdrs.contains(&("x-secret-hdr".to_owned(), "sec".to_owned())));
        assert!(!same_hdrs.iter().any(|(k, _)| k == "set-cookie"));
        assert!(!same_hdrs.iter().any(|(k, _)| k == "x-axp-spoof"));

        let cross_hdrs = build_subresource_headers(&fetched[1], 1);
        assert!(cross_hdrs.contains(&("x-public-hdr".to_owned(), "pub".to_owned())));
        assert!(!cross_hdrs.iter().any(|(k, _)| k == "x-secret-hdr"));
        assert!(!cross_hdrs.iter().any(|(k, _)| k == "set-cookie"));
        assert!(!cross_hdrs.iter().any(|(k, _)| k == "x-axp-spoof"));
    }
}

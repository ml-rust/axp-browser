//! Host network bridge routing HTTP/HTTPS navigation and POST requests through `NetworkClient`.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axp_browser_ipc::{
    MAX_FRAME_BYTES, WireCredentialsMode, WireSubresourceHint, WireSubresourceKind,
};
use axp_browser_net::{
    CookieJar, IpFilterPolicy, NetworkClient, NetworkClientConfig, NetworkRequest, SingleFlightKey,
};
use http::Method;

use crate::adapter::ActionResult;
use crate::error::HostError;
pub(crate) use crate::socket_adapter::url_util::{
    FetchedSubresource, OriginTuple, build_subresource_headers, failed_fetch_subresource,
    failed_image_subresource, failed_script_subresource, format_origin, host_key_for_url,
    parse_origin, resolve_subresource_url, should_fetch_url,
};
use crate::socket_adapter::url_util::{
    MAX_FETCH_RESPONSE_HEADERS, TabFetchLimiter, acquire_fetch_permits, extract_raw_cache_headers,
    fail_subresource_outcome, is_data_url, is_passthrough_challenge_response,
    prepare_subresource_request_headers, response_content_type,
};

pub(crate) const MAX_IPC_HTML_BYTES: usize = MAX_FRAME_BYTES - 64 * 1024;
const MAX_POST_RESPONSE_BYTES: usize = 64 * 1024;
pub(crate) const MAX_SUBRESOURCE_BYTES: usize = 1024 * 1024;
pub(crate) const MAX_BENCH_SUBRESOURCE_BYTES: usize = 12 * 1024 * 1024;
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

#[derive(Debug)]
pub(crate) struct FetchedDocument {
    pub(crate) html: String,
    pub(crate) status: u16,
    pub(crate) final_url: String,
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
    committed_origins: std::collections::HashSet<String>,
}

fn net_err(message: impl Into<String>) -> HostError {
    HostError::RendererError {
        code: 4,
        message: message.into(),
    }
}

pub(crate) fn build_network_client_with_options(
    allow_loopback: bool,
    proxy_url: Option<&str>,
    browser_headers: bool,
    jar: Arc<Mutex<CookieJar>>,
) -> Result<NetworkClient, String> {
    let mut config = NetworkClientConfig {
        max_body_bytes: MAX_IPC_HTML_BYTES,
        browser_headers,
        proxy_url: proxy_url.map(str::to_owned),
        ..NetworkClientConfig::default()
    };
    if allow_loopback {
        config.ip_policy = IpFilterPolicy::AllowLoopback;
    }
    NetworkClient::new(config)
        .map(|c| c.with_cookie_jar(jar))
        .map_err(|e| e.to_string())
}

#[cfg(test)]
pub(crate) fn build_loopback_network_client() -> Result<NetworkClient, String> {
    build_network_client_with_options(true, None, false, Arc::new(Mutex::new(CookieJar::new())))
}

#[cfg(test)]
pub(crate) fn build_loopback_network_client_with_jar(
    jar: Arc<Mutex<CookieJar>>,
) -> Result<NetworkClient, String> {
    build_network_client_with_options(true, None, false, jar)
}

pub(crate) fn require_network_client(
    slot: &Result<NetworkClient, String>,
) -> Result<&NetworkClient, HostError> {
    slot.as_ref()
        .map_err(|msg| net_err(format!("network client initialization failed: {msg}")))
}

pub(crate) async fn fetch_document_html(
    client: &NetworkClient,
    url: &str,
    fetch_https: bool,
    profile_id: &str,
) -> Result<Option<FetchedDocument>, HostError> {
    if let Some((html, final_url)) =
        super::url_util::decode_inline_html_url(url, MAX_IPC_HTML_BYTES).map_err(net_err)?
    {
        return Ok(Some(FetchedDocument {
            html,
            status: 200,
            final_url,
        }));
    }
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
        .map_err(|e| net_err(e.to_string()))?;
    if resp.status >= 400
        && !is_passthrough_challenge_response(resp.status, &resp.headers, &resp.body)
    {
        return Err(net_err(format!(
            "HTTP status {} for {}",
            resp.status, resp.final_url
        )));
    }
    let html = std::str::from_utf8(&resp.body)
        .map_err(|e| net_err(format!("invalid UTF-8 in HTTP response: {e}")))?
        .to_owned();
    Ok(Some(FetchedDocument {
        html,
        status: resp.status,
        final_url: resp.final_url.clone(),
    }))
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
        .map_err(|e| net_err(e.to_string()))?;
    let resp_body = String::from_utf8(resp.body)
        .map_err(|e| net_err(format!("invalid UTF-8 in HTTP response: {e}")))?;
    Ok(ActionResult {
        applied: (200..300).contains(&resp.status),
        mutation_seq,
        detail: Some(format!("http {}: {resp_body}", resp.status)),
        dialogs: Vec::new(),
    })
}

pub(crate) fn check_same_origin_post(
    frame_id: u64,
    frame_origin: Option<&OriginTuple>,
    target_url: &str,
) -> Result<String, HostError> {
    let target = parse_origin(target_url).ok_or_else(|| {
        HostError::SiteIsolationViolation(format!(
            "invalid origin in renderer HTTP POST target `{target_url}`"
        ))
    })?;
    let origin = frame_origin.ok_or_else(|| {
        HostError::SiteIsolationViolation(format!(
            "frame {frame_id} has no committed origin for HTTP POST"
        ))
    })?;
    let src = format_origin(origin);
    if origin != &target {
        let dst = format_origin(&target);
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

fn header_csv_tokens<'a>(
    headers: &'a [(String, String)],
    target_name: &'a str,
) -> impl Iterator<Item = &'a str> {
    headers
        .iter()
        .filter(move |(name, _)| name.eq_ignore_ascii_case(target_name))
        .flat_map(|(_, value)| value.split(',').map(str::trim).filter(|t| !t.is_empty()))
}

fn preflight_request_headers(headers: &[(String, String)]) -> Vec<String> {
    let mut names: Vec<String> = headers
        .iter()
        .filter(|(k, v)| match k.trim().to_ascii_lowercase().as_str() {
            "accept" | "accept-language" | "content-language" => false,
            "content-type" => !matches!(
                v.split(';')
                    .next()
                    .map(str::trim)
                    .unwrap_or_default()
                    .to_ascii_lowercase()
                    .as_str(),
                "application/x-www-form-urlencoded" | "multipart/form-data" | "text/plain"
            ),
            _ => true,
        })
        .map(|(k, _)| k.trim().to_ascii_lowercase())
        .filter(|k| !k.is_empty())
        .collect();
    names.sort();
    names.dedup();
    names
}

fn cors_origin_allowed(
    headers: &[(String, String)],
    page_origin: Option<&str>,
    include_credentials: bool,
) -> bool {
    let mut values = headers.iter().filter_map(|(k, v)| {
        k.eq_ignore_ascii_case("access-control-allow-origin")
            .then_some(v.trim())
    });
    let (Some(acao), None) = (values.next(), values.next()) else {
        return false;
    };
    let exact = page_origin.is_some_and(|origin| acao.eq_ignore_ascii_case(origin));
    if include_credentials {
        let acac = headers.iter().any(|(k, v)| {
            k.eq_ignore_ascii_case("access-control-allow-credentials")
                && v.trim().eq_ignore_ascii_case("true")
        });
        exact && acao != "*" && acac
    } else {
        acao == "*" || exact
    }
}

fn preflight_allowed(
    headers: &[(String, String)],
    method: &str,
    requested_headers: &[String],
    include_credentials: bool,
) -> bool {
    let method_ok = matches!(method, "GET" | "HEAD" | "POST")
        || header_csv_tokens(headers, "access-control-allow-methods")
            .any(|t| (t == "*" && !include_credentials) || t.eq_ignore_ascii_case(method));
    if !method_ok {
        return false;
    }
    if requested_headers.is_empty() {
        return true;
    }
    let allowed: Vec<String> = header_csv_tokens(headers, "access-control-allow-headers")
        .map(str::to_ascii_lowercase)
        .collect();
    (!include_credentials && allowed.iter().any(|t| t == "*"))
        || requested_headers
            .iter()
            .all(|req| allowed.iter().any(|a| a == req))
}

pub(crate) fn sanitize_fetch_response_headers(
    headers: &[(String, String)],
    is_cross_origin: bool,
    with_credentials: bool,
) -> Vec<(String, String)> {
    let (mut allow_all, mut exposed) = (false, Vec::new());
    if is_cross_origin {
        for token in header_csv_tokens(headers, "access-control-expose-headers") {
            if token == "*" && !with_credentials {
                allow_all = true;
            } else {
                exposed.push(token.to_ascii_lowercase());
            }
        }
    }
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
    raw.map(str::trim)
        .filter(|m| !m.is_empty())
        .map_or_else(|| "GET".to_owned(), str::to_ascii_uppercase)
}

type RawSubresourceResponse = (u16, Option<String>, Vec<(String, String)>, Vec<u8>, String);

async fn send_subresource_request(
    ctx: &FetchCtx,
    request: NetworkRequest,
    resolved: &str,
    use_dedup: bool,
    timeout_ms: Option<u32>,
) -> Result<RawSubresourceResponse, bool> {
    let fut = async {
        if use_dedup {
            let key =
                SingleFlightKey::new(ctx.profile.clone(), ctx.cookie_origin.clone(), resolved);
            ctx.client.send_deduped_get(key, request).await.map(|r| {
                let ct = response_content_type(&r.headers).map(str::to_owned);
                (
                    r.status,
                    ct,
                    r.headers.clone(),
                    r.body.clone(),
                    r.final_url.clone(),
                )
            })
        } else {
            ctx.client.send(request).await.map(|r| {
                let ct = response_content_type(&r.headers).map(str::to_owned);
                (r.status, ct, r.headers, r.body, r.final_url)
            })
        }
    };
    let result = match timeout_ms {
        Some(ms) => {
            let dur = Duration::from_millis(u64::from(
                ms.clamp(MIN_FETCH_TIMEOUT_MS, MAX_FETCH_TIMEOUT_MS),
            ));
            let Ok(res) = tokio::time::timeout(dur, fut).await else {
                return Err(true);
            };
            res
        }
        None => fut.await,
    };
    result.map_err(|_| false)
}

async fn run_cors_preflight(
    ctx: &FetchCtx,
    effective_origin: Option<&str>,
    resolved: &str,
    method_str: &str,
    hint: &WireSubresourceHint,
    max_body_bytes: usize,
) -> Result<(), bool> {
    let acrh = preflight_request_headers(&hint.headers);
    if matches!(method_str, "GET" | "HEAD" | "POST") && acrh.is_empty() {
        return Ok(());
    }
    let origin = effective_origin.unwrap_or("null").to_owned();
    let mut headers = vec![
        ("origin".to_owned(), origin),
        (
            "access-control-request-method".to_owned(),
            method_str.to_owned(),
        ),
    ];
    if !acrh.is_empty() {
        headers.push(("access-control-request-headers".to_owned(), acrh.join(",")));
    }
    let request = NetworkRequest {
        method: Method::OPTIONS,
        url: resolved.to_owned(),
        headers,
        body: None,
        max_body_bytes: Some(max_body_bytes),
        cookie_context: None,
        cors_request_origin: effective_origin.map(str::to_owned),
    };
    let (status, _, resp_headers, _, _) =
        send_subresource_request(ctx, request, resolved, false, hint.timeout_ms).await?;
    let include_cred = hint.credentials == WireCredentialsMode::Include;
    let ok = (200..300).contains(&status)
        && cors_origin_allowed(&resp_headers, effective_origin, include_cred)
        && preflight_allowed(&resp_headers, method_str, &acrh, include_cred);
    ok.then_some(()).ok_or(false)
}

fn resolve_effective_subresource_origin<'a>(
    ctx: &'a FetchCtx,
    claimed_origin: Option<&'a str>,
    is_doc_sandboxed: bool,
) -> Result<Option<&'a str>, ()> {
    if is_doc_sandboxed {
        return Ok(ctx.page_origin.as_deref());
    }
    match claimed_origin.filter(|o| !o.is_empty()) {
        Some(claimed) if ctx.committed_origins.contains(claimed) => Ok(Some(claimed)),
        Some(_) => Err(()),
        None => Ok(ctx.page_origin.as_deref()),
    }
}

#[allow(clippy::too_many_arguments)]
fn build_subresource_network_request(
    ctx: &FetchCtx,
    method: Method,
    resolved: &str,
    hint: &mut WireSubresourceHint,
    max_body_bytes: usize,
    is_fetch: bool,
    is_cross_origin: bool,
    is_doc_sandboxed: bool,
    effective_origin: Option<&str>,
) -> NetworkRequest {
    let include_credentials = hint.credentials == WireCredentialsMode::Include;
    let send_cookies = !is_doc_sandboxed
        && (!is_fetch
            || include_credentials
            || (hint.credentials == WireCredentialsMode::SameOrigin && !is_cross_origin));
    NetworkRequest {
        method,
        url: resolved.to_owned(),
        headers: prepare_subresource_request_headers(
            std::mem::take(&mut hint.headers),
            hint.revalidation_etag.take(),
            is_fetch,
            is_cross_origin,
            effective_origin,
        ),
        body: hint.body.take(),
        max_body_bytes: Some(max_body_bytes),
        cookie_context: send_cookies.then(|| (ctx.profile.clone(), ctx.cookie_origin.clone())),
        cors_request_origin: effective_origin.map(str::to_owned),
    }
}

async fn fetch_single_subresource(
    ctx: FetchCtx,
    mut hint: WireSubresourceHint,
    resolved: String,
    max_body_bytes: usize,
) -> Option<FetchedSubresource> {
    let (kind, request_id, credentials) = (hint.kind, hint.request_id, hint.credentials);
    let raw_url = std::mem::take(&mut hint.raw_url);
    let (is_fetch, is_script, is_image) = (
        kind == WireSubresourceKind::Fetch,
        kind == WireSubresourceKind::Script,
        kind == WireSubresourceKind::Image,
    );
    let method_str = normalized_fetch_method(hint.method.as_deref());
    let body_hash = fetch_body_hash(kind, hint.body.as_deref());
    let fail = |to| {
        fail_subresource_outcome(
            kind,
            request_id,
            &raw_url,
            &method_str,
            body_hash.as_ref(),
            credentials,
            to,
        )
    };
    let Ok(method) = Method::from_bytes(method_str.as_bytes()) else {
        return fail(false);
    };
    let (req_origin, iframe_slot, iframe_size) = (
        hint.request_origin.take(),
        hint.iframe_slot,
        hint.iframe_size,
    );
    let is_doc_sandboxed =
        kind == WireSubresourceKind::Document && req_origin.as_deref() == Some("null");
    let Ok(effective_origin) =
        resolve_effective_subresource_origin(&ctx, req_origin.as_deref(), is_doc_sandboxed)
    else {
        return fail(false);
    };
    let target_origin = parse_origin(&resolved).map(|o| format_origin(&o));
    let is_cross_origin =
        effective_origin == Some("null") || target_origin.as_deref() != effective_origin;
    let include_credentials = credentials == WireCredentialsMode::Include;
    if let Err(to) = maybe_preflight(
        is_fetch && is_cross_origin,
        &ctx,
        effective_origin,
        &resolved,
        &method_str,
        &hint,
        max_body_bytes,
    )
    .await
    {
        return fail(to);
    }
    let (status, content_type, headers, body, final_url) = match send_fetched_subresource(
        &ctx,
        method,
        &resolved,
        &mut hint,
        max_body_bytes,
        is_fetch,
        is_cross_origin,
        is_doc_sandboxed,
        effective_origin,
    )
    .await
    {
        Ok(resp) => resp,
        Err(timed_out) => return fail(timed_out),
    };
    if is_fetch
        && is_cross_origin
        && !cors_origin_allowed(&headers, effective_origin, include_credentials)
    {
        return fail(false);
    }
    if !is_fetch && !(200..300).contains(&status) {
        return non_ok_subresource_outcome(is_script, is_image, raw_url, status);
    }
    let mut fetched = finish_fetched_subresource(
        request_id,
        kind,
        raw_url,
        (!final_url.is_empty()).then_some(final_url),
        is_doc_sandboxed,
        status,
        content_type,
        headers,
        body,
        method_str,
        body_hash,
        credentials,
        is_cross_origin,
        include_credentials,
    );
    (fetched.iframe_slot, fetched.iframe_size) = (iframe_slot, iframe_size);
    Some(fetched)
}

#[allow(clippy::too_many_arguments)]
async fn send_fetched_subresource(
    ctx: &FetchCtx,
    method: Method,
    resolved: &str,
    hint: &mut WireSubresourceHint,
    max_body_bytes: usize,
    is_fetch: bool,
    is_cross_origin: bool,
    is_doc_sandboxed: bool,
    effective_origin: Option<&str>,
) -> Result<(u16, Option<String>, Vec<(String, String)>, Vec<u8>, String), bool> {
    let use_dedup =
        !is_fetch && method == Method::GET && hint.headers.is_empty() && hint.body.is_none();
    let timeout_ms = hint.timeout_ms;
    let request = build_subresource_network_request(
        ctx,
        method,
        resolved,
        hint,
        max_body_bytes,
        is_fetch,
        is_cross_origin,
        is_doc_sandboxed,
        effective_origin,
    );
    send_subresource_request(ctx, request, resolved, use_dedup, timeout_ms).await
}

async fn maybe_preflight(
    needed: bool,
    ctx: &FetchCtx,
    effective_origin: Option<&str>,
    resolved: &str,
    method_str: &str,
    hint: &WireSubresourceHint,
    max_body_bytes: usize,
) -> Result<(), bool> {
    if !needed {
        return Ok(());
    }
    run_cors_preflight(
        ctx,
        effective_origin,
        resolved,
        method_str,
        hint,
        max_body_bytes,
    )
    .await
}

fn non_ok_subresource_outcome(
    is_script: bool,
    is_image: bool,
    raw_url: String,
    status: u16,
) -> Option<FetchedSubresource> {
    if is_script {
        Some(failed_script_subresource(raw_url, status))
    } else if is_image {
        Some(failed_image_subresource(raw_url, status))
    } else {
        None
    }
}

#[allow(clippy::too_many_arguments)]
fn finish_fetched_subresource(
    request_id: Option<u64>,
    kind: WireSubresourceKind,
    raw_url: String,
    final_url: Option<String>,
    sandboxed: bool,
    status: u16,
    content_type: Option<String>,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    method_str: String,
    body_hash: Option<String>,
    credentials: WireCredentialsMode,
    is_cross_origin: bool,
    include_credentials: bool,
) -> FetchedSubresource {
    let is_fetch = kind == WireSubresourceKind::Fetch;
    let (resp_headers, cache_headers) = if is_fetch {
        (
            sanitize_fetch_response_headers(&headers, is_cross_origin, include_credentials),
            extract_raw_cache_headers(&headers),
        )
    } else {
        (Vec::new(), Vec::new())
    };
    FetchedSubresource {
        request_id,
        kind,
        raw_url,
        final_url,
        sandboxed,
        status,
        content_type,
        headers: resp_headers,
        cache_headers,
        body,
        method: is_fetch.then_some(method_str),
        body_hash,
        credentials: is_fetch.then_some(credentials),
        timed_out: false,
        iframe_slot: None,
        iframe_size: None,
    }
}

pub(crate) async fn fetch_single_hint(
    client: &NetworkClient,
    base_url: &str,
    committed_origins: &std::collections::HashSet<String>,
    hint: WireSubresourceHint,
    fetch_https: bool,
    profile_id: &str,
    max_body_bytes: usize,
) -> Option<FetchedSubresource> {
    if is_data_url(&hint.raw_url) {
        return failed_non_fetchable_hint(&hint);
    }
    let Some(resolved) = resolve_subresource_url(base_url, &hint.raw_url) else {
        return failed_non_fetchable_hint(&hint);
    };
    if !should_fetch_url(&resolved, fetch_https) {
        return failed_non_fetchable_hint(&hint);
    }
    let page_origin = parse_origin(base_url).as_ref().map(format_origin);
    let mut allowed_origins = committed_origins.clone();
    if let Some(ref po) = page_origin {
        allowed_origins.insert(po.clone());
    }
    let ctx = FetchCtx {
        client: client.clone(),
        profile: active_profile(client, profile_id),
        cookie_origin: page_origin.clone().unwrap_or_else(|| "default".to_owned()),
        page_origin,
        committed_origins: allowed_origins,
    };
    fetch_single_subresource(ctx, hint, resolved, max_body_bytes).await
}

fn failed_non_fetchable_hint(hint: &WireSubresourceHint) -> Option<FetchedSubresource> {
    match hint.kind {
        WireSubresourceKind::Fetch => Some(failed_fetch_subresource(
            hint.request_id,
            hint.raw_url.clone(),
            normalized_fetch_method(hint.method.as_deref()),
            fetch_body_hash(hint.kind, hint.body.as_deref()),
            hint.credentials,
            false,
        )),
        WireSubresourceKind::Script => Some(failed_script_subresource(hint.raw_url.clone(), 0)),
        WireSubresourceKind::Image => Some(failed_image_subresource(hint.raw_url.clone(), 0)),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn fetch_page_subresources_streaming(
    client: &NetworkClient,
    base_url: &str,
    committed_origins: &std::collections::HashSet<String>,
    hints: Vec<WireSubresourceHint>,
    fetch_https: bool,
    profile_id: &str,
    max_body_bytes: usize,
    tx: tokio::sync::mpsc::UnboundedSender<(usize, FetchedSubresource)>,
) -> u64 {
    if hints.is_empty() {
        return 0;
    }
    let page_origin = parse_origin(base_url).as_ref().map(format_origin);
    let mut allowed_origins = committed_origins.clone();
    if let Some(ref po) = page_origin {
        allowed_origins.insert(po.clone());
    }
    let ctx = FetchCtx {
        client: client.clone(),
        profile: active_profile(client, profile_id),
        cookie_origin: page_origin.clone().unwrap_or_else(|| "default".to_owned()),
        page_origin,
        committed_origins: allowed_origins,
    };
    let mut limiter = TabFetchLimiter::default();
    let mut join_set = tokio::task::JoinSet::new();
    let mut failures = 0u64;

    for (idx, hint) in hints.into_iter().enumerate() {
        if is_data_url(&hint.raw_url) {
            if hint.kind == WireSubresourceKind::Fetch
                && let Some(failed) = failed_non_fetchable_hint(&hint)
            {
                failures = failures.saturating_add(1);
                let _ = tx.send((idx, failed));
            }
            continue;
        }
        let Some(resolved) = resolve_subresource_url(base_url, &hint.raw_url) else {
            failures = failures.saturating_add(1);
            if let Some(failed) = failed_non_fetchable_hint(&hint) {
                let _ = tx.send((idx, failed));
            }
            continue;
        };
        if !should_fetch_url(&resolved, fetch_https) {
            if let Some(failed) = failed_non_fetchable_hint(&hint) {
                failures = failures.saturating_add(1);
                let _ = tx.send((idx, failed));
            }
            continue;
        }
        let host_key = parse_origin(&resolved)
            .map(|o| format_origin(&o))
            .unwrap_or_else(|| "default".to_owned());
        let (host_sem, tab_sem) = limiter.permits_for_host(&host_key);
        let ctx_clone = ctx.clone();
        let tx_clone = tx.clone();
        join_set.spawn(async move {
            let Some(_permits) = acquire_fetch_permits(host_sem, tab_sem).await else {
                return false;
            };
            match fetch_single_subresource(ctx_clone, hint, resolved, max_body_bytes).await {
                Some(item) => {
                    let ok = if item.kind == WireSubresourceKind::Fetch {
                        item.status != 0
                    } else {
                        (200..300).contains(&item.status)
                    };
                    let _ = tx_clone.send((idx, item));
                    ok
                }
                None => false,
            }
        });
    }

    while let Some(res) = join_set.join_next().await {
        match res {
            Ok(true) => {}
            Ok(false) | Err(_) => failures = failures.saturating_add(1),
        }
    }
    failures
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use axp_browser_ipc::{
        RendererToHost, WireCredentialsMode, WireSubresourceHint, WireSubresourceKind,
    };
    use axp_browser_net::CookieJar;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn fetch_page_subresources(
        client: &super::NetworkClient,
        base_url: &str,
        hints: Vec<WireSubresourceHint>,
        fetch_https: bool,
        profile_id: &str,
    ) -> (Vec<super::FetchedSubresource>, u64) {
        let mut committed = std::collections::HashSet::new();
        if let Some(o) = super::parse_origin(base_url)
            .as_ref()
            .map(super::format_origin)
        {
            committed.insert(o);
        }
        fetch_page_subresources_with_limit(
            client,
            base_url,
            &committed,
            hints,
            fetch_https,
            profile_id,
            super::MAX_SUBRESOURCE_BYTES,
        )
        .await
    }

    pub(super) async fn fetch_page_subresources_with_limit(
        client: &super::NetworkClient,
        base_url: &str,
        committed_origins: &std::collections::HashSet<String>,
        hints: Vec<WireSubresourceHint>,
        fetch_https: bool,
        profile_id: &str,
        max_body_bytes: usize,
    ) -> (Vec<super::FetchedSubresource>, u64) {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let failures = super::fetch_page_subresources_streaming(
            client,
            base_url,
            committed_origins,
            hints,
            fetch_https,
            profile_id,
            max_body_bytes,
            tx,
        )
        .await;
        let mut indexed = Vec::new();
        while let Ok(pair) = rx.try_recv() {
            indexed.push(pair);
        }
        indexed.sort_by_key(|(idx, _)| *idx);
        (
            indexed.into_iter().map(|(_, item)| item).collect(),
            failures,
        )
    }

    use super::super::wire_codec::check_subresource_ack;
    use super::{
        FetchedSubresource, OriginTuple, build_loopback_network_client,
        build_loopback_network_client_with_jar, build_subresource_headers, execute_host_post,
        fetch_document_html, fnv1a_64_hex, parse_origin, resolve_subresource_url,
        sanitize_fetch_response_headers,
    };

    #[test]
    fn build_subresource_headers_emits_fetch_kind() {
        let item = FetchedSubresource {
            kind: WireSubresourceKind::Fetch,
            raw_url: "/api/items.json".to_owned(),
            final_url: None,
            sandboxed: false,
            status: 200,
            content_type: Some("application/json".to_owned()),
            headers: vec![("X-Custom".to_owned(), "w15".to_owned())],
            body: br#"{"items":[]}"#.to_vec(),
            method: Some("GET".to_owned()),
            body_hash: None,
            credentials: Some(WireCredentialsMode::SameOrigin),
            timed_out: false,
            request_id: None,
            cache_headers: Vec::new(),
            iframe_slot: None,
            iframe_size: None,
        };
        let headers = build_subresource_headers(&item, 42);
        assert!(headers.contains(&("x-axp-kind".to_owned(), "fetch".to_owned())));
        assert!(headers.contains(&("x-axp-url".to_owned(), "/api/items.json".to_owned())));
        assert!(headers.contains(&("x-axp-frame-id".to_owned(), "42".to_owned())));
        assert!(headers.contains(&("x-axp-method".to_owned(), "GET".to_owned())));
        assert!(headers.contains(&("x-axp-credentials".to_owned(), "same-origin".to_owned())));
        assert!(headers.contains(&("content-type".to_owned(), "application/json".to_owned())));
        assert!(headers.contains(&("x-custom".to_owned(), "w15".to_owned())));
        assert!(!headers.iter().any(|(k, _)| k == "x-axp-body-hash"));
    }

    #[test]
    fn build_subresource_headers_emits_post_method_for_fetch_hint() {
        let post_item = FetchedSubresource {
            kind: WireSubresourceKind::Fetch,
            raw_url: "/api/submit".to_owned(),
            final_url: None,
            sandboxed: false,
            status: 201,
            content_type: Some("application/json".to_owned()),
            headers: Vec::new(),
            body: br#"{"ok":true}"#.to_vec(),
            method: Some("POST".to_owned()),
            body_hash: None,
            credentials: Some(WireCredentialsMode::Include),
            timed_out: false,
            request_id: None,
            cache_headers: Vec::new(),
            iframe_slot: None,
            iframe_size: None,
        };
        let post_headers = build_subresource_headers(&post_item, 7);
        assert!(post_headers.contains(&("x-axp-method".to_owned(), "POST".to_owned())));
        assert!(post_headers.contains(&("x-axp-credentials".to_owned(), "include".to_owned())));

        let img_item = FetchedSubresource {
            kind: WireSubresourceKind::Image,
            raw_url: "/logo.png".to_owned(),
            final_url: None,
            sandboxed: false,
            status: 200,
            content_type: None,
            headers: Vec::new(),
            body: Vec::new(),
            method: None,
            body_hash: None,
            credentials: None,
            timed_out: false,
            request_id: None,
            cache_headers: Vec::new(),
            iframe_slot: None,
            iframe_size: None,
        };
        let img_headers = build_subresource_headers(&img_item, 7);
        assert!(!img_headers.iter().any(|(k, _)| k == "x-axp-method"));
        assert!(!img_headers.iter().any(|(k, _)| k == "x-axp-credentials"));
    }

    #[test]
    fn build_subresource_headers_emits_body_hash_only_for_non_empty_body() {
        let expected_hash = fnv1a_64_hex(b"a");
        assert_eq!(expected_hash.as_deref(), Some("af63dc4c8601ec8c"));
        assert_eq!(fnv1a_64_hex(b""), None);

        let post_item = FetchedSubresource {
            kind: WireSubresourceKind::Fetch,
            raw_url: "/api/submit".to_owned(),
            final_url: None,
            sandboxed: false,
            status: 200,
            content_type: Some("application/json".to_owned()),
            headers: Vec::new(),
            body: br#"{"ok":true}"#.to_vec(),
            method: Some("POST".to_owned()),
            body_hash: expected_hash,
            credentials: Some(WireCredentialsMode::SameOrigin),
            timed_out: false,
            request_id: None,
            cache_headers: Vec::new(),
            iframe_slot: None,
            iframe_size: None,
        };
        let post_headers = build_subresource_headers(&post_item, 3);
        assert!(
            post_headers.contains(&("x-axp-body-hash".to_owned(), "af63dc4c8601ec8c".to_owned(),))
        );

        let empty_post_item = FetchedSubresource {
            kind: WireSubresourceKind::Fetch,
            raw_url: "/api/submit".to_owned(),
            final_url: None,
            sandboxed: false,
            status: 200,
            content_type: None,
            headers: Vec::new(),
            body: Vec::new(),
            method: Some("POST".to_owned()),
            body_hash: fnv1a_64_hex(b""),
            credentials: Some(WireCredentialsMode::SameOrigin),
            timed_out: false,
            request_id: None,
            cache_headers: Vec::new(),
            iframe_slot: None,
            iframe_size: None,
        };
        let empty_headers = build_subresource_headers(&empty_post_item, 3);
        assert!(!empty_headers.iter().any(|(k, _)| k == "x-axp-body-hash"));

        let get_item = FetchedSubresource {
            kind: WireSubresourceKind::Fetch,
            raw_url: "/api/items".to_owned(),
            final_url: None,
            sandboxed: false,
            status: 200,
            content_type: None,
            headers: Vec::new(),
            body: Vec::new(),
            method: Some("GET".to_owned()),
            body_hash: None,
            credentials: Some(WireCredentialsMode::SameOrigin),
            timed_out: false,
            request_id: None,
            cache_headers: Vec::new(),
            iframe_slot: None,
            iframe_size: None,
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
        let hints: Vec<WireSubresourceHint> = (0..8)
            .map(|i| WireSubresourceHint::get(WireSubresourceKind::Image, format!("/s{i}")))
            .collect();

        let (fetched, failures) =
            fetch_page_subresources(&client, &base_url, hints, false, "default").await;
        server.abort();

        assert_eq!(failures, 0);
        assert_eq!(fetched.len(), 8);
        for (i, item) in fetched.iter().enumerate() {
            assert_eq!(item.raw_url, format!("/s{i}"));
            assert_eq!(item.body, format!("body-{i}").into_bytes());
        }
        let peak = max_active.load(Ordering::SeqCst);
        assert!(peak >= 2, "expected parallel fetches, observed peak={peak}");
        assert!(
            peak <= 6,
            "expected per-host concurrency cap of 6, observed peak={peak}"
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

        assert_eq!(fetched.len(), 4);
        assert_eq!(fetched[0].raw_url, "/ok");
        assert_eq!(fetched[0].status, 200);
        assert_eq!(fetched[1].raw_url, "/missing");
        assert_eq!(fetched[1].status, 404);
        assert_eq!(fetched[2].raw_url, "/boom");
        assert_eq!(fetched[2].status, 500);
        assert_eq!(fetched[3].raw_url, "javascript:void(0)");
        assert_eq!(fetched[3].status, 0);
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

        let doc = fetch_document_html(&client, &page_url, false, "ephemeral-prof")
            .await
            .expect("fetch document");
        assert_eq!(
            doc.as_ref().map(|d| (d.status, d.html.as_str())),
            Some((200, "ok"))
        );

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
            credentials: WireCredentialsMode::SameOrigin,
            timeout_ms: None,
            request_id: None,
            revalidation_etag: None,
            request_origin: None,
            iframe_slot: None,
            iframe_size: None,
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
                credentials: WireCredentialsMode::SameOrigin,
                timeout_ms: None,
                request_id: None,
                revalidation_etag: None,
                request_origin: None,
                iframe_slot: None,
                iframe_size: None,
            },
            WireSubresourceHint::get(WireSubresourceKind::Image, "/logo.png"),
            WireSubresourceHint::get(WireSubresourceKind::Fetch, "javascript:void(0)"),
        ];

        let (fetched, failures) =
            fetch_page_subresources(&client, &base_url, hints, false, "default").await;

        assert_eq!(failures, 3);
        assert_eq!(fetched.len(), 3);

        assert_eq!(fetched[0].kind, WireSubresourceKind::Fetch);
        assert_eq!(fetched[0].raw_url, "/api/submit");
        assert_eq!(fetched[0].status, 0);
        assert!(fetched[0].content_type.is_none());
        assert!(fetched[0].body.is_empty());
        assert_eq!(fetched[0].method.as_deref(), Some("POST"));
        assert_eq!(fetched[0].body_hash, fnv1a_64_hex(br#"{"a":1}"#));

        assert_eq!(fetched[1].kind, WireSubresourceKind::Image);
        assert_eq!(fetched[1].raw_url, "/logo.png");
        assert_eq!(fetched[1].status, 0);

        assert_eq!(fetched[2].kind, WireSubresourceKind::Fetch);
        assert_eq!(fetched[2].raw_url, "javascript:void(0)");
        assert_eq!(fetched[2].status, 0);
        assert!(fetched[2].content_type.is_none());
        assert!(fetched[2].body.is_empty());
        assert_eq!(fetched[2].method.as_deref(), Some("GET"));
        assert!(fetched[2].body_hash.is_none());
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
                credentials: WireCredentialsMode::SameOrigin,
                timeout_ms: None,
                request_id: None,
                revalidation_etag: None,
                request_origin: None,
                iframe_slot: None,
                iframe_size: None,
            },
            WireSubresourceHint::get(WireSubresourceKind::Fetch, "https://example.com/get"),
            WireSubresourceHint::get(WireSubresourceKind::Image, "https://example.com/img.png"),
        ];

        let (fetched, failures) =
            fetch_page_subresources(&client, base_url, hints, false, "default").await;

        assert_eq!(failures, 3);
        assert_eq!(fetched.len(), 3);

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
        let (credits, ok_writes, ok_child_writes) = check_subresource_ack(
            RendererToHost::SubresourceAck {
                stream_id: 7,
                credits: 3,
                local_storage_writes: writes.clone(),
                child_storage_writes: Vec::new(),
                outbound_cross_process_messages: Vec::new(),
            },
            7,
        )
        .expect("matching stream_id ack");
        assert_eq!(credits, 3);
        assert_eq!(ok_writes, writes);
        assert!(ok_child_writes.is_empty());

        let mismatch = check_subresource_ack(
            RendererToHost::SubresourceAck {
                stream_id: 8,
                credits: 1,
                local_storage_writes: Vec::new(),
                child_storage_writes: Vec::new(),
                outbound_cross_process_messages: Vec::new(),
            },
            7,
        );
        assert!(mismatch.is_err());

        let legacy = check_subresource_ack(
            RendererToHost::ActionOutcome {
                applied: true,
                mutation_seq: 1,
                detail: None,
                dialogs: Vec::new(),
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
                credentials: WireCredentialsMode::Include,
                timeout_ms: None,
                request_id: None,
                revalidation_etag: None,
                request_origin: None,
                iframe_slot: None,
                iframe_size: None,
            },
            WireSubresourceHint {
                kind: WireSubresourceKind::Fetch,
                raw_url: format!("http://{ok_addr}/with-acac"),
                method: Some("GET".to_owned()),
                headers: Vec::new(),
                body: None,
                credentials: WireCredentialsMode::Include,
                timeout_ms: None,
                request_id: None,
                revalidation_etag: None,
                request_origin: None,
                iframe_slot: None,
                iframe_size: None,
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
            credentials: WireCredentialsMode::SameOrigin,
            timeout_ms: Some(25),
            request_id: None,
            revalidation_etag: None,
            request_origin: None,
            iframe_slot: None,
            iframe_size: None,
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

    #[tokio::test]
    async fn fetch_page_subresources_same_origin_omit_sends_no_cookie_header() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback listener");
        let addr = listener.local_addr().expect("listener addr");
        let server = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let raw = read_full_http_request(&mut stream).await;
                    let req = String::from_utf8_lossy(&raw);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let resp = if path == "/set" {
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nSet-Cookie: sid=secret; Path=/\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_owned()
                    } else {
                        let cookie = req
                            .lines()
                            .skip(1)
                            .find_map(|line| {
                                line.split_once(':').and_then(|(k, v)| {
                                    k.trim()
                                        .eq_ignore_ascii_case("cookie")
                                        .then(|| v.trim().to_owned())
                                })
                            })
                            .unwrap_or_else(|| "none".to_owned());
                        let body = format!("ck:{cookie}");
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                    };
                    let _ = stream.write_all(resp.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });

        let jar = Arc::new(Mutex::new(CookieJar::new()));
        let client =
            build_loopback_network_client_with_jar(Arc::clone(&jar)).expect("loopback client");
        let origin = format!("http://{addr}");
        let doc = fetch_document_html(&client, &format!("{origin}/set"), false, "default")
            .await
            .expect("fetch set-cookie page");
        assert_eq!(
            doc.as_ref().map(|d| (d.status, d.html.as_str())),
            Some((200, "ok"))
        );

        let hints = vec![
            WireSubresourceHint {
                kind: WireSubresourceKind::Fetch,
                raw_url: "/echo".to_owned(),
                method: Some("GET".to_owned()),
                headers: Vec::new(),
                body: None,
                credentials: WireCredentialsMode::Omit,
                timeout_ms: None,
                request_id: None,
                revalidation_etag: None,
                request_origin: None,
                iframe_slot: None,
                iframe_size: None,
            },
            WireSubresourceHint {
                kind: WireSubresourceKind::Fetch,
                raw_url: "/echo".to_owned(),
                method: Some("GET".to_owned()),
                headers: Vec::new(),
                body: None,
                credentials: WireCredentialsMode::SameOrigin,
                timeout_ms: None,
                request_id: None,
                revalidation_etag: None,
                request_origin: None,
                iframe_slot: None,
                iframe_size: None,
            },
        ];
        let (fetched, failures) = fetch_page_subresources(
            &client,
            &format!("{origin}/index.html"),
            hints,
            false,
            "default",
        )
        .await;
        server.abort();

        assert_eq!(failures, 0);
        assert_eq!(fetched.len(), 2);
        assert_eq!(fetched[0].status, 200);
        assert_eq!(fetched[0].body, b"ck:none");
        let omit_hdrs = build_subresource_headers(&fetched[0], 1);
        assert!(omit_hdrs.contains(&("x-axp-credentials".to_owned(), "omit".to_owned())));

        assert_eq!(fetched[1].status, 200);
        assert!(String::from_utf8_lossy(&fetched[1].body).contains("sid=secret"));
        let same_hdrs = build_subresource_headers(&fetched[1], 1);
        assert!(same_hdrs.contains(&("x-axp-credentials".to_owned(), "same-origin".to_owned())));
    }

    #[tokio::test]
    async fn fetch_page_subresources_rejects_cross_origin_wildcard_acao_with_include() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind wildcard listener");
        let addr = listener.local_addr().expect("wildcard addr");
        let server = tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let _ = read_full_http_request(&mut stream).await;
                let resp = "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Credentials: true\r\nContent-Length: 6\r\nConnection: close\r\n\r\nsecret";
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });

        let client = build_loopback_network_client().expect("loopback client");
        let hints = vec![WireSubresourceHint {
            kind: WireSubresourceKind::Fetch,
            raw_url: format!("http://{addr}/cred-star"),
            method: Some("GET".to_owned()),
            headers: Vec::new(),
            body: None,
            credentials: WireCredentialsMode::Include,
            timeout_ms: None,
            request_id: None,
            revalidation_etag: None,
            request_origin: None,
            iframe_slot: None,
            iframe_size: None,
        }];
        let (fetched, failures) = fetch_page_subresources(
            &client,
            "http://127.0.0.1:1/index.html",
            hints,
            false,
            "default",
        )
        .await;
        server.abort();

        assert_eq!(failures, 1);
        assert_eq!(fetched.len(), 1);
        assert_eq!(fetched[0].status, 0);
        assert!(fetched[0].body.is_empty());
    }

    #[tokio::test]
    async fn fetch_page_subresources_rejects_cross_origin_acao_mismatch_and_missing() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mismatch listener");
        let addr = listener.local_addr().expect("mismatch addr");
        let server = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let raw = read_full_http_request(&mut stream).await;
                    let req = String::from_utf8_lossy(&raw);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let resp = if path == "/mismatch" {
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nAccess-Control-Allow-Origin: http://other.example\r\nContent-Length: 4\r\nConnection: close\r\n\r\nnope"
                    } else {
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 4\r\nConnection: close\r\n\r\nnope"
                    };
                    let _ = stream.write_all(resp.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });

        let client = build_loopback_network_client().expect("loopback client");
        let hints = vec![
            WireSubresourceHint::get(
                WireSubresourceKind::Fetch,
                format!("http://{addr}/mismatch"),
            ),
            WireSubresourceHint::get(WireSubresourceKind::Fetch, format!("http://{addr}/missing")),
        ];
        let (fetched, failures) = fetch_page_subresources(
            &client,
            "http://127.0.0.1:1/index.html",
            hints,
            false,
            "default",
        )
        .await;
        server.abort();

        assert_eq!(failures, 2);
        assert_eq!(fetched.len(), 2);
        assert_eq!(fetched[0].status, 0);
        assert!(fetched[0].body.is_empty());
        assert_eq!(fetched[1].status, 0);
        assert!(fetched[1].body.is_empty());
    }

    fn preflight_test_response(method: &str, path: &str, req: &str) -> &'static str {
        let has_hdr = |key: &str, val: Option<&str>| {
            req.lines().any(|l| {
                l.split_once(':').is_some_and(|(k, v)| {
                    k.trim().eq_ignore_ascii_case(key)
                        && val.is_none_or(|want| v.trim().eq_ignore_ascii_case(want))
                })
            })
        };
        match (method, path) {
            ("OPTIONS", "/allow")
                if has_hdr("access-control-request-method", Some("DELETE"))
                    && has_hdr("access-control-request-headers", Some("x-custom-action"))
                    && !has_hdr("cookie", None) =>
            {
                "HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: DELETE\r\nAccess-Control-Allow-Headers: x-custom-action\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            }
            ("OPTIONS", "/allow") => {
                "HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            }
            ("DELETE", "/allow") => {
                "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: 7\r\nConnection: close\r\n\r\ndeleted"
            }
            ("OPTIONS", "/deny") => {
                "HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            }
            _ => {
                "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            }
        }
    }

    #[tokio::test]
    async fn fetch_page_subresources_runs_options_preflight_for_cross_origin_delete_with_custom_header()
     {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind preflight listener");
        let addr = listener.local_addr().expect("preflight addr");
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_c = Arc::clone(&seen);
        let server = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let seen_req = Arc::clone(&seen_c);
                tokio::spawn(async move {
                    let raw = read_full_http_request(&mut stream).await;
                    let req = String::from_utf8_lossy(&raw);
                    let req_line = req.lines().next().unwrap_or("");
                    let mut parts = req_line.split_whitespace();
                    let method = parts.next().unwrap_or("");
                    let path = parts.next().unwrap_or("/");
                    seen_req
                        .lock()
                        .expect("lock seen")
                        .push(format!("{method} {path}"));
                    let resp = preflight_test_response(method, path, &req);
                    let _ = stream.write_all(resp.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });

        let client = build_loopback_network_client().expect("loopback client");
        let hints = vec![
            WireSubresourceHint {
                kind: WireSubresourceKind::Fetch,
                raw_url: format!("http://{addr}/allow"),
                method: Some("DELETE".to_owned()),
                headers: vec![("X-Custom-Action".to_owned(), "1".to_owned())],
                body: None,
                credentials: WireCredentialsMode::SameOrigin,
                timeout_ms: None,
                request_id: None,
                revalidation_etag: None,
                request_origin: None,
                iframe_slot: None,
                iframe_size: None,
            },
            WireSubresourceHint {
                kind: WireSubresourceKind::Fetch,
                raw_url: format!("http://{addr}/deny"),
                method: Some("DELETE".to_owned()),
                headers: vec![("X-Custom-Action".to_owned(), "1".to_owned())],
                body: None,
                credentials: WireCredentialsMode::SameOrigin,
                timeout_ms: None,
                request_id: None,
                revalidation_etag: None,
                request_origin: None,
                iframe_slot: None,
                iframe_size: None,
            },
        ];
        let (fetched, failures) = fetch_page_subresources(
            &client,
            "http://127.0.0.1:1/index.html",
            hints,
            false,
            "default",
        )
        .await;
        server.abort();

        assert_eq!(failures, 1);
        assert_eq!(fetched.len(), 2);
        assert_eq!(fetched[0].status, 200);
        assert_eq!(fetched[0].method.as_deref(), Some("DELETE"));
        assert_eq!(fetched[0].body, b"deleted");

        assert_eq!(fetched[1].status, 0);
        assert!(fetched[1].body.is_empty());

        let log = seen.lock().expect("lock seen").clone();
        let opt_allow = log.iter().position(|e| e == "OPTIONS /allow");
        let del_allow = log.iter().position(|e| e == "DELETE /allow");
        assert!(opt_allow.is_some() && del_allow.is_some() && opt_allow < del_allow);
        assert!(log.iter().any(|e| e == "OPTIONS /deny"));
        assert!(!log.iter().any(|e| e == "DELETE /deny"));
    }

    #[tokio::test]
    async fn fetch_document_html_passes_through_challenge_statuses_and_rejects_others() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind challenge listener");
        let addr = listener.local_addr().expect("challenge addr");
        let server = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let raw = read_full_http_request(&mut stream).await;
                    let req = String::from_utf8_lossy(&raw);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let (status, headers, body) = match path {
                        "/403-html" => (
                            "403 Forbidden",
                            "Content-Type: text/html; charset=utf-8\r\n",
                            "<!DOCTYPE html><html><title>Just a moment...</title></html>",
                        ),
                        "/429-html" => (
                            "429 Too Many Requests",
                            "Content-Type: application/xhtml+xml\r\n",
                            "<html><body><div class=\"cf-turnstile\"></div></body></html>",
                        ),
                        "/503-html" => (
                            "503 Service Unavailable",
                            "Content-Type: text/html\r\n",
                            "<html><body>Checking via challenges.cloudflare.com</body></html>",
                        ),
                        "/403-cf-mitigated" => (
                            "403 Forbidden",
                            "Cf-Mitigated: challenge\r\n",
                            "Just a moment while we check your browser",
                        ),
                        "/404-html" => (
                            "404 Not Found",
                            "Content-Type: text/html\r\n",
                            "<!DOCTYPE html><html><body>Not found</body></html>",
                        ),
                        "/403-plain" => (
                            "403 Forbidden",
                            "Content-Type: text/plain\r\n",
                            "<html><body>forbidden</body></html>",
                        ),
                        "/403-empty" => ("403 Forbidden", "Content-Type: text/html\r\n", ""),
                        "/403-forbidden-only" => {
                            ("403 Forbidden", "Content-Type: text/html\r\n", "forbidden")
                        }
                        _ => ("404 Not Found", "Content-Type: text/plain\r\n", "missing"),
                    };
                    let resp = format!(
                        "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });

        let client = build_loopback_network_client().expect("loopback client");
        for (path, expected_status, expected_substr) in [
            ("/403-html", 403, "Just a moment..."),
            ("/429-html", 429, "cf-turnstile"),
            ("/503-html", 503, "challenges.cloudflare.com"),
            ("/403-cf-mitigated", 403, "Just a moment"),
        ] {
            let url = format!("http://{addr}{path}");
            let doc = fetch_document_html(&client, &url, false, "default")
                .await
                .unwrap_or_else(|e| panic!("expected pass-through for {path}, got error: {e}"))
                .expect("expected Some(doc)");
            assert_eq!(doc.status, expected_status, "wrong status for {path}");
            assert!(
                doc.html.contains(expected_substr),
                "response for {path} missing `{expected_substr}`: {}",
                doc.html
            );
        }

        for path in [
            "/404-html",
            "/403-plain",
            "/403-empty",
            "/403-forbidden-only",
        ] {
            let url = format!("http://{addr}{path}");
            let err = fetch_document_html(&client, &url, false, "default").await;
            assert!(err.is_err(), "expected Err for {path}, got: {err:?}");
        }

        server.abort();
    }

    #[tokio::test]
    async fn fetch_document_html_returns_redirected_final_url() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind redirect listener");
        let addr = listener.local_addr().expect("redirect addr");
        let server = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let raw = read_full_http_request(&mut stream).await;
                    let req = String::from_utf8_lossy(&raw);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let resp = match path {
                        "/start" => format!(
                            "HTTP/1.1 302 Found\r\nLocation: http://{addr}/brands/target\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        ),
                        "/brands/target" => {
                            let body = "<!DOCTYPE html><html><body>Redirected</body></html>";
                            format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            )
                        }
                        _ => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_owned(),
                    };
                    let _ = stream.write_all(resp.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });

        let client = build_loopback_network_client().expect("loopback client");
        let start_url = format!("http://{addr}/start");
        let expected_final = format!("http://{addr}/brands/target");
        let doc = fetch_document_html(&client, &start_url, false, "default")
            .await
            .expect("redirect fetch succeeds")
            .expect("expected Some(doc)");
        assert_eq!(doc.status, 200);
        assert_eq!(doc.final_url, expected_final);
        assert!(doc.html.contains("Redirected"));

        server.abort();
    }

    #[tokio::test]
    async fn forged_null_origin_fetch_rejected_without_committed_sandbox() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = Arc::clone(&hits);
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind forged listener");
        let addr = listener.local_addr().expect("forged addr");
        let server = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                hits_srv.fetch_add(1, Ordering::Relaxed);
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf).await;
                let resp = "HTTP/1.1 200 OK\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";
                let _ = stream.write_all(resp.as_bytes()).await;
            }
        });

        let client = build_loopback_network_client().expect("loopback client");
        let base_url = format!("http://{addr}/page.html");
        let committed = std::collections::HashSet::new();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let hint = WireSubresourceHint {
            kind: WireSubresourceKind::Fetch,
            raw_url: format!("http://{addr}/secret"),
            method: Some("GET".to_owned()),
            headers: Vec::new(),
            body: None,
            credentials: WireCredentialsMode::SameOrigin,
            request_id: Some(77),
            timeout_ms: None,
            revalidation_etag: None,
            request_origin: Some("null".to_owned()),
            iframe_slot: None,
            iframe_size: None,
        };

        let _failures = super::fetch_page_subresources_streaming(
            &client,
            &base_url,
            &committed,
            vec![hint],
            false,
            "default",
            1024 * 1024,
            tx,
        )
        .await;

        let (_, fetched) = rx.recv().await.expect("expected fetched outcome");
        assert_eq!(fetched.status, 0, "forged null-origin fetch must fail");
        assert_eq!(
            hits.load(Ordering::Relaxed),
            0,
            "server must not receive forged null-origin fetch"
        );
        server.abort();
    }
}

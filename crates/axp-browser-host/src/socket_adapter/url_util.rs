//! Pure URL and origin parsing, formatting, and relative subresource resolution helpers.

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OriginTuple {
    pub(crate) scheme: String,
    pub(crate) host: String,
    pub(crate) port: u16,
}

pub(crate) fn should_fetch_url(url: &str, fetch_https: bool) -> bool {
    url.get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("http://"))
        || (fetch_https
            && url
                .get(..8)
                .is_some_and(|p| p.eq_ignore_ascii_case("https://")))
}

pub(crate) fn is_data_url(raw_url: &str) -> bool {
    raw_url
        .trim()
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
}

pub(crate) fn is_data_html_url(url: &str) -> bool {
    url.get(..15)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:text/html,"))
}

pub(crate) fn is_internal_browsr_url(url: &str) -> bool {
    url.get(..9)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("browsr://"))
}

pub(crate) fn decode_inline_html_url(
    url: &str,
    max_bytes: usize,
) -> Result<Option<(String, String)>, String> {
    if url.eq_ignore_ascii_case("about:blank") {
        return Ok(Some((
            "<!doctype html><html><body></body></html>".to_owned(),
            "about:blank".to_owned(),
        )));
    }
    if is_internal_browsr_url(url) {
        return Ok(Some((
            "<!doctype html><html><body></body></html>".to_owned(),
            url.to_owned(),
        )));
    }
    if !is_data_html_url(url) {
        return Ok(None);
    }
    let bytes = &url.as_bytes()[15..];
    let mut out = Vec::with_capacity(bytes.len().min(max_bytes));
    let mut i = 0;
    while i < bytes.len() {
        let b = if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            i += 3;
            (hi << 4) | lo
        } else {
            let cur = bytes[i];
            i += 1;
            cur
        };
        if out.len() >= max_bytes {
            return Err("data:text/html document exceeds max IPC HTML size".to_owned());
        }
        out.push(b);
    }
    String::from_utf8(out)
        .map(|html| Some((html, url.to_owned())))
        .map_err(|e| format!("invalid UTF-8 in data:text/html URL: {e}"))
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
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
        let tail = &after_open[close + 1..];
        let port = if tail.is_empty() {
            default_port
        } else {
            tail.strip_prefix(':')?.parse::<u16>().ok()?
        };
        (&after_open[..close], port)
    } else if let Some((h, p)) = host_port.rsplit_once(':') {
        (h, p.parse::<u16>().ok()?)
    } else {
        (host_port, default_port)
    };
    if host_raw.is_empty() {
        return None;
    }
    Some(OriginTuple {
        scheme,
        host: host_raw.to_ascii_lowercase(),
        port,
    })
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

const MAX_CHALLENGE_SNIFF_BYTES: usize = 4096;

fn contains_ascii_ignore_case(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle))
}

fn body_looks_like_challenge_or_html(body: &[u8]) -> bool {
    const MARKERS: &[&[u8]] = &[
        b"<html",
        b"<!doctype html",
        b"cf-turnstile",
        b"just a moment",
        b"challenges.cloudflare.com",
        b"g-recaptcha",
        b"hcaptcha",
        b"px-captcha",
        b"datadome",
    ];
    let prefix = &body[..body.len().min(MAX_CHALLENGE_SNIFF_BYTES)];
    MARKERS
        .iter()
        .any(|marker| contains_ascii_ignore_case(prefix, marker))
}

pub(crate) fn is_passthrough_challenge_response(
    status: u16,
    headers: &[(String, String)],
    body: &[u8],
) -> bool {
    if !matches!(status, 403 | 429 | 503) || body.is_empty() {
        return false;
    }
    let has_html_ct = response_content_type(headers).is_some_and(|ct| {
        let bytes = ct.as_bytes();
        contains_ascii_ignore_case(bytes, b"text/html")
            || contains_ascii_ignore_case(bytes, b"application/xhtml+xml")
    });
    let has_cf_mitigated = headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("cf-mitigated"));
    (has_html_ct || has_cf_mitigated) && body_looks_like_challenge_or_html(body)
}

pub(crate) fn response_content_type(headers: &[(String, String)]) -> Option<&str> {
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
    let (_, rest) = base_url.split_once("://")?;
    let after_auth = &rest[rest.find(['/', '?', '#']).unwrap_or(rest.len())..];
    let base_path = &after_auth[..after_auth.find(['?', '#']).unwrap_or(after_auth.len())];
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
    let Some((before, _)) = raw.split_once(':') else {
        return false;
    };
    let bytes = before.as_bytes();
    !bytes.is_empty()
        && !before.contains(['/', '?', '#'])
        && bytes[0].is_ascii_alphabetic()
        && bytes
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
}

fn normalize_url_path(path: &str) -> String {
    let trailing = path.ends_with('/') && path.len() > 1;
    let mut segs = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                segs.pop();
            }
            other => segs.push(other),
        }
    }
    if segs.is_empty() {
        return "/".to_owned();
    }
    format!("/{}{}", segs.join("/"), if trailing { "/" } else { "" })
}

pub(crate) fn extract_raw_cache_headers(headers: &[(String, String)]) -> Vec<(String, String)> {
    headers
        .iter()
        .filter_map(|(k, v)| {
            let lower = k.to_ascii_lowercase();
            matches!(
                lower.as_str(),
                "etag" | "cache-control" | "expires" | "age" | "vary"
            )
            .then(|| (lower, v.clone()))
        })
        .collect()
}

pub(crate) fn prepare_subresource_request_headers(
    mut req_headers: Vec<(String, String)>,
    revalidation_etag: Option<String>,
    is_fetch: bool,
    is_cross_origin: bool,
    effective_origin: Option<&str>,
) -> Vec<(String, String)> {
    if let Some(etag) = revalidation_etag
        && !req_headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("if-none-match"))
    {
        req_headers.push(("If-None-Match".to_owned(), etag));
    }
    if is_fetch
        && is_cross_origin
        && let Some(origin) = effective_origin
        && !req_headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("origin"))
    {
        req_headers.push(("origin".to_owned(), origin.to_owned()));
    }
    req_headers
}

pub(crate) const MAX_FETCH_RESPONSE_HEADERS: usize = 64;
/// Maximum concurrent HTTP/1.1 subresource requests per origin/host per tab.
pub(crate) const MAX_CONCURRENT_PER_HOST: usize = 6;
/// Maximum concurrent subresource requests per tab across all hosts.
pub(crate) const MAX_CONCURRENT_PER_TAB: usize = 64;

/// Shared per-tab and per-host concurrency limiter.
///
/// Always acquire the host permit BEFORE the tab permit so slow requests to one
/// host never exhaust tab permits for other hosts.
#[derive(Clone)]
pub(crate) struct TabFetchLimiter {
    tab_sem: std::sync::Arc<tokio::sync::Semaphore>,
    host_sems: std::collections::HashMap<String, std::sync::Arc<tokio::sync::Semaphore>>,
}

impl Default for TabFetchLimiter {
    fn default() -> Self {
        Self {
            tab_sem: std::sync::Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_PER_TAB)),
            host_sems: std::collections::HashMap::new(),
        }
    }
}

impl TabFetchLimiter {
    /// Return `(host_sem, tab_sem)` for `host_key`. Acquire `host_sem` first.
    pub(crate) fn permits_for_host(
        &mut self,
        host_key: &str,
    ) -> (
        std::sync::Arc<tokio::sync::Semaphore>,
        std::sync::Arc<tokio::sync::Semaphore>,
    ) {
        let host_sem = std::sync::Arc::clone(
            self.host_sems
                .entry(host_key.to_owned())
                .or_insert_with(|| {
                    std::sync::Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_PER_HOST))
                }),
        );
        (host_sem, std::sync::Arc::clone(&self.tab_sem))
    }
}

/// Acquire the per-host permit first, then the per-tab permit, preventing one slow host
/// from starving other hosts in the same tab.
pub(crate) async fn acquire_fetch_permits(
    host_sem: std::sync::Arc<tokio::sync::Semaphore>,
    tab_sem: std::sync::Arc<tokio::sync::Semaphore>,
) -> Option<(
    tokio::sync::OwnedSemaphorePermit,
    tokio::sync::OwnedSemaphorePermit,
)> {
    let host_permit = host_sem.acquire_owned().await.ok()?;
    let tab_permit = tab_sem.acquire_owned().await.ok()?;
    Some((host_permit, tab_permit))
}

pub(crate) struct FetchedSubresource {
    pub(crate) request_id: Option<u64>,
    pub(crate) kind: axp_browser_ipc::WireSubresourceKind,
    pub(crate) raw_url: String,
    pub(crate) final_url: Option<String>,
    pub(crate) sandboxed: bool,
    pub(crate) status: u16,
    pub(crate) content_type: Option<String>,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) cache_headers: Vec<(String, String)>,
    pub(crate) body: Vec<u8>,
    pub(crate) method: Option<String>,
    pub(crate) body_hash: Option<String>,
    pub(crate) credentials: Option<axp_browser_ipc::WireCredentialsMode>,
    pub(crate) timed_out: bool,
    pub(crate) iframe_slot: Option<u32>,
    pub(crate) iframe_size: Option<(u32, u32)>,
}

pub(crate) fn failed_fetch_subresource(
    request_id: Option<u64>,
    raw_url: String,
    method: String,
    body_hash: Option<String>,
    credentials: axp_browser_ipc::WireCredentialsMode,
    timed_out: bool,
) -> FetchedSubresource {
    FetchedSubresource {
        request_id,
        kind: axp_browser_ipc::WireSubresourceKind::Fetch,
        raw_url,
        final_url: None,
        sandboxed: false,
        status: 0,
        content_type: None,
        headers: Vec::new(),
        cache_headers: Vec::new(),
        body: Vec::new(),
        method: Some(method),
        body_hash,
        credentials: Some(credentials),
        timed_out,
        iframe_slot: None,
        iframe_size: None,
    }
}

pub(crate) fn failed_script_subresource(raw_url: String, status: u16) -> FetchedSubresource {
    failed_typed_subresource(
        axp_browser_ipc::WireSubresourceKind::Script,
        raw_url,
        status,
    )
}

pub(crate) fn failed_image_subresource(raw_url: String, status: u16) -> FetchedSubresource {
    failed_typed_subresource(axp_browser_ipc::WireSubresourceKind::Image, raw_url, status)
}

fn failed_typed_subresource(
    kind: axp_browser_ipc::WireSubresourceKind,
    raw_url: String,
    status: u16,
) -> FetchedSubresource {
    FetchedSubresource {
        request_id: None,
        kind,
        raw_url,
        final_url: None,
        sandboxed: false,
        status,
        content_type: None,
        headers: Vec::new(),
        cache_headers: Vec::new(),
        body: Vec::new(),
        method: None,
        body_hash: None,
        credentials: None,
        timed_out: false,
        iframe_slot: None,
        iframe_size: None,
    }
}

pub(crate) fn fail_subresource_outcome(
    kind: axp_browser_ipc::WireSubresourceKind,
    request_id: Option<u64>,
    raw_url: &str,
    method_str: &str,
    body_hash: Option<&String>,
    credentials: axp_browser_ipc::WireCredentialsMode,
    timed_out: bool,
) -> Option<FetchedSubresource> {
    match kind {
        axp_browser_ipc::WireSubresourceKind::Fetch => Some(failed_fetch_subresource(
            request_id,
            raw_url.to_owned(),
            method_str.to_owned(),
            body_hash.cloned(),
            credentials,
            timed_out,
        )),
        axp_browser_ipc::WireSubresourceKind::Script => {
            Some(failed_script_subresource(raw_url.to_owned(), 0))
        }
        axp_browser_ipc::WireSubresourceKind::Image => {
            Some(failed_image_subresource(raw_url.to_owned(), 0))
        }
        _ => None,
    }
}

pub(crate) fn host_key_for_url(base_url: &str, raw_url: &str) -> String {
    resolve_subresource_url(base_url, raw_url)
        .and_then(|u| parse_origin(&u))
        .map(|o| format_origin(&o))
        .unwrap_or_else(|| "default".to_owned())
}

pub(crate) fn is_forbidden_fetch_header(lower_name: &str) -> bool {
    matches!(lower_name, "set-cookie" | "set-cookie2")
}

pub(crate) fn build_subresource_headers(
    item: &FetchedSubresource,
    frame_id: u64,
) -> Vec<(String, String)> {
    use axp_browser_ipc::{WireCredentialsMode, WireSubresourceKind};
    let kind_str = match item.kind {
        WireSubresourceKind::Image => "image",
        WireSubresourceKind::Stylesheet => "stylesheet",
        WireSubresourceKind::Script => "script",
        WireSubresourceKind::Fetch => "fetch",
        WireSubresourceKind::Document => "document",
        WireSubresourceKind::Font => "font",
    };
    let mut headers = vec![
        ("x-axp-url".to_owned(), item.raw_url.clone()),
        ("x-axp-kind".to_owned(), kind_str.to_owned()),
        ("x-axp-frame-id".to_owned(), frame_id.to_string()),
    ];
    if let Some(ref fu) = item.final_url
        && !fu.is_empty()
    {
        headers.push(("x-axp-final-url".to_owned(), fu.clone()));
    }
    if let Some(req_id) = item.request_id {
        headers.push(("x-axp-request-id".to_owned(), req_id.to_string()));
    }
    if item.kind == WireSubresourceKind::Fetch {
        headers.push((
            "x-axp-method".to_owned(),
            item.method.clone().unwrap_or_else(|| "GET".to_owned()),
        ));
        let mode = item.credentials.unwrap_or(WireCredentialsMode::SameOrigin);
        headers.push((
            "x-axp-credentials".to_owned(),
            mode.as_header_str().to_owned(),
        ));
    } else if let Some(method) = &item.method {
        headers.push(("x-axp-method".to_owned(), method.clone()));
    }
    if let Some(hash) = &item.body_hash {
        headers.push(("x-axp-body-hash".to_owned(), hash.clone()));
    }
    if item.timed_out {
        headers.push(("x-axp-timeout".to_owned(), "1".to_owned()));
    }
    for (k, v) in &item.cache_headers {
        headers.push((format!("x-axp-cache-{k}"), v.clone()));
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

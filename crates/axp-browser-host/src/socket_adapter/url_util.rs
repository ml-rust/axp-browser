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

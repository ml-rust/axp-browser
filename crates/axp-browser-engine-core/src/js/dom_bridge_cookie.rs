//! `document.cookie` parsing, matching, host-sync, and getter/setter helpers.

use ecmar::{EcmaResult, JsValue, Vm};

use crate::js::ecmar_rt::{arg_str, js_str, js_undef, throw_dom_exception};
use crate::js::iframe::read_doc_id;

use super::dom_bridge::{check_string_limit, with_bridge};
use super::dom_bridge_doc::doc_is_opaque;

const MAX_COOKIES_PER_HOST: usize = 180;
const MAX_COOKIE_BYTES: usize = 4_096;
pub(crate) const COOKIE_SYNC_KEY: &str = "\0axp_cookie_sync";
pub(crate) const COOKIE_IN_PREFIX: &str = "\0axp_cookie_in:";
const PUBLIC_SUFFIXES: &str = concat!(
    "com org net io gov edu mil int dev app ai co uk au jp nz br cn de fr nl my sg xyz info me ",
    "co.uk org.uk ac.uk gov.uk net.uk com.au net.au org.au edu.au gov.au ",
    "co.jp or.jp ne.jp ac.jp go.jp co.nz net.nz org.nz com.br net.br org.br ",
    "com.cn net.cn org.cn com.my net.my org.my gov.my edu.my ",
    "com.sg net.sg org.sg gov.sg edu.sg co.in co.za co.kr com.hk com.tw ",
    "github.io pages.dev vercel.app amazonaws.com",
);

/// Non-`HttpOnly` cookie entry synced with the host `CookieJar`, keyed by `(scheme, host)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DocCookie {
    pub(crate) name: String,
    pub(crate) value: String,
    pub(crate) domain: Option<String>,
    pub(crate) path: String,
    pub(crate) secure: bool,
    pub(crate) expires_at_unix: Option<i64>,
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

fn cookie_url_parts(raw_url: &str) -> Option<(String, String, String, bool)> {
    let parsed = url::Url::parse(raw_url).ok()?;
    let scheme = parsed.scheme().to_ascii_lowercase();
    if !matches!(scheme.as_str(), "http" | "https") {
        return None;
    }
    let host = parsed
        .host_str()?
        .trim()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    let is_https = scheme == "https";
    Some((scheme, host, parsed.path().to_owned(), is_https))
}

fn normalize_domain(domain: &str) -> String {
    domain.trim().trim_matches('.').to_ascii_lowercase()
}

fn is_public_suffix(domain: &str) -> bool {
    let norm = normalize_domain(domain);
    !norm.is_empty() && PUBLIC_SUFFIXES.split(' ').any(|s| s == norm)
}

fn domain_matches_host(origin_host: &str, raw_domain: &str) -> bool {
    let domain = normalize_domain(raw_domain);
    if domain.is_empty() || is_public_suffix(&domain) {
        return false;
    }
    let is_ip = origin_host.parse::<std::net::IpAddr>().is_ok();
    origin_host == domain || (!is_ip && origin_host.ends_with(&format!(".{domain}")))
}

fn path_matches(cookie_path: &str, request_path: &str) -> bool {
    !cookie_path.is_empty()
        && (request_path == cookie_path
            || (request_path.starts_with(cookie_path)
                && (cookie_path.ends_with('/')
                    || request_path.as_bytes().get(cookie_path.len()) == Some(&b'/'))))
}

fn default_cookie_path(request_path: &str) -> String {
    if !request_path.starts_with('/') {
        return "/".to_owned();
    }
    match request_path.rfind('/') {
        Some(0) | None => "/".to_owned(),
        Some(idx) => request_path[..idx].to_owned(),
    }
}

fn parse_imf_year_expired(val: &str) -> Option<i64> {
    let (_, rest) = val.trim().split_once(',')?;
    let mut parts = rest.split_whitespace();
    let day: u32 = parts.next()?.parse().ok()?;
    let m_str = parts.next()?;
    let year: i64 = parts.next()?.parse().ok()?;
    let hms = parts.next()?;
    let tz = parts.next()?;
    if !tz.eq_ignore_ascii_case("GMT") || !(1..=9999).contains(&year) || day == 0 {
        return None;
    }
    const MONTHS: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let month = MONTHS
        .iter()
        .position(|m| m.eq_ignore_ascii_case(m_str))
        .map(|i| i64::try_from(i + 1).unwrap_or(1))?;
    let mut hp = hms.split(':');
    let h: i64 = hp.next()?.parse().ok()?;
    let m: i64 = hp.next()?.parse().ok()?;
    let s: i64 = hp.next()?.parse().ok()?;
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    days.checked_mul(86_400)?
        .checked_add(h * 3_600 + m * 60 + s)
}

fn parse_doc_cookie(
    raw: &str,
    host: &str,
    req_path: &str,
    is_https: bool,
    from_script: bool,
) -> Option<(DocCookie, bool)> {
    if raw.bytes().any(|b| b <= 0x1f || b == 0x7f) {
        return None;
    }
    let mut parts = raw.split(';');
    let pair = parts.next()?.trim();
    let (name, value) = match pair.split_once('=') {
        Some((k, v)) => (k.trim().to_owned(), v.trim().to_owned()),
        None => (String::new(), pair.to_owned()),
    };
    if (name.is_empty() && value.is_empty())
        || name
            .bytes()
            .any(|b| b == b';' || b == b'=' || b.is_ascii_whitespace())
        || name.len().saturating_add(value.len()) > MAX_COOKIE_BYTES
    {
        return None;
    }
    let mut domain = None;
    let mut path = default_cookie_path(req_path);
    let mut secure = false;
    let mut max_age: Option<i64> = None;
    let mut expires: Option<i64> = None;
    let mut same_site_none = false;
    for raw_attr in parts {
        let attr = raw_attr.trim();
        if attr.is_empty() {
            continue;
        }
        if let Some((k, v)) = attr.split_once('=') {
            let val = v.trim();
            if k.trim().eq_ignore_ascii_case("path") && val.starts_with('/') {
                path = val.to_owned();
            } else if k.trim().eq_ignore_ascii_case("domain") && !val.is_empty() {
                if !domain_matches_host(host, val) {
                    return None;
                }
                domain = Some(normalize_domain(val));
            } else if k.trim().eq_ignore_ascii_case("max-age") && !val.starts_with('+') {
                if let Ok(secs) = val.parse::<i64>() {
                    max_age = Some(secs);
                }
            } else if k.trim().eq_ignore_ascii_case("expires") {
                expires = parse_imf_year_expired(val);
            } else if k.trim().eq_ignore_ascii_case("expiresunix") && !from_script {
                expires = val.parse::<i64>().ok();
            } else if k.trim().eq_ignore_ascii_case("samesite") {
                same_site_none = val.eq_ignore_ascii_case("none");
            }
        } else if attr.eq_ignore_ascii_case("httponly") {
            return None;
        } else if attr.eq_ignore_ascii_case("secure") {
            secure = true;
        }
    }
    if (secure || name.starts_with("__Secure-") || name.starts_with("__Host-")) && !is_https {
        return None;
    }
    if same_site_none && !secure {
        return None;
    }
    if name.starts_with("__Host-") && (path != "/" || domain.is_some()) {
        return None;
    }
    let now = now_unix();
    let (delete, expires_at_unix) = match max_age {
        Some(secs) if secs <= 0 => (true, Some(0)),
        Some(secs) => (false, Some(now.saturating_add(secs))),
        None => match expires {
            Some(ts) if ts <= now => (true, Some(ts)),
            Some(ts) => (false, Some(ts)),
            None => (false, None),
        },
    };
    Some((
        DocCookie {
            name,
            value,
            domain,
            path,
            secure,
            expires_at_unix,
        },
        delete,
    ))
}

fn upsert_doc_cookie(
    cookies_by_host: &mut std::collections::HashMap<(String, String), Vec<DocCookie>>,
    key: (String, String),
    cookie: DocCookie,
    delete: bool,
) {
    let bucket = cookies_by_host.entry(key.clone()).or_default();
    let pos = bucket
        .iter()
        .position(|c| c.name == cookie.name && c.domain == cookie.domain && c.path == cookie.path);
    if delete {
        if let Some(i) = pos {
            bucket.remove(i);
        }
        if bucket.is_empty() {
            cookies_by_host.remove(&key);
        }
    } else if let Some(i) = pos {
        bucket[i] = cookie;
    } else if bucket.len() < MAX_COOKIES_PER_HOST {
        bucket.push(cookie);
    }
}

/// Strip internal cookie-sync entries from `local` before seeding `localStorage`,
/// updating `cookies_by_host` when the host sent an authoritative snapshot.
pub(crate) fn sync_cookies_from_local_storage_map(
    base_url: Option<&str>,
    cookies_by_host: &mut std::collections::HashMap<(String, String), Vec<DocCookie>>,
    local: &mut std::collections::HashMap<String, String>,
) {
    let has_sync = local.remove(COOKIE_SYNC_KEY).is_some();
    let mut lines = Vec::new();
    local.retain(|k, v| {
        if k.starts_with(COOKIE_IN_PREFIX) {
            lines.push(v.clone());
            false
        } else {
            true
        }
    });
    if !has_sync {
        return;
    }
    let Some(url) = base_url else {
        return;
    };
    let Some((scheme, host, req_path, is_https)) = cookie_url_parts(url) else {
        return;
    };
    let key = (scheme, host.clone());
    cookies_by_host.remove(&key);
    for line in lines {
        if let Some((cookie, delete)) = parse_doc_cookie(&line, &host, &req_path, is_https, false) {
            upsert_doc_cookie(cookies_by_host, key.clone(), cookie, delete);
        }
    }
}

pub(super) fn document_get_cookie(
    vm: &mut Vm,
    this: JsValue,
    _args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let result = with_bridge(vm, |state| {
        if doc_is_opaque(state, doc_id) {
            return Err("Access is denied for this document.");
        }
        let Some(url) = state.document_base_url_for(doc_id) else {
            return Ok(String::new());
        };
        let Some((scheme, host, req_path, is_https)) = cookie_url_parts(url) else {
            return Ok(String::new());
        };
        let Some(jar) = state.cookies_by_host.get(&(scheme, host)) else {
            return Ok(String::new());
        };
        let now = now_unix();
        let mut matching: Vec<&DocCookie> = jar
            .iter()
            .filter(|c| {
                c.expires_at_unix.is_none_or(|ts| ts > now)
                    && (!c.secure || is_https)
                    && path_matches(&c.path, &req_path)
            })
            .collect();
        // RFC 6265 §5.4: cookies with longer paths come first.
        matching.sort_by_key(|c| std::cmp::Reverse(c.path.len()));
        let pairs: Vec<String> = matching
            .into_iter()
            .map(|c| {
                if c.name.is_empty() {
                    c.value.clone()
                } else {
                    format!("{}={}", c.name, c.value)
                }
            })
            .collect();
        Ok(pairs.join("; "))
    })?;
    match result {
        Ok(s) => js_str(vm, &s),
        Err(msg) => Err(throw_dom_exception(vm, "SecurityError", msg)),
    }
}

pub(super) fn document_set_cookie(
    vm: &mut Vm,
    this: JsValue,
    args: &[JsValue],
) -> EcmaResult<JsValue> {
    let doc_id = read_doc_id(vm, this);
    let raw = arg_str(vm, args, 0);
    let max_bytes = with_bridge(vm, |state| state.limits.max_string_bytes)?;
    check_string_limit(&raw, max_bytes, "cookie")?;
    let result = with_bridge(vm, |state| {
        if doc_is_opaque(state, doc_id) {
            return Err("Access is denied for this document.");
        }
        let Some(url) = state.document_base_url_for(doc_id).map(str::to_owned) else {
            return Ok(());
        };
        let Some((scheme, host, req_path, is_https)) = cookie_url_parts(&url) else {
            return Ok(());
        };
        let Some((cookie, delete)) = parse_doc_cookie(&raw, &host, &req_path, is_https, true)
        else {
            return Ok(());
        };
        upsert_doc_cookie(&mut state.cookies_by_host, (scheme, host), cookie, delete);
        state.pending_cookie_writes.push((url, raw));
        Ok(())
    })?;
    match result {
        Ok(()) => Ok(js_undef()),
        Err(msg) => Err(throw_dom_exception(vm, "SecurityError", msg)),
    }
}

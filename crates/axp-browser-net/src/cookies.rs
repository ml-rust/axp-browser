//! Origin-partitioned cookie jar with CRLF, public-suffix, prefix, and capacity checks.

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use url::Url;

use crate::error::NetError;

/// Maximum permitted combined byte length for a cookie name and value.
pub const MAX_COOKIE_BYTES: usize = 4_096;

/// Maximum permitted cookies stored for a single `(profile_id, top_site, origin)` key.
pub const MAX_COOKIES_PER_ORIGIN: usize = 180;

const PUBLIC_SUFFIXES: &[&str] = &[
    "com",
    "org",
    "net",
    "io",
    "gov",
    "edu",
    "mil",
    "int",
    "dev",
    "app",
    "ai",
    "co",
    "uk",
    "au",
    "jp",
    "nz",
    "br",
    "cn",
    "de",
    "fr",
    "nl",
    "my",
    "sg",
    "xyz",
    "info",
    "me",
    "co.uk",
    "org.uk",
    "ac.uk",
    "gov.uk",
    "net.uk",
    "com.au",
    "net.au",
    "org.au",
    "edu.au",
    "gov.au",
    "co.jp",
    "or.jp",
    "ne.jp",
    "ac.jp",
    "go.jp",
    "co.nz",
    "net.nz",
    "org.nz",
    "com.br",
    "net.br",
    "org.br",
    "com.cn",
    "net.cn",
    "org.cn",
    "com.my",
    "net.my",
    "org.my",
    "gov.my",
    "edu.my",
    "com.sg",
    "net.sg",
    "org.sg",
    "gov.sg",
    "edu.sg",
    "co.in",
    "co.za",
    "co.kr",
    "com.hk",
    "com.tw",
    "github.io",
    "pages.dev",
    "vercel.app",
    "amazonaws.com",
];

/// `SameSite` cross-site request attachment policy for a [`Cookie`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SameSite {
    /// Send cookie only for same-site requests.
    Strict,
    /// Send cookie for same-site requests and top-level safe navigations (default).
    Lax,
    /// Send cookie for cross-site requests; requires the `Secure` attribute.
    None,
}

/// Single cookie entry stored inside [`CookieJar`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cookie {
    /// Cookie name.
    pub name: String,
    /// Cookie value.
    pub value: String,
    /// Optional `Domain` attribute.
    pub domain: Option<String>,
    /// `Path` attribute (defaults to `/` when constructed via [`Cookie::new`]).
    pub path: String,
    /// Whether the `Secure` attribute is set.
    pub secure: bool,
    /// Whether the `HttpOnly` attribute is set.
    pub http_only: bool,
    /// `SameSite` policy (defaults to [`SameSite::Lax`]).
    pub same_site: SameSite,
    /// Optional `Max-Age` delta in seconds.
    pub max_age_secs: Option<i64>,
    /// Optional absolute expiration timestamp as Unix epoch seconds.
    pub expires_at_unix: Option<i64>,
}

impl Cookie {
    /// Construct a host-only cookie with `path = "/"` and [`SameSite::Lax`].
    #[must_use]
    pub fn new(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            value: value.into(),
            domain: None,
            path: "/".to_owned(),
            secure: false,
            http_only: false,
            same_site: SameSite::Lax,
            max_age_secs: None,
            expires_at_unix: None,
        }
    }

    /// Parse a `Set-Cookie` response header value into a [`Cookie`].
    ///
    /// Extracts `name=value` and optional `Path`, `Domain`, `Secure`, `HttpOnly`,
    /// `SameSite`, `Max-Age`, and `Expires` attributes. Fails closed to `None` when
    /// the name is empty or malformed, when control bytes or forbidden name delimiters
    /// are present, when `name + value` exceeds [`MAX_COOKIE_BYTES`], when `SameSite`
    /// has an unknown value, or when `SameSite=None` is set without `Secure`.
    #[must_use]
    pub fn parse_set_cookie(header_value: &str) -> Option<Self> {
        if header_value.bytes().any(|b| b <= 0x1f || b == 0x7f) {
            return None;
        }
        let mut parts = header_value.split(';');
        let (raw_name, raw_value) = parts.next()?.trim().split_once('=')?;
        let name = raw_name.trim();
        let value = raw_value.trim();
        if name.is_empty()
            || name
                .bytes()
                .any(|b| b == b';' || b == b'=' || b.is_ascii_whitespace())
            || name.len().saturating_add(value.len()) > MAX_COOKIE_BYTES
        {
            return None;
        }

        let mut cookie = Self::new(name, value);
        for raw_attr in parts {
            let attr = raw_attr.trim();
            if attr.is_empty() {
                continue;
            }
            if !apply_cookie_attribute(&mut cookie, attr) {
                return None;
            }
        }
        if cookie.same_site == SameSite::None && !cookie.secure {
            return None;
        }
        Some(cookie)
    }
}

fn apply_cookie_attribute(cookie: &mut Cookie, attr: &str) -> bool {
    if let Some((attr_name, attr_val)) = attr.split_once('=') {
        let key = attr_name.trim();
        let val = attr_val.trim();
        if key.eq_ignore_ascii_case("path") && val.starts_with('/') {
            cookie.path = val.to_owned();
        } else if key.eq_ignore_ascii_case("domain") && !val.is_empty() {
            cookie.domain = Some(val.to_owned());
        } else if key.eq_ignore_ascii_case("samesite") {
            let Some(policy) = parse_same_site(val) else {
                return false;
            };
            cookie.same_site = policy;
        } else if key.eq_ignore_ascii_case("max-age") {
            if !val.starts_with('+')
                && let Ok(secs) = val.parse::<i64>()
            {
                cookie.max_age_secs = Some(secs);
            }
        } else if key.eq_ignore_ascii_case("expires")
            && let Some(ts) = parse_imf_fixdate(val)
        {
            cookie.expires_at_unix = Some(ts);
        }
        return true;
    }

    if attr.eq_ignore_ascii_case("secure") {
        cookie.secure = true;
    } else if attr.eq_ignore_ascii_case("httponly") {
        cookie.http_only = true;
    } else if attr.eq_ignore_ascii_case("samesite") {
        return false;
    }
    true
}

fn parse_same_site(value: &str) -> Option<SameSite> {
    if value.eq_ignore_ascii_case("strict") {
        Some(SameSite::Strict)
    } else if value.eq_ignore_ascii_case("lax") {
        Some(SameSite::Lax)
    } else if value.eq_ignore_ascii_case("none") {
        Some(SameSite::None)
    } else {
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct PartitionKey {
    profile_id: String,
    top_site: String,
    origin: String,
}

impl PartitionKey {
    fn new(profile_id: &str, top_site: &str, origin: &str) -> Self {
        Self {
            profile_id: profile_id.to_owned(),
            top_site: normalize_partition_component(top_site),
            origin: normalize_partition_component(origin),
        }
    }
}

fn normalize_partition_component(raw: &str) -> String {
    if let Ok(url) = Url::parse(raw)
        && let Some(host) = url.host_str()
    {
        let scheme = url.scheme().to_ascii_lowercase();
        let host_lower = host.to_ascii_lowercase();
        return match url.port() {
            Some(port) => format!("{scheme}://{host_lower}:{port}"),
            None => format!("{scheme}://{host_lower}"),
        };
    }
    raw.to_ascii_lowercase()
}

/// Cookie jar partitioned by `(profile_id, top_site, origin)`.
#[derive(Debug, Default)]
pub struct CookieJar {
    buckets: HashMap<PartitionKey, Vec<Cookie>>,
}

impl CookieJar {
    /// Create an empty partitioned cookie jar.
    #[must_use]
    pub fn new() -> Self {
        Self {
            buckets: HashMap::new(),
        }
    }

    /// Validate and store `cookie` under `(profile_id, top_site, origin)`.
    pub fn set_cookie(
        &mut self,
        profile_id: &str,
        top_site: &str,
        origin: &str,
        mut cookie: Cookie,
    ) -> Result<(), NetError> {
        validate_no_control("profile_id", profile_id)?;
        validate_no_control("top_site", top_site)?;
        validate_no_control("origin", origin)?;
        validate_cookie_fields(&cookie)?;
        validate_cookie_origin(origin, &cookie)?;

        let key = PartitionKey::new(profile_id, top_site, origin);
        let now = now_unix();
        if let Some(max_age) = cookie.max_age_secs {
            if max_age <= 0 {
                self.remove_matching_cookie(&key, &cookie);
                return Ok(());
            }
            cookie.expires_at_unix = Some(now.saturating_add(max_age));
        } else if cookie.expires_at_unix.is_some_and(|ts| ts <= now) {
            self.remove_matching_cookie(&key, &cookie);
            return Ok(());
        }

        let bucket = self.buckets.entry(key).or_default();
        let new_domain = normalized_opt_domain(cookie.domain.as_deref());
        if let Some(existing) = bucket.iter_mut().find(|item| {
            item.name == cookie.name
                && normalized_opt_domain(item.domain.as_deref()) == new_domain
                && item.path == cookie.path
        }) {
            *existing = cookie;
            return Ok(());
        }
        if bucket.len() >= MAX_COOKIES_PER_ORIGIN {
            return Err(NetError::InvalidCookie {
                reason: format!("origin cookie limit of {MAX_COOKIES_PER_ORIGIN} reached"),
            });
        }
        bucket.push(cookie);
        Ok(())
    }

    fn remove_matching_cookie(&mut self, key: &PartitionKey, cookie: &Cookie) {
        let Some(bucket) = self.buckets.get_mut(key) else {
            return;
        };
        let target_domain = normalized_opt_domain(cookie.domain.as_deref());
        bucket.retain(|item| {
            !(item.name == cookie.name
                && normalized_opt_domain(item.domain.as_deref()) == target_domain
                && item.path == cookie.path)
        });
        if bucket.is_empty() {
            self.buckets.remove(key);
        }
    }

    /// Return all cookies stored for `(profile_id, top_site, origin)`.
    #[must_use]
    pub fn cookies_for(&self, profile_id: &str, top_site: &str, origin: &str) -> Vec<&Cookie> {
        let key = PartitionKey::new(profile_id, top_site, origin);
        self.buckets
            .get(&key)
            .map(|items| items.iter().collect())
            .unwrap_or_default()
    }

    /// Format a `Cookie` request header value for `(profile_id, top_site, origin)`,
    /// filtering by `Path` prefix, `Secure`, expiration, and `SameSite` policy.
    #[must_use]
    pub fn cookie_header(
        &self,
        profile_id: &str,
        top_site: &str,
        origin: &str,
        path: &str,
        is_https: bool,
    ) -> Option<String> {
        let now = now_unix();
        let is_cross_site =
            normalize_partition_component(top_site) != normalize_partition_component(origin);
        let cookies: Vec<&Cookie> = self
            .cookies_for(profile_id, top_site, origin)
            .into_iter()
            .filter(|c| {
                (!c.secure || is_https)
                    && path_matches(&c.path, path)
                    && !c.expires_at_unix.is_some_and(|ts| ts <= now)
                    && same_site_allows(c.same_site, is_cross_site, is_https)
            })
            .collect();
        if cookies.is_empty() {
            return None;
        }
        let header = cookies
            .into_iter()
            .map(|c| format!("{}={}", c.name, c.value))
            .collect::<Vec<_>>()
            .join("; ");
        Some(header)
    }

    /// Remove a cookie by name from `(profile_id, top_site, origin)`.
    pub fn remove_cookie(
        &mut self,
        profile_id: &str,
        top_site: &str,
        origin: &str,
        name: &str,
    ) -> bool {
        let key = PartitionKey::new(profile_id, top_site, origin);
        let Some(bucket) = self.buckets.get_mut(&key) else {
            return false;
        };
        let before = bucket.len();
        bucket.retain(|item| item.name != name);
        let removed = bucket.len() != before;
        if bucket.is_empty() {
            self.buckets.remove(&key);
        }
        removed
    }

    /// Remove all cookies stored for `(profile_id, top_site, origin)`.
    pub fn clear_origin(&mut self, profile_id: &str, top_site: &str, origin: &str) {
        let key = PartitionKey::new(profile_id, top_site, origin);
        self.buckets.remove(&key);
    }
}

/// Return `true` when `domain` matches a built-in public suffix.
#[must_use]
pub fn is_public_suffix(domain: &str) -> bool {
    let normalized = normalize_domain(domain);
    if normalized.is_empty() {
        return false;
    }
    PUBLIC_SUFFIXES.contains(&normalized.as_str())
}

fn normalize_domain(domain: &str) -> String {
    domain
        .trim()
        .trim_start_matches('.')
        .trim_end_matches('.')
        .to_ascii_lowercase()
}

fn normalized_opt_domain(domain: Option<&str>) -> Option<String> {
    domain.map(normalize_domain)
}

fn path_matches(cookie_path: &str, request_path: &str) -> bool {
    if cookie_path.is_empty() {
        return false;
    }
    if request_path == cookie_path {
        return true;
    }
    if !request_path.starts_with(cookie_path) {
        return false;
    }
    cookie_path.ends_with('/') || request_path.as_bytes().get(cookie_path.len()) == Some(&b'/')
}

fn validate_cookie_fields(cookie: &Cookie) -> Result<(), NetError> {
    if cookie.name.is_empty() {
        return Err(NetError::InvalidCookie {
            reason: "cookie name is empty".to_owned(),
        });
    }
    validate_no_control("name", &cookie.name)?;
    if cookie
        .name
        .bytes()
        .any(|b| b == b';' || b == b'=' || b.is_ascii_whitespace())
    {
        return Err(NetError::InvalidCookie {
            reason: "cookie name must not contain ';', '=', or ASCII whitespace".to_owned(),
        });
    }
    validate_no_control("value", &cookie.value)?;
    if cookie.value.bytes().any(|b| b == b';') {
        return Err(NetError::InvalidCookie {
            reason: "cookie value must not contain ';'".to_owned(),
        });
    }
    validate_no_control("path", &cookie.path)?;
    if let Some(domain) = cookie.domain.as_deref() {
        validate_no_control("domain", domain)?;
        if is_public_suffix(domain) {
            return Err(NetError::InvalidCookie {
                reason: format!("domain `{domain}` is a public suffix"),
            });
        }
    }
    let total_bytes = cookie.name.len().saturating_add(cookie.value.len());
    if total_bytes > MAX_COOKIE_BYTES {
        return Err(NetError::InvalidCookie {
            reason: format!("cookie size {total_bytes} bytes exceeds limit of {MAX_COOKIE_BYTES}"),
        });
    }
    if cookie.same_site == SameSite::None && !cookie.secure {
        return Err(NetError::InvalidCookie {
            reason: "SameSite=None cookies require the Secure attribute".to_owned(),
        });
    }
    Ok(())
}

fn validate_cookie_origin(origin: &str, cookie: &Cookie) -> Result<(), NetError> {
    let parsed = Url::parse(origin).map_err(|err| NetError::InvalidUrl {
        url: origin.to_owned(),
        reason: err.to_string(),
    })?;
    let is_https = parsed.scheme().eq_ignore_ascii_case("https");
    let is_secure_prefix = cookie.name.starts_with("__Secure-");
    let is_host_prefix = cookie.name.starts_with("__Host-");

    if (cookie.secure || is_secure_prefix || is_host_prefix) && !is_https {
        return Err(NetError::InvalidCookie {
            reason: "Secure, __Secure-, and __Host- cookies require an https:// origin".to_owned(),
        });
    }
    if is_secure_prefix && !cookie.secure {
        return Err(NetError::InvalidCookie {
            reason: "__Secure- cookies require the Secure attribute".to_owned(),
        });
    }
    if is_host_prefix {
        if !cookie.secure {
            return Err(NetError::InvalidCookie {
                reason: "__Host- cookies require the Secure attribute".to_owned(),
            });
        }
        if cookie.path != "/" {
            return Err(NetError::InvalidCookie {
                reason: "__Host- cookies require Path=/".to_owned(),
            });
        }
        if cookie.domain.is_some() {
            return Err(NetError::InvalidCookie {
                reason: "__Host- cookies must not set a Domain attribute".to_owned(),
            });
        }
    }
    if let Some(raw_domain) = cookie.domain.as_deref() {
        validate_domain_matches_origin(&parsed, raw_domain)?;
    }
    Ok(())
}

fn validate_domain_matches_origin(origin_url: &Url, raw_domain: &str) -> Result<(), NetError> {
    let domain = normalize_domain(raw_domain);
    if domain.is_empty() {
        return Err(NetError::InvalidCookie {
            reason: "cookie Domain attribute is empty".to_owned(),
        });
    }
    let Some(host_str) = origin_url.host_str() else {
        return Err(NetError::InvalidCookie {
            reason: "origin has no host for cookie Domain validation".to_owned(),
        });
    };
    let origin_host = host_str.trim().trim_end_matches('.').to_ascii_lowercase();
    let is_exact = origin_host == domain;
    let is_ip = origin_host.parse::<std::net::IpAddr>().is_ok();
    let is_suffix = !is_ip && origin_host.ends_with(&format!(".{domain}"));
    if !is_exact && !is_suffix {
        return Err(NetError::InvalidCookie {
            reason: format!(
                "cookie Domain `{raw_domain}` does not match origin host `{origin_host}`"
            ),
        });
    }
    Ok(())
}

fn validate_no_control(field: &str, value: &str) -> Result<(), NetError> {
    if value.bytes().any(|b| b <= 0x1f || b == 0x7f) {
        return Err(NetError::InvalidCookie {
            reason: format!("control byte rejected in cookie {field}"),
        });
    }
    Ok(())
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

const fn same_site_allows(same_site: SameSite, is_cross_site: bool, is_https: bool) -> bool {
    if !is_cross_site {
        return true;
    }
    match same_site {
        SameSite::Strict => false,
        SameSite::Lax => true,
        SameSite::None => is_https,
    }
}

fn parse_imf_fixdate(raw: &str) -> Option<i64> {
    let (weekday, rest) = raw.trim().split_once(',')?;
    if !is_valid_weekday(weekday.trim()) {
        return None;
    }
    let mut parts = rest.split_whitespace();
    let day: u32 = parts.next()?.parse().ok()?;
    let month = parse_month_abbrev(parts.next()?)?;
    let year: i64 = parts.next()?.parse().ok()?;
    let hms = parts.next()?;
    let tz = parts.next()?;
    if parts.next().is_some() || !tz.eq_ignore_ascii_case("GMT") {
        return None;
    }
    if !(1..=9999).contains(&year) || day == 0 || day > days_in_month(year, month) {
        return None;
    }
    let (hour, minute, second) = parse_hms(hms)?;
    let days = days_from_civil(year, month, day);
    days.checked_mul(86_400)?
        .checked_add(i64::from(hour) * 3_600 + i64::from(minute) * 60 + i64::from(second))
}

fn parse_hms(hms: &str) -> Option<(u32, u32, u32)> {
    let mut parts = hms.split(':');
    let hour: u32 = parts.next()?.parse().ok()?;
    let minute: u32 = parts.next()?.parse().ok()?;
    let second: u32 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    Some((hour, minute, second))
}

fn is_valid_weekday(day: &str) -> bool {
    matches!(
        day.to_ascii_lowercase().as_str(),
        "mon" | "tue" | "wed" | "thu" | "fri" | "sat" | "sun"
    )
}

fn parse_month_abbrev(month: &str) -> Option<u32> {
    match month.to_ascii_lowercase().as_str() {
        "jan" => Some(1),
        "feb" => Some(2),
        "mar" => Some(3),
        "apr" => Some(4),
        "may" => Some(5),
        "jun" => Some(6),
        "jul" => Some(7),
        "aug" => Some(8),
        "sep" => Some(9),
        "oct" => Some(10),
        "nov" => Some(11),
        "dec" => Some(12),
        _ => None,
    }
}

const fn days_in_month(year: i64, month: u32) -> u32 {
    let is_leap = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0);
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap => 29,
        2 => 28,
        _ => 0,
    }
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = i64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_set_cookie_extracts_attributes_and_base64_values() {
        let basic = Cookie::parse_set_cookie("sid=abc==");
        assert_eq!(basic, Some(Cookie::new("sid", "abc==")));

        let full = Cookie::parse_set_cookie(
            "session=tok123; Path=/app; Domain=.example.com; Secure; HttpOnly; SameSite=Lax",
        );
        assert_eq!(
            full,
            Some(Cookie {
                name: "session".to_owned(),
                value: "tok123".to_owned(),
                domain: Some(".example.com".to_owned()),
                path: "/app".to_owned(),
                secure: true,
                http_only: true,
                same_site: SameSite::Lax,
                max_age_secs: None,
                expires_at_unix: None,
            })
        );

        let relative_path = Cookie::parse_set_cookie("k=v; Path=relative");
        assert_eq!(relative_path, Some(Cookie::new("k", "v")));
    }

    #[test]
    fn parse_set_cookie_fails_closed_on_malformed_or_control_inputs() {
        for bad in [
            "",
            "=value",
            "noequals",
            "bad name=val",
            "bad\tname=val",
            "k=v\r\nX-Injected: 1",
            "k=v\x00",
            "k=v\x7f",
        ] {
            assert_eq!(
                Cookie::parse_set_cookie(bad),
                None,
                "expected None for {bad:?}"
            );
        }

        let oversize = format!("k={}", "a".repeat(MAX_COOKIE_BYTES));
        assert_eq!(Cookie::parse_set_cookie(&oversize), None);
    }

    #[test]
    fn parse_set_cookie_handles_same_site_and_rejects_insecure_none() {
        let strict = Cookie::parse_set_cookie("s=1; SameSite=Strict");
        assert_eq!(strict.as_ref().map(|c| c.same_site), Some(SameSite::Strict));

        let lax = Cookie::parse_set_cookie("l=1; samesite=LAX");
        assert_eq!(lax.as_ref().map(|c| c.same_site), Some(SameSite::Lax));

        let none_before_secure = Cookie::parse_set_cookie("n=1; SameSite=None; Secure");
        assert_eq!(
            none_before_secure.as_ref().map(|c| (c.same_site, c.secure)),
            Some((SameSite::None, true))
        );

        let secure_before_none = Cookie::parse_set_cookie("n=1; Secure; samesite=none");
        assert_eq!(
            secure_before_none.as_ref().map(|c| (c.same_site, c.secure)),
            Some((SameSite::None, true))
        );

        assert_eq!(Cookie::parse_set_cookie("n=1; SameSite=None"), None);
        assert_eq!(Cookie::parse_set_cookie("x=1; SameSite=Unknown"), None);
        assert_eq!(Cookie::parse_set_cookie("x=1; SameSite"), None);
    }

    #[test]
    fn set_cookie_rejects_same_site_none_without_secure_and_enforces_header_policy()
    -> Result<(), NetError> {
        let mut jar = CookieJar::new();

        let mut bad_none = Cookie::new("bad", "1");
        bad_none.same_site = SameSite::None;
        assert!(matches!(
            jar.set_cookie("p1", "https://a.example", "https://a.example", bad_none),
            Err(NetError::InvalidCookie { .. })
        ));

        let mut strict = Cookie::new("strict", "1");
        strict.same_site = SameSite::Strict;
        let lax = Cookie::new("lax", "2");
        let mut none_sec = Cookie::new("none", "3");
        none_sec.same_site = SameSite::None;
        none_sec.secure = true;

        jar.set_cookie(
            "p1",
            "https://top.example",
            "https://top.example",
            strict.clone(),
        )?;
        jar.set_cookie(
            "p1",
            "https://top.example",
            "https://top.example",
            lax.clone(),
        )?;
        jar.set_cookie(
            "p1",
            "https://top.example",
            "https://top.example",
            none_sec.clone(),
        )?;
        assert_eq!(
            jar.cookie_header(
                "p1",
                "https://top.example",
                "https://top.example",
                "/",
                true
            )
            .as_deref(),
            Some("strict=1; lax=2; none=3")
        );

        jar.set_cookie("p1", "https://top.example", "https://sub.example", strict)?;
        jar.set_cookie("p1", "https://top.example", "https://sub.example", lax)?;
        jar.set_cookie("p1", "https://top.example", "https://sub.example", none_sec)?;
        assert_eq!(
            jar.cookie_header(
                "p1",
                "https://top.example",
                "https://sub.example",
                "/",
                true
            )
            .as_deref(),
            Some("lax=2; none=3")
        );
        assert_eq!(
            jar.cookie_header(
                "p1",
                "https://top.example",
                "https://sub.example",
                "/",
                false
            )
            .as_deref(),
            Some("lax=2")
        );
        Ok(())
    }

    #[test]
    fn max_age_zero_and_negative_delete_cookie_and_positive_precedes_expires()
    -> Result<(), NetError> {
        let mut jar = CookieJar::new();
        jar.set_cookie(
            "p1",
            "https://a.example",
            "https://a.example",
            Cookie::new("sid", "live"),
        )?;
        assert_eq!(
            jar.cookies_for("p1", "https://a.example", "https://a.example")
                .len(),
            1
        );

        let delete_zero = Cookie::parse_set_cookie("sid=gone; Max-Age=0");
        assert!(delete_zero.is_some());
        if let Some(c) = delete_zero {
            jar.set_cookie("p1", "https://a.example", "https://a.example", c)?;
        }
        assert!(
            jar.cookies_for("p1", "https://a.example", "https://a.example")
                .is_empty()
        );

        jar.set_cookie(
            "p1",
            "https://a.example",
            "https://a.example",
            Cookie::new("sid", "live2"),
        )?;
        let delete_neg = Cookie::parse_set_cookie("sid=gone; Max-Age=-1");
        assert!(delete_neg.is_some());
        if let Some(c) = delete_neg {
            jar.set_cookie("p1", "https://a.example", "https://a.example", c)?;
        }
        assert!(
            jar.cookies_for("p1", "https://a.example", "https://a.example")
                .is_empty()
        );

        let override_past = Cookie::parse_set_cookie(
            "sid=fresh; Max-Age=3600; Expires=Wed, 21 Oct 2015 07:28:00 GMT",
        );
        assert!(override_past.is_some());
        if let Some(c) = override_past {
            jar.set_cookie("p1", "https://a.example", "https://a.example", c)?;
        }
        assert_eq!(
            jar.cookie_header("p1", "https://a.example", "https://a.example", "/", true)
                .as_deref(),
            Some("sid=fresh")
        );

        let bad_max_age = Cookie::parse_set_cookie("k=v; Max-Age=notanumber");
        assert_eq!(bad_max_age.and_then(|c| c.max_age_secs), None);
        Ok(())
    }

    #[test]
    fn expires_parses_imf_fixdate_and_filters_past_vs_future() -> Result<(), NetError> {
        let past = Cookie::parse_set_cookie("old=1; Expires=Wed, 21 Oct 2015 07:28:00 GMT");
        assert_eq!(
            past.as_ref().and_then(|c| c.expires_at_unix),
            Some(1_445_412_480)
        );

        let future = Cookie::parse_set_cookie("new=2; Expires=Thu, 01 Jan 2099 00:00:00 GMT");
        assert!(
            future
                .as_ref()
                .and_then(|c| c.expires_at_unix)
                .is_some_and(|ts| ts > now_unix())
        );

        let mut jar = CookieJar::new();
        jar.set_cookie(
            "p1",
            "https://a.example",
            "https://a.example",
            Cookie::new("old", "existing"),
        )?;
        if let Some(c) = past {
            jar.set_cookie("p1", "https://a.example", "https://a.example", c)?;
        }
        assert!(
            jar.cookies_for("p1", "https://a.example", "https://a.example")
                .is_empty()
        );

        if let Some(c) = future {
            jar.set_cookie("p1", "https://a.example", "https://a.example", c)?;
        }
        assert_eq!(
            jar.cookie_header("p1", "https://a.example", "https://a.example", "/", true)
                .as_deref(),
            Some("new=2")
        );

        let mut already_expired = Cookie::new("stale", "x");
        already_expired.expires_at_unix = Some(1);
        jar.buckets
            .entry(PartitionKey::new(
                "p1",
                "https://a.example",
                "https://a.example",
            ))
            .or_default()
            .push(already_expired);
        assert_eq!(
            jar.cookie_header("p1", "https://a.example", "https://a.example", "/", true)
                .as_deref(),
            Some("new=2")
        );
        Ok(())
    }
}

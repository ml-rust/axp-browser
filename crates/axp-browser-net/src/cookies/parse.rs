//! Cookie types, `Set-Cookie` header parsing, and IMF-fixdate timestamp parsing.

use url::{Host, Url};

/// Maximum permitted combined byte length for a cookie name and value.
pub const MAX_COOKIE_BYTES: usize = 4_096;

pub(super) const PUBLIC_SUFFIXES: &str = concat!(
    "com org net io gov edu mil int dev app ai co uk au jp nz br cn de fr nl my sg xyz info me ",
    "co.uk org.uk ac.uk gov.uk net.uk com.au net.au org.au edu.au gov.au ",
    "co.jp or.jp ne.jp ac.jp go.jp co.nz net.nz org.nz com.br net.br org.br ",
    "com.cn net.cn org.cn com.my net.my org.my gov.my edu.my ",
    "com.sg net.sg org.sg gov.sg edu.sg co.in co.za co.kr com.hk com.tw ",
    "github.io pages.dev vercel.app amazonaws.com",
);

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

/// Single cookie entry stored inside [`super::CookieJar`].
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
    /// Whether the `Partitioned` (CHIPS) attribute is set.
    pub partitioned: bool,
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
            partitioned: false,
        }
    }

    /// Parse a `Set-Cookie` response header value into a [`Cookie`].
    ///
    /// Extracts `name=value` and optional `Path`, `Domain`, `Secure`, `HttpOnly`,
    /// `SameSite`, `Max-Age`, and `Expires` attributes. Fails closed to `None` when
    /// both name and value are empty, when control bytes or forbidden name delimiters
    /// are present, when `name + value` exceeds [`MAX_COOKIE_BYTES`], when `SameSite`
    /// has an unknown value, or when `SameSite=None` is set without `Secure`.
    #[must_use]
    pub fn parse_set_cookie(header_value: &str) -> Option<Self> {
        Self::parse_set_cookie_with_default_path(header_value, "/")
    }

    /// Parse a `Set-Cookie` or `document.cookie` string using `default_path` when
    /// no explicit `Path=` attribute is present.
    #[must_use]
    pub fn parse_set_cookie_with_default_path(
        header_value: &str,
        default_path: &str,
    ) -> Option<Self> {
        if header_value.bytes().any(|b| b <= 0x1f || b == 0x7f) {
            return None;
        }
        let mut parts = header_value.split(';');
        let (raw_name, raw_value) = parts.next()?.trim().split_once('=')?;
        let name = raw_name.trim();
        let value = raw_value.trim();
        if (name.is_empty() && value.is_empty())
            || name
                .bytes()
                .any(|b| b == b';' || b == b'=' || b.is_ascii_whitespace())
            || name.len().saturating_add(value.len()) > MAX_COOKIE_BYTES
        {
            return None;
        }

        let mut cookie = Self::new(name, value);
        if default_path.starts_with('/') {
            cookie.path = default_path.to_owned();
        }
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
    } else if attr.eq_ignore_ascii_case("partitioned") {
        cookie.partitioned = true;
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

fn parse_imf_fixdate(raw: &str) -> Option<i64> {
    let (weekday, rest) = raw.trim().split_once(',')?;
    if !matches!(
        weekday.trim().to_ascii_lowercase().as_str(),
        "mon" | "tue" | "wed" | "thu" | "fri" | "sat" | "sun"
    ) {
        return None;
    }
    let mut parts = rest.split_whitespace();
    let day: u32 = parts.next()?.parse().ok()?;
    let month = parse_month_abbrev(parts.next()?)?;
    let year: i64 = parts.next()?.parse().ok()?;
    let (hms, tz) = (parts.next()?, parts.next()?);
    if parts.next().is_some()
        || !tz.eq_ignore_ascii_case("GMT")
        || !(1..=9999).contains(&year)
        || day == 0
        || day > days_in_month(year, month)
    {
        return None;
    }
    let mut hms_parts = hms.split(':');
    let h: u32 = hms_parts.next()?.parse().ok()?;
    let m: u32 = hms_parts.next()?.parse().ok()?;
    let s: u32 = hms_parts.next()?.parse().ok()?;
    if hms_parts.next().is_some() || h > 23 || m > 59 || s > 59 {
        return None;
    }
    days_from_civil(year, month, day)
        .checked_mul(86_400)?
        .checked_add(i64::from(h) * 3_600 + i64::from(m) * 60 + i64::from(s))
}

fn parse_month_abbrev(month: &str) -> Option<u32> {
    const MONTHS: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    MONTHS
        .iter()
        .position(|m| m.eq_ignore_ascii_case(month))
        .and_then(|idx| u32::try_from(idx + 1).ok())
}

const fn days_in_month(year: i64, month: u32) -> u32 {
    let leap = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0);
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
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

/// Derive the schemeful site (`<scheme>://<eTLD+1>`) for `SameSite` comparison.
pub(crate) fn schemeful_site(raw: &str) -> String {
    let Ok(url) = Url::parse(raw) else {
        return raw.to_ascii_lowercase();
    };
    let Some(host_str) = url.host_str() else {
        return raw.to_ascii_lowercase();
    };
    let scheme = url.scheme().to_ascii_lowercase();
    let host = host_str.trim_end_matches('.').to_ascii_lowercase();
    let is_ip = matches!(url.host(), Some(Host::Ipv4(_) | Host::Ipv6(_)));
    if is_ip || host == "localhost" || !host.contains('.') {
        return format!("{scheme}://{host}");
    }
    let registrable = registrable_domain(&host);
    format!("{scheme}://{registrable}")
}

fn registrable_domain(host: &str) -> &str {
    let longest_suffix = PUBLIC_SUFFIXES
        .split_ascii_whitespace()
        .filter(|suffix| {
            *suffix == host
                || host
                    .strip_suffix(suffix)
                    .is_some_and(|prefix| prefix.ends_with('.'))
        })
        .max_by_key(|suffix| suffix.len());

    if let Some(suffix) = longest_suffix {
        if host == suffix {
            return host;
        }
        let Some(before_dot) = host
            .strip_suffix(suffix)
            .and_then(|prefix| prefix.strip_suffix('.'))
        else {
            return host;
        };
        return match before_dot.rfind('.') {
            Some(dot_idx) => host.get(dot_idx + 1..).unwrap_or(host),
            None => host,
        };
    }

    let mut dots = host.rmatch_indices('.');
    let _last_dot = dots.next();
    match dots.next() {
        Some((second_last_dot, _)) => host.get(second_last_dot + 1..).unwrap_or(host),
        None => host,
    }
}

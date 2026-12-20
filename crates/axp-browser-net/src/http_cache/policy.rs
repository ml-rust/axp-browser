//! RFC 9111 `Cache-Control`, HTTP-date, and `Vary` matching policy helpers.

/// Parsed RFC 9111 `Cache-Control` directives relevant to private browser caches.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CacheControl {
    /// Response must not be stored in any cache (`no-store`).
    pub no_store: bool,
    /// Stored response requires revalidation before reuse (`no-cache`).
    pub no_cache: bool,
    /// Stale response must not be served without revalidation (`must-revalidate`).
    pub must_revalidate: bool,
    /// Freshness lifetime override in seconds (`max-age=N`).
    pub max_age: Option<u64>,
    /// Shared-cache freshness lifetime in seconds (`s-maxage=N`).
    pub s_maxage: Option<u64>,
    /// Stale-while-revalidate window in seconds (`stale-while-revalidate=N`).
    pub stale_while_revalidate: Option<u64>,
    /// Response is intended for a single user (`private`).
    pub private: bool,
    /// Response may be stored by any cache (`public`).
    pub public: bool,
    /// Response body will not change while fresh (`immutable`).
    pub immutable: bool,
}

impl CacheControl {
    /// Parse one or more `Cache-Control` header field values.
    #[must_use]
    pub fn parse(header_values: &[&str]) -> Self {
        let mut cc = Self::default();
        for value in header_values {
            for raw_dir in split_outside_quotes(value) {
                let dir = raw_dir.trim();
                if dir.is_empty() {
                    continue;
                }
                let (name, arg) = match dir.split_once('=') {
                    Some((k, v)) => (k.trim(), Some(unquote(v.trim()))),
                    None => (dir, None),
                };
                apply_directive(&mut cc, name, arg);
            }
        }
        cc
    }
}

fn apply_directive(cc: &mut CacheControl, name: &str, arg: Option<&str>) {
    if name.eq_ignore_ascii_case("no-store") {
        cc.no_store = true;
    } else if name.eq_ignore_ascii_case("no-cache") {
        cc.no_cache = true;
    } else if name.eq_ignore_ascii_case("must-revalidate") {
        cc.must_revalidate = true;
    } else if name.eq_ignore_ascii_case("private") {
        cc.private = true;
    } else if name.eq_ignore_ascii_case("public") {
        cc.public = true;
    } else if name.eq_ignore_ascii_case("immutable") {
        cc.immutable = true;
    } else if name.eq_ignore_ascii_case("max-age") {
        if let Some(secs) = arg.and_then(parse_delta_seconds) {
            cc.max_age = Some(secs);
        }
    } else if name.eq_ignore_ascii_case("s-maxage") {
        if let Some(secs) = arg.and_then(parse_delta_seconds) {
            cc.s_maxage = Some(secs);
        }
    } else if name.eq_ignore_ascii_case("stale-while-revalidate")
        && let Some(secs) = arg.and_then(parse_delta_seconds)
    {
        cc.stale_while_revalidate = Some(secs);
    }
}

fn split_outside_quotes(input: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut in_quotes = false;
    let mut escaped = false;

    for (idx, ch) in input.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_quotes => escaped = true,
            '"' => in_quotes = !in_quotes,
            ',' if !in_quotes => {
                parts.push(&input[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    parts.push(&input[start..]);
    parts
}

fn unquote(value: &str) -> &str {
    value
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(value)
}

fn parse_delta_seconds(raw: &str) -> Option<u64> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse::<u64>().ok()
}

/// Return `true` if `status` is heuristically cacheable per RFC 9111 Section 4.2.2.
#[must_use]
pub const fn is_cacheable_status(status: u16) -> bool {
    matches!(
        status,
        200 | 203 | 204 | 206 | 300 | 301 | 308 | 404 | 405 | 410 | 414 | 501
    )
}

/// Parse an HTTP-date (IMF-fixdate, RFC 850, or ANSI C `asctime()`) into Unix seconds.
#[must_use]
pub fn parse_http_date(input: &str) -> Option<u64> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    let after_comma = trimmed
        .split_once(',')
        .map_or(trimmed, |(_, rest)| rest.trim());
    let tokens: Vec<&str> = after_comma.split_whitespace().collect();

    match tokens.as_slice() {
        // IMF-fixdate: "06 Nov 1994 08:49:37 GMT"
        [day_s, month_s, year_s, time_s, tz] if tz.eq_ignore_ascii_case("GMT") => {
            let day = parse_u32(day_s)?;
            let month = parse_month(month_s)?;
            let year = parse_u32(year_s)?;
            let (hour, min, sec) = parse_hms(time_s)?;
            date_to_unix_secs(year, month, day, hour, min, sec)
        }
        // RFC 850: "06-Nov-94 08:49:37 GMT"
        [date_s, time_s, tz] if tz.eq_ignore_ascii_case("GMT") => {
            let mut date_parts = date_s.split('-');
            let day = parse_u32(date_parts.next()?)?;
            let month = parse_month(date_parts.next()?)?;
            let year_short = parse_u32(date_parts.next()?)?;
            if date_parts.next().is_some() {
                return None;
            }
            let year = if year_short >= 70 {
                1900 + year_short
            } else {
                2000 + year_short
            };
            let (hour, min, sec) = parse_hms(time_s)?;
            date_to_unix_secs(year, month, day, hour, min, sec)
        }
        // asctime: "Sun Nov  6 08:49:37 1994"
        [_wkday, month_s, day_s, time_s, year_s] => {
            let month = parse_month(month_s)?;
            let day = parse_u32(day_s)?;
            let (hour, min, sec) = parse_hms(time_s)?;
            let year = parse_u32(year_s)?;
            date_to_unix_secs(year, month, day, hour, min, sec)
        }
        _ => None,
    }
}

fn parse_u32(s: &str) -> Option<u32> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u32>().ok()
}

fn parse_month(s: &str) -> Option<u32> {
    if s.eq_ignore_ascii_case("jan") {
        Some(1)
    } else if s.eq_ignore_ascii_case("feb") {
        Some(2)
    } else if s.eq_ignore_ascii_case("mar") {
        Some(3)
    } else if s.eq_ignore_ascii_case("apr") {
        Some(4)
    } else if s.eq_ignore_ascii_case("may") {
        Some(5)
    } else if s.eq_ignore_ascii_case("jun") {
        Some(6)
    } else if s.eq_ignore_ascii_case("jul") {
        Some(7)
    } else if s.eq_ignore_ascii_case("aug") {
        Some(8)
    } else if s.eq_ignore_ascii_case("sep") {
        Some(9)
    } else if s.eq_ignore_ascii_case("oct") {
        Some(10)
    } else if s.eq_ignore_ascii_case("nov") {
        Some(11)
    } else if s.eq_ignore_ascii_case("dec") {
        Some(12)
    } else {
        None
    }
}

fn parse_hms(s: &str) -> Option<(u32, u32, u32)> {
    let mut parts = s.split(':');
    let h = parse_u32(parts.next()?)?;
    let m = parse_u32(parts.next()?)?;
    let sec = parse_u32(parts.next()?)?;
    if parts.next().is_some() || h > 23 || m > 59 || sec > 59 {
        return None;
    }
    Some((h, m, sec))
}

const fn is_leap_year(year: u32) -> bool {
    (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400)
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

fn date_to_unix_secs(
    year: u32,
    month: u32,
    day: u32,
    hour: u32,
    min: u32,
    sec: u32,
) -> Option<u64> {
    if year < 1970 || !(1..=12).contains(&month) {
        return None;
    }
    let dim = days_in_month(year, month);
    if day < 1 || day > dim {
        return None;
    }
    let y = u64::from(year);
    let m = u64::from(month);
    let d = u64::from(day);
    let days = days_from_civil(y, m, d)?;
    Some(days * 86_400 + u64::from(hour) * 3_600 + u64::from(min) * 60 + u64::from(sec))
}

// Howard Hinnant's civil-from-days inverse for dates >= 1970-01-01.
fn days_from_civil(year: u64, month: u64, day: u64) -> Option<u64> {
    let y = i64::try_from(year).ok()?;
    let m = i64::try_from(month).ok()?;
    let d = i64::try_from(day).ok()?;
    let y_adj = if m <= 2 { y - 1 } else { y };
    let era = y_adj.div_euclid(400);
    let yoe = y_adj - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days).ok()
}

/// Return `true` if `vary_header` contains `*` (response must never be reused).
#[must_use]
pub fn vary_has_wildcard(vary_header: Option<&str>) -> bool {
    let Some(raw) = vary_header else {
        return false;
    };
    raw.split(',').any(|item| item.trim() == "*")
}

/// Check whether `req_headers` matches `stored_req_headers` for every header named in `Vary`.
#[must_use]
pub fn vary_matches(
    vary_header: Option<&str>,
    stored_req_headers: &[(String, String)],
    req_headers: &[(String, String)],
) -> bool {
    let Some(raw) = vary_header else {
        return true;
    };
    for name in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        if name == "*" {
            return false;
        }
        let stored_val = normalized_header_values(stored_req_headers, name);
        let req_val = normalized_header_values(req_headers, name);
        if stored_val != req_val {
            return false;
        }
    }
    true
}

pub(crate) fn normalized_header_values(headers: &[(String, String)], target: &str) -> String {
    let mut parts = Vec::new();
    for (name, value) in headers {
        if name.eq_ignore_ascii_case(target) {
            parts.push(value.trim());
        }
    }
    parts.join(", ")
}

pub(crate) fn collect_header_values<'a>(
    headers: &'a [(String, String)],
    target: &str,
) -> Vec<&'a str> {
    headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case(target))
        .map(|(_, value)| value.as_str())
        .collect()
}

pub(crate) fn joined_header_value(headers: &[(String, String)], target: &str) -> Option<String> {
    let values = collect_header_values(headers, target);
    if values.is_empty() {
        return None;
    }
    Some(values.join(", "))
}

pub(crate) fn compute_freshness_lifetime(
    cc: &CacheControl,
    resp_headers: &[(String, String)],
    now_secs: u64,
) -> u64 {
    if let Some(max_age) = cc.max_age {
        return max_age;
    }
    let expires = collect_header_values(resp_headers, "expires")
        .first()
        .copied()
        .and_then(parse_http_date);
    if let Some(expires_secs) = expires {
        let date_secs = collect_header_values(resp_headers, "date")
            .first()
            .copied()
            .and_then(parse_http_date)
            .unwrap_or(now_secs);
        return expires_secs.saturating_sub(date_secs);
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cache_control_directives() {
        let cc = CacheControl::parse(&[
            "public, max-age=300, stale-while-revalidate=60",
            "must-revalidate, immutable",
        ]);
        assert!(cc.public);
        assert!(cc.must_revalidate);
        assert!(cc.immutable);
        assert!(!cc.no_store);
        assert_eq!(cc.max_age, Some(300));
        assert_eq!(cc.stale_while_revalidate, Some(60));
    }

    #[test]
    fn parses_all_http_date_formats() {
        let expected = 784_111_777;
        assert_eq!(
            parse_http_date("Sun, 06 Nov 1994 08:49:37 GMT"),
            Some(expected)
        );
        assert_eq!(
            parse_http_date("Sunday, 06-Nov-94 08:49:37 GMT"),
            Some(expected)
        );
        assert_eq!(parse_http_date("Sun Nov  6 08:49:37 1994"), Some(expected));
    }

    #[test]
    fn vary_wildcard_never_matches_and_named_headers_compare_normalized() {
        let stored = vec![("Accept-Encoding".to_owned(), "gzip, br".to_owned())];
        let req_same = vec![("accept-encoding".to_owned(), "  gzip, br ".to_owned())];
        let req_case_diff = vec![("accept-encoding".to_owned(), "  GZIP, BR ".to_owned())];
        let req_diff = vec![("Accept-Encoding".to_owned(), "identity".to_owned())];
        assert!(!vary_matches(Some("*"), &stored, &req_same));
        assert!(vary_matches(Some("Accept-Encoding"), &stored, &req_same));
        assert!(!vary_matches(
            Some("Accept-Encoding"),
            &stored,
            &req_case_diff
        ));
        assert!(!vary_matches(Some("Accept-Encoding"), &stored, &req_diff));
    }
}

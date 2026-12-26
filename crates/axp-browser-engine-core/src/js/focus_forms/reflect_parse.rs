//! HTML standard parsing rules for reflected numeric and enumerated attributes.

/// HTML spec rules for parsing signed integers (ASCII whitespace only).
pub(super) fn parse_html_int(raw: &str) -> Option<i64> {
    let s = raw.trim_start_matches([' ', '\t', '\n', '\x0C', '\r']);
    let (neg, rest) = if let Some(r) = s.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = s.strip_prefix('+') {
        (false, r)
    } else {
        (false, s)
    };
    let end = rest
        .bytes()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(rest.len());
    if end == 0 {
        return None;
    }
    let val = rest[..end].parse::<i64>().ok()?;
    if val == 0 {
        Some(0)
    } else if neg {
        val.checked_neg()
    } else {
        Some(val)
    }
}

/// HTML spec rules for parsing non-negative integers.
pub(super) fn parse_html_nonneg(raw: &str) -> Option<i64> {
    parse_html_int(raw).filter(|&v| v >= 0)
}

/// HTML spec rules for parsing floating-point number values.
pub(super) fn parse_html_double(raw: &str) -> Option<f64> {
    let bytes = raw.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b'\n' | 0x0C | b'\r') {
        i += 1;
    }
    if i >= bytes.len() {
        return None;
    }
    let start = i;
    if matches!(bytes[i], b'-' | b'+') {
        i += 1;
    }
    if i >= bytes.len() {
        return None;
    }
    let int_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    let has_int = i > int_start;
    if i < bytes.len() && bytes[i] == b'.' {
        let dot = i;
        i += 1;
        let frac_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        let has_frac = i > frac_start;
        if !has_int && !has_frac {
            return None;
        }
        if !has_frac {
            i = dot;
        }
    } else if !has_int {
        return None;
    }
    let mantissa_end = i;
    if i < bytes.len() && matches!(bytes[i], b'e' | b'E') {
        let e_pos = i;
        i += 1;
        if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
            i += 1;
        }
        let exp_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == exp_start {
            i = e_pos;
        }
    }
    let end = if i > mantissa_end { i } else { mantissa_end };
    let val = raw[start..end].parse::<f64>().ok()?;
    if !val.is_finite() {
        return None;
    }
    Some(if val == 0.0 { 0.0 } else { val })
}

/// Normalize an enumerated attribute value according to its `ReflectKind::Enum` rules.
pub(super) fn normalize_enum(
    keywords: &'static [&'static str],
    invalid_default: &'static str,
    missing_default: &'static str,
    nullable: bool,
    non_canon: &'static [(&'static str, &'static str)],
    raw: Option<&str>,
) -> Option<&'static str> {
    let Some(v) = raw else {
        return if nullable && missing_default.is_empty() {
            None
        } else {
            Some(missing_default)
        };
    };
    for &(alias, canon) in non_canon {
        if v.eq_ignore_ascii_case(alias) {
            return Some(canon);
        }
    }
    for &kw in keywords {
        if v.eq_ignore_ascii_case(kw) {
            return Some(kw);
        }
    }
    Some(invalid_default)
}

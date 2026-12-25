//! CSS `image-set(...)` candidate resolution and `env(safe-area-inset-*, fallback)`.

/// Single candidate inside a CSS `image-set(...)` value.
#[derive(Debug, Clone, PartialEq)]
pub struct ImageSetCandidate {
    /// Image URL string.
    pub url: String,
    /// Candidate density normalized to `x` / `dppx` units (`>= 0.0`).
    pub resolution: f32,
    /// Optional MIME type hint from `type("image/webp")`.
    pub mime_type: Option<String>,
}

/// Safe-area inset dimensions in CSS pixels for `env(safe-area-inset-*)`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SafeAreaInsets {
    /// `safe-area-inset-top` in CSS pixels.
    pub top: f32,
    /// `safe-area-inset-right` in CSS pixels.
    pub right: f32,
    /// `safe-area-inset-bottom` in CSS pixels.
    pub bottom: f32,
    /// `safe-area-inset-left` in CSS pixels.
    pub left: f32,
}

/// Parse a CSS `image-set(...)` expression into candidate descriptors.
#[must_use]
pub fn parse_image_set(value: &str) -> Option<Vec<ImageSetCandidate>> {
    let trimmed = value.trim();
    let lower = trimmed.to_ascii_lowercase();
    let prefix_len = if lower.starts_with("image-set(") {
        "image-set(".len()
    } else if lower.starts_with("-webkit-image-set(") {
        "-webkit-image-set(".len()
    } else {
        return None;
    };
    let rest = trimmed.get(prefix_len..)?;
    let close = find_matching_paren(rest)?;
    if !rest.get(close + 1..)?.trim().is_empty() {
        return None;
    }
    let inner = rest.get(..close)?;
    let mut candidates = Vec::new();
    for raw_item in super::values::split_top_level_commas(inner) {
        if let Some(cand) = parse_image_set_item(raw_item.trim()) {
            candidates.push(cand);
        }
    }
    (!candidates.is_empty()).then_some(candidates)
}

/// Select the best candidate URL from an `image-set(...)` expression for `device_pixel_ratio`.
///
/// Prefers the smallest candidate resolution `>= device_pixel_ratio`; if none meets the target,
/// selects the highest available resolution.
#[must_use]
pub fn resolve_image_set(value: &str, device_pixel_ratio: f32) -> Option<String> {
    let candidates = parse_image_set(value)?;
    let dpr = if device_pixel_ratio.is_finite() && device_pixel_ratio > 0.0 {
        device_pixel_ratio
    } else {
        1.0
    };

    let best_ge = candidates
        .iter()
        .filter(|c| c.resolution >= dpr)
        .min_by(|a, b| a.resolution.total_cmp(&b.resolution));
    if let Some(chosen) = best_ge {
        return Some(chosen.url.clone());
    }
    candidates
        .into_iter()
        .reduce(|best, cand| {
            if cand.resolution > best.resolution {
                cand
            } else {
                best
            }
        })
        .map(|c| c.url)
}

fn parse_image_set_item(item: &str) -> Option<ImageSetCandidate> {
    if item.is_empty() {
        return None;
    }
    let (url, mut rest) = if let Some((arg, after)) = extract_prefix_fn(item, "url") {
        (unquote(arg).to_owned(), after)
    } else {
        let (quoted, after) = parse_leading_quoted(item)?;
        (quoted.to_owned(), after)
    };
    if url.is_empty() {
        return None;
    }

    let mut resolution = 1.0f32;
    let mut mime_type: Option<String> = None;
    rest = rest.trim_start();
    while !rest.is_empty() {
        if let Some((arg, after)) = extract_prefix_fn(rest, "type") {
            let t = unquote(arg);
            if !t.is_empty() {
                mime_type = Some(t.to_owned());
            }
            rest = after.trim_start();
            continue;
        }
        let end = rest
            .find(|c: char| c.is_ascii_whitespace())
            .unwrap_or(rest.len());
        let tok = &rest[..end];
        if let Some(res) = parse_resolution_dppx(tok) {
            resolution = res;
        }
        rest = rest[end..].trim_start();
    }

    Some(ImageSetCandidate {
        url,
        resolution,
        mime_type,
    })
}

fn parse_resolution_dppx(tok: &str) -> Option<f32> {
    let lower = tok.trim().to_ascii_lowercase();
    let val = if let Some(n) = lower
        .strip_suffix("dppx")
        .or_else(|| lower.strip_suffix('x'))
    {
        n.trim().parse::<f32>().ok()?
    } else if let Some(n) = lower.strip_suffix("dpi") {
        n.trim().parse::<f32>().ok()? / 96.0
    } else {
        let n = lower.strip_suffix("dpcm")?;
        n.trim().parse::<f32>().ok()? * 2.54 / 96.0
    };
    (val.is_finite() && val > 0.0).then_some(val)
}

/// Resolve all `env(safe-area-inset-*, fallback)` calls in `value` using `insets`.
#[must_use]
pub fn resolve_env_references(value: &str, insets: SafeAreaInsets) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(pos) = find_env_call(rest) {
        out.push_str(&rest[..pos]);
        let args_start = pos + 4;
        let Some(close_rel) = find_matching_paren(&rest[args_start..]) else {
            out.push_str(&rest[pos..]);
            return out;
        };
        let inner = &rest[args_start..args_start + close_rel];
        let (raw_name, fallback) = match inner.split_once(',') {
            Some((n, fb)) => (n.trim(), Some(fb.trim())),
            None => (inner.trim(), None),
        };
        let resolved = match raw_name.to_ascii_lowercase().as_str() {
            "safe-area-inset-top" => format!("{}px", insets.top.max(0.0)),
            "safe-area-inset-right" => format!("{}px", insets.right.max(0.0)),
            "safe-area-inset-bottom" => format!("{}px", insets.bottom.max(0.0)),
            "safe-area-inset-left" => format!("{}px", insets.left.max(0.0)),
            _ => fallback.unwrap_or("0px").to_owned(),
        };
        out.push_str(&resolved);
        rest = &rest[args_start + close_rel + 1..];
    }
    out.push_str(rest);
    out
}

fn find_env_call(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    if bytes.len() < 4 {
        return None;
    }
    (0..=bytes.len() - 4).find(|&i| {
        bytes[i].eq_ignore_ascii_case(&b'e')
            && bytes[i + 1].eq_ignore_ascii_case(&b'n')
            && bytes[i + 2].eq_ignore_ascii_case(&b'v')
            && bytes[i + 3] == b'('
            && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'-'))
    })
}

fn extract_prefix_fn<'a>(src: &'a str, name: &str) -> Option<(&'a str, &'a str)> {
    let trimmed = src.trim_start();
    if trimmed.len() <= name.len()
        || !trimmed
            .get(..name.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(name))
        || trimmed.as_bytes().get(name.len()) != Some(&b'(')
    {
        return None;
    }
    let start = name.len() + 1;
    let close = find_matching_paren(&trimmed[start..])?;
    Some((
        &trimmed[start..start + close],
        &trimmed[start + close + 1..],
    ))
}

fn parse_leading_quoted(src: &str) -> Option<(&str, &str)> {
    let quote = *src.as_bytes().first()? as char;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let mut escaped = false;
    for (idx, ch) in src[1..].char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
        } else if ch == quote {
            return Some((&src[1..1 + idx], &src[1 + idx + 1..]));
        }
    }
    None
}

fn find_matching_paren(s: &str) -> Option<usize> {
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (idx, ch) in s.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if let Some(q) = quote {
            if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '(' => depth = depth.saturating_add(1),
            ')' => {
                if depth == 0 {
                    return Some(idx);
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    None
}

fn unquote(raw: &str) -> &str {
    let trimmed = raw.trim();
    trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| {
            trimmed
                .strip_prefix('\'')
                .and_then(|s| s.strip_suffix('\''))
        })
        .unwrap_or(trimmed)
        .trim()
}

/// Return `Some(true)` if a CSS `content` value ends with a collapsible ASCII
/// whitespace character, `Some(false)` if it disables or ends without one, or
/// `None` if it cannot be parsed.
pub(super) fn content_ends_with_collapsible_ws(raw: &str) -> Option<bool> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("none") || trimmed.eq_ignore_ascii_case("normal") {
        return Some(false);
    }
    let mut parser = cssparser::Parser::new(trimmed);
    let mut last: Option<bool> = None;
    while let Ok(tok) = parser.next() {
        match tok {
            cssparser::Token::QuotedString(s) => {
                if s.is_empty() {
                    if last.is_none() {
                        last = Some(false);
                    }
                } else {
                    last = s
                        .chars()
                        .next_back()
                        .map(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{000c}'));
                }
            }
            _ => {
                last = Some(false);
            }
        }
    }
    last
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_resolves_image_set_by_dpr() {
        let value = r#"image-set("a.png" 1x, url("b.png") 2x, "c.webp" 192dpi type("image/webp"))"#;
        let candidates = parse_image_set(value).expect("candidates");
        assert_eq!(candidates.len(), 3);
        assert_eq!(candidates[2].resolution, 2.0);
        assert_eq!(candidates[2].mime_type.as_deref(), Some("image/webp"));

        assert_eq!(resolve_image_set(value, 1.0).as_deref(), Some("a.png"));
        assert_eq!(resolve_image_set(value, 1.5).as_deref(), Some("b.png"));
        assert_eq!(resolve_image_set(value, 3.0).as_deref(), Some("b.png"));
    }

    #[test]
    fn resolves_env_safe_area_insets_and_fallbacks() {
        let insets = SafeAreaInsets {
            top: 44.0,
            right: 0.0,
            bottom: 34.0,
            left: 12.0,
        };
        assert_eq!(
            resolve_env_references("env(safe-area-inset-top, 10px)", insets),
            "44px"
        );
        assert_eq!(
            resolve_env_references("env(safe-area-inset-bottom, 0px)", insets),
            "34px"
        );
        assert_eq!(
            resolve_env_references("env(unknown-var, 16px)", insets),
            "16px"
        );
    }
}

//! CSS `@import`, `@supports`, `@container`, and `@scope` rule parsing and evaluation.

use crate::dom::{NO_NODE, SlabDom};

use super::selector::{SelectorList, parse_selector_list_strict, selector_list_matches};

/// Parsed CSS `@import` rule metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportRule {
    /// Imported stylesheet URL or relative path.
    pub url: String,
    /// Optional cascade layer name from `layer(...)` (empty string for anonymous `layer`).
    pub layer: Option<String>,
    /// Optional `@supports(...)` condition text.
    pub supports: Option<String>,
    /// Optional trailing `@media` query text.
    pub media: Option<String>,
}

/// Parsed CSS `@container` query prelude.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerQuery {
    /// Optional target container name.
    pub name: Option<String>,
    /// Query condition string (for example `(min-width: 400px)`).
    pub condition: String,
}

/// Resolved dimensions of an ancestor CSS containment box.
#[derive(Debug, Clone, PartialEq)]
pub struct ContainerSize {
    /// Optional `container-name` declared on the ancestor.
    pub name: Option<String>,
    /// Container inline/horizontal width in CSS pixels.
    pub width: f32,
    /// Container block/vertical height in CSS pixels.
    pub height: f32,
}

/// Parsed CSS `@scope (<root>) to (<limit>)` rule prelude.
#[derive(Debug, Clone)]
pub struct ScopeRule {
    /// Root boundary selector list (inclusive).
    pub(crate) root: SelectorList,
    /// Optional donut limit selector list (exclusive).
    pub(crate) limit: Option<SelectorList>,
}

/// Parse an `@import` prelude (without leading `@import` or trailing `;`).
///
/// Supports `url("...")` or `"..."` followed by optional `layer(...)`, `supports(...)`,
/// and trailing media query conditions.
#[must_use]
pub fn parse_import_rule(prelude: &str) -> Option<ImportRule> {
    let trimmed = prelude.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (url, mut rest) = parse_import_url(trimmed)?;
    let mut layer: Option<String> = None;
    let mut supports: Option<String> = None;

    loop {
        rest = rest.trim_start();
        if let Some((arg, after)) = strip_fn_call(rest, "layer") {
            layer = Some(arg.trim().to_owned());
            rest = after;
            continue;
        }
        if let Some(after) = strip_bare_keyword(rest, "layer") {
            layer = Some(String::new());
            rest = after;
            continue;
        }
        if let Some((arg, after)) = strip_fn_call(rest, "supports") {
            supports = Some(arg.trim().to_owned());
            rest = after;
            continue;
        }
        break;
    }

    let media_trimmed = rest.trim();
    let media = (!media_trimmed.is_empty()).then(|| media_trimmed.to_owned());
    Some(ImportRule {
        url,
        layer,
        supports,
        media,
    })
}

fn parse_import_url(src: &str) -> Option<(String, &str)> {
    if let Some((arg, after)) = strip_fn_call(src, "url") {
        let url = unquote(arg);
        return (!url.is_empty()).then(|| (url.to_owned(), after));
    }
    let first = src.as_bytes().first()?;
    if *first == b'"' || *first == b'\'' {
        let quote = *first as char;
        let mut escaped = false;
        for (idx, ch) in src[1..].char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' {
                escaped = true;
            } else if ch == quote {
                let url = src[1..1 + idx].trim();
                let after = &src[1 + idx + 1..];
                return (!url.is_empty()).then(|| (url.to_owned(), after));
            }
        }
    }
    None
}

/// Evaluate a CSS `@supports` feature query.
///
/// Supports `(property: value)`, `selector(...)`, `not`, `and`, `or`, and parenthesized groups.
#[must_use]
pub fn eval_supports_query(query: &str) -> bool {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return false;
    }
    let or_parts = split_top_level_keyword(trimmed, "or");
    if or_parts.len() > 1 {
        return or_parts.into_iter().any(eval_supports_query);
    }
    let and_parts = split_top_level_keyword(trimmed, "and");
    if and_parts.len() > 1 {
        return and_parts.into_iter().all(eval_supports_query);
    }
    if let Some(after) = strip_bare_keyword(trimmed, "not") {
        return !eval_supports_query(after);
    }
    if let Some((sel_inner, after)) = strip_fn_call(trimmed, "selector") {
        return after.trim().is_empty() && parse_selector_list_strict(sel_inner).is_ok();
    }
    if let Some(inner) = strip_outer_parens(trimmed) {
        let inner_t = inner.trim();
        if let Some((prop, val)) = inner_t.split_once(':') {
            return supports_declaration(prop.trim(), val.trim());
        }
        return eval_supports_query(inner_t);
    }
    false
}

fn supports_declaration(property: &str, value: &str) -> bool {
    let prop = property.to_ascii_lowercase();
    let val = value.trim().to_ascii_lowercase();
    if val.is_empty() {
        return false;
    }
    if prop.starts_with("--") {
        return true;
    }
    match prop.as_str() {
        "display" => matches!(
            val.as_str(),
            "none"
                | "block"
                | "inline"
                | "inline-block"
                | "flex"
                | "inline-flex"
                | "grid"
                | "inline-grid"
                | "table"
                | "table-row"
                | "table-cell"
                | "flow-root"
                | "list-item"
        ),
        "position" => matches!(
            val.as_str(),
            "static" | "relative" | "absolute" | "fixed" | "sticky"
        ),
        "visibility" => matches!(val.as_str(), "visible" | "hidden" | "collapse"),
        "flex-direction" => matches!(
            val.as_str(),
            "row" | "column" | "row-reverse" | "column-reverse"
        ),
        "flex-wrap" => matches!(val.as_str(), "nowrap" | "wrap" | "wrap-reverse"),
        "opacity"
        | "z-index"
        | "width"
        | "height"
        | "min-width"
        | "max-width"
        | "min-height"
        | "max-height"
        | "top"
        | "left"
        | "margin"
        | "margin-top"
        | "margin-right"
        | "margin-bottom"
        | "margin-left"
        | "padding"
        | "padding-top"
        | "padding-right"
        | "padding-bottom"
        | "padding-left"
        | "color"
        | "background"
        | "background-color"
        | "background-image"
        | "border"
        | "border-color"
        | "border-width"
        | "border-radius"
        | "box-shadow"
        | "font-size"
        | "font-family"
        | "font-weight"
        | "font-style"
        | "overflow"
        | "overflow-x"
        | "overflow-y"
        | "transform"
        | "filter"
        | "clip-path"
        | "contain"
        | "isolation"
        | "pointer-events"
        | "justify-content"
        | "align-items"
        | "flex-grow"
        | "flex-shrink"
        | "gap"
        | "row-gap"
        | "column-gap"
        | "grid-template-columns"
        | "grid-template-rows"
        | "grid-column"
        | "grid-row"
        | "container-type"
        | "container-name"
        | "container" => true,
        _ => false,
    }
}

/// Parse an `@container` rule prelude into an optional container name and condition.
#[must_use]
pub fn parse_container_prelude(prelude: &str) -> Option<ContainerQuery> {
    let trimmed = prelude.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('(') {
        return Some(ContainerQuery {
            name: None,
            condition: trimmed.to_owned(),
        });
    }
    if let Some((first, rest)) = trimmed.split_once(|c: char| c.is_ascii_whitespace() || c == '(') {
        let kw = first.trim();
        let cond_start = if trimmed[kw.len()..].starts_with('(') {
            &trimmed[kw.len()..]
        } else {
            rest
        };
        let cond = cond_start.trim();
        if kw.eq_ignore_ascii_case("not") {
            return Some(ContainerQuery {
                name: None,
                condition: trimmed.to_owned(),
            });
        }
        if !cond.is_empty() {
            return Some(ContainerQuery {
                name: Some(kw.to_owned()),
                condition: cond.to_owned(),
            });
        }
    }
    None
}

/// Evaluate a [`ContainerQuery`] against ancestor [`ContainerSize`] records (nearest-first).
#[must_use]
pub fn eval_container_query(query: &ContainerQuery, ancestors: &[ContainerSize]) -> bool {
    let target = ancestors.iter().find(|c| match query.name.as_deref() {
        None => true,
        Some(want) => c
            .name
            .as_deref()
            .is_some_and(|have| have.eq_ignore_ascii_case(want)),
    });
    let Some(container) = target else {
        return false;
    };
    eval_container_condition(&query.condition, container)
}

fn eval_container_condition(cond: &str, size: &ContainerSize) -> bool {
    let trimmed = cond.trim();
    if trimmed.is_empty() {
        return false;
    }
    let or_parts = split_top_level_keyword(trimmed, "or");
    if or_parts.len() > 1 {
        return or_parts
            .into_iter()
            .any(|p| eval_container_condition(p, size));
    }
    let and_parts = split_top_level_keyword(trimmed, "and");
    if and_parts.len() > 1 {
        return and_parts
            .into_iter()
            .all(|p| eval_container_condition(p, size));
    }
    if let Some(after) = strip_bare_keyword(trimmed, "not") {
        return !eval_container_condition(after, size);
    }
    if let Some(inner) = strip_outer_parens(trimmed) {
        let inner_t = inner.trim();
        if inner_t.contains(':') || has_range_op(inner_t) {
            return eval_container_feature(inner_t, size);
        }
        return eval_container_condition(inner_t, size);
    }
    false
}

fn eval_container_feature(feature: &str, size: &ContainerSize) -> bool {
    if let Some((name, val)) = feature.split_once(':') {
        let n = name.trim().to_ascii_lowercase();
        let v = val.trim().to_ascii_lowercase();
        return match n.as_str() {
            "min-width" | "min-inline-size" => parse_px_len(&v).is_some_and(|px| size.width >= px),
            "max-width" | "max-inline-size" => parse_px_len(&v).is_some_and(|px| size.width <= px),
            "width" | "inline-size" => {
                parse_px_len(&v).is_some_and(|px| (size.width - px).abs() <= 0.5)
            }
            "min-height" | "min-block-size" => parse_px_len(&v).is_some_and(|px| size.height >= px),
            "max-height" | "max-block-size" => parse_px_len(&v).is_some_and(|px| size.height <= px),
            "height" | "block-size" => {
                parse_px_len(&v).is_some_and(|px| (size.height - px).abs() <= 0.5)
            }
            "aspect-ratio" => {
                size.height > 0.0
                    && parse_ratio(&v)
                        .is_some_and(|r| ((size.width / size.height) - r).abs() <= 0.01)
            }
            "min-aspect-ratio" => {
                size.height > 0.0
                    && parse_ratio(&v).is_some_and(|r| (size.width / size.height) >= r)
            }
            "max-aspect-ratio" => {
                size.height > 0.0
                    && parse_ratio(&v).is_some_and(|r| (size.width / size.height) <= r)
            }
            _ => false,
        };
    }
    eval_container_range(feature, size)
}

fn eval_container_range(feature: &str, size: &ContainerSize) -> bool {
    for op in [">=", "<=", ">", "<", "="] {
        if let Some((lhs, rhs)) = feature.split_once(op) {
            let prop = lhs.trim().to_ascii_lowercase();
            let actual = match prop.as_str() {
                "width" | "inline-size" => size.width,
                "height" | "block-size" => size.height,
                "aspect-ratio" if size.height > 0.0 => size.width / size.height,
                _ => return false,
            };
            let target = if prop == "aspect-ratio" {
                parse_ratio(rhs.trim())
            } else {
                parse_px_len(rhs.trim())
            };
            let Some(t) = target else {
                return false;
            };
            return match op {
                ">=" => actual >= t,
                "<=" => actual <= t,
                ">" => actual > t,
                "<" => actual < t,
                "=" => (actual - t).abs() <= 0.5,
                _ => false,
            };
        }
    }
    false
}

fn has_range_op(s: &str) -> bool {
    s.contains(">=") || s.contains("<=") || s.contains('>') || s.contains('<') || s.contains('=')
}

/// Parse an `@scope (<root>) to (<limit>)` rule prelude.
#[must_use]
pub fn parse_scope_prelude(prelude: &str) -> Option<ScopeRule> {
    let trimmed = prelude.trim();
    if trimmed.is_empty() {
        return None;
    }
    let to_parts = split_top_level_keyword(trimmed, "to");
    let root_raw = to_parts.first()?.trim();
    let root_sel = strip_outer_parens(root_raw).unwrap_or(root_raw).trim();
    let root = parse_selector_list_strict(root_sel).ok()?;
    let limit = if let Some(limit_raw) = to_parts.get(1) {
        let limit_sel = strip_outer_parens(limit_raw.trim())
            .unwrap_or(limit_raw.trim())
            .trim();
        Some(parse_selector_list_strict(limit_sel).ok()?)
    } else {
        None
    };
    Some(ScopeRule { root, limit })
}

/// Return `true` when `slot_idx` lies inside `scope` (at or beneath `root`, not crossing `limit`).
#[must_use]
pub(crate) fn element_in_scope(dom: &SlabDom, slot_idx: u32, scope: &ScopeRule) -> bool {
    let mut cur = slot_idx;
    let mut steps = 0usize;
    while cur != NO_NODE && steps < 256 {
        if let Some(ref limit) = scope.limit
            && selector_list_matches(dom, cur, limit)
        {
            return false;
        }
        if selector_list_matches(dom, cur, &scope.root) {
            return true;
        }
        let Some(slot) = dom.get(cur) else {
            return false;
        };
        cur = slot.parent;
        steps += 1;
    }
    false
}

fn parse_px_len(value: &str) -> Option<f32> {
    let t = value.trim();
    if let Some(px) = t.strip_suffix("px") {
        let n = px.trim().parse::<f32>().ok()?;
        return n.is_finite().then_some(n);
    }
    if let Some(em) = t.strip_suffix("rem").or_else(|| t.strip_suffix("em")) {
        let n = em.trim().parse::<f32>().ok()?;
        let scaled = n * 16.0;
        return scaled.is_finite().then_some(scaled);
    }
    let n = t.parse::<f32>().ok()?;
    n.is_finite().then_some(n)
}

fn parse_ratio(value: &str) -> Option<f32> {
    let t = value.trim();
    if let Some((num, den)) = t.split_once('/') {
        let a = num.trim().parse::<f32>().ok()?;
        let b = den.trim().parse::<f32>().ok()?;
        return (a.is_finite() && b.is_finite() && b.abs() > f32::EPSILON).then_some(a / b);
    }
    let n = t.parse::<f32>().ok()?;
    n.is_finite().then_some(n)
}

fn strip_fn_call<'a>(src: &'a str, name: &str) -> Option<(&'a str, &'a str)> {
    let trimmed = src.trim_start();
    if trimmed.len() <= name.len()
        || !trimmed
            .get(..name.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(name))
        || trimmed.as_bytes().get(name.len()) != Some(&b'(')
    {
        return None;
    }
    let inner_start = name.len() + 1;
    let close = find_matching_paren(&trimmed[inner_start..])?;
    let arg = &trimmed[inner_start..inner_start + close];
    let after = &trimmed[inner_start + close + 1..];
    Some((arg, after))
}

fn strip_outer_parens(src: &str) -> Option<&str> {
    let trimmed = src.trim();
    if !trimmed.starts_with('(') {
        return None;
    }
    let close = find_matching_paren(&trimmed[1..])?;
    if 1 + close + 1 == trimmed.len() {
        Some(&trimmed[1..1 + close])
    } else {
        None
    }
}

fn strip_bare_keyword<'a>(src: &'a str, kw: &str) -> Option<&'a str> {
    let trimmed = src.trim_start();
    if trimmed.len() >= kw.len()
        && trimmed
            .get(..kw.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(kw))
    {
        let after = &trimmed[kw.len()..];
        if after.is_empty() || after.starts_with(|c: char| c.is_ascii_whitespace() || c == '(') {
            return Some(after.trim_start());
        }
    }
    None
}

fn split_top_level_keyword<'a>(src: &'a str, kw: &str) -> Vec<&'a str> {
    let bytes = src.as_bytes();
    let kw_bytes = kw.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut depth = 0usize;
    let mut i = 0usize;

    while i < bytes.len() {
        match bytes[i] {
            b'(' => depth = depth.saturating_add(1),
            b')' => depth = depth.saturating_sub(1),
            _ if depth == 0 && i + kw_bytes.len() <= bytes.len() => {
                let matches_kw = bytes[i..i + kw_bytes.len()].eq_ignore_ascii_case(kw_bytes);
                let left_ok = i == 0 || bytes[i - 1].is_ascii_whitespace() || bytes[i - 1] == b')';
                let right_ok = i + kw_bytes.len() == bytes.len()
                    || bytes[i + kw_bytes.len()].is_ascii_whitespace()
                    || bytes[i + kw_bytes.len()] == b'(';
                if matches_kw && left_ok && right_ok {
                    let seg = src[start..i].trim();
                    if !seg.is_empty() {
                        parts.push(seg);
                    }
                    i += kw_bytes.len();
                    start = i;
                    continue;
                }
            }
            _ => {}
        }
        i += 1;
    }
    let tail = src[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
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

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;

    use super::*;

    fn slot_by_id(dom: &SlabDom, id: &str) -> u32 {
        (0..dom.len() as u32)
            .find(|&idx| dom.get(idx).and_then(|s| s.attr("id")) == Some(id))
            .expect("slot with id")
    }

    #[test]
    fn parses_import_rules_with_layer_supports_and_media() {
        let rule = parse_import_rule(
            r#"url("theme.css") layer(theme) supports(display: grid) screen and (min-width: 600px)"#,
        )
        .expect("import rule");
        assert_eq!(rule.url, "theme.css");
        assert_eq!(rule.layer.as_deref(), Some("theme"));
        assert_eq!(rule.supports.as_deref(), Some("display: grid"));
        assert_eq!(rule.media.as_deref(), Some("screen and (min-width: 600px)"));

        let simple = parse_import_rule(r#""reset.css""#).expect("simple import");
        assert_eq!(simple.url, "reset.css");
        assert_eq!(simple.layer, None);
        assert_eq!(simple.supports, None);
        assert_eq!(simple.media, None);
    }

    #[test]
    fn evaluates_supports_queries() {
        assert!(eval_supports_query("(display: grid)"));
        assert!(eval_supports_query("(display: flex) and (gap: 8px)"));
        assert!(!eval_supports_query("(display: masonry)"));
        assert!(eval_supports_query("not (display: masonry)"));
        assert!(eval_supports_query(
            "(display: masonry) or selector(:has(.a))"
        ));
    }

    #[test]
    fn evaluates_container_queries() {
        let ancestors = vec![ContainerSize {
            name: Some("card".to_owned()),
            width: 500.0,
            height: 250.0,
        }];
        let q1 = parse_container_prelude("card (min-width: 400px)").expect("q1");
        assert!(eval_container_query(&q1, &ancestors));

        let q2 = parse_container_prelude("(max-width: 400px)").expect("q2");
        assert!(!eval_container_query(&q2, &ancestors));

        let q3 = parse_container_prelude("(aspect-ratio: 2/1)").expect("q3");
        assert!(eval_container_query(&q3, &ancestors));

        let q4 = parse_container_prelude("(width >= 500px) and (inline-size < 600px)").expect("q4");
        assert!(eval_container_query(&q4, &ancestors));
    }

    #[test]
    fn evaluates_scope_donut_boundaries() {
        let html = r#"<section id="root" class="card">
            <p id="inside">ok</p>
            <div id="hole" class="nested">
                <p id="excluded">skip</p>
            </div>
        </section>
        <p id="outside">no</p>"#;
        let dom = parse_html_chunked(html);
        let scope = parse_scope_prelude("(.card) to (.nested)").expect("scope");

        assert!(element_in_scope(&dom, slot_by_id(&dom, "root"), &scope));
        assert!(element_in_scope(&dom, slot_by_id(&dom, "inside"), &scope));
        assert!(!element_in_scope(&dom, slot_by_id(&dom, "hole"), &scope));
        assert!(!element_in_scope(
            &dom,
            slot_by_id(&dom, "excluded"),
            &scope
        ));
        assert!(!element_in_scope(&dom, slot_by_id(&dom, "outside"), &scope));
    }
}

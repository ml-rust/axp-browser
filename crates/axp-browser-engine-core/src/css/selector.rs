//! Shared complex CSS selector parser, specificity calculator, and `SlabDom` matcher.

use cssparser::{ParseError, Parser, Token};

/// Maximum nesting depth for functional pseudo-classes (`:is`, `:where`, `:not`).
pub(crate) const MAX_SELECTOR_DEPTH: usize = 16;

/// Comma-separated list of complex CSS selectors.
#[derive(Debug, Clone, Default)]
pub(crate) struct SelectorList {
    pub(crate) selectors: Vec<Selector>,
}

/// Combinator linking two adjacent compound selectors from left to right.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Combinator {
    Descendant,
    Child,
    NextSibling,
    SubsequentSibling,
}

/// Attribute selector matching operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AttrOp {
    Exists,
    Equals,
    Includes,
    DashMatch,
    Prefix,
    Suffix,
    Substring,
}

/// Attribute selector predicate.
#[derive(Debug, Clone)]
pub(crate) struct AttrSelector {
    pub(crate) name: String,
    pub(crate) op: AttrOp,
    pub(crate) value: Option<String>,
    pub(crate) case_insensitive: bool,
}

/// Relative selector inside `:has(...)` carrying its leading combinator.
#[derive(Debug, Clone)]
pub(crate) struct RelativeSelector {
    pub(crate) leading_combinator: Combinator,
    pub(crate) selector: Selector,
}

/// Supported CSS pseudo-class predicates.
#[derive(Debug, Clone)]
pub(crate) enum PseudoClass {
    Is(Vec<Selector>),
    Where(Vec<Selector>),
    Not(Vec<Selector>),
    Has(Vec<RelativeSelector>),
    Root,
    Scope,
    FirstChild,
    LastChild,
    OnlyChild,
    FirstOfType,
    LastOfType,
    OnlyOfType,
    Empty,
    NthChild(i32, i32),
    NthLastChild(i32, i32),
    NthOfType(i32, i32),
    NthLastOfType(i32, i32),
    Lang(String),
    Enabled,
    Disabled,
    Indeterminate,
    Hover,
    Focus,
    Active,
    Checked,
    PlaceholderShown,
    /// `:popover-open` — matches an element currently shown as a popover.
    PopoverOpen,
}

/// Single compound selector matching one element.
#[derive(Debug, Clone, Default)]
pub(crate) struct CompoundSelector {
    pub(crate) tag: Option<String>,
    pub(crate) id: Option<String>,
    pub(crate) classes: Vec<String>,
    pub(crate) attrs: Vec<AttrSelector>,
    pub(crate) pseudos: Vec<PseudoClass>,
    pub(crate) never_match: bool,
    pub(crate) is_after_pseudo: bool,
}

/// Complex selector stored right-to-left for direct matching against a candidate element.
#[derive(Debug, Clone)]
pub(crate) struct Selector {
    pub(crate) subject: CompoundSelector,
    /// `(combinator, compound)` steps moving right-to-left from `subject`.
    pub(crate) links: Vec<(Combinator, CompoundSelector)>,
    /// CSS specificity tuple `(id_count, class_attr_pseudo_count, tag_count)`.
    pub(crate) specificity: (u32, u32, u32),
    /// True when the subject targets the `::after` / `:after` pseudo-element.
    pub(crate) is_after_pseudo: bool,
}

/// Parse a comma-separated CSS selector list, skipping invalid entries.
#[cfg(test)]
use super::selector_match::matches_selector_str;
pub(crate) use super::selector_match::{selector_list_matches, selector_list_matches_with_scope};

pub(crate) fn parse_selector_list(src: &str) -> SelectorList {
    let mut selectors = Vec::new();
    for raw in split_selector_list(src) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(sel) = parse_selector(trimmed, 0) {
            selectors.push(sel);
        }
    }
    SelectorList { selectors }
}

/// Parse a comma-separated CSS selector list strictly for DOM APIs.
pub(crate) fn parse_selector_list_strict(src: &str) -> Result<SelectorList, ()> {
    let trimmed = src.trim();
    if trimmed.is_empty() {
        return Err(());
    }
    let mut selectors = Vec::new();
    for raw in split_selector_list(trimmed) {
        let part = raw.trim();
        if part.is_empty() {
            return Err(());
        }
        selectors.push(parse_selector(part, 0).ok_or(())?);
    }
    if selectors.is_empty() {
        return Err(());
    }
    Ok(SelectorList { selectors })
}

fn split_selector_list(src: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut bracket_depth = 0usize;
    let mut paren_depth = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;

    for (idx, ch) in src.char_indices() {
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
            '[' => bracket_depth = bracket_depth.saturating_add(1),
            ']' => bracket_depth = bracket_depth.saturating_sub(1),
            '(' => paren_depth = paren_depth.saturating_add(1),
            ')' => paren_depth = paren_depth.saturating_sub(1),
            ',' if bracket_depth == 0 && paren_depth == 0 => {
                parts.push(&src[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    parts.push(&src[start..]);
    parts
}

fn add_spec(a: (u32, u32, u32), b: (u32, u32, u32)) -> (u32, u32, u32) {
    (
        a.0.saturating_add(b.0),
        a.1.saturating_add(b.1),
        a.2.saturating_add(b.2),
    )
}

fn max_list_spec(list: &[Selector]) -> (u32, u32, u32) {
    list.iter()
        .map(|s| s.specificity)
        .max()
        .unwrap_or((0, 0, 0))
}

fn parse_selector(src: &str, depth: usize) -> Option<Selector> {
    if depth > MAX_SELECTOR_DEPTH {
        return None;
    }
    let mut parser = Parser::new(src);
    let mut parts: Vec<(Option<Combinator>, CompoundSelector)> = Vec::new();
    let mut current = CompoundSelector::default();
    let mut has_part = false;
    let mut pending_comb: Option<Combinator> = None;
    let mut spec = (0u32, 0u32, 0u32);

    while let Ok(tok) = parser.next_including_whitespace() {
        let delta = match tok {
            Token::WhiteSpace(_) => {
                if has_part && pending_comb.is_none() {
                    pending_comb = Some(Combinator::Descendant);
                }
                continue;
            }
            Token::Delim('>') => {
                pending_comb = upgrade_combinator(has_part, pending_comb, Combinator::Child)?;
                continue;
            }
            Token::Delim('+') => {
                pending_comb = upgrade_combinator(has_part, pending_comb, Combinator::NextSibling)?;
                continue;
            }
            Token::Delim('~') => {
                pending_comb =
                    upgrade_combinator(has_part, pending_comb, Combinator::SubsequentSibling)?;
                continue;
            }
            Token::Ident(tag) => {
                if has_part && pending_comb.is_none() {
                    return None;
                }
                flush_pending(&mut pending_comb, &mut parts, &mut current, &mut has_part);
                current.tag = Some(tag.to_ascii_lowercase());
                (0, 0, 1)
            }
            Token::Delim('*') => {
                flush_pending(&mut pending_comb, &mut parts, &mut current, &mut has_part);
                (0, 0, 0)
            }
            Token::IDHash(id) | Token::Hash(id) => {
                flush_pending(&mut pending_comb, &mut parts, &mut current, &mut has_part);
                current.id = Some(id.to_string());
                (1, 0, 0)
            }
            Token::Delim('.') => {
                flush_pending(&mut pending_comb, &mut parts, &mut current, &mut has_part);
                let Ok(Token::Ident(cls)) = parser.next_including_whitespace() else {
                    return None;
                };
                current.classes.push(cls.to_string());
                (0, 1, 0)
            }
            Token::SquareBracketBlock => {
                flush_pending(&mut pending_comb, &mut parts, &mut current, &mut has_part);
                let parsed = parser
                    .parse_nested_block(parse_attr_selector)
                    .ok()
                    .flatten()?;
                current.attrs.push(parsed);
                (0, 1, 0)
            }
            Token::Colon => {
                flush_pending(&mut pending_comb, &mut parts, &mut current, &mut has_part);
                parse_pseudo_selector(&mut parser, &mut current, depth)?
            }
            _ => return None,
        };
        spec = add_spec(spec, delta);
        has_part = true;
    }

    if matches!(
        pending_comb,
        Some(Combinator::Child | Combinator::NextSibling | Combinator::SubsequentSibling)
    ) {
        return None;
    }
    if has_part {
        parts.push((None, current));
    }
    let (_, subject) = parts.pop()?;
    let is_after_pseudo = subject.is_after_pseudo;
    let mut links = Vec::with_capacity(parts.len());
    for (comb_opt, mut compound) in parts.into_iter().rev() {
        if compound.is_after_pseudo {
            compound.never_match = true;
        }
        links.push((comb_opt.unwrap_or(Combinator::Descendant), compound));
    }
    Some(Selector {
        subject,
        links,
        specificity: spec,
        is_after_pseudo,
    })
}

fn flush_pending(
    pending_comb: &mut Option<Combinator>,
    parts: &mut Vec<(Option<Combinator>, CompoundSelector)>,
    current: &mut CompoundSelector,
    has_part: &mut bool,
) {
    if let Some(comb) = pending_comb.take() {
        parts.push((Some(comb), std::mem::take(current)));
        *has_part = false;
    }
}

fn upgrade_combinator(
    has_part: bool,
    pending_comb: Option<Combinator>,
    comb: Combinator,
) -> Option<Option<Combinator>> {
    if !has_part
        || matches!(
            pending_comb,
            Some(Combinator::Child | Combinator::NextSibling | Combinator::SubsequentSibling)
        )
    {
        return None;
    }
    Some(Some(comb))
}

fn parse_attr_selector(parser: &mut Parser<'_>) -> Result<Option<AttrSelector>, ParseError<()>> {
    parser.skip_whitespace();
    let name = match parser.next()? {
        Token::Ident(n) => n.to_ascii_lowercase(),
        _ => return Ok(None),
    };
    parser.skip_whitespace();
    let op = match parser.next() {
        Err(_) => {
            if parser.expect_exhausted().is_err() {
                return Ok(None);
            }
            return Ok(Some(AttrSelector {
                name,
                op: AttrOp::Exists,
                value: None,
                case_insensitive: false,
            }));
        }
        Ok(Token::Delim('=')) => AttrOp::Equals,
        Ok(Token::IncludeMatch) => AttrOp::Includes,
        Ok(Token::DashMatch) => AttrOp::DashMatch,
        Ok(Token::PrefixMatch) => AttrOp::Prefix,
        Ok(Token::SuffixMatch) => AttrOp::Suffix,
        Ok(Token::SubstringMatch) => AttrOp::Substring,
        Ok(_) => return Ok(None),
    };
    parser.skip_whitespace();
    let value = match parser.next() {
        Ok(Token::Ident(v)) | Ok(Token::QuotedString(v)) => v.to_string(),
        _ => return Ok(None),
    };
    parser.skip_whitespace();
    let case_insensitive = match parser.next() {
        Ok(Token::Ident(flag)) if flag.eq_ignore_ascii_case("i") => true,
        Ok(Token::Ident(flag)) if flag.eq_ignore_ascii_case("s") => false,
        Err(_) => false,
        Ok(_) => return Ok(None),
    };
    Ok(Some(AttrSelector {
        name,
        op,
        value: Some(value),
        case_insensitive,
    }))
}

fn parse_pseudo_selector(
    parser: &mut Parser<'_>,
    current: &mut CompoundSelector,
    depth: usize,
) -> Option<(u32, u32, u32)> {
    let fn_name = match parser.next_including_whitespace() {
        Ok(Token::Colon) => None,
        Ok(Token::Ident(name)) => {
            let lower = name.to_ascii_lowercase();
            return parse_simple_pseudo(&lower, current);
        }
        Ok(Token::Function(name)) => Some(name.to_ascii_lowercase()),
        _ => return None,
    };
    if let Some(name) = fn_name {
        return parse_functional_pseudo(&name, parser, current, depth);
    }
    // Track `::after` for generated-content whitespace collapsing; other pseudo-elements never match.
    match parser.next_including_whitespace() {
        Ok(Token::Ident(name)) if name.eq_ignore_ascii_case("after") => {
            current.is_after_pseudo = true;
        }
        Ok(Token::Ident(_)) => {
            current.never_match = true;
        }
        Ok(Token::Function(_)) => {
            current.never_match = true;
            let _ = parser.parse_nested_block(|nested| {
                while nested.next().is_ok() {}
                Ok::<_, ParseError<()>>(())
            });
        }
        _ => return None,
    }
    Some((0, 0, 1))
}

fn parse_simple_pseudo(name: &str, current: &mut CompoundSelector) -> Option<(u32, u32, u32)> {
    let pseudo = match name {
        "root" => PseudoClass::Root,
        "scope" => PseudoClass::Scope,
        "first-child" => PseudoClass::FirstChild,
        "last-child" => PseudoClass::LastChild,
        "only-child" => PseudoClass::OnlyChild,
        "first-of-type" => PseudoClass::FirstOfType,
        "last-of-type" => PseudoClass::LastOfType,
        "only-of-type" => PseudoClass::OnlyOfType,
        "empty" => PseudoClass::Empty,
        "enabled" => PseudoClass::Enabled,
        "disabled" => PseudoClass::Disabled,
        "indeterminate" => PseudoClass::Indeterminate,
        "hover" => PseudoClass::Hover,
        "focus" => PseudoClass::Focus,
        "active" => PseudoClass::Active,
        "checked" => PseudoClass::Checked,
        "placeholder-shown" => PseudoClass::PlaceholderShown,
        "popover-open" => PseudoClass::PopoverOpen,
        "after" => {
            current.is_after_pseudo = true;
            return Some((0, 0, 1));
        }
        _ => {
            current.never_match = true;
            return Some((0, 1, 0));
        }
    };
    current.pseudos.push(pseudo);
    Some((0, 1, 0))
}

fn parse_functional_pseudo(
    name: &str,
    parser: &mut Parser<'_>,
    current: &mut CompoundSelector,
    depth: usize,
) -> Option<(u32, u32, u32)> {
    let raw_inner = parser
        .parse_nested_block(|nested| {
            let start = nested.position();
            while nested.next().is_ok() {}
            Ok::<_, ParseError<()>>(nested.slice_from(start).to_owned())
        })
        .ok()?;
    match name {
        "is" | "where" | "not" => {
            if depth >= MAX_SELECTOR_DEPTH {
                return None;
            }
            let mut nested_sels = Vec::new();
            for raw in split_selector_list(&raw_inner) {
                let part = raw.trim();
                if part.is_empty() {
                    continue;
                }
                nested_sels.push(parse_selector(part, depth + 1)?);
            }
            if nested_sels.is_empty() {
                return None;
            }
            let spec = if name == "where" {
                (0, 0, 0)
            } else {
                max_list_spec(&nested_sels)
            };
            let pseudo = match name {
                "is" => PseudoClass::Is(nested_sels),
                "where" => PseudoClass::Where(nested_sels),
                _ => PseudoClass::Not(nested_sels),
            };
            current.pseudos.push(pseudo);
            Some(spec)
        }
        "has" => {
            if depth >= MAX_SELECTOR_DEPTH {
                return None;
            }
            let mut rel_sels = Vec::new();
            for raw in split_selector_list(&raw_inner) {
                let part = raw.trim();
                if part.is_empty() {
                    continue;
                }
                let (leading, body) = if let Some(rest) = part.strip_prefix('>') {
                    (Combinator::Child, rest.trim())
                } else if let Some(rest) = part.strip_prefix('+') {
                    (Combinator::NextSibling, rest.trim())
                } else if let Some(rest) = part.strip_prefix('~') {
                    (Combinator::SubsequentSibling, rest.trim())
                } else {
                    (Combinator::Descendant, part)
                };
                rel_sels.push(RelativeSelector {
                    leading_combinator: leading,
                    selector: parse_selector(body, depth + 1)?,
                });
            }
            if rel_sels.is_empty() {
                return None;
            }
            let spec = rel_sels
                .iter()
                .map(|r| r.selector.specificity)
                .max()
                .unwrap_or((0, 0, 0));
            current.pseudos.push(PseudoClass::Has(rel_sels));
            Some(spec)
        }
        "nth-child" | "nth-last-child" | "nth-of-type" | "nth-last-of-type" => {
            let (a, b) = parse_an_plus_b(&raw_inner)?;
            let pseudo = match name {
                "nth-child" => PseudoClass::NthChild(a, b),
                "nth-last-child" => PseudoClass::NthLastChild(a, b),
                "nth-of-type" => PseudoClass::NthOfType(a, b),
                _ => PseudoClass::NthLastOfType(a, b),
            };
            current.pseudos.push(pseudo);
            Some((0, 1, 0))
        }
        "lang" => {
            let lang = parse_lang_arg(&raw_inner)?;
            current.pseudos.push(PseudoClass::Lang(lang));
            Some((0, 1, 0))
        }
        _ => {
            current.never_match = true;
            Some((0, 1, 0))
        }
    }
}

fn parse_lang_arg(raw: &str) -> Option<String> {
    let mut parser = Parser::new(raw);
    parser.skip_whitespace();
    let tag = match parser.next() {
        Ok(Token::Ident(s)) | Ok(Token::QuotedString(s)) => s.to_owned(),
        _ => return None,
    };
    parser.skip_whitespace();
    if parser.expect_exhausted().is_err() || tag.is_empty() {
        return None;
    }
    Some(tag.to_string())
}

fn parse_an_plus_b(raw: &str) -> Option<(i32, i32)> {
    let s: String = raw
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if s.is_empty() {
        return None;
    }
    if s == "odd" {
        return Some((2, 1));
    }
    if s == "even" {
        return Some((2, 0));
    }
    if let Some((a_part, b_part)) = s.split_once('n') {
        let a = match a_part {
            "" | "+" => 1,
            "-" => -1,
            num => num.parse::<i32>().ok()?,
        };
        let b = if b_part.is_empty() {
            0
        } else {
            b_part.parse::<i32>().ok()?
        };
        return Some((a, b));
    }
    Some((0, s.parse::<i32>().ok()?))
}

pub(super) fn is_placeholder_shown(dom: &crate::dom::SlabDom, slot: &crate::dom::NodeSlot) -> bool {
    let Some(tag) = slot.tag() else {
        return false;
    };
    if !slot.attr("placeholder").is_some_and(|p| !p.is_empty()) {
        return false;
    }
    if tag.eq_ignore_ascii_case("input") {
        let non_text = slot.attr("type").is_some_and(|t| {
            matches!(
                t.to_ascii_lowercase().as_str(),
                "hidden"
                    | "checkbox"
                    | "radio"
                    | "button"
                    | "submit"
                    | "reset"
                    | "file"
                    | "image"
                    | "range"
                    | "color"
            )
        });
        if non_text {
            return false;
        }
        return slot
            .value
            .as_deref()
            .or_else(|| slot.attr("value"))
            .is_none_or(str::is_empty);
    }
    if tag.eq_ignore_ascii_case("textarea") {
        if let Some(val) = slot.value.as_deref().or_else(|| slot.attr("value")) {
            return val.is_empty();
        }
        return slot.children.iter().all(|&cid| {
            dom.get(cid).is_none_or(|c| match &c.kind {
                crate::dom::NodeKind::Text(t) | crate::dom::NodeKind::CDataSection(t) => {
                    t.is_empty()
                }
                _ => true,
            })
        });
    }
    false
}

#[cfg(test)]
mod tests {
    use crate::dom::{SlabDom, parse_html_chunked};

    use super::*;

    fn slot_by_id(dom: &SlabDom, id: &str) -> u32 {
        for idx in 0..dom.len() as u32 {
            if let Some(slot) = dom.get(idx)
                && slot.attr("id") == Some(id)
            {
                return idx;
            }
        }
        panic!("missing element id={id}");
    }

    #[test]
    fn combinators_match_accurately() {
        let html = r#"<div id="root">
            <section id="sec">
                <p id="p1" class="a">one</p>
                <span id="s1">two</span>
                <p id="p2" class="b">three</p>
                <div id="nested"><p id="p3" class="a">four</p></div>
            </section>
        </div>"#;
        let dom = parse_html_chunked(html);
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "p1"), "#sec > p"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "p3"), "#sec > p"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "p3"), "#sec p"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "s1"), "p + span"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "p2"), "p + p"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "p2"), "p.a ~ p.b"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "p1"), "p.a ~ p.b"),
            Ok(false)
        );
    }

    #[test]
    fn attribute_operators_and_case_flags() {
        let html = r#"<a id="link"
            href="https://Example.COM/docs/guide.pdf"
            lang="en-US"
            rel="noopener noreferrer"
            data-code="ABC-123"
            data-empty="">x</a>"#;
        let dom = parse_html_chunked(html);
        let id = slot_by_id(&dom, "link");
        assert_eq!(matches_selector_str(&dom, id, "[href]"), Ok(true));
        assert_eq!(matches_selector_str(&dom, id, "[missing]"), Ok(false));
        assert_eq!(matches_selector_str(&dom, id, "[lang|=\"en\"]"), Ok(true));
        assert_eq!(matches_selector_str(&dom, id, "[lang|=\"fr\"]"), Ok(false));
        assert_eq!(
            matches_selector_str(&dom, id, "[rel~=\"noopener\"]"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, id, "[rel~=\"noopen\"]"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, id, "[href^=\"https://\"]"),
            Ok(true)
        );
        assert_eq!(matches_selector_str(&dom, id, "[href$=\".pdf\"]"), Ok(true));
        assert_eq!(
            matches_selector_str(&dom, id, "[href*=\"example.com\" i]"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, id, "[href*=\"example.com\" s]"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, id, "[data-code=\"abc-123\" i]"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, id, "[data-empty=\"\"]"),
            Ok(true)
        );
    }

    #[test]
    fn pseudo_classes_and_specificity() {
        let html = r#"<ul id="list">
            <li id="i1" class="lead">1</li>
            <li id="i2">2</li>
            <li id="i3" class="skip">3</li>
            <li id="i4"></li>
        </ul>"#;
        let dom = parse_html_chunked(html);
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "i1"), "li:first-child"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "i2"), "li:first-child"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "i4"), "li:last-child"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "i4"), "li:empty"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "i2"), "li:empty"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "i1"), "li:nth-child(odd)"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "i2"), "li:nth-child(even)"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "i3"), "li:nth-child(2n+1)"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "i1"), ":is(.lead, #i4)"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "i2"), ":where(.lead, #i4)"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "i2"), "li:not(.skip)"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "i3"), "li:not(.skip)"),
            Ok(false)
        );

        let is_sel = parse_selector_list(":is(#a, .b, div)").selectors;
        assert_eq!(is_sel[0].specificity, (1, 0, 0));
        let where_sel = parse_selector_list(":where(#a, .b, div)").selectors;
        assert_eq!(where_sel[0].specificity, (0, 0, 0));
        let not_sel = parse_selector_list("li:not(.skip, #x)").selectors;
        assert_eq!(not_sel[0].specificity, (1, 0, 1));
    }

    #[test]
    fn has_relational_selector_matches_descendants_children_and_siblings() {
        let html = r#"<div id="wrap">
            <article id="card"><h2 id="title">Hi</h2><div id="body"><img id="pic" /></div></article>
            <p id="after-card" class="lead">next</p>
            <span id="later">later</span>
            <article id="empty-card"><p>text only</p></article>
        </div>"#;
        let dom = parse_html_chunked(html);
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "card"), "article:has(img)"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "card"), "article:has(> h2)"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "card"), "article:has(> img)"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "card"), "article:has(+ p.lead)"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "card"), "article:has(~ span#later)"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "empty-card"), "article:has(img)"),
            Ok(false)
        );
    }

    #[test]
    fn deep_selector_nesting_hits_depth_cap() {
        let mut deep = String::new();
        for _ in 0..(MAX_SELECTOR_DEPTH + 4) {
            deep.push_str(":is(");
        }
        deep.push_str("div");
        for _ in 0..(MAX_SELECTOR_DEPTH + 4) {
            deep.push(')');
        }
        assert!(parse_selector_list_strict(&deep).is_err());
    }

    #[test]
    fn rejects_malformed_selectors() {
        assert!(parse_selector_list_strict("div > > p").is_err());
        assert!(parse_selector_list_strict("div + ~ p").is_err());
        assert!(parse_selector_list_strict("[href foo bar]").is_err());
        assert!(parse_selector_list_strict(":is()").is_err());
        assert!(parse_selector_list_strict(":where( , )").is_err());
        assert!(parse_selector_list_strict(":not()").is_err());
        assert!(parse_selector_list_strict(".a[x]div").is_err());
    }

    #[test]
    fn matching_step_budget_prevents_exponential_backtracking() {
        let mut html = String::new();
        for _ in 0..24 {
            html.push_str("<div>");
        }
        html.push_str("<span id=\"t\"></span>");
        for _ in 0..24 {
            html.push_str("</div>");
        }
        let dom = parse_html_chunked(&html);
        let sel = "a div div div div div div div span";
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "t"), sel),
            Ok(false)
        );
    }

    #[test]
    fn root_and_detached_elements_do_not_match_structural_child_pseudos() {
        let mut dom = parse_html_chunked(r#"<html><body><div id="only"></div></body></html>"#);
        let html_slot = (0..dom.len() as u32)
            .find(|&idx| dom.get(idx).and_then(|s| s.tag()) == Some("html"))
            .expect("html element");
        assert_eq!(
            matches_selector_str(&dom, html_slot, ":first-child"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, html_slot, ":last-child"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, html_slot, ":only-child"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, html_slot, ":first-of-type"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, html_slot, ":nth-child(1)"),
            Ok(false)
        );
        assert_eq!(matches_selector_str(&dom, html_slot, ":root"), Ok(true));

        let detached = dom.alloc_slot(
            crate::dom::NodeKind::Element {
                tag: "div".to_owned(),
            },
            Vec::new(),
        );
        assert_eq!(
            matches_selector_str(&dom, detached, ":first-child"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, detached, ":last-child"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, detached, ":only-child"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "only"), ":only-child"),
            Ok(true)
        );
    }

    #[test]
    fn of_type_and_nth_last_structural_pseudos() {
        let html = r#"<div id="box">
            <p id="p1">1</p>
            <span id="s1">a</span>
            <p id="p2">2</p>
            <p id="p3">3</p>
        </div>"#;
        let dom = parse_html_chunked(html);
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "p1"), "p:first-of-type"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "p2"), "p:first-of-type"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "p3"), "p:last-of-type"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "s1"), "span:only-of-type"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "p1"), "p:only-of-type"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "s1"), ":only-child"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "p2"), "p:nth-last-child(2)"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "p2"), "p:nth-of-type(2)"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "p1"), "p:nth-last-of-type(3)"),
            Ok(true)
        );
    }

    #[test]
    fn lang_pseudo_matches_prefix_and_ancestors() {
        let html = r#"<div lang="en-GB">
            <p id="gb">hello</p>
            <span id="fr" lang="fr">bonjour</span>
            <em id="none" lang="">?</em>
        </div>"#;
        let dom = parse_html_chunked(html);
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "gb"), ":lang(en)"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "gb"), r#":lang("EN-gb")"#),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "gb"), ":lang(e)"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "fr"), ":lang(fr)"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "fr"), ":lang(en)"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "none"), ":lang(en)"),
            Ok(false)
        );
    }

    #[test]
    fn enabled_and_disabled_match_form_controls_only() {
        let html = r#"<div>
            <div id="plain"></div>
            <input id="inp-en" type="text" />
            <input id="inp-dis" type="text" disabled />
            <button id="btn-en">ok</button>
            <fieldset disabled>
                <legend><input id="in-legend" type="text" /></legend>
                <button id="in-fs">nope</button>
            </fieldset>
        </div>"#;
        let dom = parse_html_chunked(html);
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "plain"), ":enabled"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "plain"), ":disabled"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "inp-en"), ":enabled"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "inp-en"), ":disabled"),
            Ok(false)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "inp-dis"), ":disabled"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "btn-en"), ":enabled"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "in-legend"), ":enabled"),
            Ok(true)
        );
        assert_eq!(
            matches_selector_str(&dom, slot_by_id(&dom, "in-fs"), ":disabled"),
            Ok(true)
        );
    }
}

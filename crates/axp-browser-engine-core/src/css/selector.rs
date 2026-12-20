//! Shared complex CSS selector parser, specificity calculator, and `SlabDom` matcher.

use cssparser::{ParseError, Parser, Token};

use crate::dom::{NO_NODE, NodeKind, NodeSlot, SlabDom};

/// Maximum nesting depth for functional pseudo-classes (`:is`, `:where`, `:not`).
pub(crate) const MAX_SELECTOR_DEPTH: usize = 16;

const MAX_MATCH_STEPS: usize = 4_096;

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

/// Supported CSS pseudo-class predicates.
#[derive(Debug, Clone)]
pub(crate) enum PseudoClass {
    Is(Vec<Selector>),
    Where(Vec<Selector>),
    Not(Vec<Selector>),
    FirstChild,
    LastChild,
    Empty,
    NthChild(i32, i32),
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
}

/// Complex selector stored right-to-left for direct matching against a candidate element.
#[derive(Debug, Clone)]
pub(crate) struct Selector {
    pub(crate) subject: CompoundSelector,
    /// `(combinator, compound)` steps moving right-to-left from `subject`.
    pub(crate) links: Vec<(Combinator, CompoundSelector)>,
    /// CSS specificity tuple `(id_count, class_attr_pseudo_count, tag_count)`.
    pub(crate) specificity: (u32, u32, u32),
}

/// Parse a comma-separated CSS selector list, skipping invalid entries.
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

/// Return `true` if `slot_idx` matches any selector in `list`.
pub(crate) fn selector_list_matches(dom: &SlabDom, slot_idx: u32, list: &SelectorList) -> bool {
    list.selectors
        .iter()
        .any(|sel| selector_matches_slot(dom, slot_idx, sel))
}

/// Return `true` if `slot_idx` matches a single complex `selector`.
pub(crate) fn selector_matches_slot(dom: &SlabDom, slot_idx: u32, selector: &Selector) -> bool {
    let mut remaining_steps = MAX_MATCH_STEPS;
    selector_matches_at_depth(dom, slot_idx, selector, 0, &mut remaining_steps)
}

/// Parse `selector` and test whether `slot_idx` matches it.
pub(crate) fn matches_selector_str(
    dom: &SlabDom,
    slot_idx: u32,
    selector: &str,
) -> Result<bool, ()> {
    let list = parse_selector_list_strict(selector)?;
    Ok(selector_list_matches(dom, slot_idx, &list))
}

fn take_step(remaining_steps: &mut usize) -> bool {
    if *remaining_steps == 0 {
        return false;
    }
    *remaining_steps -= 1;
    true
}

fn selector_matches_at_depth(
    dom: &SlabDom,
    slot_idx: u32,
    selector: &Selector,
    depth: usize,
    remaining_steps: &mut usize,
) -> bool {
    if depth > MAX_SELECTOR_DEPTH || !take_step(remaining_steps) {
        return false;
    }
    let Some(slot) = dom.get(slot_idx) else {
        return false;
    };
    compound_matches(dom, slot, &selector.subject, depth, remaining_steps)
        && match_links(dom, slot_idx, &selector.links, depth, remaining_steps)
}

fn match_links(
    dom: &SlabDom,
    current_slot: u32,
    links: &[(Combinator, CompoundSelector)],
    depth: usize,
    remaining_steps: &mut usize,
) -> bool {
    if !take_step(remaining_steps) {
        return false;
    }
    let Some(((combinator, compound), rest)) = links.split_first() else {
        return true;
    };
    let step_fn = match combinator {
        Combinator::Descendant | Combinator::Child => parent_element_slot,
        Combinator::NextSibling | Combinator::SubsequentSibling => prev_element_sibling,
    };
    if matches!(combinator, Combinator::Child | Combinator::NextSibling) {
        let Some(adj_idx) = step_fn(dom, current_slot) else {
            return false;
        };
        return dom.get(adj_idx).is_some_and(|adj_slot| {
            compound_matches(dom, adj_slot, compound, depth, remaining_steps)
                && match_links(dom, adj_idx, rest, depth, remaining_steps)
        });
    }
    let mut cur = step_fn(dom, current_slot);
    while let Some(cur_idx) = cur {
        if !take_step(remaining_steps) {
            return false;
        }
        let Some(cur_slot) = dom.get(cur_idx) else {
            return false;
        };
        if compound_matches(dom, cur_slot, compound, depth, remaining_steps)
            && match_links(dom, cur_idx, rest, depth, remaining_steps)
        {
            return true;
        }
        cur = step_fn(dom, cur_idx);
    }
    false
}

fn parent_element_slot(dom: &SlabDom, slot_idx: u32) -> Option<u32> {
    let slot = dom.get(slot_idx)?;
    if slot.parent == NO_NODE {
        return None;
    }
    let parent = dom.get(slot.parent)?;
    matches!(parent.kind, NodeKind::Element { .. }).then_some(parent.slot_index)
}

fn prev_element_sibling(dom: &SlabDom, slot_idx: u32) -> Option<u32> {
    let slot = dom.get(slot_idx)?;
    if slot.parent == NO_NODE {
        return None;
    }
    let parent = dom.get(slot.parent)?;
    if matches!(parent.kind, NodeKind::Document) {
        return None;
    }
    let pos = parent.children.iter().position(|&c| c == slot_idx)?;
    parent.children[..pos]
        .iter()
        .rev()
        .find(|&&cand| {
            dom.get(cand)
                .is_some_and(|s| matches!(s.kind, NodeKind::Element { .. }))
        })
        .copied()
}

fn compound_matches(
    dom: &SlabDom,
    slot: &NodeSlot,
    compound: &CompoundSelector,
    depth: usize,
    remaining_steps: &mut usize,
) -> bool {
    if compound.never_match {
        return false;
    }
    let Some(tag) = slot.tag() else {
        return false;
    };
    if let Some(ref want_tag) = compound.tag
        && !tag.eq_ignore_ascii_case(want_tag)
    {
        return false;
    }
    if let Some(ref want_id) = compound.id
        && slot.attr("id") != Some(want_id.as_str())
    {
        return false;
    }
    if !compound.classes.is_empty() {
        let classes = slot.attr("class").unwrap_or_default();
        for want_cls in &compound.classes {
            if !classes.split_ascii_whitespace().any(|c| c == want_cls) {
                return false;
            }
        }
    }
    for attr in &compound.attrs {
        if !attr_matches(slot, attr) {
            return false;
        }
    }
    for pseudo in &compound.pseudos {
        if !pseudo_matches(dom, slot, pseudo, depth, remaining_steps) {
            return false;
        }
    }
    true
}

fn attr_matches(slot: &NodeSlot, attr: &AttrSelector) -> bool {
    let Some(actual) = slot.attr(&attr.name) else {
        return false;
    };
    if matches!(attr.op, AttrOp::Exists) {
        return true;
    }
    let Some(ref expected) = attr.value else {
        return false;
    };
    let eq = |a: &str, b: &str| {
        if attr.case_insensitive {
            a.eq_ignore_ascii_case(b)
        } else {
            a == b
        }
    };
    match attr.op {
        AttrOp::Exists => true,
        AttrOp::Equals => eq(actual, expected),
        AttrOp::Includes => actual.split_ascii_whitespace().any(|tok| eq(tok, expected)),
        AttrOp::DashMatch => {
            eq(actual, expected)
                || (actual.len() > expected.len()
                    && actual.as_bytes().get(expected.len()) == Some(&b'-')
                    && actual
                        .get(..expected.len())
                        .is_some_and(|head| eq(head, expected)))
        }
        AttrOp::Prefix => {
            !expected.is_empty()
                && actual
                    .get(..expected.len())
                    .is_some_and(|head| eq(head, expected))
        }
        AttrOp::Suffix => {
            !expected.is_empty()
                && actual
                    .len()
                    .checked_sub(expected.len())
                    .and_then(|start| actual.get(start..))
                    .is_some_and(|tail| eq(tail, expected))
        }
        AttrOp::Substring => {
            if expected.is_empty() {
                return false;
            }
            if attr.case_insensitive {
                actual
                    .to_ascii_lowercase()
                    .contains(&expected.to_ascii_lowercase())
            } else {
                actual.contains(expected.as_str())
            }
        }
    }
}

fn pseudo_matches(
    dom: &SlabDom,
    slot: &NodeSlot,
    pseudo: &PseudoClass,
    depth: usize,
    remaining_steps: &mut usize,
) -> bool {
    match pseudo {
        PseudoClass::Is(list) | PseudoClass::Where(list) => list.iter().any(|sel| {
            selector_matches_at_depth(dom, slot.slot_index, sel, depth + 1, remaining_steps)
        }),
        PseudoClass::Not(list) => !list.iter().any(|sel| {
            selector_matches_at_depth(dom, slot.slot_index, sel, depth + 1, remaining_steps)
        }),
        PseudoClass::FirstChild => sibling_element_index(dom, slot.slot_index) == Some((1, true)),
        PseudoClass::LastChild => {
            if sibling_element_index(dom, slot.slot_index).is_none() {
                return false;
            }
            is_last_element_child(dom, slot.slot_index)
        }
        PseudoClass::Empty => slot.children.iter().all(|&child_idx| {
            let Some(child) = dom.get(child_idx) else {
                return true;
            };
            match &child.kind {
                NodeKind::Comment(_) => true,
                NodeKind::Text(t) => t.is_empty(),
                NodeKind::Element { .. } | NodeKind::Document | NodeKind::ShadowRoot(_) => false,
            }
        }),
        PseudoClass::NthChild(a, b) => {
            let Some((idx, _)) = sibling_element_index(dom, slot.slot_index) else {
                return false;
            };
            matches_an_plus_b(idx, *a, *b)
        }
    }
}

fn sibling_element_index(dom: &SlabDom, slot_idx: u32) -> Option<(i32, bool)> {
    let slot = dom.get(slot_idx)?;
    if slot.parent == NO_NODE {
        return None;
    }
    let parent = dom.get(slot.parent)?;
    let mut index = 0i32;
    for &child_idx in &parent.children {
        if dom
            .get(child_idx)
            .is_some_and(|s| matches!(s.kind, NodeKind::Element { .. }))
        {
            index = index.saturating_add(1);
            if child_idx == slot_idx {
                return Some((index, index == 1));
            }
        }
    }
    None
}

fn is_last_element_child(dom: &SlabDom, slot_idx: u32) -> bool {
    let Some(slot) = dom.get(slot_idx) else {
        return false;
    };
    if slot.parent == NO_NODE {
        return false;
    }
    let Some(parent) = dom.get(slot.parent) else {
        return false;
    };
    for &child_idx in parent.children.iter().rev() {
        if dom
            .get(child_idx)
            .is_some_and(|s| matches!(s.kind, NodeKind::Element { .. }))
        {
            return child_idx == slot_idx;
        }
    }
    false
}

fn matches_an_plus_b(index: i32, a: i32, b: i32) -> bool {
    if a == 0 {
        return index == b;
    }
    let diff = index.saturating_sub(b);
    if diff == 0 {
        return true;
    }
    (diff % a == 0) && ((diff > 0) == (a > 0))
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
    let mut links = Vec::with_capacity(parts.len());
    for (comb_opt, compound) in parts.into_iter().rev() {
        links.push((comb_opt.unwrap_or(Combinator::Descendant), compound));
    }
    Some(Selector {
        subject,
        links,
        specificity: spec,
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
            return match lower.as_str() {
                "first-child" => {
                    current.pseudos.push(PseudoClass::FirstChild);
                    Some((0, 1, 0))
                }
                "last-child" => {
                    current.pseudos.push(PseudoClass::LastChild);
                    Some((0, 1, 0))
                }
                "empty" => {
                    current.pseudos.push(PseudoClass::Empty);
                    Some((0, 1, 0))
                }
                _ => {
                    current.never_match = true;
                    Some((0, 1, 0))
                }
            };
        }
        Ok(Token::Function(name)) => Some(name.to_ascii_lowercase()),
        _ => return None,
    };
    if let Some(name) = fn_name {
        return parse_functional_pseudo(&name, parser, current, depth);
    }
    // Pseudo-element (e.g. ::before) does not match real DOM elements.
    current.never_match = true;
    if let Ok(Token::Function(_)) = parser.next_including_whitespace() {
        let _ = parser.parse_nested_block(|nested| {
            while nested.next().is_ok() {}
            Ok::<_, ParseError<()>>(())
        });
    }
    Some((0, 0, 1))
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
        "nth-child" => {
            let (a, b) = parse_an_plus_b(&raw_inner)?;
            current.pseudos.push(PseudoClass::NthChild(a, b));
            Some((0, 1, 0))
        }
        _ => {
            current.never_match = true;
            Some((0, 1, 0))
        }
    }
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

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;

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
}

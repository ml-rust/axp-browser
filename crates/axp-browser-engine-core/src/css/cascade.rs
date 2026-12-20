//! UA defaults, selector matching, specificity sorting, and inheritance cascade.

use std::collections::HashMap;

use crate::dom::{NodeKind, NodeSlot, ShadowMode, SlabDom};

use super::parser::{apply_declaration, parse_declaration_list, parse_stylesheet};
use super::types::{
    CompoundSelector, ComputedStyle, Declaration, Display, InheritedFlags, Selector, StyleMap,
    StyleRule,
};

/// Compute cascaded styles for every live node in `dom`.
#[must_use]
pub fn compute_styles(dom: &SlabDom) -> StyleMap {
    let mut rules = Vec::new();
    let mut next_order = 0usize;
    let mut style_texts = Vec::new();
    collect_style_texts(dom, dom.document_slot(), &mut style_texts, 0);
    for css in style_texts {
        parse_stylesheet(&css, &mut rules, &mut next_order);
    }

    let mut styles: StyleMap = HashMap::with_capacity(dom.len().min(65_536));
    let mut ancestors: Vec<u32> = Vec::new();
    let root_style = ComputedStyle::default();
    walk_cascade(
        dom,
        dom.document_slot(),
        &root_style,
        &rules,
        &mut ancestors,
        &mut styles,
        0,
    );
    styles
}

fn collect_style_texts(dom: &SlabDom, slot_idx: u32, out: &mut Vec<String>, depth: usize) {
    if depth > 256 {
        return;
    }
    let Some(slot) = dom.get(slot_idx) else {
        return;
    };
    if slot
        .tag()
        .is_some_and(|tag| tag.eq_ignore_ascii_case("style"))
    {
        out.push(dom.text_content(slot_idx));
        return;
    }
    for &child in &slot.children {
        collect_style_texts(dom, child, out, depth.saturating_add(1));
    }
}

fn walk_cascade(
    dom: &SlabDom,
    slot_idx: u32,
    parent_style: &ComputedStyle,
    rules: &[StyleRule],
    ancestors: &mut Vec<u32>,
    out: &mut StyleMap,
    depth: usize,
) {
    if depth > 256 {
        return;
    }
    let Some(slot) = dom.get(slot_idx) else {
        return;
    };

    let style = match &slot.kind {
        NodeKind::Document | NodeKind::ShadowRoot(_) => ComputedStyle::default(),
        NodeKind::Comment(_) => {
            return;
        }
        NodeKind::Text(_) => {
            out.insert(
                slot_idx,
                ComputedStyle {
                    display: Display::Inline,
                    visibility: parent_style.visibility,
                    pointer_events_none: parent_style.pointer_events_none,
                    webkit_text_security: parent_style.webkit_text_security,
                    color: parent_style.color,
                    font_size: parent_style.font_size,
                    font_family: parent_style.font_family.clone(),
                    font_weight: parent_style.font_weight,
                    font_italic: parent_style.font_italic,
                    ..ComputedStyle::default()
                },
            );
            return;
        }
        NodeKind::Element { tag } => {
            resolve_element_style(dom, slot, tag, parent_style, rules, ancestors)
        }
    };

    let open_shadow = slot.shadow_root.filter(|&sr_slot| {
        dom.get(sr_slot)
            .is_some_and(|sr| matches!(sr.kind, NodeKind::ShadowRoot(ShadowMode::Open)))
    });
    if slot.children.is_empty() && open_shadow.is_none() {
        out.insert(slot_idx, style);
        return;
    }

    let child_parent = style.clone();
    out.insert(slot_idx, style);

    if matches!(slot.kind, NodeKind::Element { .. }) {
        ancestors.push(slot_idx);
        for &child in &slot.children {
            walk_cascade(
                dom,
                child,
                &child_parent,
                rules,
                ancestors,
                out,
                depth.saturating_add(1),
            );
        }
        ancestors.pop();
        if let Some(sr_slot) = open_shadow {
            walk_cascade(
                dom,
                sr_slot,
                &child_parent,
                rules,
                ancestors,
                out,
                depth.saturating_add(1),
            );
        }
    } else {
        for &child in &slot.children {
            walk_cascade(
                dom,
                child,
                &child_parent,
                rules,
                ancestors,
                out,
                depth.saturating_add(1),
            );
        }
    }
}

type MatchedRule<'a> = ((u32, u32, u32), usize, &'a [Declaration]);

fn resolve_element_style(
    dom: &SlabDom,
    slot: &NodeSlot,
    tag: &str,
    parent_style: &ComputedStyle,
    rules: &[StyleRule],
    ancestors: &[u32],
) -> ComputedStyle {
    let mut style = ua_default_style(tag, slot, parent_style);
    let mut flags = InheritedFlags::default();

    let mut important_sheet: Vec<&Declaration> = Vec::new();
    if !rules.is_empty() {
        let mut matched: Vec<MatchedRule<'_>> = Vec::new();
        for rule in rules {
            if selector_matches(dom, slot, ancestors, &rule.selector) {
                matched.push((rule.selector.specificity, rule.order, &rule.declarations));
            }
        }
        matched.sort_by_key(|(spec, order, _)| (*spec, *order));
        for (_, _, decls) in matched {
            for decl in decls {
                if decl.important {
                    important_sheet.push(decl);
                } else {
                    apply_cascaded_declaration(&mut style, &mut flags, &decl.property, &decl.value);
                }
            }
        }
    }

    let mut important_inline: Vec<Declaration> = Vec::new();
    if let Some(inline_css) = slot.attr("style") {
        let decls = parse_declaration_list(inline_css);
        for decl in decls {
            if decl.important {
                important_inline.push(decl);
            } else {
                apply_cascaded_declaration(&mut style, &mut flags, &decl.property, &decl.value);
            }
        }
    }

    for decl in important_sheet {
        apply_cascaded_declaration(&mut style, &mut flags, &decl.property, &decl.value);
    }
    for decl in important_inline {
        apply_cascaded_declaration(&mut style, &mut flags, &decl.property, &decl.value);
    }

    if !flags.visibility_set {
        style.visibility = parent_style.visibility;
    }
    if !flags.pointer_events_set {
        style.pointer_events_none = parent_style.pointer_events_none;
    }
    if !flags.text_security_set {
        style.webkit_text_security = parent_style.webkit_text_security;
    }
    if !flags.color_set {
        style.color = parent_style.color;
    }
    if !flags.font_size_set {
        style.font_size = parent_style.font_size;
    }
    style
}

fn apply_cascaded_declaration(
    style: &mut ComputedStyle,
    flags: &mut InheritedFlags,
    property: &str,
    value: &str,
) {
    match property {
        "font-family" => {
            if let Some(family) = parse_font_family_list(value) {
                style.font_family = Some(family);
            }
        }
        "font-weight" => {
            if let Some(weight) = parse_font_weight(value) {
                style.font_weight = weight;
            }
        }
        "font-style" => {
            if let Some(italic) = parse_font_style(value) {
                style.font_italic = italic;
            }
        }
        _ => apply_declaration(style, flags, property, value),
    }
}

fn parse_font_family_list(raw_val: &str) -> Option<String> {
    let mut families = Vec::new();
    for raw_part in raw_val.split(',') {
        let trimmed = raw_part.trim();
        let unquoted = trimmed
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .or_else(|| {
                trimmed
                    .strip_prefix('\'')
                    .and_then(|s| s.strip_suffix('\''))
            })
            .unwrap_or(trimmed)
            .trim();
        if !unquoted.is_empty() {
            families.push(unquoted);
        }
    }
    (!families.is_empty()).then(|| families.join(", "))
}

fn parse_font_weight(raw_val: &str) -> Option<u16> {
    let value = raw_val.trim();
    if value.eq_ignore_ascii_case("bold") || value.eq_ignore_ascii_case("bolder") {
        return Some(700);
    }
    if value.eq_ignore_ascii_case("normal") {
        return Some(400);
    }
    if value.eq_ignore_ascii_case("lighter") {
        return Some(300);
    }
    value
        .parse::<u16>()
        .ok()
        .filter(|weight| (100..=900).contains(weight))
}

fn parse_font_style(raw_val: &str) -> Option<bool> {
    let value = raw_val.split_ascii_whitespace().next()?;
    if value.eq_ignore_ascii_case("italic") || value.eq_ignore_ascii_case("oblique") {
        return Some(true);
    }
    if value.eq_ignore_ascii_case("normal") {
        return Some(false);
    }
    None
}

fn ua_default_style(tag: &str, slot: &NodeSlot, parent_style: &ComputedStyle) -> ComputedStyle {
    let display = match tag {
        "head" | "script" | "style" | "meta" | "link" | "title" | "noscript" | "template" => {
            Display::None
        }
        "dialog" => {
            if slot.attr("open").is_some() {
                Display::Block
            } else {
                Display::None
            }
        }
        "table" => Display::Table,
        "tr" => Display::TableRow,
        "td" | "th" => Display::TableCell,
        "span" | "a" | "em" | "strong" | "b" | "i" | "cite" | "var" | "code" | "label"
        | "small" | "sub" | "sup" | "input" | "button" | "textarea" | "select" => Display::Inline,
        _ => Display::Block,
    };
    let font_weight = match tag {
        "b" | "strong" | "th" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => 700,
        _ => parent_style.font_weight,
    };
    let font_italic = match tag {
        "i" | "em" | "cite" | "var" => true,
        _ => parent_style.font_italic,
    };
    ComputedStyle {
        display,
        font_family: parent_style.font_family.clone(),
        font_weight,
        font_italic,
        ..ComputedStyle::default()
    }
}

fn selector_matches(dom: &SlabDom, target: &NodeSlot, ancestors: &[u32], sel: &Selector) -> bool {
    let Some((last, rest)) = sel.compounds.split_last() else {
        return false;
    };
    if !compound_matches(target, last) {
        return false;
    }
    if rest.is_empty() {
        return true;
    }

    let mut anc_idx = ancestors.len();
    for compound in rest.iter().rev() {
        let mut matched = false;
        while anc_idx > 0 {
            anc_idx -= 1;
            if let Some(anc_slot) = dom.get(ancestors[anc_idx])
                && compound_matches(anc_slot, compound)
            {
                matched = true;
                break;
            }
        }
        if !matched {
            return false;
        }
    }
    true
}

fn compound_matches(slot: &NodeSlot, compound: &CompoundSelector) -> bool {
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
        let Some(actual) = slot.attr(&attr.name) else {
            return false;
        };
        if let Some(ref want_val) = attr.value
            && actual != want_val
        {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use crate::dom::parse_html_chunked;

    use super::*;

    fn find_slot_by_id(dom: &SlabDom, id: &str) -> u32 {
        for idx in 0..dom.len() as u32 {
            if let Some(slot) = dom.get(idx)
                && slot.attr("id") == Some(id)
            {
                return idx;
            }
        }
        panic!("missing element with id={id}");
    }

    fn first_text_child(dom: &SlabDom, parent_slot: u32) -> u32 {
        let slot = dom.get(parent_slot).expect("parent slot");
        for &child in &slot.children {
            if let Some(child_slot) = dom.get(child)
                && matches!(child_slot.kind, NodeKind::Text(_))
            {
                return child;
            }
        }
        panic!("missing text child under slot {parent_slot}");
    }

    #[test]
    fn stylesheet_and_inline_font_styles_cascade_and_inherit() {
        let html = r#"<!doctype html><html><head><style>
            .promo { font-family: 'Liberation Sans', sans-serif; font-weight: 700; font-style: italic; }
            .plain { font-weight: normal; font-style: normal; }
        </style></head><body>
            <div id="default">Plain</div>
            <div id="promo" class="promo"><span id="promo-child">Inherited</span></div>
            <div id="parent-inline" style="font-family: DejaVu Sans, serif; font-weight: bolder;">
                <span id="child-inline">From parent</span>
            </div>
            <strong id="ua-strong">Bold</strong>
            <em id="ua-em">Italic</em>
            <h2 id="ua-h2">Heading</h2>
            <cite id="ua-cite">Citation</cite>
            <strong id="override-strong" class="plain">Normal strong</strong>
            <em id="override-em" style="font-style: normal; font-weight: 600;">Normal em</em>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);

        let default_style = &styles[&find_slot_by_id(&dom, "default")];
        assert_eq!(default_style.font_family, None);
        assert_eq!(default_style.font_weight, 400);
        assert!(!default_style.font_italic);

        let promo_child = find_slot_by_id(&dom, "promo-child");
        let promo_text = first_text_child(&dom, promo_child);
        for slot in [find_slot_by_id(&dom, "promo"), promo_child, promo_text] {
            let st = &styles[&slot];
            assert_eq!(
                st.font_family.as_deref(),
                Some("Liberation Sans, sans-serif")
            );
            assert_eq!(st.font_weight, 700);
            assert!(st.font_italic);
        }

        let child_inline = &styles[&find_slot_by_id(&dom, "child-inline")];
        assert_eq!(
            child_inline.font_family.as_deref(),
            Some("DejaVu Sans, serif")
        );
        assert_eq!(child_inline.font_weight, 700);
        assert!(!child_inline.font_italic);

        assert_eq!(styles[&find_slot_by_id(&dom, "ua-strong")].font_weight, 700);
        assert!(!styles[&find_slot_by_id(&dom, "ua-strong")].font_italic);
        assert_eq!(styles[&find_slot_by_id(&dom, "ua-h2")].font_weight, 700);
        assert!(styles[&find_slot_by_id(&dom, "ua-em")].font_italic);
        assert_eq!(styles[&find_slot_by_id(&dom, "ua-em")].font_weight, 400);
        assert!(styles[&find_slot_by_id(&dom, "ua-cite")].font_italic);

        let override_strong = &styles[&find_slot_by_id(&dom, "override-strong")];
        assert_eq!(override_strong.font_weight, 400);

        let override_em = &styles[&find_slot_by_id(&dom, "override-em")];
        assert!(!override_em.font_italic);
        assert_eq!(override_em.font_weight, 600);
    }

    #[test]
    fn font_family_fallback_list_preserves_and_normalizes_candidates() {
        let html = r#"<!doctype html><html><head><style>
            #multi { font-family: "Missing Font", 'Liberation Sans', DejaVu Sans , sans-serif; }
            #single { font-family: 'Noto Sans'; }
        </style></head><body>
            <div id="multi">Multi</div>
            <div id="single">Single</div>
        </body></html>"#;
        let dom = parse_html_chunked(html);
        let styles = compute_styles(&dom);

        assert_eq!(
            styles[&find_slot_by_id(&dom, "multi")]
                .font_family
                .as_deref(),
            Some("Missing Font, Liberation Sans, DejaVu Sans, sans-serif")
        );
        assert_eq!(
            styles[&find_slot_by_id(&dom, "single")]
                .font_family
                .as_deref(),
            Some("Noto Sans")
        );
    }
}

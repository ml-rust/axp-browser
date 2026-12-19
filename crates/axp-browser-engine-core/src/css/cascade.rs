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
    let mut style = ua_default_style(tag, slot);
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
                    apply_declaration(&mut style, &mut flags, &decl.property, &decl.value);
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
                apply_declaration(&mut style, &mut flags, &decl.property, &decl.value);
            }
        }
    }

    for decl in important_sheet {
        apply_declaration(&mut style, &mut flags, &decl.property, &decl.value);
    }
    for decl in important_inline {
        apply_declaration(&mut style, &mut flags, &decl.property, &decl.value);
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

fn ua_default_style(tag: &str, slot: &NodeSlot) -> ComputedStyle {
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
        "span" | "a" | "em" | "strong" | "b" | "i" | "code" | "label" | "small" | "sub" | "sup"
        | "input" | "button" | "textarea" | "select" => Display::Inline,
        _ => Display::Block,
    };
    ComputedStyle {
        display,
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

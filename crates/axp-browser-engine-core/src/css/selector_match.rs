//! CSS selector matching engine over `SlabDom` with dynamic pseudo-class state.

use crate::dom::{NO_NODE, NodeKind, NodeSlot, SlabDom};

#[cfg(test)]
use super::selector::parse_selector_list_strict;
use super::selector::{
    AttrOp, AttrSelector, Combinator, CompoundSelector, MAX_SELECTOR_DEPTH, PseudoClass,
    RelativeSelector, Selector, SelectorList,
};
use super::types::InteractionState;

const MAX_MATCH_STEPS: usize = 4_096;

/// Return `true` if `slot_idx` matches any selector in `list`.
pub(crate) fn selector_list_matches(dom: &SlabDom, slot_idx: u32, list: &SelectorList) -> bool {
    list.selectors
        .iter()
        .any(|sel| selector_matches_slot(dom, slot_idx, sel))
}

/// Return `true` if `slot_idx` matches a single complex `selector`.
pub(crate) fn selector_matches_slot(dom: &SlabDom, slot_idx: u32, selector: &Selector) -> bool {
    let state = InteractionState::default();
    selector_matches_slot_with_state(dom, slot_idx, selector, &state)
}

/// Return `true` if `slot_idx` matches `selector` under `state`.
pub(crate) fn selector_matches_slot_with_state(
    dom: &SlabDom,
    slot_idx: u32,
    selector: &Selector,
    state: &InteractionState,
) -> bool {
    let mut remaining_steps = MAX_MATCH_STEPS;
    selector_matches_at_depth(dom, slot_idx, selector, state, 0, &mut remaining_steps)
}

/// Parse `selector` and test whether `slot_idx` matches it.
#[cfg(test)]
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
    state: &InteractionState,
    depth: usize,
    remaining_steps: &mut usize,
) -> bool {
    if depth > MAX_SELECTOR_DEPTH || !take_step(remaining_steps) {
        return false;
    }
    let Some(slot) = dom.get(slot_idx) else {
        return false;
    };
    compound_matches(dom, slot, &selector.subject, state, depth, remaining_steps)
        && match_links(
            dom,
            slot_idx,
            &selector.links,
            state,
            depth,
            remaining_steps,
        )
}

fn match_links(
    dom: &SlabDom,
    current_slot: u32,
    links: &[(Combinator, CompoundSelector)],
    state: &InteractionState,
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
            compound_matches(dom, adj_slot, compound, state, depth, remaining_steps)
                && match_links(dom, adj_idx, rest, state, depth, remaining_steps)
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
        if compound_matches(dom, cur_slot, compound, state, depth, remaining_steps)
            && match_links(dom, cur_idx, rest, state, depth, remaining_steps)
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
    let mut cur = slot.prev_sibling;
    while cur != NO_NODE {
        let s = dom.get(cur)?;
        if matches!(s.kind, NodeKind::Element { .. }) {
            return Some(cur);
        }
        cur = s.prev_sibling;
    }
    None
}

fn compound_matches(
    dom: &SlabDom,
    slot: &NodeSlot,
    compound: &CompoundSelector,
    state: &InteractionState,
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
        if !pseudo_matches(dom, slot, pseudo, state, depth, remaining_steps) {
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
                contains_ascii_case_insensitive(actual, expected)
            } else {
                actual.contains(expected.as_str())
            }
        }
    }
}

fn contains_ascii_case_insensitive(haystack: &str, needle: &str) -> bool {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() {
        return true;
    }
    if n.len() > h.len() {
        return false;
    }
    h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

fn is_same_or_ancestor(dom: &SlabDom, target_slot: Option<u32>, candidate: u32) -> bool {
    let Some(mut cur) = target_slot else {
        return false;
    };
    let mut steps = 0usize;
    while cur != NO_NODE && steps < 256 {
        if cur == candidate {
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

fn pseudo_matches(
    dom: &SlabDom,
    slot: &NodeSlot,
    pseudo: &PseudoClass,
    state: &InteractionState,
    depth: usize,
    remaining_steps: &mut usize,
) -> bool {
    match pseudo {
        PseudoClass::Is(list) | PseudoClass::Where(list) => list.iter().any(|sel| {
            selector_matches_at_depth(dom, slot.slot_index, sel, state, depth + 1, remaining_steps)
        }),
        PseudoClass::Not(list) => !list.iter().any(|sel| {
            selector_matches_at_depth(dom, slot.slot_index, sel, state, depth + 1, remaining_steps)
        }),
        PseudoClass::Has(rel_list) => rel_list.iter().any(|rel| {
            matches_has_relative(dom, slot.slot_index, rel, state, depth + 1, remaining_steps)
        }),
        PseudoClass::Root => {
            matches!(slot.kind, NodeKind::Element { .. })
                && slot.parent != NO_NODE
                && dom
                    .get(slot.parent)
                    .is_some_and(|p| matches!(p.kind, NodeKind::Document))
        }
        PseudoClass::FirstChild => {
            slot.parent != NO_NODE && prev_element_sibling(dom, slot.slot_index).is_none()
        }
        PseudoClass::LastChild => {
            slot.parent != NO_NODE && next_element_sibling(dom, slot.slot_index).is_none()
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
            if *a <= 0 && *b <= 0 {
                return false;
            }
            let max_index = (*a <= 0).then_some(*b);
            let Some(idx) = sibling_element_index(dom, slot.slot_index, max_index) else {
                return false;
            };
            matches_an_plus_b(idx, *a, *b)
        }
        PseudoClass::Hover => is_same_or_ancestor(dom, state.hovered_slot, slot.slot_index),
        PseudoClass::Focus => state.focused_slot == Some(slot.slot_index),
        PseudoClass::Active => is_same_or_ancestor(dom, state.active_slot, slot.slot_index),
        PseudoClass::Checked => slot.attr("checked").is_some(),
    }
}

fn matches_has_relative(
    dom: &SlabDom,
    anchor_slot: u32,
    rel: &RelativeSelector,
    state: &InteractionState,
    depth: usize,
    remaining_steps: &mut usize,
) -> bool {
    if depth > MAX_SELECTOR_DEPTH || !take_step(remaining_steps) {
        return false;
    }
    let Some(anchor) = dom.get(anchor_slot) else {
        return false;
    };
    match rel.leading_combinator {
        Combinator::Child => anchor.children.iter().any(|&child_idx| {
            dom.get(child_idx)
                .is_some_and(|c| matches!(c.kind, NodeKind::Element { .. }))
                && selector_matches_at_depth(
                    dom,
                    child_idx,
                    &rel.selector,
                    state,
                    depth,
                    remaining_steps,
                )
        }),
        Combinator::Descendant => has_descendant_match(
            dom,
            anchor_slot,
            &rel.selector,
            state,
            depth,
            remaining_steps,
        ),
        Combinator::NextSibling => next_element_sibling(dom, anchor_slot).is_some_and(|sib| {
            selector_matches_at_depth(dom, sib, &rel.selector, state, depth, remaining_steps)
        }),
        Combinator::SubsequentSibling => {
            let mut cur = next_element_sibling(dom, anchor_slot);
            while let Some(sib) = cur {
                if !take_step(remaining_steps) {
                    return false;
                }
                if selector_matches_at_depth(dom, sib, &rel.selector, state, depth, remaining_steps)
                {
                    return true;
                }
                cur = next_element_sibling(dom, sib);
            }
            false
        }
    }
}

fn has_descendant_match(
    dom: &SlabDom,
    parent_slot: u32,
    selector: &Selector,
    state: &InteractionState,
    depth: usize,
    remaining_steps: &mut usize,
) -> bool {
    let Some(parent) = dom.get(parent_slot) else {
        return false;
    };
    let mut stack: Vec<u32> = parent.children.iter().rev().copied().collect();
    while let Some(cur) = stack.pop() {
        if !take_step(remaining_steps) {
            return false;
        }
        let Some(slot) = dom.get(cur) else {
            continue;
        };
        if matches!(slot.kind, NodeKind::Element { .. })
            && selector_matches_at_depth(dom, cur, selector, state, depth, remaining_steps)
        {
            return true;
        }
        for &child in slot.children.iter().rev() {
            stack.push(child);
        }
    }
    false
}

fn next_element_sibling(dom: &SlabDom, slot_idx: u32) -> Option<u32> {
    let slot = dom.get(slot_idx)?;
    if slot.parent == NO_NODE {
        return None;
    }
    let mut cur = slot.next_sibling;
    while cur != NO_NODE {
        let s = dom.get(cur)?;
        if matches!(s.kind, NodeKind::Element { .. }) {
            return Some(cur);
        }
        cur = s.next_sibling;
    }
    None
}

fn sibling_element_index(dom: &SlabDom, slot_idx: u32, max_index: Option<i32>) -> Option<i32> {
    let slot = dom.get(slot_idx)?;
    if slot.parent == NO_NODE || !matches!(slot.kind, NodeKind::Element { .. }) {
        return None;
    }
    if slot.prev_sibling == NO_NODE {
        return Some(1);
    }
    if let Some(limit) = max_index {
        let mut index = 1i32;
        let mut cur = slot.prev_sibling;
        while cur != NO_NODE {
            let s = dom.get(cur)?;
            if matches!(s.kind, NodeKind::Element { .. }) {
                index = index.saturating_add(1);
                if index > limit {
                    return None;
                }
            }
            cur = s.prev_sibling;
        }
        return Some(index);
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
                return Some(index);
            }
        }
    }
    None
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
